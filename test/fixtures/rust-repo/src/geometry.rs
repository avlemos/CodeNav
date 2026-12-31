//! Geometry types.

use std::f64::consts::PI;

/// Pi at module level.
pub const MODULE_PI: f64 = 3.14159;

const MAX_POINTS: usize = 1024;

/// Global offset shared by all geometry objects.
pub static GLOBAL_OFFSET: f64 = 0.0;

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
    /// Default radius for new points.
    pub const DEFAULT_R: f64 = 1.0;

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
