//! Annotation shapes drawn on the overlay.

use crate::{Color, Point};

/// How a shape is stroked and filled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// Outline colour; `None` draws no outline.
    pub stroke: Option<Color>,
    /// Fill colour; `None` leaves the shape hollow.
    pub fill: Option<Color>,
    /// Outline width in picture pixels.
    pub width: f64,
}

impl Default for Style {
    fn default() -> Self {
        Self { stroke: Some(Color::DEFAULT), fill: None, width: 3.0 }
    }
}

/// The geometry of an annotation.
#[derive(Debug, Clone, PartialEq)]
pub enum ShapeKind {
    /// A rectangle given by its top-left and bottom-right corners.
    Rect {
        /// Top-left corner.
        top_left: Point,
        /// Bottom-right corner.
        bottom_right: Point,
    },
    /// A circle.
    Circle {
        /// Centre of the circle.
        center: Point,
        /// Radius in picture pixels.
        radius: f64,
    },
    /// A straight line.
    Line {
        /// Start point.
        from: Point,
        /// End point.
        to: Point,
    },
    /// Connected line segments through at least two points.
    Polyline {
        /// The points, in order.
        points: Vec<Point>,
    },
    /// Part of a circle outline. Angles are degrees, clockwise from the positive x axis.
    Arc {
        /// Centre of the circle.
        center: Point,
        /// Radius in picture pixels.
        radius: f64,
        /// Start angle in degrees.
        start_degrees: f64,
        /// End angle in degrees.
        end_degrees: f64,
    },
    /// A text label whose top-left corner is at `origin`.
    Label {
        /// Top-left corner of the text.
        origin: Point,
        /// The text to show.
        text: String,
        /// Font size in picture pixels.
        size: f64,
    },
}

/// One annotation: geometry, style and an optional id.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    /// Drawing a shape with an id that already exists replaces the earlier one.
    pub id: Option<String>,
    /// What to draw.
    pub kind: ShapeKind,
    /// How to draw it.
    pub style: Style,
}
