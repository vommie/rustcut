//! Fast scrubbing (user request 2026-12-04): while the user drags the timeline quickly through a long video to get an
//! overview, the drag's seeks go to keyframes; everything else (a click, a release, keys, sections, the slow drag of
//! someone looking for a frame) seeks to the exact frame.
//!
//! The rule is measured, not guessed (seek lab 2026-12-04, HANDOFF Q-SC): one seek is in flight at a time (the player
//! keeps only the newest target while mpv works, like AVPlayer's "chase time" and Media3's scrubbing mode), so an exact
//! drag shows one picture per exact seek, `1 / exact` per second; a keyframe drag shows a new picture whenever the
//! pointer passes the next keyframe, `speed / keyframe interval` per second, at most `1 / keyframe` (the keyframe seek's
//! own time). Keyframe seeks pay off when they show clearly more pictures:
//!
//! `gain = min(speed / interval, 1 / keyframe) * exact`
//!
//! A drag switches when the gain and the speed both pass the sensitivity's thresholds for a short while, and switches
//! back below lower ones (hysteresis), so the mode never flickers. Short videos, files without video, Ctrl's fine drag
//! and a file whose exact seeks already keep up (all-intra, small files, fast hardware) always stay exact. The release
//! always seeks exactly.

mod drag;
mod facts;

pub use drag::{Decision, Scrub, ScrubContext};
pub use facts::{
    DEFAULT_MIN_SECS, MAX_MIN_SECS, MIN_MIN_SECS, ScrubSensitivity, ScrubTuning, SeekCosts, SeekKind, Thresholds,
    VideoFacts,
};

#[cfg(test)]
mod tests;
