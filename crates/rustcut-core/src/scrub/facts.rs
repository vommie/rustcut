//! What the scrub rule knows: the user's settings, the open video and the seek times measured on it.

use serde::{Deserialize, Serialize};

use crate::time::Timestamp;

/// How readily a drag switches to keyframe seeks (Settings > Editor > Seeking).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrubSensitivity {
    /// Only very fast drags.
    Low,
    #[default]
    Normal,
    /// Already moderately fast drags.
    High,
}

/// The thresholds of one sensitivity: a drag switches above both, and switches back below a fraction of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// Video seconds per second the pointer must move at least.
    pub min_speed: f64,
    /// How many times more pictures keyframe seeks must show than exact ones.
    pub gain: f64,
}

/// A fast drag stays fast down to these shares of the thresholds (hysteresis).
const KEEP_SPEED: f64 = 0.5;
const KEEP_GAIN: f64 = 0.6;
/// Below this gain keyframe seeks would show fewer pictures than exact ones.
const NO_GAIN: f64 = 1.0;

impl ScrubSensitivity {
    pub const ALL: [Self; 3] = [Self::Low, Self::Normal, Self::High];

    /// The thresholds to switch to keyframe seeks.
    pub const fn thresholds(self) -> Thresholds {
        match self {
            Self::Low => Thresholds {
                min_speed: 45.0,
                gain: 2.5,
            },
            Self::Normal => Thresholds {
                min_speed: 20.0,
                gain: 1.5,
            },
            Self::High => Thresholds {
                min_speed: 10.0,
                gain: 1.2,
            },
        }
    }

    /// The thresholds a fast drag must fall below to switch back.
    pub fn keep(self) -> Thresholds {
        let on = self.thresholds();
        Thresholds {
            min_speed: on.min_speed * KEEP_SPEED,
            gain: (on.gain * KEEP_GAIN).max(NO_GAIN),
        }
    }
}

/// The user's settings for fast scrubbing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrubTuning {
    pub enabled: bool,
    /// Shorter videos always seek exactly.
    pub min_duration: Timestamp,
    pub sensitivity: ScrubSensitivity,
}

impl Default for ScrubTuning {
    fn default() -> Self {
        Self {
            enabled: true,
            min_duration: Timestamp::from_secs(DEFAULT_MIN_SECS),
            sensitivity: ScrubSensitivity::Normal,
        }
    }
}

/// The default of "only for videos longer than" in seconds, and its range.
pub const DEFAULT_MIN_SECS: i64 = 60;
pub const MIN_MIN_SECS: u32 = 10;
pub const MAX_MIN_SECS: u32 = 3600;

/// The open file as the rule needs it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VideoFacts {
    pub duration: Timestamp,
    pub has_video: bool,
    /// The mean distance of the video's keyframes, from the probe's packet sample (`None` until known or when the
    /// sample had too few).
    pub keyframe_interval: Option<Timestamp>,
}

/// How a seek goes: to the exact frame or to a keyframe near it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeekKind {
    Exact,
    Keyframe,
}

impl SeekKind {
    pub const fn is_exact(self) -> bool {
        matches!(self, Self::Exact)
    }
}

/// The seek times measured on the open file (exponential moving averages in seconds; a new file starts empty).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SeekCosts {
    exact: Option<f64>,
    keyframe: Option<f64>,
}

/// The weight of the newest measurement.
const NEWEST: f64 = 0.3;
/// A seek time above this is a stall (a disk spinning up, a network share), not the file's cost.
const MAX_COST: f64 = 5.0;

impl SeekCosts {
    /// mpv showed the picture of a seek of `kind` `latency` after it was sent.
    pub fn record(&mut self, kind: SeekKind, latency: Timestamp) {
        let secs = latency.as_secs_f64().clamp(0.0, MAX_COST);
        if !secs.is_finite() {
            return;
        }
        let slot = match kind {
            SeekKind::Exact => &mut self.exact,
            SeekKind::Keyframe => &mut self.keyframe,
        };
        *slot = Some(slot.map_or(secs, |old| old + NEWEST * (secs - old)));
    }

    /// The exact seeks' time in seconds, once one was measured.
    pub const fn exact(&self) -> Option<f64> {
        self.exact
    }

    /// The keyframe seeks' time in seconds, once one was measured.
    pub const fn keyframe(&self) -> Option<f64> {
        self.keyframe
    }
}
