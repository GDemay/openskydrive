//! Where the board sits on the screen.

/// A rectangle in screen points, measured from the top-left corner of the screen, as the
/// page's CSS pixels are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// Distance from the left edge.
    pub x: f64,
    /// Distance from the top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

/// The share of the screen's width and of its height the board takes.
pub const BOARD_SHARE: f64 = 0.7;
/// Below this size a board cannot hold a readable diagram, so a small screen gives the board
/// more of itself rather than shrink it further.
const MIN_WIDTH: f64 = 480.0;
const MIN_HEIGHT: f64 = 320.0;

/// The board's rectangle on a screen of `screen_width` x `screen_height` points: centred,
/// [`BOARD_SHARE`] of each side, but never smaller than a readable minimum unless the screen
/// itself is smaller. A screen size that is not a positive finite number gives an empty
/// rectangle at the origin.
pub fn board_rect(screen_width: f64, screen_height: f64) -> Rect {
    let is_usable = |side: f64| side.is_finite() && side > 0.0;
    if !is_usable(screen_width) || !is_usable(screen_height) {
        return Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 };
    }
    let side = |screen: f64, minimum: f64| (screen * BOARD_SHARE).max(minimum).min(screen).round();
    let width = side(screen_width, MIN_WIDTH);
    let height = side(screen_height, MIN_HEIGHT);
    Rect {
        x: ((screen_width - width) / 2.0).round(),
        y: ((screen_height - height) / 2.0).round(),
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_board_is_centred_and_takes_seventy_percent() {
        let rect = board_rect(1512.0, 982.0);
        assert_eq!(rect.width, 1058.0);
        assert_eq!(rect.height, 687.0);
        assert_eq!(rect.x, 227.0);
        assert_eq!(rect.y, 148.0);
        // Centred: the space on each side is the same, to within rounding.
        assert!((rect.x - (1512.0 - rect.x - rect.width)).abs() <= 1.0);
        assert!((rect.y - (982.0 - rect.y - rect.height)).abs() <= 1.0);
    }

    #[test]
    fn a_small_screen_keeps_a_readable_board_inside_itself() {
        let rect = board_rect(600.0, 400.0);
        assert_eq!((rect.width, rect.height), (480.0, 320.0));
        assert_eq!((rect.x, rect.y), (60.0, 40.0));
        let tiny = board_rect(300.0, 200.0);
        assert_eq!(tiny, Rect { x: 0.0, y: 0.0, width: 300.0, height: 200.0 });
    }

    #[test]
    fn an_unusable_screen_gives_an_empty_board() {
        for (width, height) in [(0.0, 800.0), (-5.0, 800.0), (f64::NAN, 800.0), (1200.0, f64::INFINITY)] {
            assert_eq!(board_rect(width, height), Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 });
        }
    }
}

#[cfg(test)]
mod edge_cases {
    use super::*;

    fn is_inside(rect: Rect, width: f64, height: f64) -> bool {
        rect.x >= 0.0 && rect.y >= 0.0 && rect.x + rect.width <= width && rect.y + rect.height <= height
    }

    #[test]
    fn the_board_stays_inside_every_whole_point_screen() {
        for width in (1..=3000).step_by(7) {
            for height in (1..=2000).step_by(11) {
                let (width, height) = (f64::from(width), f64::from(height));
                let rect = board_rect(width, height);
                assert!(is_inside(rect, width, height), "{width}x{height}: {rect:?}");
                assert!(rect.width > 0.0 && rect.height > 0.0, "{width}x{height}: {rect:?}");
            }
        }
    }

    #[test]
    fn a_huge_screen_scales_and_never_overflows() {
        let rect = board_rect(10_000.0, 6_000.0);
        assert_eq!((rect.width, rect.height), (7000.0, 4200.0));
        assert_eq!((rect.x, rect.y), (1500.0, 900.0));
        let extreme = board_rect(f64::MAX, f64::MAX);
        assert!(extreme.width.is_finite() && extreme.x.is_finite() && extreme.height.is_finite());
        assert!(extreme.width > 0.0);
    }

    #[test]
    fn odd_sizes_round_to_whole_points_inside_the_screen() {
        let rect = board_rect(1001.0, 777.0);
        assert_eq!((rect.width, rect.height), (701.0, 544.0));
        assert_eq!((rect.x, rect.y), (150.0, 117.0));
        for value in [rect.x, rect.y, rect.width, rect.height] {
            assert_eq!(value, value.round());
        }
    }

    #[test]
    fn the_minimum_applies_to_each_side_on_its_own() {
        // Wide but short: the width follows the share, the height takes the minimum.
        let short = board_rect(2000.0, 400.0);
        assert_eq!((short.width, short.height), (1400.0, 320.0));
        // Narrow but tall.
        let narrow = board_rect(500.0, 2000.0);
        assert_eq!((narrow.width, narrow.height), (480.0, 1400.0));
        // Narrower than the minimum: the whole width, whatever the height.
        let thin = board_rect(300.0, 2000.0);
        assert_eq!((thin.x, thin.width, thin.height), (0.0, 300.0, 1400.0));
    }

    #[test]
    fn the_rect_does_not_depend_on_where_the_screen_sits() {
        // A second display's origin is not an input: the frame is relative to the window,
        // which is placed on the primary display, so the same size gives the same frame.
        assert_eq!(board_rect(1920.0, 1080.0), board_rect(1920.0, 1080.0));
        let rect = board_rect(1920.0, 1080.0);
        assert_eq!((rect.x, rect.y), (288.0, 162.0));
    }

    #[test]
    fn a_screen_that_is_not_a_number_gives_an_empty_board_on_either_side() {
        let empty = Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 };
        for (width, height) in [
            (1000.0, 0.0),
            (1000.0, -1.0),
            (1000.0, f64::NAN),
            (f64::NEG_INFINITY, 800.0),
            (f64::INFINITY, f64::INFINITY),
            (0.0, 0.0),
        ] {
            assert_eq!(board_rect(width, height), empty, "{width}x{height}");
        }
    }
}
