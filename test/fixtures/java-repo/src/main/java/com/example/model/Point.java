package com.example.model;

/**
 * Immutable point in 2D space.
 * @param x the x coordinate
 * @param y the y coordinate
 */
public record Point(double x, double y) {
    /**
     * Creates a point at the origin.
     * @return a point at (0, 0)
     */
    public static Point origin() {
        return new Point(0.0, 0.0);
    }
    
    /**
     * Calculates distance to another point.
     * @param other the other point
     * @return the distance
     */
    public double distanceTo(Point other) {
        double dx = this.x - other.x;
        double dy = this.y - other.y;
        return Math.sqrt(dx * dx + dy * dy);
    }
}
