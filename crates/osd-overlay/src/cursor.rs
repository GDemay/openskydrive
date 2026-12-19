//! The agent cursor: what it shows and how it moves, without any drawing.
//!
//! The cursor is the wing mark. Its tip is the hot spot, the place a click lands. Around the
//! wing it shows what the assistant is doing, so the person can tell at a glance whether it
//! is listening, thinking, speaking or acting.

use std::f64::consts::{FRAC_PI_4, PI, TAU};

/// What the assistant is doing, as shown by the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Mood {
    /// Nothing is happening: the wing hovers.
    #[default]
    Idle,
    /// The person is speaking, or a sound paused the assistant: a ring breathes in.
    Listening,
    /// A reply is on its way: a dot circles the wing.
    Thinking,
    /// Something on the screen is being looked for: an arc sweeps round like a radar.
    Looking,
    /// The assistant is talking: waves leave the tail.
    Speaking,
    /// The mouse or keyboard is being used: nothing is added, the movement is the sign.
    Acting,
}

/// What is known about the session at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Signals {
    /// The person is speaking, or the assistant is paused because of a sound.
    pub is_person_heard: bool,
    /// A position is being looked up.
    pub is_looking: bool,
    /// A command is being carried out.
    pub is_acting: bool,
    /// The assistant's voice is playing.
    pub is_speaking: bool,
    /// A reply was asked for or is being produced.
    pub is_thinking: bool,
}

impl Mood {
    /// The mood to show. The person always comes first: once they are heard the cursor
    /// listens, whatever the assistant was doing.
    pub fn from_signals(signals: Signals) -> Self {
        if signals.is_person_heard {
            Self::Listening
        } else if signals.is_looking {
            Self::Looking
        } else if signals.is_acting {
            Self::Acting
        } else if signals.is_speaking {
            Self::Speaking
        } else if signals.is_thinking {
            Self::Thinking
        } else {
            Self::Idle
        }
    }
}

/// A point of the wing, in a box one unit wide with the origin at the bottom left and y
/// pointing up.
pub type WingPoint = (f64, f64);

/// The wing mark's corners, measured on the logo: the tip, the end of the long facet, the
/// notch between the facets and the end of the short facet.
const TIP: (f64, f64) = (462.0, 103.0);
const LONG_END: (f64, f64) = (50.0, 283.0);
const NOTCH: (f64, f64) = (268.0, 264.0);
const SHORT_END: (f64, f64) = (233.0, 427.0);

/// Height of the wing's box when its width is one.
pub const WING_ASPECT: f64 = (SHORT_END.1 - TIP.1) / (TIP.0 - LONG_END.0);

/// The direction the tip points in when the wing is at rest: up and to the right.
pub const REST_HEADING: f64 = FRAC_PI_4;

fn unit(point: (f64, f64)) -> WingPoint {
    let width = TIP.0 - LONG_END.0;
    ((point.0 - LONG_END.0) / width, (SHORT_END.1 - point.1) / width)
}

/// The two facets of the wing: the darker long one and the lighter short one. Both start at
/// the tip, which is the top right corner of the box.
pub fn wing_facets() -> ([WingPoint; 3], [WingPoint; 3]) {
    ([unit(TIP), unit(LONG_END), unit(NOTCH)], [unit(TIP), unit(NOTCH), unit(SHORT_END)])
}

/// The wing's outer edge, round both facets: the tip, the end of the long facet, the notch
/// and the end of the short facet.
pub fn wing_outline() -> [WingPoint; 4] {
    [unit(TIP), unit(LONG_END), unit(NOTCH), unit(SHORT_END)]
}

/// The middle of the wing's body, where the signs of a mood are centred.
pub fn wing_centre() -> WingPoint {
    let (tip, long_end, short_end) = (unit(TIP), unit(LONG_END), unit(SHORT_END));
    ((tip.0 + long_end.0 + short_end.0) / 3.0, (tip.1 + long_end.1 + short_end.1) / 3.0)
}

/// Shortest and longest time the cursor takes to glide to a new place, in seconds.
const GLIDE_SECONDS: (f64, f64) = (0.08, 0.55);
/// Screen points the cursor covers in a second while gliding.
const GLIDE_SPEED: f64 = 2200.0;
/// Moves shorter than this, in screen points, leave no trail and do not turn the wing.
pub const FLIGHT_DISTANCE: f64 = 48.0;

/// How long a glide over `distance` screen points takes.
pub fn glide_seconds(distance: f64) -> f64 {
    if !distance.is_finite() {
        return GLIDE_SECONDS.0;
    }
    (distance.abs() / GLIDE_SPEED).clamp(GLIDE_SECONDS.0, GLIDE_SECONDS.1)
}

/// How far to turn the wing, in radians, so that its tip leads a flight of `dx`, `dy` (y
/// pointing up). `None` for a move too short to be a flight. The result is the shorter way
/// round, between -π and π.
pub fn flight_turn(dx: f64, dy: f64) -> Option<f64> {
    if !dx.is_finite() || !dy.is_finite() || dx.hypot(dy) < FLIGHT_DISTANCE {
        return None;
    }
    let turn = (dy.atan2(dx) - REST_HEADING).rem_euclid(TAU);
    Some(if turn > PI { turn - TAU } else { turn })
}

/// The longest pull back before a flight, in screen points, and its share of the distance.
const ANTICIPATION: (f64, f64) = (6.0, 0.03);
/// How long the pull back takes, in seconds, before the glide itself.
pub const ANTICIPATION_SECONDS: f64 = 0.07;
/// The farthest the tip flies past its target before settling, in screen points, and its
/// share of the distance.
const OVERSHOOT: (f64, f64) = (9.0, 0.035);
/// The most a flight stretches the wing along its direction, and the distance that gives it.
const MOST_STRETCH: f64 = 0.12;
const FULL_STRETCH_DISTANCE: f64 = 900.0;

/// One moment of a flight: when (from 0 at the start to 1 at the end) and where the tip is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Keyframe {
    /// When, from 0 at the start of the flight to 1 at its end.
    pub at: f64,
    /// Where the tip is across, in screen points.
    pub x: f64,
    /// Where the tip is up, in screen points (y up).
    pub y: f64,
}

/// How the tip travels from one place to another, worked out once and handed to the
/// compositor.
#[derive(Debug, Clone, PartialEq)]
pub struct Flight {
    /// The whole move, in seconds.
    pub seconds: f64,
    /// Where the tip is along the way. The first is the start and the last the target.
    pub keyframes: Vec<Keyframe>,
    /// How far the wing turns to lead with its tip; `None` for a short hop.
    pub turn: Option<f64>,
    /// The direction of travel in radians, counter-clockwise from east (y up).
    pub heading: f64,
    /// How much the wing stretches along the direction of travel at full speed: 1 is none.
    pub stretch: f64,
}

/// The flight from `from` to `to`, in screen points with y up. A long move pulls back a
/// little first, as if taking off, and flies a little past the target before settling on
/// it, so the cursor feels carried rather than slid. With `is_motion_reduced` (the macOS
/// setting) or for a short hop it is a plain glide.
pub fn flight(from: (f64, f64), to: (f64, f64), is_motion_reduced: bool) -> Flight {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let distance = dx.hypot(dy);
    let glide = glide_seconds(distance);
    let turn = if is_motion_reduced { None } else { flight_turn(dx, dy) };
    let plain = |seconds: f64| Flight {
        seconds,
        keyframes: vec![Keyframe { at: 0.0, x: from.0, y: from.1 }, Keyframe { at: 1.0, x: to.0, y: to.1 }],
        turn,
        heading: 0.0,
        stretch: 1.0,
    };
    if turn.is_none() || !distance.is_finite() || !from.0.is_finite() || !from.1.is_finite() {
        return plain(glide);
    }
    let (ux, uy) = (dx / distance, dy / distance);
    let back = (distance * ANTICIPATION.1).min(ANTICIPATION.0);
    let past = (distance * OVERSHOOT.1).min(OVERSHOOT.0);
    let seconds = glide + ANTICIPATION_SECONDS;
    let lift = ANTICIPATION_SECONDS / seconds;
    let point = |at: f64, x: f64, y: f64| Keyframe { at, x, y };
    Flight {
        seconds,
        keyframes: vec![
            point(0.0, from.0, from.1),
            point(lift, from.0 - ux * back, from.1 - uy * back),
            point(lift + (1.0 - lift) * 0.78, to.0 + ux * past, to.1 + uy * past),
            point(lift + (1.0 - lift) * 0.91, to.0 - ux * past * 0.25, to.1 - uy * past * 0.25),
            point(1.0, to.0, to.1),
        ],
        turn,
        heading: dy.atan2(dx),
        stretch: 1.0 + MOST_STRETCH * (distance / FULL_STRETCH_DISTANCE).min(1.0),
    }
}

/// The wing's size through a click, as (moment from 0 to 1, scale): pressed flat, then
/// springing back a little past its size before it settles.
pub const CLICK_SQUASH: [(f64, f64); 5] = [(0.0, 1.0), (0.22, 0.8), (0.52, 1.07), (0.78, 0.98), (1.0, 1.0)];
/// How long a click's squash takes, in seconds.
pub const CLICK_SECONDS: f64 = 0.34;

/// The idle wing breathes: it grows by this much and back, over this many seconds.
pub const BREATH: (f64, f64) = (0.035, 1.6);
/// The idle wing hovers: it rises this many points and back, over this many seconds.
pub const HOVER: (f64, f64) = (2.5, 1.6);
/// The idle wing drifts sideways this many points either way, over this many seconds. The
/// period differs from the hover's, so the path never quite repeats.
pub const DRIFT: (f64, f64) = (1.2, 2.3);

/// How long one mood's signs take to fade into the next one's, in seconds.
pub const MOOD_FADE_SECONDS: f64 = 0.2;

/// Brings the sound level shown on the cursor towards the one heard, both from 0 to 1. It
/// rises quickly, so a syllable shows at once, and falls slowly, so the cursor does not
/// flicker between words. Called about 30 times a second.
pub fn follow_level(shown: f64, heard: f64) -> f64 {
    const RISE: f64 = 0.55;
    const FALL: f64 = 0.18;
    let shown = if shown.is_finite() { shown.clamp(0.0, 1.0) } else { 0.0 };
    if !heard.is_finite() {
        return shown;
    }
    let heard = heard.clamp(0.0, 1.0);
    let pace = if heard > shown { RISE } else { FALL };
    let next = shown + (heard - shown) * pace;
    // Close enough to silence is silence, so the cursor comes fully to rest.
    if next < 0.01 { 0.0 } else { next }
}

/// How much of a task is done, from 0 to 1, after `done` of `total` steps; `None` when there
/// are no steps to count.
pub fn progress_fraction(done: u32, total: u32) -> Option<f64> {
    (total > 0).then(|| f64::from(done.min(total)) / f64::from(total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outline_runs_round_both_facets() {
        let (long, short) = wing_facets();
        let outline = wing_outline();
        assert_eq!(outline[0], long[0]);
        assert_eq!(outline[1], long[1]);
        assert_eq!(outline[2], long[2]);
        assert_eq!(outline[3], short[2]);
    }

    fn shoelace_area(polygon: &[WingPoint]) -> f64 {
        let doubled: f64 =
            polygon.iter().zip(polygon.iter().cycle().skip(1)).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
        doubled.abs() / 2.0
    }

    fn cross(origin: WingPoint, a: WingPoint, b: WingPoint) -> f64 {
        (a.0 - origin.0) * (b.1 - origin.1) - (b.0 - origin.0) * (a.1 - origin.1)
    }

    fn segments_cross(a: (WingPoint, WingPoint), b: (WingPoint, WingPoint)) -> bool {
        let (d1, d2) = (cross(b.0, b.1, a.0), cross(b.0, b.1, a.1));
        let (d3, d4) = (cross(a.0, a.1, b.0), cross(a.0, a.1, b.1));
        d1 * d2 < 0.0 && d3 * d4 < 0.0
    }

    #[test]
    fn every_outline_corner_lies_inside_the_unit_box() {
        for (x, y) in wing_outline() {
            assert!((0.0..=1.0).contains(&x), "x {x} outside the box");
            assert!((0.0..=WING_ASPECT).contains(&y), "y {y} outside the box");
        }
    }

    #[test]
    fn the_outline_has_four_distinct_corners_and_the_tip_is_the_top_right() {
        let outline = wing_outline();
        assert_eq!(outline[0], (1.0, WING_ASPECT));
        for (index, corner) in outline.iter().enumerate() {
            for other in &outline[index + 1..] {
                assert_ne!(corner, other);
            }
        }
    }

    #[test]
    fn the_outline_is_a_simple_polygon_with_area() {
        let outline = wing_outline();
        assert!(shoelace_area(&outline) > 1e-3);
        // Opposite edges must not cross, or the polygon would be a bow tie.
        assert!(!segments_cross((outline[0], outline[1]), (outline[2], outline[3])));
        assert!(!segments_cross((outline[1], outline[2]), (outline[3], outline[0])));
    }

    #[test]
    fn the_outline_area_is_the_sum_of_the_two_facet_areas() {
        let (long, short) = wing_facets();
        let facets = shoelace_area(&long) + shoelace_area(&short);
        assert!((shoelace_area(&wing_outline()) - facets).abs() < 1e-12);
    }

    #[test]
    fn the_level_rises_fast_falls_slowly_and_comes_to_rest() {
        let up = follow_level(0.0, 1.0);
        let down = 1.0 - follow_level(1.0, 0.0);
        assert!(up > down, "{up} {down}");
        let mut shown = 1.0;
        for _ in 0..60 {
            shown = follow_level(shown, 0.0);
        }
        assert_eq!(shown, 0.0);
        assert_eq!(follow_level(0.4, f64::NAN), 0.4);
        assert_eq!(follow_level(f64::NAN, 0.0), 0.0);
        assert!((0.0..=1.0).contains(&follow_level(0.5, 7.0)));
        assert!((0.0..=1.0).contains(&follow_level(-3.0, -2.0)));
    }

    #[test]
    fn progress_counts_steps_and_never_passes_the_end() {
        assert_eq!(progress_fraction(0, 0), None);
        assert_eq!(progress_fraction(0, 4), Some(0.0));
        assert_eq!(progress_fraction(1, 4), Some(0.25));
        assert_eq!(progress_fraction(9, 4), Some(1.0));
    }

    const SWEEP: [f64; 15] = [
        f64::NEG_INFINITY,
        -1e300,
        -3.0,
        -0.5,
        0.0,
        0.005,
        0.01,
        0.3,
        0.5,
        0.99,
        1.0,
        7.0,
        1e300,
        f64::INFINITY,
        f64::NAN,
    ];

    #[test]
    fn the_level_stays_within_zero_and_one_for_any_input() {
        for shown in SWEEP {
            for heard in SWEEP {
                let next = follow_level(shown, heard);
                assert!((0.0..=1.0).contains(&next), "{shown} {heard} -> {next}");
            }
        }
    }

    #[test]
    fn steady_input_converges_from_either_side() {
        for target in [0.0, 0.2, 0.5, 1.0] {
            for start in [0.0, 1.0] {
                let mut shown = start;
                for _ in 0..200 {
                    shown = follow_level(shown, target);
                }
                assert!((shown - target).abs() < 0.011, "{start} -> {target}: {shown}");
            }
        }
    }

    #[test]
    fn the_level_never_overshoots_the_heard_value() {
        for shown in [0.0, 0.05, 0.3, 0.7, 1.0] {
            for heard in [0.0, 0.05, 0.3, 0.7, 1.0] {
                let next = follow_level(shown, heard);
                let (low, high) = if shown < heard { (shown, heard) } else { (heard, shown) };
                // Snapping to zero is the only move allowed past the heard value.
                assert!(next == 0.0 || (low..=high).contains(&next), "{shown} {heard} -> {next}");
            }
        }
    }

    #[test]
    fn the_shown_level_moves_by_the_documented_share_of_the_gap() {
        assert!((follow_level(0.0, 1.0) - 0.55).abs() < 1e-12);
        assert!((follow_level(1.0, 0.0) - 0.82).abs() < 1e-12);
        assert_eq!(follow_level(0.5, 0.5), 0.5);
        assert_eq!(follow_level(0.0, 0.0), 0.0);
    }

    #[test]
    fn small_values_snap_to_exactly_zero() {
        assert_eq!(follow_level(0.0, 0.01), 0.0, "0.0055 is under the threshold");
        assert_eq!(follow_level(0.012, 0.0), 0.0, "0.00984 is under the threshold");
        assert!(follow_level(0.0, 0.5) > 0.0);
    }

    #[test]
    fn infinite_heard_values_are_ignored_and_infinite_shown_values_reset() {
        assert_eq!(follow_level(0.6, f64::INFINITY), 0.6);
        assert_eq!(follow_level(0.6, f64::NEG_INFINITY), 0.6);
        assert_eq!(follow_level(f64::INFINITY, f64::NAN), 0.0);
        assert_eq!(follow_level(f64::NEG_INFINITY, 0.0), 0.0);
    }

    #[test]
    fn a_full_fall_reaches_rest_within_one_second_of_frames() {
        let mut shown = 1.0;
        let mut steps = 0;
        while shown > 0.0 {
            shown = follow_level(shown, 0.0);
            steps += 1;
            assert!(steps <= 30, "still at {shown} after {steps} steps");
        }
        assert!(steps > 1, "the fall is gradual");
    }

    #[test]
    fn a_full_rise_is_quick() {
        let mut shown = 0.0;
        for _ in 0..5 {
            shown = follow_level(shown, 1.0);
        }
        assert!(shown > 0.98, "{shown}");
    }

    #[test]
    fn progress_grows_with_done_and_stays_within_zero_and_one() {
        let mut previous = 0.0;
        for done in 0..=20 {
            let fraction = progress_fraction(done, 7).expect("seven steps are countable");
            assert!((0.0..=1.0).contains(&fraction));
            assert!(fraction >= previous, "{done}");
            previous = fraction;
        }
        assert_eq!(previous, 1.0);
        assert_eq!(progress_fraction(7, 7), Some(1.0));
        assert_eq!(progress_fraction(5, 0), None);
    }

    #[test]
    fn progress_handles_the_largest_counts() {
        assert_eq!(progress_fraction(u32::MAX, u32::MAX), Some(1.0));
        assert_eq!(progress_fraction(0, u32::MAX), Some(0.0));
        assert_eq!(progress_fraction(u32::MAX, 1), Some(1.0));
        assert_eq!(progress_fraction(1, u32::MAX).map(|value| value > 0.0 && value < 1e-9), Some(true));
    }

    #[test]
    fn the_mood_fade_is_a_short_positive_time() {
        const { assert!(MOOD_FADE_SECONDS > 0.0 && MOOD_FADE_SECONDS < 1.0) };
    }

    #[test]
    fn a_long_flight_pulls_back_then_overshoots_and_settles_on_the_target() {
        let trip = flight((100.0, 100.0), (500.0, 100.0), false);
        let frames = &trip.keyframes;
        assert_eq!(frames.len(), 5);
        assert_eq!((frames[0].x, frames[0].y), (100.0, 100.0));
        assert_eq!((frames[4].x, frames[4].y), (500.0, 100.0));
        assert!(frames[1].x < 100.0 && frames[1].x >= 100.0 - ANTICIPATION.0, "pull back: {:?}", frames[1]);
        assert!(frames[2].x > 500.0 && frames[2].x <= 500.0 + OVERSHOOT.0, "overshoot: {:?}", frames[2]);
        assert!(frames[3].x < 500.0, "settles from the other side: {:?}", frames[3]);
        assert!(frames.windows(2).all(|pair| pair[0].at < pair[1].at));
        assert_eq!((frames[0].at, frames[4].at), (0.0, 1.0));
        assert!((trip.seconds - glide_seconds(400.0) - ANTICIPATION_SECONDS).abs() < 1e-12);
        assert!(trip.stretch > 1.0 && trip.stretch <= 1.0 + MOST_STRETCH);
        assert!(trip.turn.is_some());
    }

    #[test]
    fn short_hops_reduced_motion_and_broken_points_are_plain_glides() {
        for trip in [
            flight((0.0, 0.0), (10.0, 10.0), false),
            flight((0.0, 0.0), (800.0, 300.0), true),
            flight((f64::NAN, 0.0), (800.0, 300.0), false),
            flight((0.0, 0.0), (f64::INFINITY, 300.0), false),
        ] {
            assert_eq!(trip.keyframes.len(), 2, "{trip:?}");
            assert_eq!(trip.stretch, 1.0);
            assert!(trip.seconds >= 0.08 && trip.seconds <= 0.55);
        }
        assert_eq!(flight((0.0, 0.0), (800.0, 300.0), true).turn, None, "no turn with reduced motion");
    }

    #[test]
    fn the_stretch_grows_with_distance_up_to_its_limit() {
        let near = flight((0.0, 0.0), (100.0, 0.0), false).stretch;
        let far = flight((0.0, 0.0), (900.0, 0.0), false).stretch;
        let farther = flight((0.0, 0.0), (5000.0, 0.0), false).stretch;
        assert!(1.0 < near && near < far);
        assert!((far - (1.0 + MOST_STRETCH)).abs() < 1e-12);
        assert_eq!(far, farther);
    }

    #[test]
    fn the_pull_back_and_overshoot_follow_the_direction_of_travel() {
        let trip = flight((300.0, 300.0), (100.0, 600.0), false);
        let (dx, dy) = (-200.0_f64, 300.0_f64);
        let along =
            |frame: &Keyframe, origin: (f64, f64)| (frame.x - origin.0) * dx + (frame.y - origin.1) * dy;
        assert!(along(&trip.keyframes[1], (300.0, 300.0)) < 0.0, "pulls back against the travel");
        assert!(along(&trip.keyframes[2], (100.0, 600.0)) > 0.0, "flies past along the travel");
        assert!((trip.heading - dy.atan2(dx)).abs() < 1e-12);
    }

    #[test]
    fn the_click_squash_starts_and_ends_at_full_size_in_time_order() {
        assert_eq!(CLICK_SQUASH[0], (0.0, 1.0));
        assert_eq!(CLICK_SQUASH[CLICK_SQUASH.len() - 1], (1.0, 1.0));
        assert!(CLICK_SQUASH.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(
            CLICK_SQUASH.iter().any(|(_, scale)| *scale < 1.0)
                && CLICK_SQUASH.iter().any(|(_, scale)| *scale > 1.0)
        );
    }

    #[test]
    fn the_person_being_heard_wins_over_everything() {
        let everything = Signals {
            is_person_heard: true,
            is_looking: true,
            is_acting: true,
            is_speaking: true,
            is_thinking: true,
        };
        assert_eq!(Mood::from_signals(everything), Mood::Listening);
    }

    #[test]
    fn moods_follow_their_order() {
        let mut signals = Signals {
            is_looking: true,
            is_acting: true,
            is_speaking: true,
            is_thinking: true,
            ..Signals::default()
        };
        assert_eq!(Mood::from_signals(signals), Mood::Looking);
        signals.is_looking = false;
        assert_eq!(Mood::from_signals(signals), Mood::Acting);
        signals.is_acting = false;
        assert_eq!(Mood::from_signals(signals), Mood::Speaking);
        signals.is_speaking = false;
        assert_eq!(Mood::from_signals(signals), Mood::Thinking);
        signals.is_thinking = false;
        assert_eq!(Mood::from_signals(signals), Mood::Idle);
        assert_eq!(Mood::default(), Mood::Idle);
    }

    #[test]
    fn the_tip_is_the_top_right_corner_of_the_box() {
        let (long, short) = wing_facets();
        assert_eq!(long[0], (1.0, WING_ASPECT));
        assert_eq!(short[0], long[0]);
        for (x, y) in long.into_iter().chain(short) {
            assert!((0.0..=1.0).contains(&x) && (0.0..=WING_ASPECT).contains(&y));
        }
        // The long facet reaches the left edge and the short one the bottom edge.
        assert_eq!(long[1].0, 0.0);
        assert_eq!(short[2].1, 0.0);
        // The facets share the edge from the tip to the notch.
        assert_eq!(long[2], short[1]);
    }

    #[test]
    fn the_centre_lies_inside_the_box() {
        let (x, y) = wing_centre();
        assert!(x > 0.3 && x < 0.8 && y > 0.2 && y < WING_ASPECT);
    }

    #[test]
    fn glides_are_quick_but_never_instant_or_slow() {
        assert_eq!(glide_seconds(0.0), 0.08);
        assert_eq!(glide_seconds(-10.0), 0.08);
        assert!((glide_seconds(660.0) - 0.3).abs() < 1e-9);
        assert_eq!(glide_seconds(1e9), 0.55);
        assert_eq!(glide_seconds(f64::NAN), 0.08);
        assert_eq!(glide_seconds(f64::INFINITY), 0.08);
    }

    #[test]
    fn the_wing_turns_the_shorter_way_to_lead_with_its_tip() {
        let close =
            |turn: Option<f64>, expected: f64| turn.is_some_and(|turn| (turn - expected).abs() < 1e-9);
        // Up and to the right is the resting direction: no turn.
        assert!(close(flight_turn(100.0, 100.0), 0.0));
        assert!(close(flight_turn(100.0, 0.0), -FRAC_PI_4));
        assert!(close(flight_turn(0.0, 100.0), FRAC_PI_4));
        assert!(close(flight_turn(-100.0, 100.0), PI / 2.0));
        assert!(close(flight_turn(100.0, -100.0), -PI / 2.0));
        // Straight back: half a turn, either way round.
        assert!(flight_turn(-100.0, -100.0).is_some_and(|turn| (turn.abs() - PI).abs() < 1e-9));
        for (dx, dy) in [(300.0, -20.0), (-5.0, -400.0), (-250.0, 3.0)] {
            assert!(flight_turn(dx, dy).is_some_and(|turn| (-PI..=PI).contains(&turn)));
        }
    }

    #[test]
    fn short_or_broken_moves_are_not_flights() {
        assert_eq!(flight_turn(10.0, 10.0), None);
        assert_eq!(flight_turn(0.0, 0.0), None);
        assert_eq!(flight_turn(f64::NAN, 100.0), None);
        assert_eq!(flight_turn(100.0, f64::INFINITY), None);
        assert!(flight_turn(FLIGHT_DISTANCE, 0.0).is_some());
    }

    fn signals_from_bits(bits: u8) -> Signals {
        Signals {
            is_person_heard: bits & 0b00001 != 0,
            is_looking: bits & 0b00010 != 0,
            is_acting: bits & 0b00100 != 0,
            is_speaking: bits & 0b01000 != 0,
            is_thinking: bits & 0b10000 != 0,
        }
    }

    #[test]
    fn each_signal_alone_shows_its_own_mood() {
        let cases = [
            (0b00001, Mood::Listening),
            (0b00010, Mood::Looking),
            (0b00100, Mood::Acting),
            (0b01000, Mood::Speaking),
            (0b10000, Mood::Thinking),
            (0b00000, Mood::Idle),
        ];
        for (bits, expected) in cases {
            assert_eq!(Mood::from_signals(signals_from_bits(bits)), expected, "{bits:05b}");
        }
    }

    #[test]
    fn all_thirty_two_combinations_follow_the_priority_order() {
        // Highest priority first: the first set signal in this list decides the mood.
        let priority = [
            (0b00001, Mood::Listening),
            (0b00010, Mood::Looking),
            (0b00100, Mood::Acting),
            (0b01000, Mood::Speaking),
            (0b10000, Mood::Thinking),
        ];
        for bits in 0u8..32 {
            let expected =
                priority.iter().find(|(mask, _)| bits & mask != 0).map_or(Mood::Idle, |(_, mood)| *mood);
            assert_eq!(Mood::from_signals(signals_from_bits(bits)), expected, "{bits:05b}");
        }
    }

    #[test]
    fn flight_starts_exactly_at_the_distance_and_not_just_under_it() {
        assert!(flight_turn(FLIGHT_DISTANCE, 0.0).is_some());
        assert!(flight_turn(0.0, -FLIGHT_DISTANCE).is_some());
        assert_eq!(flight_turn(FLIGHT_DISTANCE - 1e-9, 0.0), None);
        assert_eq!(flight_turn(0.0, FLIGHT_DISTANCE - 1e-9), None);
        // A diagonal whose length is just under the limit is still too short.
        let side = FLIGHT_DISTANCE / 2f64.sqrt() - 1e-6;
        assert_eq!(flight_turn(side, side), None);
    }

    #[test]
    fn flights_in_the_eight_compass_directions_turn_as_expected() {
        let far = 100.0;
        let diagonal = far;
        // (dx, dy, direction of travel in radians counter-clockwise from east)
        let compass = [
            (far, 0.0, 0.0),
            (diagonal, diagonal, FRAC_PI_4),
            (0.0, far, PI / 2.0),
            (-diagonal, diagonal, 3.0 * FRAC_PI_4),
            (-far, 0.0, PI),
            (-diagonal, -diagonal, -3.0 * FRAC_PI_4),
            (0.0, -far, -PI / 2.0),
            (diagonal, -diagonal, -FRAC_PI_4),
        ];
        for (dx, dy, heading) in compass {
            let expected = (heading - REST_HEADING + PI).rem_euclid(TAU) - PI;
            let turn = flight_turn(dx, dy).unwrap_or(f64::NAN);
            // West-south-west style ties at exactly half a turn may land on either side.
            let difference = (turn - expected).abs();
            assert!(difference < 1e-9 || (difference - TAU).abs() < 1e-9, "{dx},{dy}: {turn}");
        }
    }

    #[test]
    fn the_turn_is_always_within_half_a_turn_over_a_sweep_of_angles() {
        for step in 0..3600 {
            let angle = f64::from(step) * TAU / 3600.0 - PI;
            for length in [FLIGHT_DISTANCE + 0.5, 100.0, 1e6] {
                let turn = flight_turn(length * angle.cos(), length * angle.sin());
                assert!(turn.is_some_and(|turn| (-PI..=PI).contains(&turn)), "{angle} x {length}");
            }
        }
    }

    #[test]
    fn negative_zero_and_tiny_inputs_are_not_flights_but_a_long_move_with_negative_zero_is() {
        assert_eq!(flight_turn(-0.0, -0.0), None);
        assert_eq!(flight_turn(f64::MIN_POSITIVE, -f64::MIN_POSITIVE), None);
        assert!(flight_turn(-0.0, 100.0).is_some());
        assert!(flight_turn(100.0, -0.0).is_some_and(|turn| (-PI..=PI).contains(&turn)));
    }

    #[test]
    fn glides_never_get_shorter_with_distance_and_stay_within_bounds() {
        let mut previous = 0.0;
        for step in 0..=5000 {
            let seconds = glide_seconds(f64::from(step));
            assert!((0.08..=0.55).contains(&seconds), "{step}");
            assert!(seconds >= previous, "{step}");
            previous = seconds;
        }
        // The direction of a move does not change how long it takes.
        assert_eq!(glide_seconds(-500.0), glide_seconds(500.0));
        assert_eq!(glide_seconds(f64::NEG_INFINITY), 0.08);
    }

    fn doubled_area(triangle: [WingPoint; 3]) -> f64 {
        let [a, b, c] = triangle;
        ((b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1)).abs()
    }

    #[test]
    fn both_facets_are_real_triangles_and_the_long_one_is_bigger() {
        let (long, short) = wing_facets();
        assert!(doubled_area(long) > 1e-3);
        assert!(doubled_area(short) > 1e-3);
        assert!(doubled_area(long) > doubled_area(short));
    }

    #[test]
    fn the_centre_is_inside_the_bounding_box_of_the_facets() {
        let (long, short) = wing_facets();
        let (centre_x, centre_y) = wing_centre();
        let points: Vec<WingPoint> = long.into_iter().chain(short).collect();
        let min_x = points.iter().map(|point| point.0).fold(f64::INFINITY, f64::min);
        let max_x = points.iter().map(|point| point.0).fold(f64::NEG_INFINITY, f64::max);
        let min_y = points.iter().map(|point| point.1).fold(f64::INFINITY, f64::min);
        let max_y = points.iter().map(|point| point.1).fold(f64::NEG_INFINITY, f64::max);
        assert!((min_x..=max_x).contains(&centre_x) && (min_y..=max_y).contains(&centre_y));
    }

    #[test]
    fn the_wing_box_has_the_logos_proportions() {
        assert!((WING_ASPECT - 324.0 / 412.0).abs() < 1e-12);
        let (long, short) = wing_facets();
        let top = long.into_iter().chain(short).map(|point| point.1).fold(f64::NEG_INFINITY, f64::max);
        assert!((top - WING_ASPECT).abs() < 1e-12);
    }

    /// Start and end points for a sweep: many directions and several distances.
    fn sweep_trips() -> Vec<((f64, f64), (f64, f64))> {
        let mut trips = Vec::new();
        for step in 0..72 {
            let angle = f64::from(step) * TAU / 72.0 + 0.013;
            for length in [FLIGHT_DISTANCE + 0.5, 60.0, 150.0, 400.0, 900.0, 2500.0, 1e5] {
                for origin in [(0.0, 0.0), (-1200.0, -800.0), (333.3, 777.7)] {
                    trips.push((origin, (origin.0 + length * angle.cos(), origin.1 + length * angle.sin())));
                }
            }
        }
        trips
    }

    fn distance_between(from: (f64, f64), to: (f64, f64)) -> f64 {
        (to.0 - from.0).hypot(to.1 - from.1)
    }

    #[test]
    fn keyframe_times_rise_strictly_and_stay_between_zero_and_one_over_a_sweep() {
        for (from, to) in sweep_trips() {
            let trip = flight(from, to, false);
            assert_eq!(trip.keyframes.len(), 5, "{from:?} -> {to:?}");
            assert_eq!(trip.keyframes[0].at, 0.0);
            assert_eq!(trip.keyframes[4].at, 1.0);
            assert!(trip.keyframes.windows(2).all(|pair| pair[0].at < pair[1].at), "{trip:?}");
            assert!(trip.keyframes.iter().all(|frame| (0.0..=1.0).contains(&frame.at)), "{trip:?}");
        }
    }

    #[test]
    fn every_number_of_a_flight_is_finite_over_a_sweep() {
        for (from, to) in sweep_trips() {
            for is_motion_reduced in [false, true] {
                let trip = flight(from, to, is_motion_reduced);
                assert!(trip.seconds.is_finite() && trip.heading.is_finite() && trip.stretch.is_finite());
                assert!(trip.turn.is_none_or(f64::is_finite));
                assert!(
                    trip.keyframes.iter().all(|f| f.at.is_finite() && f.x.is_finite() && f.y.is_finite())
                );
            }
        }
    }

    #[test]
    fn the_first_and_last_keyframes_are_exactly_the_start_and_the_target() {
        for (from, to) in sweep_trips() {
            let trip = flight(from, to, false);
            let (first, last) = (trip.keyframes[0], trip.keyframes[4]);
            assert_eq!((first.x, first.y), from);
            assert_eq!((last.x, last.y), to);
        }
    }

    #[test]
    fn the_pull_back_and_overshoot_never_pass_their_caps_over_a_sweep() {
        for (from, to) in sweep_trips() {
            let trip = flight(from, to, false);
            let pulled = distance_between(from, (trip.keyframes[1].x, trip.keyframes[1].y));
            let passed = distance_between(to, (trip.keyframes[2].x, trip.keyframes[2].y));
            assert!(pulled <= ANTICIPATION.0 + 1e-6, "{from:?} -> {to:?}: {pulled}");
            assert!(passed <= OVERSHOOT.0 + 1e-6, "{from:?} -> {to:?}: {passed}");
        }
    }

    #[test]
    fn below_the_cap_the_pull_back_and_overshoot_are_shares_of_the_distance() {
        // 100 points: 3% is 3 (under 6) and 3.5% is 3.5 (under 9).
        let trip = flight((10.0, 20.0), (110.0, 20.0), false);
        assert!(
            (distance_between((10.0, 20.0), (trip.keyframes[1].x, trip.keyframes[1].y)) - 3.0).abs() < 1e-9
        );
        assert!(
            (distance_between((110.0, 20.0), (trip.keyframes[2].x, trip.keyframes[2].y)) - 3.5).abs() < 1e-9
        );
    }

    #[test]
    fn far_flights_use_the_full_cap_for_pull_back_and_overshoot() {
        let trip = flight((0.0, 0.0), (0.0, -3000.0), false);
        assert!(
            (distance_between((0.0, 0.0), (trip.keyframes[1].x, trip.keyframes[1].y)) - 6.0).abs() < 1e-9
        );
        assert!(
            (distance_between((0.0, -3000.0), (trip.keyframes[2].x, trip.keyframes[2].y)) - 9.0).abs() < 1e-9
        );
    }

    #[test]
    fn the_settle_is_on_the_near_side_a_quarter_of_the_overshoot_from_the_target() {
        for (from, to) in sweep_trips() {
            let trip = flight(from, to, false);
            let (over, settle) = (trip.keyframes[2], trip.keyframes[3]);
            let overshoot = distance_between(to, (over.x, over.y));
            let settled = distance_between(to, (settle.x, settle.y));
            assert!((settled - overshoot / 4.0).abs() < 1e-6, "{from:?} -> {to:?}");
            // Along the travel the settle is before the target, the overshoot after it.
            let along = |x: f64, y: f64| (x - to.0) * (to.0 - from.0) + (y - to.1) * (to.1 - from.1);
            assert!(along(settle.x, settle.y) < 0.0 && along(over.x, over.y) > 0.0, "{from:?} -> {to:?}");
        }
    }

    #[test]
    fn the_settle_lies_on_the_line_through_the_target_opposite_the_overshoot() {
        let trip = flight((0.0, 0.0), (300.0, 400.0), false);
        let (over, settle) = (trip.keyframes[2], trip.keyframes[3]);
        let (over_x, over_y) = (over.x - 300.0, over.y - 400.0);
        let (settle_x, settle_y) = (settle.x - 300.0, settle.y - 400.0);
        assert!((settle_x + over_x / 4.0).abs() < 1e-9 && (settle_y + over_y / 4.0).abs() < 1e-9);
    }

    #[test]
    fn the_heading_agrees_with_the_turn_over_a_sweep() {
        for (from, to) in sweep_trips() {
            let trip = flight(from, to, false);
            let turn = trip.turn.unwrap_or(f64::NAN);
            assert!((-PI..=PI).contains(&turn), "{turn}");
            let expected = (trip.heading - REST_HEADING + PI).rem_euclid(TAU) - PI;
            let difference = (turn - expected).abs();
            // A turn of exactly half a round may be reported on either side.
            assert!(
                difference < 1e-9 || (difference - TAU).abs() < 1e-9,
                "{from:?} -> {to:?}: {turn} vs {expected}"
            );
        }
    }

    #[test]
    fn a_flight_at_exactly_the_flight_distance_has_five_keyframes_and_just_under_has_two() {
        let at_limit = flight((0.0, 0.0), (FLIGHT_DISTANCE, 0.0), false);
        assert_eq!(at_limit.keyframes.len(), 5);
        assert!(at_limit.turn.is_some());
        let just_under = flight((0.0, 0.0), (FLIGHT_DISTANCE - 1e-9, 0.0), false);
        assert_eq!(just_under.keyframes.len(), 2);
        assert_eq!(just_under.stretch, 1.0);
        assert_eq!(just_under.heading, 0.0);
    }

    #[test]
    fn a_plain_glide_goes_straight_from_the_start_to_the_target() {
        let trip = flight((5.0, -5.0), (20.0, 12.0), false);
        assert_eq!(
            trip.keyframes,
            vec![Keyframe { at: 0.0, x: 5.0, y: -5.0 }, Keyframe { at: 1.0, x: 20.0, y: 12.0 }]
        );
        assert_eq!(trip.seconds, glide_seconds(distance_between((5.0, -5.0), (20.0, 12.0))));
        let reduced = flight((0.0, 0.0), (800.0, 300.0), true);
        assert_eq!(reduced.seconds, glide_seconds(800.0_f64.hypot(300.0)));
        assert_eq!(reduced.keyframes.len(), 2);
    }

    #[test]
    fn a_move_to_the_same_place_is_a_plain_glide() {
        for point in [(0.0, 0.0), (-250.5, 90.0), (1e6, -1e6)] {
            let trip = flight(point, point, false);
            assert_eq!(trip.keyframes.len(), 2);
            assert_eq!(trip.turn, None);
            assert_eq!(trip.stretch, 1.0);
            assert_eq!(trip.seconds, 0.08);
            assert!(trip.keyframes.iter().all(|frame| (frame.x, frame.y) == point));
        }
    }

    #[test]
    fn flights_through_negative_coordinates_work_like_any_other() {
        let trip = flight((-500.0, -300.0), (-100.0, -900.0), false);
        assert_eq!(trip.keyframes.len(), 5);
        let (dx, dy) = (400.0_f64, -600.0_f64);
        assert!((trip.heading - dy.atan2(dx)).abs() < 1e-12);
        assert!(trip.keyframes[1].x < -500.0 && trip.keyframes[1].y > -300.0, "pulls back up and left");
        assert!(trip.keyframes[2].x > -100.0 && trip.keyframes[2].y < -900.0, "overshoots down and right");
    }

    #[test]
    fn a_flight_to_the_far_corner_of_a_huge_screen_is_capped_and_finite() {
        let trip = flight((0.0, 0.0), (1e12, -1e12), false);
        assert_eq!(trip.keyframes.len(), 5);
        assert_eq!(trip.stretch, 1.0 + MOST_STRETCH);
        assert_eq!(trip.seconds, GLIDE_SECONDS.1 + ANTICIPATION_SECONDS);
        assert!(trip.keyframes.iter().all(|frame| frame.x.is_finite() && frame.y.is_finite()));
        assert!(trip.keyframes.windows(2).all(|pair| pair[0].at < pair[1].at));
    }

    #[test]
    fn the_end_point_being_not_finite_gives_a_plain_glide() {
        for to in [(f64::NAN, 0.0), (0.0, f64::NAN), (f64::INFINITY, 0.0), (0.0, f64::NEG_INFINITY)] {
            let trip = flight((0.0, 0.0), to, false);
            assert_eq!(trip.keyframes.len(), 2, "{to:?}");
            assert_eq!(trip.stretch, 1.0);
            assert_eq!(trip.seconds, 0.08);
        }
        assert_eq!(flight((0.0, f64::NAN), (500.0, 0.0), false).keyframes.len(), 2);
    }

    #[test]
    fn the_whole_flight_never_takes_longer_than_the_longest_glide_plus_the_pull_back() {
        for (from, to) in sweep_trips() {
            let trip = flight(from, to, false);
            assert!(trip.seconds <= 0.55 + ANTICIPATION_SECONDS + 1e-12, "{}", trip.seconds);
            assert!(trip.seconds >= 0.08 + ANTICIPATION_SECONDS - 1e-12, "{}", trip.seconds);
            let plain = flight(from, to, true);
            assert!((0.08..=0.55).contains(&plain.seconds));
        }
    }

    #[test]
    fn the_pull_back_ends_after_exactly_the_anticipation_time() {
        for (from, to) in sweep_trips() {
            let trip = flight(from, to, false);
            let lift_seconds = trip.keyframes[1].at * trip.seconds;
            assert!((lift_seconds - ANTICIPATION_SECONDS).abs() < 1e-9, "{from:?} -> {to:?}");
        }
    }

    #[test]
    fn the_stretch_is_between_one_and_its_limit_over_a_sweep() {
        for (from, to) in sweep_trips() {
            let stretch = flight(from, to, false).stretch;
            assert!(stretch > 1.0 && stretch <= 1.0 + MOST_STRETCH + 1e-12, "{stretch}");
        }
    }

    #[test]
    fn the_idle_motions_have_different_periods_so_they_never_fall_into_one_short_loop() {
        let periods = [BREATH.1, HOVER.1, DRIFT.1];
        assert!(periods.iter().all(|period| *period > 0.0));
        assert_ne!(DRIFT.1, HOVER.1);
        assert_ne!(DRIFT.1, BREATH.1);
        // The drift must not be a whole multiple of the hover either, or the two would re-align.
        let ratio = DRIFT.1 / HOVER.1;
        assert!((ratio - ratio.round()).abs() > 0.1, "{ratio}");
    }

    #[test]
    fn the_idle_motions_are_small() {
        assert!(HOVER.0 > 0.0 && HOVER.0 < 4.0, "hover rises a few points at most");
        assert!(DRIFT.0 > 0.0 && DRIFT.0 < 4.0, "drift moves a few points at most");
        assert!(BREATH.0 > 0.0 && BREATH.0 < 0.05, "breath grows less than five percent");
    }

    #[test]
    fn the_click_squash_stays_between_a_flat_press_and_a_small_spring() {
        for (at, scale) in CLICK_SQUASH {
            assert!((0.0..=1.0).contains(&at), "{at}");
            assert!((0.7..=1.15).contains(&scale), "{scale}");
        }
        const { assert!(CLICK_SECONDS > 0.0 && CLICK_SECONDS < 1.0) };
    }
}
