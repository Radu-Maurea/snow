//! Rectangle and vector math shared by the simulation and the renderer.
//!
//! Platform-independent (no Win32 types) and unit-tested on any host.
//!
//! # Coordinate convention
//!
//! All coordinates are **monitor-local pixel coordinates**: the origin
//! `(0, 0)` is the top-left corner of the monitor the simulation runs on, `x`
//! grows to the right and `y` grows **downward** (the usual screen / Win32
//! convention). The overlay layer translates window rectangles from
//! virtual-desktop coordinates into this per-monitor space before handing them
//! to the simulation.
//!
//! [`Rect`] is expressed in integer pixels (matching the Win32 `RECT` the
//! overlay enumerates), while [`Vec2`] is expressed in `f32` for smooth
//! sub-pixel flake motion.
//
// On non-Windows hosts `main` is empty, so this platform-independent core has
// no non-test consumers there.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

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

    /// Whether the point `(x, y)` lies inside the rectangle (half-open, like
    /// Win32: `left`/`top` inclusive, `right`/`bottom` exclusive).
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left as f32
            && x < self.right as f32
            && y >= self.top as f32
            && y < self.bottom as f32
    }

    /// Whether this rectangle overlaps the box `[x0, x1) x [y0, y1)`.
    pub fn overlaps(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> bool {
        (self.left as f32) < x1
            && (self.right as f32) > x0
            && (self.top as f32) < y1
            && (self.bottom as f32) > y0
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
}

/// Points along a garland hanging from `from` to `to`, `sag` deep.
pub fn swag(from: (f32, f32), to: (f32, f32), sag: f32) -> Vec<(f32, f32)> {
    const PARTS: i32 = 40;
    (0..=PARTS)
        .map(|i| {
            let t = i as f32 / PARTS as f32;
            (
                from.0 + (to.0 - from.0) * t,
                from.1 + (to.1 - from.1) * t + 4.0 * t * (1.0 - t) * sag,
            )
        })
        .collect()
}

/// Points `step` apart along `path`, for bulbs, half a step from its start.
pub fn spaced(path: &[(f32, f32)], step: f32) -> Vec<(f32, f32)> {
    let mut until = step / 2.0;
    let mut points = Vec::new();
    for pair in path.windows(2) {
        let (dx, dy) = (pair[1].0 - pair[0].0, pair[1].1 - pair[0].1);
        let length = dx.hypot(dy);
        while until <= length {
            let t = until / length;
            points.push((pair[0].0 + dx * t, pair[0].1 + dy * t));
            until += step;
        }
        until -= length;
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_dimensions() {
        let r = Rect::new(10, 20, 110, 70);
        assert_eq!(r.width(), 100);
        assert_eq!(r.height(), 50);
        // Inverted rect clamps to zero rather than going negative.
        let bad = Rect::new(10, 20, 5, 5);
        assert_eq!(bad.width(), 0);
        assert_eq!(bad.height(), 0);
    }

    #[test]
    fn contains_is_half_open() {
        let r = Rect::new(0, 0, 10, 10);
        assert!(r.contains(0.0, 0.0));
        assert!(r.contains(9.9, 9.9));
        assert!(!r.contains(10.0, 5.0));
        assert!(!r.contains(5.0, 10.0));
        assert!(!r.contains(-0.1, 5.0));
    }

    #[test]
    fn overlaps_detects_shared_area_not_touching_edges() {
        let r = Rect::new(0, 0, 10, 10);
        assert!(r.overlaps(5.0, 5.0, 15.0, 15.0));
        assert!(!r.overlaps(10.0, 0.0, 20.0, 10.0));
        assert!(!r.overlaps(20.0, 20.0, 30.0, 30.0));
    }

    #[test]
    fn bulbs_are_evenly_spaced_along_the_garland() {
        let path = swag((0.0, 0.0), (300.0, 0.0), 40.0);
        let points = spaced(&path, 25.0);
        assert!((12..=14).contains(&points.len()), "{}", points.len());
        for pair in points.windows(2) {
            let gap = (pair[1].0 - pair[0].0).hypot(pair[1].1 - pair[0].1);
            assert!((gap - 25.0).abs() < 1.0, "{gap}");
        }
    }
}
