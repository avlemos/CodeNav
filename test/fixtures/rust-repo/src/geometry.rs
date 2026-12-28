//! Geometry types.

use std::f64::consts::PI;

/// A point in 2D space.
pub struct Point {
    /// X coordinate.
    pub x: f64,
    pub y: f64,
}

/// Status of a geometry object.
pub enum Status {
    /// Active status.
    Active,
    Inactive,
}

/// Something that can be drawn.
pub trait Shape {
    /// Default area implementation.
    fn area(&self) -> f64 {
        0.0
    }
}

impl Point {
    /// Create a new point.
    pub fn new(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    /// Distance from origin.
    pub fn distance(&self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

/// Free function: origin point.
pub fn origin() -> Point {
    Point::new(0.0, 0.0)
}
