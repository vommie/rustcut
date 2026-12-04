use proptest::prelude::*;

use super::drag::gain;
use super::*;
use crate::time::Timestamp;

const TICK: i64 = 16; // ms between pointer events (60 Hz)

fn ms(v: i64) -> Timestamp {
    Timestamp::from_millis(v)
}

fn secs(v: f64) -> Timestamp {
    Timestamp::from_secs_f64(v).unwrap_or(Timestamp::ZERO)
}

/// A five minute 1080p H.264 file with x264's default keyframe interval as the lab measured it.
fn long_gop() -> ScrubContext {
    let mut costs = SeekCosts::default();
    costs.record(SeekKind::Exact, ms(190));
    costs.record(SeekKind::Keyframe, ms(20));
    ScrubContext {
        tuning: ScrubTuning::default(),
        facts: VideoFacts {
            duration: Timestamp::from_secs(300),
            has_video: true,
            keyframe_interval: Some(secs(8.3)),
        },
        costs,
        fine: false,
    }
}

/// Drags at `speed` video seconds per second from `from` for `millis`, returning the decisions.
fn drag(scrub: &mut Scrub, ctx: &ScrubContext, start: i64, from: f64, speed: f64, millis: i64) -> Vec<(i64, Decision)> {
    let mut out = Vec::new();
    let mut t = start;
    while t < start + millis {
        t += TICK;
        let target = secs(from + speed * (t - start) as f64 / 1000.0);
        out.push((t, scrub.update(ms(t), target, ctx)));
    }
    out
}

fn first_fast(steps: &[(i64, Decision)]) -> Option<i64> {
    steps
        .iter()
        .find(|(_, d)| d.kind == SeekKind::Keyframe)
        .map(|(t, _)| *t)
}

#[test]
fn a_slow_drag_stays_exact() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(10.0));
    for speed in [1.0, 5.0, 15.0] {
        let steps = drag(&mut scrub, &ctx, 0, 10.0, speed, 3000);
        assert_eq!(first_fast(&steps), None, "{speed} s/s stays exact");
    }
}

#[test]
fn a_fast_drag_switches_once_after_a_short_hold() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(10.0));
    let steps = drag(&mut scrub, &ctx, 0, 10.0, 200.0, 1000);
    let at = first_fast(&steps).unwrap_or(i64::MAX);
    assert!((100..=300).contains(&at), "switched at {at} ms");
    assert_eq!(steps.iter().filter(|(_, d)| d.switched).count(), 1);
    assert!(scrub.is_fast());
}

#[test]
fn slowing_down_near_the_target_switches_back_before_the_release() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(10.0));
    drag(&mut scrub, &ctx, 0, 10.0, 200.0, 1000);
    assert!(scrub.is_fast());
    let steps = drag(&mut scrub, &ctx, 1000, 210.0, 2.0, 1000);
    let back = steps
        .iter()
        .find(|(_, d)| d.switched)
        .map_or(i64::MAX, |(t, _)| *t - 1000);
    assert!(back <= 400, "back to exact after {back} ms");
    assert!(!scrub.is_fast());
    assert_eq!(steps.last().map(|(_, d)| d.kind), Some(SeekKind::Exact));
}

#[test]
fn a_resting_pointer_switches_back() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(10.0));
    drag(&mut scrub, &ctx, 0, 10.0, 200.0, 1000);
    let mut back = None;
    for t in (1050..2000).step_by(50) {
        if scrub.rest(ms(t), &ctx).switched {
            back = Some(t - 1000);
            break;
        }
    }
    assert!(back.is_some_and(|b| b <= 400), "back after {back:?} ms");
}

#[test]
fn a_shaking_hand_is_slow() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(100.0));
    let mut t = 0;
    for i in 0..120 {
        t += TICK;
        let target = secs(if i % 2 == 0 { 100.0 } else { 103.0 });
        assert_eq!(scrub.update(ms(t), target, &ctx).kind, SeekKind::Exact);
    }
}

#[test]
fn hysteresis_keeps_a_drag_that_slows_a_little() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(10.0));
    drag(&mut scrub, &ctx, 0, 10.0, 200.0, 1000);
    // 0.8 of the speed that switched it on: on keeps it, off would not have started it.
    let steps = drag(&mut scrub, &ctx, 1000, 210.0, 130.0, 1000);
    assert!(steps.iter().all(|(_, d)| d.kind == SeekKind::Keyframe));
}

#[test]
fn ineligible_drags_stay_exact() {
    let base = long_gop();
    let mut short = base;
    short.facts.duration = Timestamp::from_secs(59);
    let mut off = base;
    off.tuning.enabled = false;
    let mut audio = base;
    audio.facts.has_video = false;
    let mut fine = base;
    fine.fine = true;
    let mut quick = base;
    quick.costs = SeekCosts::default();
    quick.costs.record(SeekKind::Exact, ms(30));
    let unmeasured = ScrubContext {
        costs: SeekCosts::default(),
        ..base
    };
    for (name, ctx) in [
        ("short", short),
        ("off", off),
        ("audio only", audio),
        ("fine", fine),
        ("exact keeps up at this speed", quick),
        ("not measured", unmeasured),
    ] {
        let mut scrub = Scrub::new(ms(0), secs(1.0));
        let steps = drag(&mut scrub, &ctx, 0, 1.0, 300.0, 1000);
        assert_eq!(first_fast(&steps), None, "{name}");
    }
}

#[test]
fn holding_ctrl_during_a_fast_drag_is_exact_at_once() {
    let mut ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(10.0));
    drag(&mut scrub, &ctx, 0, 10.0, 200.0, 1000);
    ctx.fine = true;
    let d = scrub.update(ms(1016), secs(210.0), &ctx);
    assert_eq!(
        d,
        Decision {
            kind: SeekKind::Exact,
            switched: true
        }
    );
}

#[test]
fn the_gain_follows_the_measured_costs_and_the_keyframe_interval() {
    let ctx = long_gop();
    // 8.3 s keyframes at 120 s/s: 14.5 keyframes a second, exact shows 5.3.
    let g = gain(120.0, &ctx.facts, &ctx.costs).unwrap_or(0.0);
    assert!((g - 120.0 / 8.3 * 0.19).abs() < 1e-6, "{g}");
    // The keyframe seek's own time caps it.
    let g = gain(10_000.0, &ctx.facts, &ctx.costs).unwrap_or(0.0);
    assert!((g - 0.19 / 0.02).abs() < 1e-6, "{g}");
    // All-intra: exact is as fast as a keyframe seek.
    let mut intra = ctx;
    intra.facts.keyframe_interval = Some(ms(33));
    intra.costs = SeekCosts::default();
    intra.costs.record(SeekKind::Exact, ms(25));
    intra.costs.record(SeekKind::Keyframe, ms(25));
    let g = gain(300.0, &intra.facts, &intra.costs).unwrap_or(9.0);
    assert!(g <= 1.0 + 1e-9, "all-intra gains nothing: {g}");
    // Unknown interval: the times alone.
    let mut unknown = ctx;
    unknown.facts.keyframe_interval = None;
    let g = gain(50.0, &unknown.facts, &unknown.costs).unwrap_or(0.0);
    assert!((g - 9.5).abs() < 1e-6, "{g}");
}

#[test]
fn slow_keyframe_seeks_switch_back() {
    let mut ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(10.0));
    drag(&mut scrub, &ctx, 0, 10.0, 200.0, 1000);
    for _ in 0..10 {
        ctx.costs.record(SeekKind::Keyframe, ms(300));
    }
    let steps = drag(&mut scrub, &ctx, 1000, 210.0, 200.0, 500);
    assert!(!scrub.is_fast(), "keyframe seeks as slow as exact ones do not pay");
    assert!(steps.iter().any(|(_, d)| d.switched));
}

#[test]
fn sensitivities_are_ordered_and_keep_below_their_start() {
    let [low, normal, high] = ScrubSensitivity::ALL.map(ScrubSensitivity::thresholds);
    assert!(low.min_speed > normal.min_speed && normal.min_speed > high.min_speed);
    assert!(low.gain > normal.gain && normal.gain > high.gain);
    for s in ScrubSensitivity::ALL {
        let (on, keep) = (s.thresholds(), s.keep());
        assert!(
            keep.min_speed < on.min_speed && keep.gain < on.gain && keep.gain >= 1.0,
            "{s:?}"
        );
    }
}

#[test]
fn costs_average_and_ignore_stalls() {
    let mut costs = SeekCosts::default();
    assert_eq!(costs.exact(), None);
    costs.record(SeekKind::Exact, ms(100));
    costs.record(SeekKind::Exact, ms(200));
    assert!((costs.exact().unwrap_or(0.0) - 0.13).abs() < 1e-9);
    costs.record(SeekKind::Keyframe, Timestamp::from_secs(60));
    assert_eq!(costs.keyframe(), Some(5.0));
}

#[test]
fn a_clock_going_back_does_not_break_the_speed() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(1000), secs(10.0));
    let d = scrub.update(ms(500), secs(200.0), &ctx);
    assert_eq!(d.kind, SeekKind::Exact);
    assert_eq!(scrub.speed(ms(500)), None);
}

#[derive(Debug, Clone)]
enum Step {
    Move { dt: i64, dx: f64, fine: bool },
    Rest { dt: i64 },
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (1i64..120, -60.0f64..60.0, proptest::bool::weighted(0.1))
            .prop_map(|(dt, dx, fine)| Step::Move { dt, dx, fine }),
        1 => (1i64..300).prop_map(|dt| Step::Rest { dt }),
    ]
}

fn context() -> impl Strategy<Value = ScrubContext> {
    (
        any::<bool>(),
        0i64..7200,
        any::<bool>(),
        proptest::option::of(10i64..20_000),
        proptest::option::of(1i64..2000),
        proptest::option::of(1i64..2000),
        0usize..3,
    )
        .prop_map(|(enabled, duration, has_video, interval, exact, keyframe, sens)| {
            let mut costs = SeekCosts::default();
            if let Some(e) = exact {
                costs.record(SeekKind::Exact, ms(e));
            }
            if let Some(k) = keyframe {
                costs.record(SeekKind::Keyframe, ms(k));
            }
            ScrubContext {
                tuning: ScrubTuning {
                    enabled,
                    min_duration: Timestamp::from_secs(60),
                    sensitivity: ScrubSensitivity::ALL.get(sens).copied().unwrap_or_default(),
                },
                facts: VideoFacts {
                    duration: Timestamp::from_secs(duration),
                    has_video,
                    keyframe_interval: interval.map(ms),
                },
                costs,
                fine: false,
            }
        })
}

proptest! {
    /// Whatever the drag did, its release seeks exactly and ends the fast mode.
    #[test]
    fn a_released_drag_always_ends_in_an_exact_seek(
        ctx in context(),
        steps in proptest::collection::vec(step(), 0..200),
    ) {
        let mut scrub = Scrub::new(ms(0), secs(30.0));
        let (mut t, mut target) = (0i64, 30.0f64);
        for s in steps {
            let d = match s {
                Step::Move { dt, dx, fine } => {
                    t += dt;
                    target = (target + dx).max(0.0);
                    scrub.update(ms(t), secs(target), &ScrubContext { fine, ..ctx })
                }
                Step::Rest { dt } => {
                    t += dt;
                    scrub.rest(ms(t), &ctx)
                }
            };
            prop_assert_eq!(d.kind == SeekKind::Keyframe, scrub.is_fast());
            if !ctx.eligible() {
                prop_assert_eq!(d.kind, SeekKind::Exact);
            }
        }
        prop_assert_eq!(scrub.release(), SeekKind::Exact);
        prop_assert!(!scrub.is_fast());
    }

    /// Without the fine key, the mode never switches more often than its hold allows.
    #[test]
    fn the_mode_never_flickers(
        ctx in context(),
        moves in proptest::collection::vec((1i64..60, -60.0f64..60.0), 0..300),
    ) {
        let mut scrub = Scrub::new(ms(0), secs(30.0));
        let (mut t, mut target) = (0i64, 30.0f64);
        let mut last_switch: Option<i64> = None;
        for (dt, dx) in moves {
            t += dt;
            target = (target + dx).max(0.0);
            if scrub.update(ms(t), secs(target), &ctx).switched {
                if let Some(prev) = last_switch {
                    prop_assert!(t - prev >= 100, "switched again after {} ms", t - prev);
                }
                last_switch = Some(t);
            }
        }
    }
}

#[test]
fn turning_back_during_a_fast_drag_stays_fast() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(100.0));
    drag(&mut scrub, &ctx, 0, 100.0, 200.0, 1000);
    assert!(scrub.is_fast());
    let back = drag(&mut scrub, &ctx, 1000, 300.0, -200.0, 1000);
    assert!(
        back.iter().all(|(_, d)| d.kind == SeekKind::Keyframe && !d.switched),
        "no exact seek at the turn"
    );
    let forth = drag(&mut scrub, &ctx, 2000, 100.0, 200.0, 600);
    assert!(forth.iter().all(|(_, d)| d.kind == SeekKind::Keyframe));
}

#[test]
fn holding_the_pointer_past_the_end_switches_back() {
    let ctx = long_gop();
    let mut scrub = Scrub::new(ms(0), secs(200.0));
    drag(&mut scrub, &ctx, 0, 200.0, 200.0, 500);
    assert!(scrub.is_fast());
    // Past the bar's end every move reads the duration.
    let mut back = None;
    for i in 1..40_i64 {
        let t = 500 + i * TICK;
        if scrub.update(ms(t), Timestamp::from_secs(300), &ctx).switched {
            back = Some(i * TICK);
            break;
        }
    }
    assert!(back.is_some_and(|b| b <= 400), "exact at the end after {back:?} ms");
}

#[test]
fn an_old_keyframe_time_is_guessed_again() {
    let mut ctx = long_gop();
    ctx.facts.keyframe_interval = Some(secs(2.0));
    ctx.costs = SeekCosts::default();
    // Measured once while the file was busy, then exact seeks got fast (cached, hardware decoding).
    ctx.costs.record(SeekKind::Keyframe, ms(60));
    for _ in 0..10 {
        ctx.costs.record(SeekKind::Exact, ms(35));
    }
    let g = gain(1000.0, &ctx.facts, &ctx.costs).unwrap_or(0.0);
    assert!(g < 1.2, "a recent slow keyframe time says it does not pay: {g}");
    for _ in 0..30 {
        ctx.costs.record(SeekKind::Exact, ms(35));
    }
    assert_eq!(ctx.costs.recent_keyframe(), None);
    let g = gain(1000.0, &ctx.facts, &ctx.costs).unwrap_or(0.0);
    assert!(
        g >= 1.5,
        "an old one is guessed again, so a fast drag measures anew: {g}"
    );
    ctx.costs.record(SeekKind::Keyframe, ms(30));
    assert!(ctx.costs.recent_keyframe().is_some());
}

#[test]
fn fast_exact_seeks_still_gain_up_to_the_screen_rate() {
    let mut ctx = long_gop();
    ctx.facts.keyframe_interval = Some(secs(2.0));
    ctx.costs = SeekCosts::default();
    ctx.costs.record(SeekKind::Exact, ms(35));
    ctx.costs.record(SeekKind::Keyframe, ms(12));
    // 28 exact pictures a second against 60 keyframe pictures (the screen's limit).
    let g = gain(1000.0, &ctx.facts, &ctx.costs).unwrap_or(0.0);
    assert!((g - 60.0 * 0.035).abs() < 1e-6, "{g}");
    // Exact seeks of a screen frame or less: nothing to gain.
    ctx.costs = SeekCosts::default();
    ctx.costs.record(SeekKind::Exact, ms(12));
    ctx.costs.record(SeekKind::Keyframe, ms(6));
    assert!(gain(1000.0, &ctx.facts, &ctx.costs).unwrap_or(9.0) <= 1.0 + 1e-9);
}

#[test]
fn all_intra_files_never_switch_even_before_a_keyframe_seek() {
    let mut ctx = long_gop();
    ctx.facts.keyframe_interval = Some(ms(33));
    ctx.costs = SeekCosts::default();
    ctx.costs.record(SeekKind::Exact, ms(25));
    let mut scrub = Scrub::new(ms(0), secs(1.0));
    let steps = drag(&mut scrub, &ctx, 0, 1.0, 1000.0, 200);
    assert_eq!(first_fast(&steps), None);
}
