//! One seek in flight at a time (fast scrubbing, 2026-12-04): while mpv works on a seek, newer targets wait and only the
//! newest is kept; mpv's `playback-restart` (the picture of the seek is shown) sends it. Sending every pointer move at
//! once makes mpv drop the seek it was decoding for the next one, so an exact drag over a long-GOP file showed no picture
//! at all until the release (seek lab 2026-12-04: 0 pictures in 3 s; with the gate 5 to 6 a second). AVPlayer's "chase
//! time" (Apple QA1820) and Media3's scrubbing mode do the same.
//!
//! [`SeekGate`] is the command thread's pure part; [`SeekClock`] tells the event thread which seek a restart settles
//! and when it was sent, so the app learns what seeks cost on the open file.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A seek mpv never reports as done (an error, a lost event) stops holding later ones after this long.
const GUARD: Duration = Duration::from_secs(3);

/// A seek: the target in seconds and whether it goes to the exact frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Target {
    pub(crate) seconds: f64,
    pub(crate) exact: bool,
}

/// Which seek mpv is working on and which one waits.
#[derive(Debug, Default)]
pub(crate) struct SeekGate {
    /// When the seek in flight was sent.
    in_flight: Option<Instant>,
    pending: Option<Target>,
}

impl SeekGate {
    /// The app asks for `target`: send it now, or keep it (replacing an older waiting one) while another is in flight.
    pub(crate) fn request(&mut self, target: Target, now: Instant) -> Option<Target> {
        if self.in_flight.is_some() {
            self.pending = Some(target);
            None
        } else {
            self.in_flight = Some(now);
            Some(target)
        }
    }

    /// `target` goes now, whatever is in flight (mpv drops a seek it is working on for a newer one); nothing waits.
    pub(crate) fn preempt(&mut self, target: Target, now: Instant) -> Target {
        self.pending = None;
        self.in_flight = Some(now);
        target
    }

    /// mpv showed the seek in flight: the waiting one goes next.
    pub(crate) fn settled(&mut self, now: Instant) -> Option<Target> {
        self.in_flight = None;
        self.next(now)
    }

    /// The guard ran out: mpv may have dropped the seek; the waiting one goes now.
    pub(crate) fn expired(&mut self, now: Instant) -> Option<Target> {
        match self.in_flight {
            Some(sent) if now.saturating_duration_since(sent) >= GUARD => {
                tracing::debug!("[Player] A seek was not reported done in time; sending the next one");
                self.in_flight = None;
                self.next(now)
            }
            _ => None,
        }
    }

    /// When [`Self::expired`] has to be asked, while a seek is in flight.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.in_flight.map(|sent| sent + GUARD)
    }

    /// A command that must come after the waiting seek (a frame step): the waiting seek goes now.
    pub(crate) fn flush(&mut self, now: Instant) -> Option<Target> {
        let target = self.pending.take()?;
        self.in_flight = Some(now);
        Some(target)
    }

    /// A new file: nothing is in flight or waiting.
    pub(crate) fn reset(&mut self) {
        self.in_flight = None;
        self.pending = None;
    }

    fn next(&mut self, now: Instant) -> Option<Target> {
        let target = self.pending.take()?;
        self.in_flight = Some(now);
        Some(target)
    }
}

/// The seek in flight as the event thread sees it: when it was sent and its kind, packed into one atomic word
/// (0 = none; else the microseconds since `base` plus one, shifted left, with the exact bit at the bottom).
#[derive(Debug)]
pub(crate) struct SeekClock {
    base: Instant,
    word: AtomicU64,
    /// The seek's target in seconds (`f64::to_bits`), written before `word`.
    target: AtomicU64,
}

/// What the event thread learns when a seek's picture is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Settled {
    pub(crate) seconds: f64,
    pub(crate) exact: bool,
    pub(crate) latency: Duration,
}

impl SeekClock {
    pub(crate) fn new() -> Self {
        Self {
            base: Instant::now(),
            word: AtomicU64::new(0),
            target: AtomicU64::new(0),
        }
    }

    /// The command thread sends `target` now.
    pub(crate) fn start(&self, target: Target, now: Instant) {
        let exact = target.exact;
        self.target.store(target.seconds.to_bits(), Ordering::Release);
        let micros = u64::try_from(now.saturating_duration_since(self.base).as_micros()).unwrap_or(u64::MAX >> 2);
        let word = (micros.min(u64::MAX >> 2) + 1) << 1 | u64::from(exact);
        self.word.store(word, Ordering::Release);
    }

    /// No seek is in flight any more (a new file).
    pub(crate) fn clear(&self) {
        self.word.store(0, Ordering::Release);
    }

    /// mpv reported a restart at `now`: the seek it settles, if one was in flight.
    pub(crate) fn take(&self, now: Instant) -> Option<Settled> {
        let word = self.word.swap(0, Ordering::AcqRel);
        if word == 0 {
            return None;
        }
        let exact = word & 1 == 1;
        let sent = self.base + Duration::from_micros((word >> 1).saturating_sub(1));
        Some(Settled {
            seconds: f64::from_bits(self.target.load(Ordering::Acquire)),
            exact,
            latency: now.saturating_duration_since(sent),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: f64, exact: bool) -> Target {
        Target { seconds, exact }
    }

    #[test]
    fn one_seek_in_flight_and_only_the_newest_waits() {
        let t0 = Instant::now();
        let mut gate = SeekGate::default();
        assert_eq!(gate.request(at(1.0, true), t0), Some(at(1.0, true)));
        assert_eq!(gate.request(at(2.0, false), t0), None);
        assert_eq!(gate.request(at(3.0, false), t0), None);
        assert_eq!(gate.settled(t0), Some(at(3.0, false)), "the newest goes next");
        assert_eq!(gate.settled(t0), None, "nothing waits");
        assert_eq!(
            gate.request(at(4.0, true), t0),
            Some(at(4.0, true)),
            "an idle gate sends at once"
        );
    }

    #[test]
    fn a_seek_now_drops_what_waits() {
        let t0 = Instant::now();
        let mut gate = SeekGate::default();
        gate.request(at(1.0, false), t0);
        gate.request(at(2.0, false), t0);
        assert_eq!(gate.preempt(at(3.0, true), t0), at(3.0, true));
        assert_eq!(gate.settled(t0), None, "the older waiting seek is gone");
        assert_eq!(gate.request(at(4.0, true), t0), Some(at(4.0, true)));
    }

    #[test]
    fn the_guard_frees_a_seek_mpv_never_finished() {
        let t0 = Instant::now();
        let mut gate = SeekGate::default();
        gate.request(at(1.0, true), t0);
        gate.request(at(2.0, true), t0);
        assert_eq!(gate.deadline(), Some(t0 + GUARD));
        assert_eq!(gate.expired(t0 + Duration::from_secs(1)), None);
        assert_eq!(gate.expired(t0 + GUARD), Some(at(2.0, true)));
    }

    #[test]
    fn a_frame_step_flushes_and_a_new_file_resets() {
        let t0 = Instant::now();
        let mut gate = SeekGate::default();
        gate.request(at(1.0, true), t0);
        gate.request(at(2.0, true), t0);
        assert_eq!(gate.flush(t0), Some(at(2.0, true)));
        assert_eq!(gate.flush(t0), None);
        gate.request(at(3.0, true), t0);
        gate.reset();
        assert_eq!(gate.deadline(), None);
        assert_eq!(gate.request(at(4.0, false), t0), Some(at(4.0, false)));
    }

    #[test]
    fn the_clock_reports_kind_and_latency_once() {
        let clock = SeekClock::new();
        let t0 = Instant::now();
        assert_eq!(clock.take(t0), None);
        clock.start(at(12.5, false), t0);
        let settled = clock.take(t0 + Duration::from_millis(40));
        assert_eq!(settled.map(|s| (s.exact, s.seconds)), Some((false, 12.5)));
        let latency = settled.map_or(Duration::ZERO, |s| s.latency);
        assert!(
            latency.abs_diff(Duration::from_millis(40)) < Duration::from_millis(1),
            "{latency:?}"
        );
        assert_eq!(clock.take(t0), None, "a restart without a seek settles nothing");
        clock.start(at(1.0, true), t0);
        clock.clear();
        assert_eq!(clock.take(t0), None);
        clock.start(at(1.0, true), t0);
        assert_eq!(clock.take(t0).map(|s| s.exact), Some(true));
    }
}
