//! The main window's place on native Wayland under KWin. Wayland tells no program where its window is and lets none
//! place it; KWin can. A KWin script (`follow.js`) stays loaded while RustCut runs and reports every place the main
//! window gets as a normal window (dragged, moved by a key, tiled, sent to another output; for a maximized window sent to
//! another output, its normal place moved along). Each report rewrites KWin's window rule (`rules`), so the next main
//! window opens there without a visible move: at the next start, after a crash, and when it comes back from the tray (a
//! new window for KWin, which the script adopts again). A window that opens maximized gets its first restore at that
//! place (KWin never knew a normal place for it). The way RustView and RustDownload do it (2026-12-08).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::oneshot;

use super::rules;
use super::script::{self, Report, Running, Session};

/// The helper script; its placeholders are filled in by [`follow_script`].
const SCRIPT: &str = include_str!("follow.js");
/// The main window's titles ("RustCut", "<file> (<folder>) - RustCut"), not those of the Tags Filter ("Tags Filter -
/// RustCut") or Settings ("RustCut - Settings"): a regular expression for KWin's rule and for the script.
pub const MAIN_TITLES: &str = "^(?!Tags Filter - )(.+ - )?RustCut$";
/// How long RustCut waits for the script's hello before it runs the script through the script's own object.
const HELLO_WAIT: Duration = Duration::from_millis(1500);
/// How long the UI thread waits at quit for the script to be unloaded.
const FINISH_WAIT: Duration = Duration::from_millis(600);

/// The main window's latest place KWin reported in this run (its normal place, also while it is maximized).
static REPORTED: Mutex<Option<(i32, i32)>> = Mutex::new(None);
/// The script runs and reports.
static FOLLOWING: AtomicBool = AtomicBool::new(false);

/// The main window's latest place KWin reported; `None` on X11, without KWin or before the first report.
pub fn reported() -> Option<(i32, i32)> {
    *REPORTED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether KWin follows the main window's place (the script runs and answered).
pub fn following() -> bool {
    FOLLOWING.load(Ordering::Relaxed)
}

/// The running helper; [`MainPlace::finish`] unloads it at quit.
pub struct MainPlace {
    stop: Option<oneshot::Sender<()>>,
    stopped: std::sync::mpsc::Receiver<()>,
}

impl MainPlace {
    /// Unloads the script (at quit; the UI thread waits at most [`FINISH_WAIT`]).
    pub fn finish(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = self.stopped.recv_timeout(FINISH_WAIT);
    }
}

/// Native Wayland: loads the helper for the main window, shown right now; `saved` is its place from the last run (where
/// a maximized window's first restore goes). `None` on X11, where winit reads and sets positions itself. Without KWin
/// the helper ends quietly.
pub fn place_main(runtime: &tokio::runtime::Handle, saved: Option<(i32, i32)>) -> Option<MainPlace> {
    if crate::app::window::positions_work() {
        return None;
    }
    let (stop, stop_here) = oneshot::channel();
    let (stopped_here, stopped) = std::sync::mpsc::sync_channel(1);
    runtime.spawn(async move {
        follow(saved, stop_here).await;
        let _ = stopped_here.send(());
    });
    Some(MainPlace {
        stop: Some(stop),
        stopped,
    })
}

/// Native Wayland: writes `position` into KWin's rule for the main window (at quit, when the helper did not run).
pub fn remember_main(runtime: &tokio::runtime::Handle, position: (i32, i32)) {
    if crate::app::window::positions_work() || following() {
        return;
    }
    let _ = super::place::wait(runtime, async move {
        let session = script::session().await?;
        RuleFile::find(session).await.write(session, position).await;
        Some(())
    });
}

async fn follow(saved: Option<(i32, i32)>, mut stop: oneshot::Receiver<()>) {
    let Some(session) = script::session().await else { return };
    let rule = RuleFile::find(session).await;
    let mut running = match session.run(|c| follow_script(std::process::id(), saved, c)).await {
        Ok(running) => running,
        Err(e) => {
            tracing::warn!(error = %e, "[Desktop] KWin did not load the place helper");
            return;
        }
    };
    let mut greeted = hello(session, &rule, &mut running).await;
    if !greeted {
        // A loaded script KWin did not start (another script held its number): run it through its own object.
        if let Err(e) = running.kick().await {
            tracing::debug!(error = %e, "[Desktop] KWin did not run the place helper by its number");
        }
        greeted = hello(session, &rule, &mut running).await;
    }
    if greeted {
        tracing::info!("[Desktop] KWin follows the main window's place");
    } else {
        tracing::warn!("[Desktop] The KWin place helper did not answer; the main window's place is kept at quit only");
    }
    FOLLOWING.store(greeted, Ordering::Relaxed);
    loop {
        tokio::select! {
            _ = &mut stop => break,
            report = running.reports.recv() => match report {
                Some(Report::Window(w)) => {
                    // Several moves in a row (a key held down): only the last place is written.
                    let mut place = (w.x, w.y);
                    while let Ok(next) = running.reports.try_recv() {
                        if let Report::Window(w) = next {
                            place = (w.x, w.y);
                        }
                    }
                    moved(session, &rule, place).await;
                }
                Some(Report::Done(_)) => {}
                None => break,
            },
        }
    }
    FOLLOWING.store(false, Ordering::Relaxed);
    running.finish().await;
}

/// Waits up to [`HELLO_WAIT`] for the script's hello (its `Done`), handling the places it reports meanwhile.
async fn hello(session: &'static Session, rule: &RuleFile, running: &mut Running) -> bool {
    let deadline = tokio::time::Instant::now() + HELLO_WAIT;
    loop {
        match tokio::time::timeout_at(deadline, running.reports.recv()).await {
            Ok(Some(Report::Done(_))) => return true,
            Ok(Some(Report::Window(w))) => moved(session, rule, (w.x, w.y)).await,
            Ok(None) | Err(_) => return false,
        }
    }
}

async fn moved(session: &'static Session, rule: &RuleFile, place: (i32, i32)) {
    *REPORTED.lock().unwrap_or_else(PoisonError::into_inner) = Some(place);
    tracing::debug!(
        x = place.0,
        y = place.1,
        "[Desktop] KWin reported the main window's place"
    );
    rule.write(session, place).await;
}

/// The script with this process's id, the main window's titles and its saved place filled in.
fn follow_script(pid: u32, saved: Option<(i32, i32)>, calls: &script::Calls) -> String {
    let place = saved.map_or_else(|| "null".to_owned(), |(x, y)| format!("{{ x: {x}, y: {y} }}"));
    SCRIPT
        .replace("%PID%", &pid.to_string())
        .replace("%MATCH%", &script::js_string(MAIN_TITLES))
        .replace("%PLACE%", &place)
        .replace("%MOVED%", &calls.found("\"main\", caption, String(x), String(y)"))
        .replace("%HELLO%", &calls.done("0"))
}

/// KWin's rules file and the class the rule matches.
struct RuleFile {
    path: PathBuf,
    class: String,
}

impl RuleFile {
    async fn find(session: &Session) -> Self {
        Self {
            path: rules::file(&kwin_config_dir(session).await),
            class: rules::window_class(&executable_name(), rustcut_core::app_identity::APP_ID),
        }
    }

    /// Writes the rule for `place`; KWin reads its rules again when the file changed.
    async fn write(&self, session: &Session, place: (i32, i32)) {
        match rules::update(&self.path, &self.class, MAIN_TITLES, Some(place)) {
            Ok(true) => {
                let kwin = zbus::Proxy::new(&session.connection, "org.kde.KWin", "/KWin", "org.kde.KWin").await;
                let reread: zbus::Result<()> = match kwin {
                    Ok(kwin) => kwin.call("reconfigure", &()).await,
                    Err(e) => Err(e),
                };
                if let Err(e) = reread {
                    tracing::warn!(error = %e, "[Desktop] KWin did not read its window rules again");
                }
                tracing::debug!("[Desktop] KWin rule for the main window's place written");
            }
            Ok(false) => {}
            Err(e) => tracing::warn!(error = %e, "[Desktop] The KWin rule for the main window could not be written"),
        }
    }
}

/// KWin's config folder: `XDG_CONFIG_HOME` (or `HOME/.config`) of the KWin process, read from its environment, so the
/// rule lands in the file KWin reads even when RustCut runs with other XDG folders (a test profile). Falls back to
/// RustCut's own.
async fn kwin_config_dir(session: &Session) -> PathBuf {
    let from_kwin = async {
        let name = zbus::names::BusName::try_from("org.kde.KWin").ok()?;
        let pid = zbus::fdo::DBusProxy::new(&session.connection)
            .await
            .ok()?
            .get_connection_unix_process_id(name)
            .await
            .ok()?;
        config_dir_of(i32::try_from(pid).ok()?)
    };
    match from_kwin.await {
        Some(dir) => dir,
        None => directories::BaseDirs::new().map_or_else(|| PathBuf::from("."), |b| b.config_dir().to_path_buf()),
    }
}

/// The config folder from the environment of process `pid` or, when that is not readable (`kwin_wayland` is not
/// dumpable: it holds a capability), of its parents (`kwin_wayland_wrapper` passed it the same one).
fn config_dir_of(mut pid: i32) -> Option<PathBuf> {
    for _ in 0..3 {
        let process = procfs::process::Process::new(pid).ok()?;
        if let Ok(environ) = process.environ() {
            return config_dir_from_environ(&environ);
        }
        pid = process.stat().ok()?.ppid;
        if pid <= 1 {
            return None;
        }
    }
    None
}

/// `XDG_CONFIG_HOME`, else `HOME/.config`, from a process environment.
fn config_dir_from_environ(
    environ: &std::collections::HashMap<std::ffi::OsString, std::ffi::OsString>,
) -> Option<PathBuf> {
    let var = |name: &str| {
        environ
            .get(std::ffi::OsStr::new(name))
            .map(PathBuf::from)
            .filter(|value| value.is_absolute())
    };
    var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config")))
}

/// The file name of RustCut's executable: KWin names a native Wayland window's resource after it. Linux adds
/// " (deleted)" to a running executable whose file was replaced (an update while RustCut runs).
fn executable_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| plain_executable_name(&n.to_string_lossy())))
        .unwrap_or_else(|| rustcut_core::app_identity::BINARY_NAME.to_owned())
}

fn plain_executable_name(name: &str) -> String {
    name.strip_suffix(" (deleted)").unwrap_or(name).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_placeholder_of_the_script_is_filled() {
        let calls = script::Calls::for_test();
        let text = follow_script(4711, Some((-5, 300)), &calls);
        assert!(!text.contains('%'), "a placeholder is left");
        assert!(text.contains("const PID = 4711;"));
        assert!(text.contains("let PLACE = { x: -5, y: 300 };"));
        assert!(text.contains("\"Found\""));
        assert!(text.contains("\"Done\""));
        assert!(follow_script(1, None, &calls).contains("let PLACE = null;"));
    }

    #[test]
    fn the_title_pattern_matches_the_main_window_only() {
        // The `regex` crate has no look-ahead (KWin and JavaScript have it): what the pattern means, for RustCut's titles.
        let main = |t: &str| !t.starts_with("Tags Filter - ") && (t == "RustCut" || t.ends_with(" - RustCut"));
        for title in ["RustCut", "clip.mp4 (/v) - RustCut", "Tags Filter (x) - RustCut"] {
            assert!(main(title), "{title}");
        }
        for title in ["RustCut - Settings", "Tags Filter - RustCut"] {
            assert!(!main(title), "{title}");
        }
        assert!(MAIN_TITLES.starts_with("^(?!Tags Filter - )"));
        assert!(MAIN_TITLES.ends_with("RustCut$"));
    }

    #[test]
    fn a_replaced_executable_keeps_its_name() {
        assert_eq!(plain_executable_name("rustcut (deleted)"), "rustcut");
        assert_eq!(plain_executable_name("rustcut"), "rustcut");
    }

    #[test]
    fn kwins_config_folder_comes_from_its_environment() {
        let env = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(k, v)| (std::ffi::OsString::from(k), std::ffi::OsString::from(v)))
                .collect::<std::collections::HashMap<_, _>>()
        };
        let both = env(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "/x/cfg")]);
        assert_eq!(config_dir_from_environ(&both), Some(PathBuf::from("/x/cfg")));
        let home = env(&[("HOME", "/home/a")]);
        assert_eq!(config_dir_from_environ(&home), Some(PathBuf::from("/home/a/.config")));
        assert_eq!(config_dir_from_environ(&env(&[("XDG_CONFIG_HOME", "rel")])), None);
    }
}
