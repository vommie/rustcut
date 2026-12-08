//! Startup and shutdown of the application: command line, profile, logging, single instance, runtime, Slint backend, main
//! window, event loop, and the one quit path (`shutdown`).

mod cli;
mod dialogs;
mod live;
pub mod log_book;
mod log_files;
mod logging;
mod persistence;
mod pictures;
mod plugins;
pub mod redaction;
mod services;
pub(crate) mod shutdown;
mod tools;
pub mod window;

use std::process::ExitCode;
use std::rc::Rc;
use std::time::Duration;

use clap::Parser as _;
use rustcut_core::app_identity::{APP_NAME, VERSION};
use rustcut_core::hashing::spawn_hash_service;
use rustcut_core::queue::SyncLink;
use rustcut_core::render::{HardwareContext, RenderEnv, probe_dir, spawn_capability_check};
use rustcut_core::rustview::{CliClient, SyncCommand, spawn_sync};
use rustcut_core::settings::{AppPaths, Settings};
use slint::ComponentHandle as _;

pub use cli::Cli;
pub use persistence::SettingsWriter;

use self::services::{
    forward, listen, open_store, start_queue, start_runtime, stop_hashing, stop_player, stop_queue, stop_store,
    stop_sync,
};
use crate::MainWindow;
use crate::desktop::instance;
use crate::desktop::service::spawn_desktop;
use crate::ui::control_bar::{self, ControlBar};
use crate::ui::dispatcher::{SlintSink, UiDispatcher};
use crate::ui::dock::{DockBridge, PanelId, persist as dock_persist};
use crate::ui::editing::{EditingParts, JobEditor};
use crate::ui::editor::Editor;
use crate::ui::export::{ExportBridge, ExportParts};
use crate::ui::filters::{self, FiltersBridge};
use crate::ui::folders::pictures::Pictures;
use crate::ui::folders::wheel::WheelBridge;
use crate::ui::inspector::InspectorBridge;
use crate::ui::jump::JumpBridge;
use crate::ui::keymap::{Action, Keymap};
use crate::ui::logs::LogsBridge;
use crate::ui::media_info::MediaInfoBridge;
use crate::ui::menu::ContextMenuBridge;
use crate::ui::notices;
use crate::ui::open::{FileOpener, OpenerParts};
use crate::ui::player::{PlayerBridge, PlayerBridgeError};
use crate::ui::power::PowerBridge;
use crate::ui::probe::{self, ProbeBridge};
use crate::ui::problems::{ProblemParts, ProblemsBridge};
use crate::ui::queue::{MenuKeys, QueueBridge};
use crate::ui::render_settings::RenderSettingsBridge;
use crate::ui::settings::SettingsBridge;
use crate::ui::tags::TagsBridge;
use crate::ui::tray::TrayBridge;

/// How long the runtime may take to finish its tasks at quit.
const RUNTIME_SHUTDOWN: Duration = Duration::from_secs(2);

/// Errors that end the application before or while the event loop runs.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("the window system could not be initialized: {0}")]
    Platform(#[from] slint::PlatformError),
    #[error("no home folder is known; start with --home <dir>")]
    NoHome,
    #[error("the async runtime could not be started: {0}")]
    Runtime(std::io::Error),
    #[error("the player could not be started: {0}")]
    Player(#[from] PlayerBridgeError),
}

/// How a run ended.
enum Outcome {
    Quit,
    /// A running instance of the same profile took the files.
    Forwarded,
}

/// Runs the application and returns the process exit code.
pub fn main() -> ExitCode {
    let cli = Cli::parse();
    let log = logging::init();
    tracing::info!(version = VERSION, "[App] {APP_NAME} starting");
    let result = run(&cli, &log);
    let code = match result {
        Ok(Outcome::Quit) => {
            tracing::info!("[App] Exited normally");
            ExitCode::SUCCESS
        }
        Ok(Outcome::Forwarded) => {
            tracing::info!("[App] Handed over to the running instance");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(error = %e, "[App] Exited with an error");
            ExitCode::FAILURE
        }
    };
    // Flushes the log file.
    drop(log);
    code
}

fn run(cli: &Cli, log: &logging::LogControl) -> Result<Outcome, AppError> {
    if let Some(home) = &cli.home {
        tracing::info!(home = %home.display(), "[App] Isolated profile requested");
    }
    let paths = AppPaths::resolve(cli.home.as_deref()).ok_or(AppError::NoHome)?;
    let loaded = persistence::load_all(paths);
    log.apply_setting(&loaded.settings.advanced.log_level);
    redaction::set_kinds(loaded.settings.advanced.redact);
    for dir in [
        &loaded.paths.config_dir,
        &loaded.paths.data_dir,
        &loaded.paths.state_dir,
        &loaded.paths.cache_dir,
    ] {
        redaction::learn_dir(dir);
    }
    for folder in loaded.settings.export.folders.folders() {
        if let Some(path) = &folder.path {
            redaction::learn_dir(path);
        }
    }
    log.open_file(
        &loaded.paths.log_dir(),
        log_files::Retention::new(
            loaded.settings.advanced.log_keep_days,
            loaded.settings.advanced.log_max_mb,
        ),
        loaded.settings.advanced.shareable_log,
    );

    let single_instance = loaded.settings.general.single_instance;
    let socket = instance::socket_path(&loaded.paths.config_dir);
    if single_instance && forward(&socket, cli) {
        return Ok(Outcome::Forwarded);
    }

    let runtime = start_runtime()?;
    let ui = UiDispatcher::new(SlintSink, runtime.handle().clone());
    window::select_backend(loaded.settings.desktop.window_system)?;
    // The look before the first window exists: Settings > Appearance > Theme, then the desktop's scheme once it answers.
    crate::ui::theme::set_mode(loaded.settings.appearance.theme);
    crate::desktop::color_scheme::watch(runtime.handle(), crate::ui::theme::set_system);
    let main = MainWindow::new()?;
    main.set_app_name(APP_NAME.into());
    main.set_app_version(VERSION.into());
    window::restore(&main, &loaded.ui_state.window);
    dialogs::restore(&main, &loaded.ui_state.dialogs);
    let quit = shutdown::QuitPath::install(&main, &loaded.ui_state.window, runtime.handle().clone());
    let dock = DockBridge::install(&main, dock_persist::from_table(loaded.ui_state.dock.as_ref()));
    let player = PlayerBridge::start(&main, &ui, &loaded.settings.player, &loaded.ui_state.export)?;
    let (hashing, _hash_task) = spawn_hash_service(runtime.handle());
    // Which encoders work here (ADR-14); the Render Settings panel offers only those.
    let encoders = spawn_capability_check(runtime.handle(), loaded.settings.advanced.ffmpeg.clone());
    let writer = SettingsWriter::start(
        runtime.handle(),
        loaded.paths.config_dir.clone(),
        loaded.settings_read_only,
        &loaded.settings,
    );
    let (store, store_thread, store_problem) = open_store(&loaded.paths);
    let (pictures, pictures_thread) = pictures::start(&loaded.paths, &loaded.settings.export.folders);
    let folder_pictures = Pictures::new(pictures.clone(), runtime.handle().clone());
    // The RustView link (ADR-6): one `rustview api` call at a time on the runtime; the queue tells it about the jobs.
    let (sync, sync_records, _sync_task) =
        spawn_sync(runtime.handle(), loaded.settings.rustview.clone(), CliClient::new);
    let sync_link = SyncLink {
        handle: sync.handle.clone(),
        records: sync_records,
    };
    let queue_service = start_queue(&runtime, &store, &loaded, &encoders, sync_link);
    live::look(&main, &loaded.settings);
    crate::ui::tooltip::install(&main);
    crate::ui::controls::install(&main);
    crate::ui::drag::install(&main);
    let menu = ContextMenuBridge::install(&main);
    crate::ui::menu::bar::install(&main);
    // Every message goes through the notice center (M6.5); what came before it is shown now.
    crate::ui::status::activity::install(&main);
    let notice_center = notices::install(
        &main,
        notices::Parts {
            ui: &ui,
            runtime: runtime.handle().clone(),
            writer: writer.clone(),
            menu: &menu,
            settings: &loaded.settings.notices,
        },
    );
    tools::check(
        runtime.handle(),
        &ui,
        loaded.settings.advanced.ffmpeg.clone(),
        loaded.settings.advanced.ffprobe.clone(),
    );
    let (keys, save_key) = queue_keys(&loaded.settings);
    let queue = QueueBridge::install(
        &main,
        &ui,
        runtime.handle(),
        &queue_service,
        &loaded.ui_state.queue,
        &menu,
        keys,
        &save_key,
    );
    let ui_writer = Rc::new(persistence::UiStateWriter::start(runtime.handle(), &loaded));
    let (thumb_store, thumb_store_thread) = services::open_thumb_store(&loaded.paths);
    let thumb_service = rustcut_core::thumbs::spawn_thumbs(
        runtime.handle(),
        rustcut_core::thumbs::ThumbConfig {
            ffmpeg: loaded
                .settings
                .advanced
                .ffmpeg
                .clone()
                .unwrap_or_else(|| "ffmpeg".into()),
            helper: rustcut_core::thumbs::helper_program(),
            settings: loaded.settings.thumbnails.clone(),
            render_nice: loaded.settings.render.nice,
            store: thumb_store.clone(),
        },
    );
    let thumbs = crate::ui::thumbs::ThumbsBridge::install(
        &main,
        &thumb_service,
        loaded.settings.thumbnails.clone(),
        writer.clone(),
        &ui,
        runtime.handle(),
    );
    crate::ui::thumbs::check_cache_size(loaded.paths.thumbs_database(), &ui, runtime.handle());
    let fallback_noted = Rc::new(std::cell::Cell::new(loaded.ui_state.thumbnails_fallback_noted));
    {
        let (noted, writer) = (Rc::clone(&fallback_noted), Rc::clone(&ui_writer));
        crate::ui::thumbs::set_fallback_memory(move |value| {
            if let Some(value) = value {
                noted.set(value);
                writer.update(|s| s.thumbnails_fallback_noted = value);
            }
            noted.get()
        });
        let weak = Rc::downgrade(&thumbs);
        queue.hooks().jobs = Some(Box::new(move |jobs| {
            if let Some(thumbs) = weak.upgrade() {
                thumbs.jobs_changed(jobs);
            }
        }));
        let weak = Rc::downgrade(&thumbs);
        queue.hooks().status.push(Box::new(move |status| {
            if let Some(thumbs) = weak.upgrade() {
                thumbs.rendering_changed(status.rendering > 0);
            }
        }));
    }
    // The queue's pause is saved at once, so a crash keeps it (user decision Q-P8b).
    {
        let writer = Rc::clone(&ui_writer);
        queue.hooks().paused_changed = Some(Box::new(move |paused| writer.update(|s| s.queue.paused = paused)));
    }
    let tags = TagsBridge::install(
        &main,
        (&ui, runtime.handle().clone(), &sync, queue_service.handle.clone()),
        writer.clone(),
        loaded.settings.rustview.enabled,
        &loaded.ui_state.tags,
    );
    {
        let dock_for_queue = Rc::downgrade(&dock);
        let dock = Rc::downgrade(&dock);
        tags.set_on_reveal(move || {
            if let Some(dock) = dock.upgrade() {
                dock.reveal(PanelId::TagRate);
            }
        });
        let names = Rc::downgrade(&tags);
        queue.hooks().tag_name = Some(Box::new(move |id| names.upgrade().and_then(|tags| tags.tag_name(id))));
        let ready = Rc::downgrade(&tags);
        queue.hooks().labels_ready = Some(Box::new(move || {
            ready.upgrade().is_some_and(|tags| tags.labels_ready())
        }));
        let load = Rc::downgrade(&tags);
        queue.hooks().load_labels = Some(Box::new(move |ids, rating| {
            if let Some(tags) = load.upgrade() {
                tags.load_labels(&ids, rating);
            }
        }));
        let tags_weak = Rc::downgrade(&tags);
        queue.hooks().edit_tags = Some(Box::new(move |jobs| {
            if let Some(tags) = tags_weak.upgrade() {
                tags.edit_jobs(jobs);
            }
        }));
        let dock = dock_for_queue;
        queue.hooks().reveal = Some(Box::new(move |panel| {
            if let Some(dock) = dock.upgrade() {
                dock.reveal(panel);
            }
        }));
    }
    let inspector = InspectorBridge::install(
        &main,
        &ui,
        runtime.handle().clone(),
        &queue,
        &tags,
        &loaded.ui_state.job.collapsed,
    );
    let logs = LogsBridge::install(
        &main,
        &ui,
        runtime.handle().clone(),
        &queue,
        &loaded.ui_state.logs,
        log.book(),
    );
    // The bell's "Show all": the Logs panel with the messages of this session.
    {
        let (dock, logs) = (Rc::downgrade(&dock), Rc::downgrade(&logs));
        notice_center.hooks().show_all = Some(Box::new(move || {
            if let Some(dock) = dock.upgrade() {
                dock.reveal(PanelId::Logs);
            }
            if let Some(logs) = logs.upgrade() {
                logs.show_messages();
            }
        }));
    }
    {
        let (dock, logs) = (Rc::downgrade(&dock), Rc::downgrade(&logs));
        notice_center.hooks().show_log = Some(Box::new(move || {
            if let Some(dock) = dock.upgrade() {
                dock.reveal(PanelId::Logs);
            }
            if let Some(logs) = logs.upgrade() {
                logs.show_app_log();
            }
        }));
    }
    // The Tag & Rate panel's edit follows the queue: jobs that left it leave the edit (before the thumbnails' hook).
    {
        let previous = queue.hooks().jobs.take();
        let weak = Rc::downgrade(&tags);
        queue.hooks().jobs = Some(Box::new(move |jobs| {
            if let Some(tags) = weak.upgrade() {
                let ids: Vec<i64> = jobs.iter().map(|(id, _)| *id).collect();
                tags.queue_jobs(&ids);
            }
            if let Some(previous) = previous.as_ref() {
                previous(jobs);
            }
        }));
    }
    {
        let (inspector, logs) = (Rc::downgrade(&inspector), Rc::downgrade(&logs));
        queue.hooks().refreshed = Some(Box::new(move || {
            if let Some(inspector) = inspector.upgrade() {
                inspector.follow_queue();
            }
            if let Some(logs) = logs.upgrade() {
                logs.follow_queue();
            }
        }));
    }
    let render = RenderSettingsBridge::install(
        &main,
        runtime.handle().clone(),
        &loaded.settings,
        &loaded.ui_state.export,
        writer.clone(),
        &loaded.paths.cache_dir,
        encoders,
    );
    {
        let (a, b) = (Rc::downgrade(&render), Rc::downgrade(&render));
        let mut hooks = queue.hooks();
        hooks.profiles = Some(Box::new(move || a.upgrade().map(|r| r.profiles()).unwrap_or_default()));
        hooks.profile = Some(Box::new(move |id| b.upgrade().and_then(|r| r.profile(id))));
    }
    let media = MediaInfoBridge::install(
        &main,
        &ui,
        runtime.handle().clone(),
        hashing.clone(),
        Some(sync.handle.clone()),
        &loaded.settings,
    );
    media.set_write_sidecar(loaded.settings.hashing.write_sidecar);
    {
        let media = Rc::downgrade(&media);
        tags.set_on_active(move |on| {
            if let Some(media) = media.upgrade() {
                media.set_rustview_active(on);
            }
        });
    }
    let filters = FiltersBridge::install(
        &main,
        filters::Parts {
            player: &player,
            runtime: runtime.handle().clone(),
            settings: &loaded.settings,
            export: &loaded.ui_state.export,
            writer: writer.clone(),
            menu: &menu,
        },
    );
    thumbs.set_filters(&filters);
    {
        let (thumbs, media) = (Rc::downgrade(&thumbs), Rc::downgrade(&media));
        crate::ui::media_info::add_probe_hook(move |info| {
            if let (Some(thumbs), Some(media)) = (thumbs.upgrade(), media.upgrade()) {
                thumbs.probed(media.current_path(), info);
            }
        });
    }
    {
        // The crop history is saved at every change, so a crash keeps it (Q-P12c).
        let writer = Rc::clone(&ui_writer);
        filters.set_history_saver(move |entries| writer.update(|s| s.export.crop_history = entries.to_vec()));
    }
    let editor = Editor::install(
        &main,
        &player,
        &media,
        &filters,
        &loaded.settings,
        &loaded.ui_state.timeline,
    );
    let control_bar = ControlBar::install(
        &main,
        control_bar::Parts {
            writer: writer.clone(),
            player: &player,
            editor: &editor,
            menu: &menu,
            ui: &ui,
        },
    );
    let probe = ProbeBridge::install(
        &main,
        runtime.handle().clone(),
        &probe::Parts {
            player: &player,
            editor: &editor,
            filters: &filters,
            render: &render,
        },
        RenderEnv::new(&loaded.settings, &loaded.paths, HardwareContext::default()),
        probe_dir(&loaded.paths.cache_dir),
        loaded.ui_state.export.probe,
        &editor.key_label(Action::ProbeRender),
    );
    {
        let editor = Rc::downgrade(&editor);
        filters.set_sections_source(move || editor.upgrade().map(|e| e.section_ranges()).unwrap_or_default());
    }
    editor.set_probe(&probe);
    editor.set_tags(&tags);
    editor.set_queue(&queue);
    editor.set_menu(&menu);
    tags.set_menu(&menu);
    let export = ExportBridge::install(
        &main,
        &ExportParts {
            player: &player,
            editor: &editor,
            filters: &filters,
            media: &media,
            render: &render,
            queue: &queue,
            tags: &tags,
            pictures: &folder_pictures,
        },
        runtime.handle().clone(),
        &loaded.settings,
        &loaded.ui_state.export,
        writer.clone(),
    );
    {
        // The known-source banner's "Show N files" (M6.5d).
        let export = Rc::downgrade(&export);
        crate::ui::media_info::known_source::install_dialog(move |list| {
            if let Some(export) = export.upgrade() {
                export.show_known(list);
            }
        });
    }
    editor.set_export(&export);
    // The card checks the job again when the render settings or the source's description change (Q-N6).
    {
        let weak = Rc::downgrade(&export);
        render.set_changed_hook(move || {
            if let Some(export) = weak.upgrade() {
                export.job_changed();
            }
        });
        let weak = Rc::downgrade(&export);
        crate::ui::media_info::add_probe_hook(|info| {
            // The shareable log hides the video's titles (P9.17).
            if let Some(info) = info {
                for title in std::iter::once(&info.container.title)
                    .chain(info.streams.iter().map(|s| &s.title))
                    .flatten()
                {
                    redaction::learn_meta(title);
                }
            }
        });
        crate::ui::media_info::add_probe_hook(move |_| {
            if let Some(export) = weak.upgrade() {
                export.job_changed();
            }
        });
    }
    let opener = FileOpener::install(
        &main,
        &OpenerParts {
            player: &player,
            media: &media,
            editor: &editor,
            filters: &filters,
            probe: &probe,
            export: &export,
        },
        runtime.handle().clone(),
        loaded.ui_state.last_open_dir.clone(),
    );
    let editing = JobEditor::install(
        &main,
        &ui,
        runtime.handle().clone(),
        &EditingParts {
            editor: &editor,
            filters: &filters,
            render: &render,
            export: &export,
            tags: &tags,
            queue: &queue,
            inspector: &inspector,
            opener: &opener,
        },
        loaded.settings.editor.on_job_load,
    );
    export.set_editing(&editing);
    opener.set_editing(&editing);
    // Plugins (P12 block 8): opened videos and the user's tag clicks become their events.
    let plugins = plugins::start(&plugins::Parts {
        ui: &ui,
        runtime: runtime.handle().clone(),
        paths: &loaded.paths,
        settings: &loaded.settings,
        safe_mode: cli.no_plugins,
        writer: &writer,
        export: &export,
        tags: &tags,
        opener: &opener,
    });
    // Plugin commands (plugin API 1.2, Q-NF1): keys, File menu entries and menu bar buttons of the plugins.
    let plugin_commands = crate::ui::plugins::commands::CommandsBridge::install(&crate::ui::plugins::commands::Parts {
        window: &main,
        ui: &ui,
        runtime: runtime.handle().clone(),
        writer: &writer,
        plugins: &plugins,
        editor: &editor,
        opener: &opener,
        queue: &queue,
        navigator_regex: loaded.ui_state.navigator_regex,
    });
    // Moving target files (P12 block 7): the queue's menu opens the dialog.
    let relocate = crate::ui::relocate::RelocateBridge::install(
        &main,
        &ui,
        &queue_service,
        Some(sync.events.subscribe()),
        &queue,
        &export,
        runtime.handle().clone(),
    );
    {
        let relocate = Rc::downgrade(&relocate);
        queue.hooks().move_targets = Some(Box::new(move |rows| {
            if let Some(relocate) = relocate.upgrade() {
                relocate.open(rows);
            }
        }));
    }
    {
        let editing = Rc::downgrade(&editing);
        queue.hooks().edit = Some(Box::new(move |id| {
            if let Some(editing) = editing.upgrade() {
                editing.load(id);
            }
        }));
    }
    // RustSearch's requests over the socket (protocol 2, 0.0.120): its state and its videos, which may ask first.
    let _app_requests = crate::ui::open::app_request::AppRequests::install(&crate::ui::open::app_request::Parts {
        window: &main,
        opener: &opener,
        editor: &editor,
        export: &export,
        player: &player,
        writer: &writer,
    });
    // The single-instance socket: listening while `general.single_instance` is on (also switched while running).
    let server = Rc::new(std::cell::RefCell::new(
        single_instance
            .then(|| listen(&socket, runtime.handle(), &ui, &main.as_weak()))
            .flatten(),
    ));
    let instance: Box<dyn Fn(bool)> = {
        let (server, runtime, ui, main) = (Rc::clone(&server), runtime.handle().clone(), ui.clone(), main.as_weak());
        Box::new(move |on| {
            let mut server = server.borrow_mut();
            if !on {
                if server.take().is_some() {
                    tracing::info!("[Instance] No longer listening: a second start opens its own window");
                }
            } else if server.is_none() {
                *server = listen(&socket, &runtime, &ui, &main);
            }
        })
    };
    tags.set_history_size(loaded.settings.rustview.tag_history_size);
    // The desktop (P5): the sleep lock and the taskbar entry follow the queue; "when done" and the close question.
    let desktop = spawn_desktop(
        runtime.handle(),
        loaded.settings.desktop.inhibit_sleep,
        loaded.settings.desktop.taskbar_progress,
    );
    let power = PowerBridge::install(
        &main,
        (runtime.handle(), &queue, &menu),
        desktop,
        &loaded.settings,
        writer.clone(),
    );
    {
        let power = Rc::downgrade(&power);
        editor.set_escape_hook(move || power.upgrade().is_some_and(|p| p.escape()));
    }
    // The folder wheel over the video (P11.5): its key comes through the keymap.
    let wheel = WheelBridge::install(
        &main,
        writer.clone(),
        &folder_pictures,
        &export,
        runtime.handle().clone(),
    );
    {
        let wheel = Rc::downgrade(&wheel);
        editor.set_folder_wheel_hook(move || {
            if let Some(w) = wheel.upgrade() {
                w.open_by_key();
            }
        });
    }
    let tray = TrayBridge::install(
        &main,
        &queue,
        &player,
        &loaded.settings.desktop.tray,
        &quit,
        runtime.handle().clone(),
    );
    let settings_window = SettingsBridge::install(
        &main,
        runtime.handle().clone(),
        writer.clone(),
        loaded.paths.clone(),
        &loaded.ui_state.settings,
        &folder_pictures,
    );
    // The plugins' pages (P12 block 8): the list, the marks' and messages' way to a plugin, RustView's tags.
    settings_window.attach_plugins(&plugins);
    // The Target Folders page's folded groups are saved at once, so an end without a clean quit keeps them.
    {
        let writer = Rc::clone(&ui_writer);
        settings_window.hooks().folded_groups = Some(Box::new(move |ids| {
            writer.update(|s| s.settings.folder_collapsed = ids);
        }));
    }
    {
        let tags = Rc::downgrade(&tags);
        settings_window.hooks().tag_paths = Some(Box::new(move || tags.upgrade().and_then(|t| t.tag_paths())));
    }
    // Jump marks lead from messages to the options (Q-N6); held until the event loop ends.
    let _jump = JumpBridge::install(&main, &dock, &settings_window, &queue);
    {
        // The Job panel's profile row (P9.11): a jump to the job's profile when the library holds it unchanged.
        let writer = writer.clone();
        let settings = Rc::downgrade(&settings_window);
        inspector.set_profile_hooks(
            move |profile| {
                rustcut_core::render::ProfileLibrary::new(writer.current().render.profiles).get(&profile.id)
                    == Some(profile)
            },
            move |id| {
                if let Some(settings) = settings.upgrade() {
                    settings.show_profile(id);
                }
            },
        );
    }
    {
        let mut hooks = settings_window.hooks();
        let sync_handle = sync.handle.clone();
        hooks.test_rustview = Some(Box::new(move || {
            let (reply, answer) = tokio::sync::oneshot::channel();
            sync_handle.send(SyncCommand::Test { reply }).ok().map(|()| answer)
        }));
        let tags = Rc::downgrade(&tags);
        hooks.rustview_connection = Some(Box::new(move || {
            tags.upgrade().map(|t| t.connection_state()).unwrap_or_default()
        }));
        let render = Rc::downgrade(&render);
        hooks.encoders = Some(Box::new(move || {
            render.upgrade().map(|r| r.encoders()).unwrap_or_default()
        }));
    }
    live::connect(
        &writer,
        live::Parts {
            main: main.as_weak(),
            editor: Rc::downgrade(&editor),
            player: Rc::downgrade(&player),
            export: Rc::downgrade(&export),
            filters: Rc::downgrade(&filters),
            render: Rc::downgrade(&render),
            tags: Rc::downgrade(&tags),
            editing: Rc::downgrade(&editing),
            queue: queue_service.handle.clone(),
            sync: sync.handle.clone(),
            pictures: pictures.clone(),
            paths: loaded.paths.clone(),
            env: RenderEnv::new(&loaded.settings, &loaded.paths, HardwareContext::default()),
            log: log.level_setter(),
            media: Rc::downgrade(&media),
            thumbs: Rc::downgrade(&thumbs),
            probe: Rc::downgrade(&probe),
            runtime: runtime.handle().clone(),
            instance,
            power: Rc::downgrade(&power),
            tray: Rc::downgrade(&tray),
            notices: Rc::downgrade(&notice_center),
            ui: ui.clone(),
        },
    );
    shutdown::watch_signals(runtime.handle(), ui, main.as_weak());

    // A newer settings file or an unusable queue database: their dialogs come first (M6.5d).
    let problems = ProblemsBridge::install(
        &main,
        ProblemParts {
            runtime: runtime.handle().clone(),
            paths: &loaded.paths,
            writer: writer.clone(),
            ui_read_only: Rc::clone(&loaded.ui_read_only),
            store: store.clone(),
            queue: queue_service.handle.clone(),
            queue_bridge: &queue,
            power: &power,
        },
        loaded.newer.clone(),
        store_problem,
    );
    // The Diagnostics page's facts (P9.16): the settings, the paths and what the services know now.
    {
        let paths = loaded.paths.clone();
        let (render, tags, problems) = (Rc::downgrade(&render), Rc::downgrade(&tags), Rc::downgrade(&problems));
        let ui_read_only = Rc::clone(&loaded.ui_read_only);
        settings_window.hooks().diagnostics = Some(Box::new(move || {
            let mut facts = crate::ui::settings::diagnostics::facts(&writer.current(), &paths);
            facts.config_writable = writer.writable();
            facts.ui_state_writable = !ui_read_only.get();
            facts.capabilities = render.upgrade().and_then(|r| r.capabilities());
            facts.connection = tags.upgrade().map(|t| t.connection_state());
            facts.database_in_memory = problems.upgrade().is_some_and(|p| p.queue_in_memory());
            facts
        }));
    }
    if let Some(first) = cli.files.first() {
        opener.open(first.clone());
    }
    if cli.files.len() > 1 {
        tracing::info!(
            count = cli.files.len(),
            "[App] Only the first file on the command line is opened"
        );
    }
    // Not `main.run()`: the event loop has to go on while the window is hidden in the tray; the quit path ends it.
    main.show()?;
    let main_place = window::place(&loaded.ui_state.window, runtime.handle());
    let _maximize = window::keep_maximized(&main, &loaded.ui_state.window);
    slint::run_event_loop_until_quit()?;
    let _ = main.hide();
    if let Some(place) = main_place {
        place.finish();
    }

    // The single quit path: save what the user arranged, then stop the services.
    let mut ui_state = loaded.ui_state.clone();
    ui_state.window = quit.geometry(&main);
    ui_state.dock = dock_persist::to_table(&dock.layout());
    (ui_state.export.volume, ui_state.export.muted) = player.volume_and_mute();
    ui_state.last_open_dir = opener.last_open_dir();
    ui_state.timeline = editor.timeline_state();
    filters.save_into(&mut ui_state.export);
    render.save_into(&mut ui_state.export);
    probe.save_into(&mut ui_state.export);
    export.save_into(&mut ui_state.export);
    tags.close_filter();
    tags.save_into(&mut ui_state.tags);
    queue.save_into(&mut ui_state.queue);
    power.save_into(&mut ui_state.queue);
    ui_state.job.collapsed = inspector.collapsed();
    ui_state.thumbnails_fallback_noted = fallback_noted.get();
    dialogs::capture(&main, &mut ui_state.dialogs);
    logs.save_into(&mut ui_state.logs);
    settings_window.save_into(&mut ui_state.settings);
    ui_state.navigator_regex = plugin_commands.navigator_regex();
    // A write of the pause that still runs ends first, and none follows the full state.
    ui_writer.close();
    persistence::save_ui_state(&loaded, &ui_state);
    settings_window.shut_down();
    // Stop listening now (the settings' listener holds the holder until the end of `run`).
    drop(server.borrow_mut().take());
    drop(settings_window);
    drop(control_bar);
    drop(plugin_commands);
    drop(editing);
    drop(opener);
    drop(wheel);
    drop(export);
    drop(logs);
    drop(inspector);
    // The desktop actor ends with its last handle: the sleep lock goes, the taskbar entry is cleared.
    drop(tray);
    drop(power);
    drop(queue);
    drop(menu);
    drop(tags);
    drop(probe);
    drop(render);
    drop(editor);
    drop(filters);
    drop(media);
    drop(thumbs);
    drop(main);
    services::stop_thumbs(&thumb_service.handle, &thumb_store, thumb_store_thread);
    stop_hashing(&hashing);
    stop_sync(&sync);
    stop_queue(&queue_service);
    stop_store(&store, store_thread);
    pictures::stop(&pictures, pictures_thread);
    stop_player(player);
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN);
    Ok(Outcome::Quit)
}

/// The queue's key labels for its tooltips and menu (the keymap as the editor reads it), and the Save key.
fn queue_keys(settings: &Settings) -> (MenuKeys, String) {
    let (keymap, _notes) = Keymap::from_table(&settings.keymap);
    (
        MenuKeys {
            move_up: keymap.tooltip_keys(Action::QueueMoveUp),
            move_down: keymap.tooltip_keys(Action::QueueMoveDown),
            move_top: keymap.first_label(Action::QueueMoveTop),
            move_bottom: keymap.first_label(Action::QueueMoveBottom),
            menu_up: keymap.first_label(Action::QueueMoveUp),
            menu_down: keymap.first_label(Action::QueueMoveDown),
            select_all: keymap.first_label(Action::QueueSelectAll),
        },
        keymap.first_label(Action::Save),
    )
}
