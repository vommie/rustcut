//! One drag on the timeline: which seek each pointer position sends.

use std::collections::VecDeque;

use super::facts::{ScrubTuning, SeekCosts, SeekKind, Thresholds, VideoFacts};
use crate::time::Timestamp;

/// The speed is the pointer's movement over this long (net: a hand shaking around one place is slow).
const WINDOW: Timestamp = Timestamp::from_millis(200);
/// A speed needs at least this much of a drag.
const MIN_SPAN: Timestamp = Timestamp::from_millis(100);
/// How long the opposite verdict must hold before the drag switches (to keyframes, back to exact).
const ENTER_HOLD: Timestamp = Timestamp::from_millis(100);
const LEAVE_HOLD: Timestamp = Timestamp::from_millis(100);
/// Exact seeks faster than this already show 25 pictures a second: keyframes cannot help (all-intra files took 18 to
/// 25 ms in the lab).
const MIN_EXACT_COST: f64 = 0.04;
/// The keyframe seeks' time before one was measured, and the least the rule believes.
const KEYFRAME_GUESS: f64 = 0.03;
const MIN_KEYFRAME_COST: f64 = 0.005;

/// What a drag's step needs to know besides the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrubContext {
    pub tuning: ScrubTuning,
    pub facts: VideoFacts,
    pub costs: SeekCosts,
    /// Ctrl's fine drag: always exact.
    pub fine: bool,
}

impl ScrubContext {
    /// Whether this drag may switch at all.
    pub fn eligible(&self) -> bool {
        self.tuning.enabled && self.facts.has_video && self.facts.duration >= self.tuning.min_duration && !self.fine
    }

    fn pays(&self, speed: f64, thresholds: Thresholds) -> bool {
        speed >= thresholds.min_speed && gain(speed, &self.facts, &self.costs).is_some_and(|g| g >= thresholds.gain)
    }
}

/// How many times more pictures per second keyframe seeks show than exact ones at `speed` video seconds per second;
/// `None` before an exact seek was measured.
pub(super) fn gain(speed: f64, facts: &VideoFacts, costs: &SeekCosts) -> Option<f64> {
    let exact = costs.exact()?;
    if exact < MIN_EXACT_COST {
        return Some(0.0);
    }
    let keyframe = costs.keyframe().unwrap_or(KEYFRAME_GUESS).max(MIN_KEYFRAME_COST);
    let most = 1.0 / keyframe;
    let pictures = facts
        .keyframe_interval
        .map(Timestamp::as_secs_f64)
        .filter(|g| *g > 0.0)
        .map_or(most, |g| (speed / g).min(most));
    Some(pictures * exact)
}

/// The verdict for one step of a drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub kind: SeekKind,
    /// The drag switched with this step (the indicator changes; back to exact = seek the pointer exactly at once).
    pub switched: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Sample {
    wall: Timestamp,
    target: Timestamp,
}

/// A drag in progress. Times: `now` is a monotonic wall clock, `target` the pointer's video time.
#[derive(Debug, Clone, PartialEq)]
pub struct Scrub {
    samples: VecDeque<Sample>,
    fast: bool,
    /// When the opposite verdict started to hold.
    since: Option<Timestamp>,
}

impl Scrub {
    /// The press: it seeks exactly.
    pub fn new(now: Timestamp, target: Timestamp) -> Self {
        let mut samples = VecDeque::with_capacity(32);
        samples.push_back(Sample { wall: now, target });
        Self {
            samples,
            fast: false,
            since: None,
        }
    }

    /// Keyframe seeks are on.
    pub const fn is_fast(&self) -> bool {
        self.fast
    }

    /// The pointer moved to `target`.
    pub fn update(&mut self, now: Timestamp, target: Timestamp, ctx: &ScrubContext) -> Decision {
        let now = self.clock(now);
        self.samples.push_back(Sample { wall: now, target });
        self.prune(now);
        self.decide(now, ctx)
    }

    /// Time passed with the pointer resting (a timer while the drag is fast): a drag that stopped switches back.
    pub fn rest(&mut self, now: Timestamp, ctx: &ScrubContext) -> Decision {
        let now = self.clock(now);
        self.prune(now);
        self.decide(now, ctx)
    }

    /// The release: always an exact seek, and the drag is over.
    pub fn release(&mut self) -> SeekKind {
        self.fast = false;
        self.since = None;
        SeekKind::Exact
    }

    /// The pointer's speed in video seconds per second, once the drag is long enough to tell.
    pub fn speed(&self, now: Timestamp) -> Option<f64> {
        let last = self.samples.back()?;
        let from = now.saturating_sub(WINDOW);
        let reference = self
            .samples
            .iter()
            .rev()
            .find(|s| s.wall <= from)
            .or_else(|| self.samples.front())?;
        let span = now.saturating_sub(reference.wall);
        if span < MIN_SPAN {
            return None;
        }
        Some(last.target.abs_diff(reference.target).as_secs_f64() / span.as_secs_f64())
    }

    /// The clock never goes back within a drag.
    fn clock(&self, now: Timestamp) -> Timestamp {
        self.samples.back().map_or(now, |s| now.max(s.wall))
    }

    /// Keeps the samples of the window and the one before it (the speed's reference).
    fn prune(&mut self, now: Timestamp) {
        let from = now.saturating_sub(WINDOW);
        while self.samples.get(1).is_some_and(|s| s.wall <= from) {
            self.samples.pop_front();
        }
    }

    fn decide(&mut self, now: Timestamp, ctx: &ScrubContext) -> Decision {
        let before = self.fast;
        if ctx.eligible() {
            let sensitivity = ctx.tuning.sensitivity;
            let speed = self.speed(now);
            let wanted = if self.fast {
                speed.is_none_or(|v| ctx.pays(v, sensitivity.keep()))
            } else {
                speed.is_some_and(|v| ctx.pays(v, sensitivity.thresholds()))
            };
            if wanted == self.fast {
                self.since = None;
            } else {
                let since = *self.since.get_or_insert(now);
                let hold = if self.fast { LEAVE_HOLD } else { ENTER_HOLD };
                if now.saturating_sub(since) >= hold {
                    self.fast = wanted;
                    self.since = None;
                }
            }
        } else {
            self.fast = false;
            self.since = None;
        }
        Decision {
            kind: if self.fast { SeekKind::Keyframe } else { SeekKind::Exact },
            switched: self.fast != before,
        }
    }
}
