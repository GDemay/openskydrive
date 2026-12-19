//! Mapping between the picture the model sees and the screen.

use crate::InputError;
use osd_command::Point;

/// A position in global screen points, origin at the top-left of the main display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenPoint {
    /// Horizontal position in points.
    pub x: f64,
    /// Vertical position in points.
    pub y: f64,
}

impl ScreenPoint {
    /// Straight-line distance to `other`, in points.
    pub fn distance_to(self, other: ScreenPoint) -> f64 {
        (other.x - self.x).hypot(other.y - self.y)
    }
}

/// A window on screen, as far as deciding who would receive a click needs to know it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowOnScreen {
    /// The process that owns the window.
    pub process_id: i32,
    /// Its window level: 0 for an app's ordinary windows, higher for panels, menus and
    /// system dialogs.
    pub layer: i32,
    /// Left edge, in global screen points.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
    /// False for a window that is fully transparent and so hides nothing.
    pub is_visible: bool,
}

impl WindowOnScreen {
    fn contains(&self, point: ScreenPoint) -> bool {
        point.x >= self.x
            && point.x < self.x + self.width
            && point.y >= self.y
            && point.y < self.y + self.height
    }
}

/// The processes that might receive a click at `point`, nearest first.
///
/// `windows` lists every window on screen from front to back. Windows of `own_process` are
/// passed over: the overlay covers the screen and lets clicks through. Above or below the
/// ordinary level a window may be see-through, so the search goes on behind it; it ends at
/// the first ordinary window that is not fully transparent, which hides whatever lies
/// further back. The answer errs on the side of naming too many: a menu lying over another
/// app's window names that app as well.
pub fn owners_under(point: ScreenPoint, windows: &[WindowOnScreen], own_process: i32) -> Vec<i32> {
    let mut owners = Vec::new();
    for window in windows.iter().filter(|window| window.process_id != own_process && window.contains(point)) {
        if !owners.contains(&window.process_id) {
            owners.push(window.process_id);
        }
        if window.layer == 0 && window.is_visible {
            break;
        }
    }
    owners
}

/// Describes how the captured picture sits on the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PictureGeometry {
    /// Top-left corner of the captured display, in global screen points.
    pub display_origin: ScreenPoint,
    /// Screen points covered by one picture pixel.
    pub points_per_pixel: f64,
    /// Picture width in pixels.
    pub width: f64,
    /// Picture height in pixels.
    pub height: f64,
}

impl PictureGeometry {
    /// Converts a picture position to a screen position.
    ///
    /// # Errors
    /// Returns [`InputError::OutsidePicture`] when the point is not inside the picture.
    pub fn to_screen(&self, point: Point) -> Result<ScreenPoint, InputError> {
        let is_inside = (0.0..=self.width).contains(&point.x) && (0.0..=self.height).contains(&point.y);
        if !is_inside {
            return Err(InputError::OutsidePicture {
                x: point.x,
                y: point.y,
                width: self.width,
                height: self.height,
            });
        }
        Ok(ScreenPoint {
            x: self.display_origin.x + point.x * self.points_per_pixel,
            y: self.display_origin.y + point.y * self.points_per_pixel,
        })
    }

    /// Converts a screen position back to picture pixels, without bounds checking.
    pub fn to_picture(&self, point: ScreenPoint) -> Point {
        Point::new(
            (point.x - self.display_origin.x) / self.points_per_pixel,
            (point.y - self.display_origin.y) / self.points_per_pixel,
        )
    }

    /// Moves a screen position by an offset given in picture pixels, clamped to the picture.
    pub fn offset(&self, from: ScreenPoint, dx: f64, dy: f64) -> ScreenPoint {
        let current = self.to_picture(from);
        let x = clamp_axis(current.x + dx, self.width);
        let y = clamp_axis(current.y + dy, self.height);
        ScreenPoint {
            x: self.display_origin.x + x * self.points_per_pixel,
            y: self.display_origin.y + y * self.points_per_pixel,
        }
    }
}

fn clamp_axis(sum: f64, limit: f64) -> f64 {
    let limit = if limit.is_nan() { 0.0 } else { limit.max(0.0) };
    if sum.is_nan() { 0.0 } else { sum.clamp(0.0, limit) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(process_id: i32, layer: i32, x: f64, y: f64, width: f64, height: f64) -> WindowOnScreen {
        WindowOnScreen { process_id, layer, x, y, width, height, is_visible: true }
    }

    const OWN: i32 = 1;

    #[test]
    fn the_front_ordinary_window_hides_those_behind_it() {
        let windows = [window(10, 0, 0.0, 0.0, 800.0, 600.0), window(20, 0, 100.0, 100.0, 300.0, 300.0)];
        assert_eq!(owners_under(ScreenPoint { x: 200.0, y: 200.0 }, &windows, OWN), [10]);
    }

    #[test]
    fn a_window_behind_shows_where_the_front_one_does_not_reach() {
        let windows = [window(10, 0, 0.0, 0.0, 400.0, 300.0), window(20, 0, 300.0, 200.0, 500.0, 400.0)];
        assert_eq!(owners_under(ScreenPoint { x: 500.0, y: 400.0 }, &windows, OWN), [20]);
        assert_eq!(owners_under(ScreenPoint { x: 350.0, y: 250.0 }, &windows, OWN), [10]);
    }

    #[test]
    fn the_overlay_and_raised_windows_do_not_end_the_search() {
        let windows = [
            window(OWN, 1000, 0.0, 0.0, 1512.0, 982.0),
            window(30, 25, 0.0, 0.0, 1512.0, 982.0),
            window(40, 2000, 600.0, 300.0, 300.0, 200.0),
            window(10, 0, 0.0, 0.0, 1512.0, 982.0),
            window(20, 0, 0.0, 0.0, 1512.0, 982.0),
        ];
        assert_eq!(owners_under(ScreenPoint { x: 700.0, y: 400.0 }, &windows, OWN), [30, 40, 10]);
        assert_eq!(owners_under(ScreenPoint { x: 10.0, y: 10.0 }, &windows, OWN), [30, 10]);
    }

    #[test]
    fn a_fully_transparent_window_hides_nothing_behind_it() {
        let helper = WindowOnScreen { is_visible: false, ..window(30, 0, 0.0, 0.0, 800.0, 600.0) };
        let windows = [helper, window(20, 0, 100.0, 100.0, 300.0, 300.0)];
        assert_eq!(owners_under(ScreenPoint { x: 200.0, y: 200.0 }, &windows, OWN), [30, 20]);
    }

    #[test]
    fn edges_belong_to_a_window_on_its_left_and_top_only() {
        let windows = [window(10, 0, 100.0, 100.0, 50.0, 50.0)];
        assert_eq!(owners_under(ScreenPoint { x: 100.0, y: 100.0 }, &windows, OWN), [10]);
        assert!(owners_under(ScreenPoint { x: 150.0, y: 120.0 }, &windows, OWN).is_empty());
        assert!(owners_under(ScreenPoint { x: 120.0, y: 150.0 }, &windows, OWN).is_empty());
        assert!(owners_under(ScreenPoint { x: 5.0, y: 5.0 }, &[], OWN).is_empty());
    }

    #[test]
    fn a_window_below_the_ordinary_level_does_not_hide_the_one_behind_it() {
        let windows = [window(50, -20, 0.0, 0.0, 800.0, 600.0), window(10, 0, 0.0, 0.0, 800.0, 600.0)];
        assert_eq!(owners_under(ScreenPoint { x: 10.0, y: 10.0 }, &windows, OWN), [50, 10]);
    }

    #[test]
    fn empty_and_inside_out_windows_catch_nothing() {
        let windows = [
            window(10, 0, 100.0, 100.0, 0.0, 50.0),
            window(11, 0, 100.0, 100.0, 50.0, 0.0),
            window(12, 0, 100.0, 100.0, -50.0, -50.0),
        ];
        assert!(owners_under(ScreenPoint { x: 100.0, y: 100.0 }, &windows, OWN).is_empty());
        assert!(owners_under(ScreenPoint { x: 80.0, y: 80.0 }, &windows, OWN).is_empty());
    }

    #[test]
    fn a_display_to_the_left_has_negative_coordinates() {
        let windows =
            [window(10, 0, -1920.0, -200.0, 1920.0, 1080.0), window(20, 0, 0.0, 0.0, 1512.0, 982.0)];
        assert_eq!(owners_under(ScreenPoint { x: -1.0, y: 0.0 }, &windows, OWN), [10]);
        assert_eq!(owners_under(ScreenPoint { x: 0.0, y: 0.0 }, &windows, OWN), [20]);
        assert_eq!(owners_under(ScreenPoint { x: -1920.0, y: -200.0 }, &windows, OWN), [10]);
        assert!(owners_under(ScreenPoint { x: -1921.0, y: 0.0 }, &windows, OWN).is_empty());
    }

    #[test]
    fn a_shared_edge_belongs_to_the_window_that_starts_there() {
        let windows = [window(10, 0, 0.0, 0.0, 100.0, 100.0), window(20, 0, 100.0, 0.0, 100.0, 100.0)];
        assert_eq!(owners_under(ScreenPoint { x: 99.999, y: 50.0 }, &windows, OWN), [10]);
        assert_eq!(owners_under(ScreenPoint { x: 100.0, y: 50.0 }, &windows, OWN), [20]);
    }

    #[test]
    fn an_owner_with_several_windows_is_listed_once() {
        let windows = [
            window(30, 25, 0.0, 0.0, 500.0, 500.0),
            window(30, 3, 0.0, 0.0, 500.0, 500.0),
            window(40, 25, 0.0, 0.0, 500.0, 500.0),
            window(30, 0, 0.0, 0.0, 500.0, 500.0),
        ];
        assert_eq!(owners_under(ScreenPoint { x: 5.0, y: 5.0 }, &windows, OWN), [30, 40]);
    }

    #[test]
    fn a_point_that_is_not_a_number_matches_no_window_and_does_not_panic() {
        let windows = [window(10, 0, 0.0, 0.0, 800.0, 600.0)];
        for (x, y) in [(f64::NAN, 5.0), (5.0, f64::NAN), (f64::INFINITY, 5.0), (5.0, f64::NEG_INFINITY)] {
            assert!(owners_under(ScreenPoint { x, y }, &windows, OWN).is_empty());
        }
    }

    #[test]
    fn the_own_process_never_ends_the_search_even_on_an_ordinary_layer() {
        let windows = [window(OWN, 0, 0.0, 0.0, 800.0, 600.0), window(10, 0, 0.0, 0.0, 800.0, 600.0)];
        assert_eq!(owners_under(ScreenPoint { x: 5.0, y: 5.0 }, &windows, OWN), [10]);
    }

    fn geometry() -> PictureGeometry {
        PictureGeometry {
            display_origin: ScreenPoint { x: 100.0, y: 50.0 },
            points_per_pixel: 0.5,
            width: 2000.0,
            height: 1000.0,
        }
    }

    #[test]
    fn maps_picture_to_screen_and_back() {
        let screen = geometry().to_screen(Point::new(400.0, 200.0)).expect("inside");
        assert_eq!(screen, ScreenPoint { x: 300.0, y: 150.0 });
        assert_eq!(geometry().to_picture(screen), Point::new(400.0, 200.0));
    }

    #[test]
    fn rejects_points_outside_the_picture() {
        assert!(matches!(
            geometry().to_screen(Point::new(2000.5, 10.0)),
            Err(InputError::OutsidePicture { .. })
        ));
        assert!(geometry().to_screen(Point::new(2000.0, 1000.0)).is_ok());
    }

    #[test]
    fn offsets_are_clamped_to_the_picture() {
        let start = ScreenPoint { x: 110.0, y: 60.0 };
        assert_eq!(geometry().offset(start, -500.0, 40.0), ScreenPoint { x: 100.0, y: 80.0 });
    }

    #[test]
    fn offset_survives_nan_and_negative_bounds() {
        let bad = PictureGeometry { width: -10.0, height: f64::NAN, ..geometry() };
        let start = ScreenPoint { x: 110.0, y: 60.0 };
        assert_eq!(bad.offset(start, 10.0, 10.0), ScreenPoint { x: 100.0, y: 50.0 });
        assert_eq!(geometry().offset(start, f64::NAN, 40.0), ScreenPoint { x: 100.0, y: 80.0 });
        assert_eq!(bad.offset(start, f64::NAN, f64::NAN), ScreenPoint { x: 100.0, y: 50.0 });
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;

    #[test]
    fn a_picture_point_that_is_not_a_number_is_refused() {
        let geometry = PictureGeometry {
            display_origin: ScreenPoint { x: 0.0, y: 0.0 },
            points_per_pixel: 1.0,
            width: 100.0,
            height: 100.0,
        };
        assert!(geometry.to_screen(Point::new(f64::NAN, 1.0)).is_err());
        assert!(geometry.to_screen(Point::new(1.0, f64::INFINITY)).is_err());
    }
}
