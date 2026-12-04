//! The editor: the sections of the open video, the timeline that shows them, the Sections card that lists them, and the
//! keymap that drives all of it. The pure parts live in `ui::sections`, `ui::timeline` and `ui::keymap`; this bridge keeps
//! their state on the UI thread, handles the Slint callbacks (`timeline_input.rs`, `sections_input.rs`, `actions.rs`) and
//! publishes the views.
//!
//! The player's views arrive through `player::set_view_hook` (UI thread, at most at the playhead rate). Every handler
//! changes the state in one short borrow and calls the player only after it, so a view that the player shows while the
//! editor is busy finds the state free (and is skipped if not: the editor publishes itself afterwards).

mod actions;
mod plugin_keys;
mod scrub;
mod section_bubbles;
mod sections_drag;
mod sections_input;
mod timeline_input;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Instant;

use az::CheckedAs as _;
use rustcut_core::edit::{SectionId, SectionList};
use rustcut_core::settings::{AutoSection, EditorSettings, Settings, TimelineState};
use rustcut_core::time::{FrameRate, Timestamp};
use slint::{ComponentHandle as _, ModelRc, VecModel};

use self::timeline_input::{Cursor, Drag};
use crate::ui::export::ExportBridge;
use crate::ui::filters::{FilterKeys, FiltersBridge};
use crate::ui::keymap::{Action, Keymap};
use crate::ui::media_info::MediaInfoBridge;
use crate::ui::menu::ContextMenuBridge;
use crate::ui::notices::{self, Kind, Notice};
use crate::ui::player::{self, Motion, PlaybackView, PlayerBridge};
use crate::ui::probe::ProbeBridge;
use crate::ui::queue::QueueBridge;
use crate::ui::sections::{Bound, SectionsState};
use crate::ui::tags::TagsBridge;
use crate::ui::timeline::{Viewport, view};
use crate::util::model::sync;
use crate::{Export, MainWindow, Playback, SectionRowView, Sections, Shortcuts, Timeline, TimelineBlock, TimelineTick};

/// Frame rates outside this range are not a frame grid (Matroska's 1000/1 time base, broken headers).
const PLAUSIBLE_FPS: std::ops::RangeInclusive<f64> = 1.0..=300.0;

/// How often the playhead moves on while the video plays: every 8 ms, so each frame Slint draws (up to its refresh
/// rate) shows where the playhead is at that moment.
const GLIDE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(8);

#[derive(Debug)]
struct State {
    sections: SectionsState,
    viewport: Viewport,
    playhead: Timestamp,
    /// How the playhead moves on between the player's reports (the timeline draws it smoothly).
    motion: Option<Motion>,
    has_video: bool,
    drag: Option<Drag>,
    /// Where the pointer hovers over the timeline.
    hover: Option<f32>,
    /// The pointer is on the ruler, not on the track.
    hover_on_ruler: bool,
    /// The section under the pointer (drawn brighter, P9.5).
    hovered: Option<SectionId>,
    /// The pointer's shape over the timeline.
    cursor: Cursor,
    /// Where the timeline's pointer sent the player last since it was pressed, and whether exactly (the release sends
    /// no second exact seek).
    sent: Option<(Timestamp, bool)>,
}

pub struct Editor {
    window: slint::Weak<MainWindow>,
    player: Weak<PlayerBridge>,
    media: Weak<MediaInfoBridge>,
    filters: Weak<FiltersBridge>,
    keymap: RefCell<Keymap>,
    seek_step: Cell<f64>,
    seek_step_long: Cell<f64>,
    state: RefCell<State>,
    /// The probe render (set after it is installed; it needs the editor first).
    probe: RefCell<Weak<ProbeBridge>>,
    /// The Tag & Rate panel (Escape ends the editing of a job's tags).
    tags: RefCell<Weak<TagsBridge>>,
    /// Escape goes here first (the power bridge aborts its countdown; `true` = taken).
    escape: RefCell<Option<Box<dyn Fn() -> bool>>>,
    /// The folder wheel's key (P11.5): opens the wheel, or one level up while it is open.
    folder_wheel: RefCell<Option<Box<dyn Fn()>>>,
    /// The player shows the probe render: the timeline, the marks and the sections wait (user decision Q-E1).
    probe_playing: Cell<bool>,
    /// Moves the playhead on while the video plays (mpv reports the position only once per video frame).
    glide: slint::Timer,
    /// A modal dialog is open: the keymap keeps only Quit (its other keys would act behind the dialog, P8).
    menu_modal: Cell<bool>,
    /// The export panel that saves jobs (set after it is installed; it needs the editor first).
    export: RefCell<Weak<ExportBridge>>,
    /// The queue panel (the queue keys move its selected jobs).
    queue: RefCell<Weak<QueueBridge>>,
    /// The context menu of the Sections card.
    menu: RefCell<Weak<ContextMenuBridge>>,
    /// A drag of section rows that runs (P9.5).
    sections_drag: RefCell<Option<sections_drag::SectionsDrag>>,
    drag_shifts: Rc<VecModel<f32>>,
    /// The status line shows a refused edit: the next accepted one replaces it.
    warned: Cell<bool>,
    /// Time fields whose refused text has a bubble (their anchors, M6.5c).
    time_bubbles: RefCell<std::collections::HashSet<String>>,
    /// The keys of the overlap bubbles posted last.
    overlap_bubbles: RefCell<Vec<String>>,
    ticks: Rc<VecModel<TimelineTick>>,
    blocks: Rc<VecModel<TimelineBlock>>,
    rows: Rc<VecModel<SectionRowView>>,
    /// Plugin command keys and whether the sections are saved (plugin API 1.2).
    extras: plugin_keys::Extras,
    /// Fast scrubbing of a drag on the timeline.
    scrub: scrub::ScrubDriver,
}

impl Editor {
    /// Takes over the timeline, the Sections card and the keys. The app owns the only strong reference.
    pub fn install(
        window: &MainWindow,
        player: &Rc<PlayerBridge>,
        media: &Rc<MediaInfoBridge>,
        filters: &Rc<FiltersBridge>,
        settings: &Settings,
        timeline: &TimelineState,
    ) -> Rc<Self> {
        let (keymap, notes) = Keymap::from_table(&settings.keymap);
        for note in &notes {
            tracing::warn!(note = %note, "[Keymap] Repaired");
        }
        let EditorSettings {
            seek_step_secs,
            seek_step_long_secs,
            ..
        } = settings.editor;
        let editor = Rc::new(Self {
            window: window.as_weak(),
            player: Rc::downgrade(player),
            media: Rc::downgrade(media),
            filters: Rc::downgrade(filters),
            keymap: RefCell::new(keymap),
            seek_step: Cell::new(f64::from(seek_step_secs)),
            seek_step_long: Cell::new(f64::from(seek_step_long_secs)),
            state: RefCell::new(State {
                sections: SectionsState::default(),
                viewport: Viewport::new(Timestamp::ZERO, 0.0, timeline.zoom),
                playhead: Timestamp::ZERO,
                motion: None,
                has_video: false,
                drag: None,
                hover: None,
                hover_on_ruler: false,
                hovered: None,
                cursor: Cursor::Default,
                sent: None,
            }),
            probe: RefCell::new(Weak::new()),
            tags: RefCell::new(Weak::new()),
            escape: RefCell::new(None),
            folder_wheel: RefCell::new(None),
            probe_playing: Cell::new(false),
            glide: slint::Timer::default(),
            menu_modal: Cell::new(false),
            export: RefCell::new(Weak::new()),
            queue: RefCell::new(Weak::new()),
            menu: RefCell::new(Weak::new()),
            sections_drag: RefCell::new(None),
            drag_shifts: Rc::new(VecModel::default()),
            warned: Cell::new(false),
            time_bubbles: RefCell::default(),
            overlap_bubbles: RefCell::default(),
            ticks: Rc::new(VecModel::default()),
            blocks: Rc::new(VecModel::default()),
            rows: Rc::new(VecModel::default()),
            extras: plugin_keys::Extras::default(),
            scrub: scrub::ScrubDriver::new(settings.editor.scrub_tuning()),
        });
        let tl = window.global::<Timeline<'_>>();
        tl.set_ticks(ModelRc::from(Rc::clone(&editor.ticks)));
        tl.set_blocks(ModelRc::from(Rc::clone(&editor.blocks)));
        window
            .global::<Sections<'_>>()
            .set_rows(ModelRc::from(Rc::clone(&editor.rows)));
        actions::connect(&editor, window);
        timeline_input::connect(&editor, window);
        sections_input::connect(&editor, window);
        sections_drag::connect(&editor, window);
        let this = Rc::downgrade(&editor);
        player::set_view_hook(move |view| {
            if let Some(editor) = this.upgrade() {
                editor.playback_changed(view);
                editor.follow_motion();
            }
        });
        editor.publish_menu_keys();
        editor.publish();
        editor
    }

    /// Another video was opened: its sections start empty.
    pub fn file_opened(&self) {
        {
            let mut st = self.state.borrow_mut();
            st.sections.clear();
            st.viewport.set_duration(Timestamp::ZERO);
            st.drag = None;
            st.hovered = None;
        }
        self.forget_saved_sections();
        self.publish();
    }

    /// Escape asks `hook` first (the countdown after the queue is done).
    pub fn set_escape_hook(&self, hook: impl Fn() -> bool + 'static) {
        *self.escape.borrow_mut() = Some(Box::new(hook));
    }

    /// Connects the folder wheel's key (P11.5).
    pub fn set_folder_wheel_hook(&self, hook: impl Fn() + 'static) {
        *self.folder_wheel.borrow_mut() = Some(Box::new(hook));
    }

    /// Connects the Tag & Rate panel: Escape cancels the editing of a job's tags.
    pub fn set_tags(&self, tags: &Rc<TagsBridge>) {
        *self.tags.borrow_mut() = Rc::downgrade(tags);
    }

    /// Connects the probe render (its key, Escape while it plays).
    pub fn set_probe(&self, probe: &Rc<ProbeBridge>) {
        *self.probe.borrow_mut() = Rc::downgrade(probe);
    }

    /// Connects the export panel (the Save key).
    pub fn set_export(&self, export: &Rc<ExportBridge>) {
        *self.export.borrow_mut() = Rc::downgrade(export);
    }

    /// Connects the queue panel (the queue keys).
    pub fn set_queue(&self, queue: &Rc<QueueBridge>) {
        *self.queue.borrow_mut() = Rc::downgrade(queue);
    }

    /// Connects the context menu (the Sections card's menus).
    pub fn set_menu(&self, menu: &Rc<ContextMenuBridge>) {
        *self.menu.borrow_mut() = Rc::downgrade(menu);
    }

    /// The sections a saved job gets: the list, or with an empty list the automatic section of `auto` (PyCutRv's
    /// auto section): the whole video, or the range between the marks.
    pub fn sections_for_save(&self, auto: AutoSection) -> Result<SectionList, &'static str> {
        let st = self.state.borrow();
        if !st.sections.list().is_empty() {
            return Ok(st.sections.list().clone());
        }
        Ok(vec![st.sections.auto_section(auto)?].into())
    }

    /// The sections' time ranges (auto-crop may look only there).
    pub fn section_ranges(&self) -> Vec<(Timestamp, Timestamp)> {
        self.state
            .borrow()
            .sections
            .list()
            .sections()
            .map(|s| (s.start(), s.end()))
            .collect()
    }

    /// How many sections the open video has (the question before a job replaces it).
    pub fn section_count(&self) -> usize {
        self.state.borrow().sections.list().len()
    }

    /// The sections of a job loaded into the editor (after its source opened): the first one becomes the current
    /// section and the player goes to its start.
    pub fn load_sections(&self, list: SectionList) {
        let first = self.state.borrow_mut().sections.load(list);
        self.publish();
        if let Some(start) = first {
            self.with_player(|p| p.seek_to(start, true));
        }
    }

    /// Whether the draft holds sections or marks that loading a job would replace.
    pub fn has_work(&self) -> bool {
        self.state.borrow().sections.has_work()
    }

    /// After a save with "clear sections": the list goes, the marks stay (PyCutRv).
    pub fn clear_sections(&self) {
        self.state.borrow_mut().sections.clear_list();
        self.publish();
    }

    /// The player shows the probe render (`true`) or the source again. While the probe plays the timeline keeps
    /// showing the source and takes no input; edits of marks and sections are refused.
    pub fn set_probe_playing(&self, playing: bool) {
        self.probe_playing.set(playing);
        if let Some(window) = self.window.upgrade() {
            window.global::<Timeline<'_>>().set_locked(playing);
        }
        if !playing {
            self.publish();
        }
    }

    /// Whether an edit must wait because the probe render plays (says so in the status line).
    fn probe_blocks(&self) -> bool {
        if self.probe_playing.get() {
            notices::post(
                Notice::new(Kind::ProbeLocked, "The probe render is playing").detail("Esc returns to the source."),
            );
        }
        self.probe_playing.get()
    }

    /// Where a probe render starts from: the playhead, the source's length and the job's length (the sections, else
    /// the whole source). `None` without a video of known length.
    pub fn probe_point(&self) -> Option<(Timestamp, Timestamp, Timestamp)> {
        let st = self.state.borrow();
        let duration = st.sections.duration().filter(|_| st.has_video)?;
        let total = st.sections.list().total_duration();
        let job = if total.as_micros() > 0 { total } else { duration };
        Some((st.playhead, duration, job))
    }

    /// The keymap, the seek steps or fast scrubbing changed in the Settings window: they hold from the next key press or
    /// drag step on.
    pub fn apply_settings(&self, settings: &Settings) {
        let (keymap, notes) = Keymap::from_table(&settings.keymap);
        for note in &notes {
            tracing::warn!(note = %note, "[Keymap] Repaired");
        }
        *self.keymap.borrow_mut() = keymap;
        self.seek_step.set(f64::from(settings.editor.seek_step_secs));
        self.seek_step_long.set(f64::from(settings.editor.seek_step_long_secs));
        self.scrub.set_tuning(settings.editor.scrub_tuning());
        self.publish_menu_keys();
    }

    /// The keys of `action` as the tooltips show them ("" when unbound).
    pub fn key_label(&self, action: Action) -> String {
        self.keymap.borrow().tooltip_keys(action)
    }

    /// The zoom to remember in `ui-state.toml`.
    pub fn timeline_state(&self) -> TimelineState {
        TimelineState {
            zoom: self.state.borrow().viewport.wanted_zoom(),
        }
    }

    /// A new playback view (UI thread): the duration, the playhead, and the view pages to follow a moving playhead.
    fn playback_changed(&self, view: &PlaybackView) {
        if self.probe_playing.get() {
            // The probe's own time and length are not the source's.
            return;
        }
        self.scrub.set_costs(view.seek_costs);
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return;
        };
        let duration = view.duration.filter(|d| d.as_micros() > 0);
        let mut layout_changed = view.has_video != st.has_video;
        st.has_video = view.has_video;
        if duration != st.sections.duration() {
            st.sections.set_duration(duration);
            st.viewport.set_duration(duration.unwrap_or(Timestamp::ZERO));
            layout_changed = true;
        }
        st.motion = Some(view.motion);
        if view.position != st.playhead {
            st.playhead = view.position;
            if st.drag.is_none() && st.viewport.reveal(view.position) {
                layout_changed = true;
            }
        }
        drop(st);
        if layout_changed {
            self.publish();
        } else {
            self.publish_playhead();
        }
    }

    /// The frame grid of the open video (for snapping and the shortest section), when it has a plausible constant rate.
    fn frame_rate(&self) -> Option<FrameRate> {
        let info = self.media.upgrade()?.current()?;
        let (_, video) = info.primary_video()?;
        [video.avg_frame_rate, video.frame_rate]
            .into_iter()
            .flatten()
            .find(|r| PLAUSIBLE_FPS.contains(&r.as_f64()))
    }

    /// A refused edit says why; the next refusal replaces it (one message, not a pile).
    fn refused(&self, why: String) {
        tracing::info!(why, "[Editor] Refused");
        self.warned.set(true);
        notices::post(Notice::new(Kind::SectionRefused, why).key(Kind::SectionRefused.id()));
    }

    /// An edit was accepted: a warning about an earlier refused one is no longer true.
    fn edit_accepted(&self) {
        if self.warned.replace(false) {
            notices::clear_kind(Kind::SectionRefused);
        }
    }

    /// The section around `time` for "Open section in mpv": from the list, else between the marks.
    pub fn section_at(&self, time: Timestamp) -> Option<(Timestamp, Timestamp)> {
        self.state.borrow().sections.section_at(time)
    }

    /// Runs `f` with the player when it exists.
    fn with_player(&self, f: impl FnOnce(&Rc<PlayerBridge>)) {
        if let Some(player) = self.player.upgrade() {
            f(&player);
        }
    }

    /// A modal dialog opened or closed.
    pub(super) fn set_menu_modal(&self, modal: bool) {
        self.menu_modal.set(modal);
    }

    /// The key labels of the menu bar's entries and the tooltips.
    fn publish_menu_keys(&self) {
        let Some(window) = self.window.upgrade() else { return };
        let sc = window.global::<Shortcuts<'_>>();
        let keymap = self.keymap.borrow();
        let keys = |action| slint::SharedString::from(keymap.first_label(action));
        sc.set_open(keys(Action::Open));
        sc.set_save(keys(Action::Save));
        sc.set_quit(keys(Action::Quit));
        sc.set_settings(keys(Action::OpenSettings));
        sc.set_toggle_pause(keys(Action::TogglePause));
        sc.set_frame_back(keys(Action::FrameBack));
        sc.set_frame_forward(keys(Action::FrameForward));
        sc.set_toggle_mute(keys(Action::ToggleMute));
        sc.set_reload(keys(Action::Reload));
        sc.set_set_start(keys(Action::SetStart));
        sc.set_set_end(keys(Action::SetEnd));
        sc.set_go_to_start(keys(Action::GoToStart));
        sc.set_go_to_end(keys(Action::GoToEnd));
        sc.set_add_section(keys(Action::AddSection));
        sc.set_previous_cut(keys(Action::PreviousCut));
        sc.set_next_cut(keys(Action::NextCut));
        sc.set_zoom_in(keys(Action::ZoomIn));
        sc.set_zoom_out(keys(Action::ZoomOut));
        sc.set_zoom_fit(keys(Action::ZoomFit));
        sc.set_thumbnails(keys(Action::ToggleThumbnails));
        sc.set_filter_preview(keys(Action::ToggleFilterPreview));
        sc.set_filter_keep(keys(Action::ToggleKeepFilters));
        sc.set_filter_reset(keys(Action::ResetFilters));
        sc.set_probe_render(keys(Action::ProbeRender));
        sc.set_crop_edit(keys(Action::CropEdit));
        sc.set_auto_crop(keys(Action::AutoCrop));
        sc.set_rotate_left(keys(Action::RotateLeft));
        sc.set_rotate_right(keys(Action::RotateRight));
        sc.set_mirror_horizontal(keys(Action::MirrorHorizontal));
        sc.set_mirror_vertical(keys(Action::MirrorVertical));
        let label = |action| keymap.tooltip_keys(action);
        window.global::<Export<'_>>().set_key_save(label(Action::Save).into());
        let playback = window.global::<Playback<'_>>();
        playback.set_key_toggle_pause(label(Action::TogglePause).into());
        playback.set_key_frame_back(label(Action::FrameBack).into());
        playback.set_key_frame_forward(label(Action::FrameForward).into());
        playback.set_key_toggle_mute(label(Action::ToggleMute).into());
        playback.set_key_normalization(label(Action::NormalizationToggle).into());
        let sections = window.global::<Sections<'_>>();
        sections.set_key_set_start(label(Action::SetStart).into());
        sections.set_key_set_end(label(Action::SetEnd).into());
        sections.set_key_add(label(Action::AddSection).into());
        sections.set_key_delete(label(Action::DeleteSection).into());
        let tags = window.global::<crate::TagRate<'_>>();
        tags.set_key_apply_last_tags(label(Action::ApplyLastTags).into());
        tags.set_key_apply_last_rating(label(Action::ApplyLastRating).into());
        if let Some(filters) = self.filters.upgrade() {
            filters.show_keys(&FilterKeys {
                preview: label(Action::ToggleFilterPreview),
                keep: label(Action::ToggleKeepFilters),
                reset: label(Action::ResetFilters),
                crop_edit: label(Action::CropEdit),
                quick_crop: label(Action::QuickCrop),
                auto_crop: label(Action::AutoCrop),
                crop_history: label(Action::CropHistory),
                rotate_left: label(Action::RotateLeft),
                rotate_right: label(Action::RotateRight),
                mirror_horizontal: label(Action::MirrorHorizontal),
                mirror_vertical: label(Action::MirrorVertical),
            });
        }
    }

    /// Shows the whole state: timeline and Sections card.
    fn publish(&self) {
        let Some(window) = self.window.upgrade() else { return };
        let st = self.state.borrow();
        let tv = if st.has_video {
            view::build(&st.viewport, &st.sections, st.hovered)
        } else {
            view::TimelineView::default()
        };
        let tl = window.global::<Timeline<'_>>();
        tl.set_active(tv.active);
        sync(
            &self.ticks,
            tv.ticks
                .iter()
                .map(|t| TimelineTick {
                    x: t.x,
                    label: t.label.as_deref().unwrap_or_default().into(),
                })
                .collect(),
        );
        sync(
            &self.blocks,
            tv.blocks
                .iter()
                .map(|b| TimelineBlock {
                    x: b.x,
                    width: b.width,
                    label: b.label.as_str().into(),
                    selected: b.selected,
                    overlapping: b.overlapping,
                    hovered: b.hovered,
                })
                .collect(),
        );
        tl.set_mark_start_shown(tv.mark_start.is_some());
        tl.set_mark_start_x(tv.mark_start.unwrap_or_default());
        tl.set_mark_end_shown(tv.mark_end.is_some());
        tl.set_mark_end_x(tv.mark_end.unwrap_or_default());
        tl.set_range_shown(tv.range.is_some());
        let (range_x, range_width) = tv.range.unwrap_or_default();
        tl.set_range_x(range_x);
        tl.set_range_width(range_width);
        tl.set_zoomed(tv.zoomed);
        tl.set_window_start(tv.window.0);
        tl.set_window_width(tv.window.1);
        drop(tl);
        self.publish_sections(&window, &st);
        drop(st);
        self.publish_playhead();
        self.publish_hover();
    }

    /// Runs the glide timer while the playhead moves and stops it when it stands.
    fn follow_motion(self: &Rc<Self>) {
        let moving = self.state.borrow().motion.is_some_and(|m| m.rate > 0.0);
        if !moving {
            self.glide.stop();
        } else if !self.glide.running() {
            let this = Rc::downgrade(self);
            self.glide.start(slint::TimerMode::Repeated, GLIDE_INTERVAL, move || {
                if let Some(editor) = this.upgrade() {
                    editor.publish_playhead();
                }
            });
        }
    }

    /// The playhead where it is now: moved on from the player's last report while the video plays (the glide timer
    /// calls this every 8 ms, so it moves smoothly also on a short video where one frame is several pixels).
    fn publish_playhead(&self) {
        let Some(window) = self.window.upgrade() else { return };
        let st = self.state.borrow();
        let tl = window.global::<Timeline<'_>>();
        let now = match st.motion.filter(|m| m.rate > 0.0 && st.drag.is_none()) {
            Some(motion) => motion.at(st.playhead, Instant::now(), st.sections.duration()),
            None => st.playhead,
        };
        let x = st.has_video.then(|| view::visible_x(&st.viewport, now)).flatten();
        tl.set_playhead_shown(x.is_some());
        tl.set_playhead_x(x.unwrap_or_default());
        tl.set_overview_playhead(st.viewport.fraction_of(st.playhead));
    }

    fn publish_sections(&self, window: &MainWindow, st: &State) {
        // The export card checks the job again (copied audio needs one section, Q-N6).
        if let Some(export) = self.export.borrow().upgrade() {
            export.job_changed();
        }
        let sections = window.global::<Sections<'_>>();
        let s = &st.sections;
        let text = |t: Option<Timestamp>| t.map(|t| t.to_string()).unwrap_or_default();
        sections.set_has_media(st.has_video);
        sections.set_mark_start(text(s.mark(Bound::Start)).into());
        sections.set_mark_end(text(s.mark(Bound::End)).into());
        let current = s.current().ok();
        sections.set_current_length(
            current
                .map(|c| format!("Length {}", c.duration().format_compact()))
                .unwrap_or_default()
                .into(),
        );
        sections.set_can_add(st.has_video && current.is_some());
        let rows = s.rows();
        self.sections_drag_rows_changed(&rows.iter().map(|r| r.id).collect::<Vec<_>>());
        sections.set_summary(summary(s).into());
        self.publish_overlaps(&s.overlaps());
        sync(
            &self.rows,
            rows.iter()
                .map(|r| SectionRowView {
                    number: r.number.checked_as::<i32>().unwrap_or(i32::MAX),
                    start: r.start.to_string().into(),
                    end: r.end.to_string().into(),
                    duration: (r.end - r.start).format_compact().into(),
                    selected: r.selected,
                    overlapping: r.overlapping,
                })
                .collect(),
        );
        self.tell_unsaved_with(st);
    }
}

/// The count and the total length for the Sections card's header, "2 • 10.500s" (the compact form, P9.1; empty
/// without sections).
fn summary(sections: &SectionsState) -> String {
    match sections.list().len() {
        0 => String::new(),
        n => format!("{n} • {}", sections.list().total_duration().format_compact()),
    }
}
