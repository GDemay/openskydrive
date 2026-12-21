//! Where the board sits on the screen.

/// A rectangle in points. Which corner it is measured from depends on where it came from: a
/// video's place read through Accessibility and the page's own rectangles are measured down
/// from the top-left corner, while a window frame from AppKit (as [`page_point`] takes) is
/// measured up from the bottom-left corner of the primary display.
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

/// A video covering at least this share of the screen's width counts as large: the board
/// then takes nearly the whole screen, since the video is in the way wherever it goes.
const LARGE_VIDEO_WIDTH_SHARE: f64 = 0.55;
/// ... or at least this share of the screen's area.
const LARGE_VIDEO_AREA_SHARE: f64 = 0.3;
/// The gap kept around a board that covers the screen, as a share of the shorter side, and
/// its smallest size in points.
const COVER_MARGIN_SHARE: f64 = 0.03;
const MIN_COVER_MARGIN: f64 = 20.0;
/// The pinned frame's height, as a share of the board's height, and its bounds in points:
/// big enough to recognise the paused frame, small enough to leave the board for the lesson.
const PIN_SHARE: f64 = 0.14;
const MIN_PIN_HEIGHT: f64 = 70.0;
const MAX_PIN_HEIGHT: f64 = 160.0;

/// Where a lesson's board goes and how tall the paused frame pinned in its top corner is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LessonLayout {
    /// The board's rectangle, as [`board_rect`] gives it.
    pub board: Rect,
    /// The height of the pinned frame, in points; its width follows the picture.
    pub pin_height: f64,
    /// True when the video was large enough for the board to cover the screen.
    pub covers_screen: bool,
}

/// True when `video` takes enough of a `screen_width` x `screen_height` screen that a
/// centred board would sit on top of most of it anyway.
pub fn is_video_large(screen_width: f64, screen_height: f64, video: Rect) -> bool {
    let is_usable = |side: f64| side.is_finite() && side > 0.0;
    if ![screen_width, screen_height, video.width, video.height].into_iter().all(is_usable)
        || !(video.x.is_finite() && video.y.is_finite())
    {
        return false;
    }
    // Only the part of the video on the screen counts.
    let visible_width = (video.x + video.width).min(screen_width) - video.x.max(0.0);
    let visible_height = (video.y + video.height).min(screen_height) - video.y.max(0.0);
    if visible_width <= 0.0 || visible_height <= 0.0 {
        return false;
    }
    visible_width >= screen_width * LARGE_VIDEO_WIDTH_SHARE
        || visible_width * visible_height >= screen_width * screen_height * LARGE_VIDEO_AREA_SHARE
}

/// The board for a lesson on a `screen_width` x `screen_height` screen, given where the
/// video is, if there is one. A large (or full-screen) video gets a board over the whole
/// screen with a margin; a small one, or none, the usual centred board ([`board_rect`]),
/// leaving the video beside it. Either way the paused frame is pinned in the board's top
/// corner, so the person still sees what is being explained.
pub fn lesson_layout(screen_width: f64, screen_height: f64, video: Option<Rect>) -> LessonLayout {
    let covers_screen = video.is_some_and(|video| is_video_large(screen_width, screen_height, video));
    let board = if covers_screen {
        let margin = (screen_width.min(screen_height) * COVER_MARGIN_SHARE).max(MIN_COVER_MARGIN).round();
        let width = (screen_width - 2.0 * margin).max(0.0);
        let height = (screen_height - 2.0 * margin).max(0.0);
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            board_rect(screen_width, screen_height)
        } else {
            Rect { x: margin, y: margin, width, height }
        }
    } else {
        board_rect(screen_width, screen_height)
    };
    let pin_height = (board.height * PIN_SHARE).clamp(MIN_PIN_HEIGHT, MAX_PIN_HEIGHT).round();
    LessonLayout { board, pin_height, covers_screen }
}

/// The pointer's place on the board page, from where AppKit says it is.
///
/// AppKit gives the pointer and the window's frame in screen points measured up from the
/// bottom-left corner of the primary display; the page measures CSS pixels down from the
/// window's top-left corner, one pixel a point. Gives `(x, y)` in whole pixels, or `None`
/// when the pointer is outside the window or a number is not finite.
pub fn page_point(pointer: (f64, f64), window: Rect) -> Option<(i32, i32)> {
    let (x, y) = pointer;
    let values = [x, y, window.x, window.y, window.width, window.height];
    if !values.iter().all(|value| value.is_finite()) || window.width <= 0.0 || window.height <= 0.0 {
        return None;
    }
    let page_x = x - window.x;
    let page_y = window.y + window.height - y;
    let is_inside = (0.0..window.width).contains(&page_x) && (0.0..window.height).contains(&page_y);
    // Inside a window the size of a screen, both fit in an i32 with room to spare.
    is_inside.then(|| (page_x.floor() as i32, page_y.floor() as i32))
}

#[cfg(test)]
mod pointer_tests {
    use super::*;

    const SCREEN: Rect = Rect { x: 0.0, y: 0.0, width: 1512.0, height: 982.0 };

    #[test]
    fn the_pointer_is_turned_from_bottom_up_points_to_top_down_pixels() {
        assert_eq!(page_point((0.0, 981.5), SCREEN), Some((0, 0)), "the top-left corner");
        assert_eq!(page_point((756.0, 491.0), SCREEN), Some((756, 491)), "the middle");
        assert_eq!(page_point((100.4, 900.0), SCREEN), Some((100, 82)));
        assert_eq!(page_point((1511.9, 0.1), SCREEN), Some((1511, 981)), "the bottom-right corner");
    }

    #[test]
    fn a_pointer_outside_the_window_is_not_on_the_page() {
        assert_eq!(page_point((-1.0, 500.0), SCREEN), None, "left of it");
        assert_eq!(page_point((1512.0, 500.0), SCREEN), None, "the right edge is outside");
        assert_eq!(page_point((10.0, 982.0), SCREEN), Some((10, 0)), "the top edge is the first row");
        assert_eq!(page_point((10.0, 0.0), SCREEN), None, "the bottom edge is past the last row");
        assert_eq!(page_point((10.0, -0.5), SCREEN), None, "below it, on a second display");
    }

    #[test]
    fn a_window_away_from_the_origin_is_measured_from_its_own_corner() {
        // A second display to the left of the primary one, and an offscreen window.
        let left = Rect { x: -1920.0, y: 0.0, width: 1920.0, height: 1080.0 };
        assert_eq!(page_point((-1920.0, 1079.0), left), Some((0, 1)));
        let offscreen = Rect { x: -30_000.0, y: 0.0, width: 1512.0, height: 982.0 };
        assert_eq!(page_point((500.0, 500.0), offscreen), None);
        let raised = Rect { x: 0.0, y: 200.0, width: 800.0, height: 600.0 };
        assert_eq!(page_point((10.0, 790.0), raised), Some((10, 10)));
        assert_eq!(page_point((10.0, 199.0), raised), None);
    }

    #[test]
    fn numbers_that_are_not_finite_or_an_empty_window_give_nothing() {
        assert_eq!(page_point((f64::NAN, 10.0), SCREEN), None);
        assert_eq!(page_point((10.0, f64::INFINITY), SCREEN), None);
        assert_eq!(page_point((10.0, 10.0), Rect { width: 0.0, ..SCREEN }), None);
        assert_eq!(page_point((10.0, 10.0), Rect { height: -5.0, ..SCREEN }), None);
        assert_eq!(page_point((10.0, 10.0), Rect { x: f64::NAN, ..SCREEN }), None);
    }

    #[test]
    fn displays_above_below_and_beside_the_primary_one_are_all_measured_alike() {
        // AppKit's y grows upward from the primary display's bottom edge, so a display above it
        // has a y past the primary's height, and one below it a negative y.
        let above = Rect { x: 100.0, y: 982.0, width: 1920.0, height: 1080.0 };
        assert_eq!(page_point((100.0, 2061.5), above), Some((0, 0)));
        assert_eq!(page_point((2019.0, 982.5), above), Some((1919, 1079)));
        assert_eq!(page_point((100.0, 981.9), above), None, "just under it: the primary display");
        let below = Rect { x: 0.0, y: -1080.0, width: 1920.0, height: 1080.0 };
        assert_eq!(page_point((5.0, -0.5), below), Some((5, 0)));
        assert_eq!(page_point((5.0, 0.0), below), Some((5, 0)), "its own top edge is its first row");
        assert_eq!(page_point((5.0, 0.5), below), None, "the primary display");
        assert_eq!(page_point((1920.0, -500.0), below), None, "the next display to the right");
    }

    #[test]
    fn a_retina_display_changes_nothing_because_both_sides_are_in_points() {
        // A 1512x982 point window on a 2x display is 3024x1964 device pixels; AppKit and the
        // page both speak points, so a pointer in the middle is the middle.
        assert_eq!(page_point((756.5, 491.5), SCREEN), Some((756, 490)));
        assert_eq!(page_point((0.25, 981.75), SCREEN), Some((0, 0)));
        assert_eq!(page_point((1511.999, 0.001), SCREEN), Some((1511, 981)));
    }

    #[test]
    fn every_inside_point_maps_to_a_pixel_inside_the_page() {
        let window = Rect { x: -310.5, y: 77.25, width: 640.0, height: 480.0 };
        for step_x in 0..=64 {
            for step_y in 0..=48 {
                let pointer = (window.x + f64::from(step_x) * 10.0, window.y + f64::from(step_y) * 10.0);
                if let Some((x, y)) = page_point(pointer, window) {
                    assert!((0..640).contains(&x) && (0..480).contains(&y), "{pointer:?} gave {x},{y}");
                }
            }
        }
    }

    #[test]
    fn extreme_numbers_give_nothing_or_a_pixel_and_never_panic() {
        for pointer in [(f64::MAX, f64::MAX), (f64::MIN, f64::MIN), (-0.0, -0.0), (f64::NEG_INFINITY, 1.0)] {
            let _ = page_point(pointer, SCREEN);
        }
        assert_eq!(page_point((-0.0, 981.5), SCREEN), Some((0, 0)));
        let huge = Rect { x: -1.0e12, y: -1.0e12, width: 2.0e12, height: 2.0e12 };
        // The cast saturates rather than wrapping, so an absurd window cannot give a negative pixel.
        assert_eq!(page_point((0.0, 0.0), huge), Some((i32::MAX, i32::MAX)));
        assert_eq!(page_point((0.0, 0.0), Rect { height: f64::NAN, ..SCREEN }), None);
        assert_eq!(page_point((0.0, 0.0), Rect { width: f64::INFINITY, ..SCREEN }), None);
    }
}

#[cfg(test)]
mod lesson_tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect { x, y, width, height }
    }

    #[test]
    fn no_video_or_a_small_one_keeps_the_centred_board() {
        let plain = lesson_layout(1512.0, 982.0, None);
        assert_eq!(plain.board, board_rect(1512.0, 982.0));
        assert!(!plain.covers_screen);
        // A default YouTube player beside the recommendations: about half the width.
        let small = lesson_layout(1512.0, 982.0, Some(rect(24.0, 120.0, 640.0, 360.0)));
        assert_eq!(small.board, board_rect(1512.0, 982.0));
        assert!(!small.covers_screen);
        assert_eq!(small.pin_height, 96.0);
    }

    #[test]
    fn a_large_or_full_screen_video_gets_a_board_over_the_screen() {
        let theatre = lesson_layout(1512.0, 982.0, Some(rect(0.0, 56.0, 1512.0, 700.0)));
        assert!(theatre.covers_screen);
        assert_eq!(theatre.board, rect(29.0, 29.0, 1454.0, 924.0));
        assert_eq!(theatre.pin_height, 129.0);
        let full = lesson_layout(1920.0, 1080.0, Some(rect(0.0, 0.0, 1920.0, 1080.0)));
        assert!(full.covers_screen);
        assert_eq!(full.board, rect(32.0, 32.0, 1856.0, 1016.0));
        assert_eq!(full.pin_height, 142.0);
    }

    #[test]
    fn the_area_rule_catches_a_tall_narrow_video() {
        // Narrower than the width share but most of the height: still in the way.
        let video = rect(300.0, 0.0, 800.0, 982.0);
        assert!(is_video_large(1512.0, 982.0, video));
        assert!(!is_video_large(1512.0, 982.0, rect(300.0, 0.0, 400.0, 400.0)));
    }

    #[test]
    fn only_the_part_of_the_video_on_the_screen_counts() {
        // Mostly off the left edge.
        assert!(!is_video_large(1512.0, 982.0, rect(-1300.0, 0.0, 1400.0, 800.0)));
        // Entirely off the screen.
        assert!(!is_video_large(1512.0, 982.0, rect(2000.0, 0.0, 1400.0, 800.0)));
        // Bigger than the screen.
        assert!(is_video_large(1512.0, 982.0, rect(-100.0, -100.0, 4000.0, 3000.0)));
    }

    #[test]
    fn odd_numbers_never_give_a_board_outside_the_screen() {
        for video in [
            rect(f64::NAN, 0.0, 100.0, 100.0),
            rect(0.0, 0.0, f64::INFINITY, 100.0),
            rect(0.0, 0.0, -5.0, 100.0),
            rect(0.0, 0.0, 0.0, 0.0),
        ] {
            let layout = lesson_layout(1512.0, 982.0, Some(video));
            assert!(!layout.covers_screen, "{video:?}");
            assert_eq!(layout.board, board_rect(1512.0, 982.0));
        }
        // A tiny screen falls back to the centred rule rather than a board below the minimum.
        let tiny = lesson_layout(500.0, 330.0, Some(rect(0.0, 0.0, 500.0, 330.0)));
        assert_eq!(tiny.board, board_rect(500.0, 330.0));
        assert_eq!(tiny.pin_height, MIN_PIN_HEIGHT);
        let unusable = lesson_layout(f64::NAN, 800.0, None);
        assert_eq!(unusable.board.width, 0.0);
    }

    #[test]
    fn the_large_video_thresholds_are_exact() {
        let (width, height) = (1000.0, 800.0);
        // Width share: 55% of 1000 is 550 and counts; just under does not (and is a thin strip).
        assert!(is_video_large(width, height, rect(0.0, 0.0, 550.0, 10.0)));
        assert!(!is_video_large(width, height, rect(0.0, 0.0, 549.9, 10.0)));
        // Area share: 30% of 800_000 is 240_000 and counts.
        assert!(is_video_large(width, height, rect(0.0, 0.0, 400.0, 600.0)));
        assert!(!is_video_large(width, height, rect(0.0, 0.0, 400.0, 599.0)));
    }

    #[test]
    fn a_video_hanging_off_any_edge_counts_only_its_visible_part() {
        // Half off the right edge: 300 of 600 visible, under both shares.
        assert!(!is_video_large(1000.0, 800.0, rect(700.0, 0.0, 600.0, 200.0)));
        // Hanging off the bottom: 300 of 600 visible rows.
        assert!(!is_video_large(1000.0, 800.0, rect(0.0, 500.0, 500.0, 600.0)));
        // Off the top by most of its height, yet wide enough on the width rule.
        assert!(is_video_large(1000.0, 800.0, rect(0.0, -590.0, 900.0, 600.0)));
        // Touching the edge with no visible part.
        assert!(!is_video_large(1000.0, 800.0, rect(1000.0, 0.0, 900.0, 600.0)));
        assert!(!is_video_large(1000.0, 800.0, rect(-900.0, 0.0, 900.0, 600.0)));
        assert!(!is_video_large(1000.0, 800.0, rect(0.0, 800.0, 900.0, 600.0)));
    }

    #[test]
    fn zero_or_odd_sizes_never_cover_the_screen_or_panic() {
        for (screen_width, screen_height) in
            [(0.0, 0.0), (-1.0, 800.0), (1000.0, f64::NAN), (f64::INFINITY, 800.0)]
        {
            let layout = lesson_layout(screen_width, screen_height, Some(rect(0.0, 0.0, 1000.0, 800.0)));
            assert!(!layout.covers_screen, "{screen_width}x{screen_height}");
            assert_eq!(layout.board, Rect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 });
            assert!(layout.pin_height >= MIN_PIN_HEIGHT && layout.pin_height <= MAX_PIN_HEIGHT);
        }
        for video in [
            rect(0.0, 0.0, 0.0, 600.0),
            rect(0.0, 0.0, 600.0, 0.0),
            rect(f64::NEG_INFINITY, 0.0, 600.0, 600.0),
            rect(0.0, f64::NAN, 600.0, 600.0),
            rect(0.0, 0.0, f64::NAN, 600.0),
        ] {
            assert!(!is_video_large(1000.0, 800.0, video), "{video:?}");
        }
    }

    #[test]
    fn a_large_video_on_a_screen_too_small_for_margins_uses_the_centred_board() {
        // 520x340 less a margin of 20 on each side would be 480x300: under the minimum height.
        let layout = lesson_layout(520.0, 340.0, Some(rect(0.0, 0.0, 520.0, 340.0)));
        assert!(layout.covers_screen, "the video is large, the board just cannot be bigger");
        assert_eq!(layout.board, board_rect(520.0, 340.0));
        // Just enough room: 1000x700 less 21 on each side.
        let fits = lesson_layout(1000.0, 700.0, Some(rect(0.0, 0.0, 1000.0, 700.0)));
        assert_eq!(fits.board, rect(21.0, 21.0, 958.0, 658.0));
    }

    #[test]
    fn a_covering_board_stays_inside_the_screen_on_every_size() {
        for width in (480..=3000).step_by(97) {
            for height in (320..=2000).step_by(89) {
                let (width, height) = (f64::from(width), f64::from(height));
                let layout = lesson_layout(width, height, Some(rect(0.0, 0.0, width, height)));
                let board = layout.board;
                assert!(
                    board.x >= 0.0
                        && board.y >= 0.0
                        && board.x + board.width <= width
                        && board.y + board.height <= height
                        && board.width > 0.0
                        && board.height > 0.0,
                    "{width}x{height}: {board:?}"
                );
                assert!((MIN_PIN_HEIGHT..=MAX_PIN_HEIGHT).contains(&layout.pin_height));
            }
        }
    }

    #[test]
    fn a_small_video_off_the_screen_gives_the_plain_board_beside_nothing() {
        let layout = lesson_layout(1512.0, 982.0, Some(rect(5000.0, 5000.0, 640.0, 360.0)));
        assert!(!layout.covers_screen);
        assert_eq!(layout.board, board_rect(1512.0, 982.0));
        let negative = lesson_layout(1512.0, 982.0, Some(rect(-5000.0, 10.0, 640.0, 360.0)));
        assert_eq!(negative, layout);
    }

    #[test]
    fn the_pin_stays_within_its_bounds() {
        assert_eq!(lesson_layout(5000.0, 3000.0, None).pin_height, MAX_PIN_HEIGHT);
        assert_eq!(lesson_layout(600.0, 400.0, None).pin_height, MIN_PIN_HEIGHT);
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
