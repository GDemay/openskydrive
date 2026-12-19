//! Pointer movement timing.
//!
//! Ordinary moves use logarithmic timing, `600 * ln(1 + d / 100) / LOG_NORMALISER / speed`
//! seconds for `d` points: short moves are slower per point than the preset rate, a 600-point
//! move travels at about the preset rate, and longer moves are faster.

use crate::ScreenPoint;
use std::time::Duration;

/// Distance, in points, at which a move travels at about the preset rate.
const CALIBRATION_POINTS: f64 = 600.0;
/// Distance scale inside the logarithm.
const LOG_SCALE_POINTS: f64 = 100.0;
/// Divisor that sets the curve's overall rate.
const LOG_NORMALISER: f64 = 1.980_028_280_789_744;
/// Explicit speeds above this, in points per second, move the pointer immediately.
const IMMEDIATE_ABOVE: f64 = 5200.0;
/// Time between intermediate pointer positions.
pub(crate) const STEP: Duration = Duration::from_millis(8);
/// No single move takes longer than this.
const MAX_MOVE: Duration = Duration::from_millis(1500);

/// How quickly the pointer travels when a command gives no explicit speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorSpeed {
    /// Slow enough to follow comfortably.
    Deliberate,
    /// The default.
    #[default]
    Balanced,
    /// Jump straight to the target.
    Fast,
}

impl CursorSpeed {
    /// Speed in points per second, or `None` for an immediate jump.
    pub fn points_per_second(self) -> Option<f64> {
        match self {
            Self::Deliberate => Some(2600.0),
            Self::Balanced => Some(5200.0),
            Self::Fast => None,
        }
    }
}

/// How long an ordinary move of `distance` points takes at a preset `speed`.
pub(crate) fn preset_duration(distance: f64, speed: CursorSpeed) -> Duration {
    let Some(points_per_second) = speed.points_per_second() else {
        return Duration::ZERO;
    };
    let seconds =
        CALIBRATION_POINTS * (distance / LOG_SCALE_POINTS).ln_1p() / LOG_NORMALISER / points_per_second;
    bounded_duration(seconds)
}

/// How long a move takes when the command names an explicit speed in points per second.
///
/// The time is plain distance over speed; speeds above the balanced rate are immediate.
pub(crate) fn explicit_duration(distance: f64, points_per_second: f64) -> Duration {
    if points_per_second > IMMEDIATE_ABOVE {
        return Duration::ZERO;
    }
    bounded_duration(distance / points_per_second.max(1.0))
}

/// Clamps a duration in seconds to `0..=MAX_MOVE`, turning `NaN` into an immediate move.
fn bounded_duration(seconds: f64) -> Duration {
    if seconds.is_nan() {
        return Duration::ZERO;
    }
    Duration::from_secs_f64(seconds.clamp(0.0, MAX_MOVE.as_secs_f64()))
}

/// Intermediate positions for a move, ending exactly at `to`. Eases in and out.
pub(crate) fn path(from: ScreenPoint, to: ScreenPoint, duration: Duration) -> Vec<ScreenPoint> {
    let steps = (duration.as_secs_f64() / STEP.as_secs_f64()).floor() as usize;
    if steps < 2 {
        return vec![to];
    }
    (1..=steps)
        .map(|step| {
            let progress = step as f64 / steps as f64;
            let eased = progress * progress * (3.0 - 2.0 * progress);
            ScreenPoint { x: from.x + (to.x - from.x) * eased, y: from.y + (to.y - from.y) * eased }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibrated_at_600_points() {
        let balanced = preset_duration(600.0, CursorSpeed::Balanced).as_secs_f64();
        let deliberate = preset_duration(600.0, CursorSpeed::Deliberate).as_secs_f64();
        assert!((balanced - 0.113_40).abs() < 1e-4);
        assert!((deliberate - 0.226_79).abs() < 1e-4);
        assert!((preset_duration(100.0, CursorSpeed::Balanced).as_secs_f64() - 0.040_39).abs() < 1e-4);
    }

    #[test]
    fn short_moves_are_slower_per_point_than_long_ones() {
        let short = preset_duration(60.0, CursorSpeed::Balanced).as_secs_f64() / 60.0;
        let long = preset_duration(1200.0, CursorSpeed::Balanced).as_secs_f64() / 1200.0;
        assert!(short > long);
    }

    #[test]
    fn fast_and_zero_distance_are_immediate() {
        assert_eq!(preset_duration(900.0, CursorSpeed::Fast), Duration::ZERO);
        assert_eq!(preset_duration(0.0, CursorSpeed::Deliberate), Duration::ZERO);
    }

    #[test]
    fn durations_are_capped() {
        assert_eq!(explicit_duration(10_000.0, 1.0), MAX_MOVE);
        assert_eq!(explicit_duration(300.0, 600.0), Duration::from_millis(500));
        assert_eq!(explicit_duration(300.0, 5200.0), Duration::from_secs_f64(300.0 / 5200.0));
        assert_eq!(explicit_duration(300.0, 5200.5), Duration::ZERO);
    }

    #[test]
    fn path_ends_at_the_target_and_is_monotonic() {
        let from = ScreenPoint { x: 0.0, y: 0.0 };
        let to = ScreenPoint { x: 100.0, y: 50.0 };
        let points = path(from, to, Duration::from_millis(80));
        assert_eq!(points.len(), 10);
        assert_eq!(points.last().copied(), Some(to));
        assert!(points.windows(2).all(|pair| pair[1].x >= pair[0].x));
    }

    #[test]
    fn immediate_path_is_a_single_point() {
        let to = ScreenPoint { x: 5.0, y: 5.0 };
        assert_eq!(path(ScreenPoint { x: 0.0, y: 0.0 }, to, Duration::ZERO), vec![to]);
    }

    #[test]
    fn non_finite_negative_and_huge_distances_never_panic() {
        assert_eq!(preset_duration(f64::NAN, CursorSpeed::Balanced), Duration::ZERO);
        assert_eq!(preset_duration(-1.0, CursorSpeed::Balanced), Duration::ZERO);
        assert_eq!(preset_duration(-200.0, CursorSpeed::Balanced), Duration::ZERO);
        assert_eq!(preset_duration(f64::NEG_INFINITY, CursorSpeed::Balanced), Duration::ZERO);
        assert_eq!(preset_duration(f64::INFINITY, CursorSpeed::Balanced), MAX_MOVE);

        assert_eq!(explicit_duration(f64::NAN, 100.0), Duration::ZERO);
        assert_eq!(explicit_duration(-1.0, 100.0), Duration::ZERO);
        assert_eq!(explicit_duration(f64::NEG_INFINITY, 100.0), Duration::ZERO);
        assert_eq!(explicit_duration(f64::INFINITY, 100.0), MAX_MOVE);
        assert_eq!(explicit_duration(1e20, 1.0), MAX_MOVE);
    }
}
