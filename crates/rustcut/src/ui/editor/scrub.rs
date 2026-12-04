//! Fast scrubbing on the timeline (2026-12-04): a scrub drag asks `rustcut_core::scrub` which seek each pointer move
//! sends, shows the pill while keyframe seeks are on and checks a fast drag again while the pointer rests (it switches
//! back to the exact frame then). Only `Drag::Scrub` uses it: the press, the release, edges, sections and keys always
//! seek exactly.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rustcut_core::scrub::{Scrub, ScrubContext, ScrubTuning, SeekCosts, SeekKind, VideoFacts};
use rustcut_core::time::Timestamp;
use slint::ComponentHandle as _;

use super::Editor;
use crate::Timeline;

/// How often a fast drag is checked while the pointer rests.
const REST_CHECK: Duration = Duration::from_millis(40);

/// The scrub drag's state beside the editor's.
pub(super) struct ScrubDriver {
    base: Instant,
    tuning: Cell<ScrubTuning>,
    costs: Cell<SeekCosts>,
    drag: RefCell<Option<Scrub>>,
    /// The pointer's last time in this drag (a drag that slows down seeks it exactly).
    last: Cell<Timestamp>,
    /// This drag's steps, those that went to keyframes and its switches (for the log at its end).
    steps: Cell<(u32, u32, u32)>,
    rest: slint::Timer,
}

impl ScrubDriver {
    pub(super) fn new(tuning: ScrubTuning) -> Self {
        Self {
            base: Instant::now(),
            tuning: Cell::new(tuning),
            costs: Cell::new(SeekCosts::default()),
            drag: RefCell::new(None),
            last: Cell::new(Timestamp::ZERO),
            steps: Cell::new((0, 0, 0)),
            rest: slint::Timer::default(),
        }
    }

    /// The settings changed: the next step of a drag uses them.
    pub(super) fn set_tuning(&self, tuning: ScrubTuning) {
        self.tuning.set(tuning);
    }

    /// The player measured the open file's seeks.
    pub(super) fn set_costs(&self, costs: SeekCosts) {
        self.costs.set(costs);
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_micros(i64::try_from(self.base.elapsed().as_micros()).unwrap_or(i64::MAX))
    }
}

impl Editor {
    /// A scrub drag starts at `t` (the press seeks exactly).
    pub(super) fn scrub_begin(&self, t: Timestamp) {
        let driver = &self.scrub;
        *driver.drag.borrow_mut() = Some(Scrub::new(driver.now(), t));
        driver.last.set(t);
        driver.steps.set((0, 0, 0));
        let ctx = self.scrub_context(false);
        tracing::debug!(
            at = %t,
            eligible = ctx.eligible(),
            costs = ?ctx.costs,
            keyframe_interval = ?ctx.facts.keyframe_interval,
            "[Editor] Scrub drag starts"
        );
    }

    /// The scrub drag moved to `t` (`fine` = Ctrl): the seek it sends.
    pub(super) fn scrub_moved(self: &Rc<Self>, t: Timestamp, fine: bool) -> SeekKind {
        let ctx = self.scrub_context(fine);
        let driver = &self.scrub;
        driver.last.set(t);
        let decision = match driver.drag.borrow_mut().as_mut() {
            Some(scrub) => scrub.update(driver.now(), t, &ctx),
            None => return SeekKind::Exact,
        };
        let (steps, keyframes, switches) = driver.steps.get();
        driver.steps.set((
            steps.saturating_add(1),
            keyframes.saturating_add(u32::from(!decision.kind.is_exact())),
            switches.saturating_add(u32::from(decision.switched)),
        ));
        if decision.switched {
            self.scrub_switched(decision.kind);
        }
        decision.kind
    }

    /// The drag ended (released, or the press got lost): it seeks exactly from here on.
    pub(super) fn scrub_end(&self) -> SeekKind {
        let driver = &self.scrub;
        let was_fast = driver.drag.borrow().as_ref().is_some_and(Scrub::is_fast);
        let kind = driver
            .drag
            .borrow_mut()
            .take()
            .map_or(SeekKind::Exact, |mut s| s.release());
        driver.rest.stop();
        let (steps, keyframes, switches) = driver.steps.replace((0, 0, 0));
        if steps > 0 {
            tracing::debug!(steps, keyframes, switches, "[Editor] Scrub drag ends");
        }
        if was_fast {
            tracing::debug!("[Editor] Fast scrubbing ends with the drag");
            self.show_fast_scrub(false);
        }
        kind
    }

    /// The drag is still fast while it rests? If not, the pointer's time is sought exactly at once.
    fn scrub_rest(self: &Rc<Self>) {
        let ctx = self.scrub_context(false);
        let driver = &self.scrub;
        let decision = driver
            .drag
            .borrow_mut()
            .as_mut()
            .map(|scrub| scrub.rest(driver.now(), &ctx));
        let Some(decision) = decision else {
            driver.rest.stop();
            return;
        };
        if decision.switched {
            self.scrub_switched(decision.kind);
            if decision.kind.is_exact() {
                self.pointer_seek(driver.last.get(), SeekKind::Exact, true);
            }
        }
    }

    fn scrub_switched(self: &Rc<Self>, kind: SeekKind) {
        let fast = !kind.is_exact();
        tracing::debug!(fast, costs = ?self.scrub.costs.get(), "[Editor] Fast scrubbing switched");
        self.show_fast_scrub(fast);
        if fast {
            let this = Rc::downgrade(self);
            self.scrub.rest.start(slint::TimerMode::Repeated, REST_CHECK, move || {
                if let Some(editor) = this.upgrade() {
                    editor.scrub_rest();
                }
            });
        } else {
            self.scrub.rest.stop();
        }
    }

    fn show_fast_scrub(&self, on: bool) {
        if let Some(window) = self.window.upgrade() {
            window.global::<Timeline<'_>>().set_fast_scrub(on);
        }
    }

    fn scrub_context(&self, fine: bool) -> ScrubContext {
        let info = self.media.upgrade().and_then(|m| m.current());
        let has_stream = info.as_ref().is_some_and(|i| i.primary_video().is_some());
        let keyframe_interval = info
            .as_ref()
            .and_then(|i| i.frame_timing)
            .and_then(|t| t.keyframe_interval_secs)
            .and_then(Timestamp::from_secs_f64);
        let st = self.state.borrow();
        ScrubContext {
            tuning: self.scrub.tuning.get(),
            facts: VideoFacts {
                duration: st.sections.duration().unwrap_or(Timestamp::ZERO),
                has_video: st.has_video && has_stream,
                keyframe_interval,
            },
            costs: self.scrub.costs.get(),
            fine,
        }
    }
}
