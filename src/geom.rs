//! Rectangle/point math and collision helpers.
//!
//! Platform-independent (no Win32 types) and unit-tested on any host.
//!
//! # Coordinate convention
//!
//! All coordinates are **monitor-local pixel coordinates**: the origin
//! `(0, 0)` is the top-left corner of the monitor the simulation runs on, `x`
//! grows to the right and `y` grows **downward** (the usual screen / Win32
//! convention). The overlay layer is responsible for translating the
//! enumerated window rectangles from virtual-desktop coordinates into this
//! per-monitor local space before handing them to the simulation, and for
//! translating renderable items back when drawing. Keeping the simulation in
//! local space means the physics never needs to know the monitor's position
//! inside the virtual desktop.
//!
//! [`Rect`] is expressed in integer pixels (matching the Win32 `RECT` the
//! overlay enumerates), while [`Vec2`] is expressed in `f32` for smooth
//! sub-pixel flake motion.
//!
// This module is the platform-independent core. Its only non-test consumers
// are the Win32 render/overlay modules added in later features, so when built
// for the Linux host (empty `main`) its public API registers as unused. Silence
// that here rather than scattering per-item attributes; the test build exercises
// every item and the Windows cross-check type-checks them.
#![allow(dead_code)]

/// An axis-aligned rectangle in monitor-local pixel coordinates.
///
/// Follows the Win32 `RECT` convention: `left`/`top` are inclusive, and the
/// rectangle spans up to (but not including) `right`/`bottom`. `top` is the
/// smaller `y` because `y` grows downward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// Construct a rectangle from its edges.
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    /// Width in pixels. Clamped to `0` for degenerate/inverted rectangles.
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }

    /// Height in pixels. Clamped to `0` for degenerate/inverted rectangles.
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    /// Whether the point `(x, y)` lies inside the rectangle.
    ///
    /// `left`/`top` are inclusive and `right`/`bottom` are exclusive, matching
    /// the half-open Win32 convention.
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// Whether this rectangle overlaps `other` (shared area, not just an edge).
    pub fn intersects(&self, other: &Rect) -> bool {
        self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    /// Whether the vertical column at `x` passes through this rectangle's
    /// horizontal span. `left` inclusive, `right` exclusive.
    pub fn covers_column(&self, x: f32) -> bool {
        x >= self.left as f32 && x < self.right as f32
    }
}

/// A 2D vector in `f32` monitor-local pixel space, used for flake positions and
/// velocities. `y` grows downward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    /// Euclidean length.
    pub fn length(&self) -> f32 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
}

/// Find, for the vertical column at `column_x`, the top edge of the highest
/// obstacle that a flake currently at `flake_y` could land on.
///
/// "Highest" means the smallest `top` value (closest to the top of the screen),
/// considering only obstacles whose horizontal span covers `column_x` and whose
/// `top` is at or below the flake (`top >= flake_y`, i.e. the flake has not
/// already fallen past it). Returns `None` when no obstacle covers the column
/// below the flake, in which case the caller should fall through to the floor.
///
/// Allocation-free and O(number of obstacles).
pub fn top_edge_overlap(obstacles: &[Rect], column_x: f32, flake_y: f32) -> Option<i32> {
    let mut best: Option<i32> = None;
    for r in obstacles {
        if !r.covers_column(column_x) {
            continue;
        }
        // Only surfaces at or below the flake can catch it.
        if (r.top as f32) < flake_y {
            continue;
        }
        best = Some(match best {
            Some(cur) => cur.min(r.top),
            None => r.top,
        });
    }
    best
}

/// The core collision primitive: return the `y` at which a flake falling down
/// the column at `column_x` (currently at height `flake_y`) comes to rest.
///
/// The surface is the smallest `top` among obstacle rectangles whose horizontal
/// span covers `column_x` and whose `top` is at or below the flake
/// (`top >= flake_y`); if no obstacle qualifies the flake rests on `floor_y`.
///
/// Allocation-free and fast (a single pass over `obstacles`).
pub fn landing_surface(column_x: f32, flake_y: f32, obstacles: &[Rect], floor_y: f32) -> f32 {
    match top_edge_overlap(obstacles, column_x, flake_y) {
        Some(top) => (top as f32).min(floor_y),
        None => floor_y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_height_and_degenerate() {
        let r = Rect::new(10, 20, 110, 70);
        assert_eq!(r.width(), 100);
        assert_eq!(r.height(), 50);
        // Inverted rect clamps to zero rather than going negative.
        let bad = Rect::new(10, 20, 5, 5);
        assert_eq!(bad.width(), 0);
        assert_eq!(bad.height(), 0);
    }

    #[test]
    fn contains_point_is_half_open() {
        let r = Rect::new(0, 0, 10, 10);
        assert!(r.contains_point(0, 0));
        assert!(r.contains_point(9, 9));
        // right/bottom are exclusive.
        assert!(!r.contains_point(10, 5));
        assert!(!r.contains_point(5, 10));
    }

    #[test]
    fn intersects_detects_overlap_not_touching() {
        let a = Rect::new(0, 0, 10, 10);
        let overlapping = Rect::new(5, 5, 15, 15);
        let touching_edge = Rect::new(10, 0, 20, 10);
        let apart = Rect::new(20, 20, 30, 30);
        assert!(a.intersects(&overlapping));
        // Sharing only an edge is not an overlap.
        assert!(!a.intersects(&touching_edge));
        assert!(!a.intersects(&apart));
    }

    #[test]
    fn landing_surface_picks_highest_covering_obstacle() {
        // Two stacked windows covering the same column; the higher top (200)
        // must win over the lower one (400).
        let obstacles = [
            Rect::new(0, 400, 100, 500),
            Rect::new(0, 200, 100, 300),
        ];
        let y = landing_surface(50.0, 0.0, &obstacles, 900.0);
        assert_eq!(y, 200.0);
    }

    #[test]
    fn landing_surface_falls_through_to_floor_when_uncovered() {
        // Obstacle sits to the left; the column at x=250 is in a gap.
        let obstacles = [Rect::new(0, 200, 100, 300)];
        let y = landing_surface(250.0, 0.0, &obstacles, 900.0);
        assert_eq!(y, 900.0);
    }

    #[test]
    fn landing_surface_ignores_obstacles_above_the_flake() {
        // The only covering obstacle's top (100) is above the flake (y=300),
        // so the flake has already passed it and should continue to the floor.
        let obstacles = [Rect::new(0, 100, 100, 150)];
        let y = landing_surface(50.0, 300.0, &obstacles, 900.0);
        assert_eq!(y, 900.0);
    }

    #[test]
    fn top_edge_overlap_returns_none_in_gap() {
        let obstacles = [Rect::new(0, 200, 100, 300)];
        assert_eq!(top_edge_overlap(&obstacles, 250.0, 0.0), None);
        assert_eq!(top_edge_overlap(&obstacles, 50.0, 0.0), Some(200));
    }
}
