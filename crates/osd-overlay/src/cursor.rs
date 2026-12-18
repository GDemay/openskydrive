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

#[cfg(test)]
mod tests {
    use super::*;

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
}
