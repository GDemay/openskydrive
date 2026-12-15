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
        let x = (current.x + dx).clamp(0.0, self.width);
        let y = (current.y + dy).clamp(0.0, self.height);
        ScreenPoint {
            x: self.display_origin.x + x * self.points_per_pixel,
            y: self.display_origin.y + y * self.points_per_pixel,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
