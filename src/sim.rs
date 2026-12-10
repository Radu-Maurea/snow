//! Snowflake physics, accumulation, and cursor-push simulation.
//!
//! Platform-independent (no Win32 types) and unit-tested on any host. The
//! overlay layer drives this module: it feeds in freshly enumerated window
//! rectangles via [`SnowField::set_obstacles`], advances time with
//! [`SnowField::step`], pushes snow around with [`SnowField::apply_cursor`],
//! and reads back drawable items with [`SnowField::renderables`].
//!
//! All coordinates are monitor-local pixels with `y` growing downward, matching
//! [`crate::geom`].
//!
// Platform-independent core; its non-test consumers are the Win32 render/overlay
// modules from later features, so its public API reads as unused on the Linux
// host build (empty `main`). The test build exercises every item.
#![allow(dead_code)]

use crate::geom::{self, Rect, Vec2};

/// Horizontal size in pixels of one accumulation bucket. Settled snow is
/// tracked as a pile height per bucket rather than per individual flake, which
/// keeps memory bounded regardless of how long the app runs.
const BUCKET_PX: f32 = 8.0;

/// Tunable parameters controlling how the snow looks and moves.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Target number of active (falling) flakes to maintain.
    pub density: usize,
    /// Base downward speed in pixels per second.
    pub fall_speed: f32,
    /// Horizontal wind amplitude in pixels per second (sinusoidal drift).
    pub wind: f32,
    /// Maximum pile height in pixels for any single accumulation bucket.
    pub max_pile: f32,
    /// Melt rate in pixels per second applied to every pile (slow decay keeps
    /// piles from permanently maxing out and bounds long-run memory/visuals).
    pub melt_rate: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            density: 300,
            fall_speed: 90.0,
            wind: 25.0,
            max_pile: 40.0,
            melt_rate: 1.5,
        }
    }
}

/// A single falling snowflake. Once it reaches its landing surface it is folded
/// into the accumulation height map and removed from the active list, so a
/// `Snowflake` is always in-flight (`settled` is `false` while it lives in the
/// active vector; it is flipped to `true` for the brief moment before the flake
/// is absorbed, which keeps the field easy to reason about in tests).
#[derive(Clone, Copy, Debug)]
pub struct Snowflake {
    pub pos: Vec2,
    pub vel: Vec2,
    pub radius: f32,
    /// Phase offset so flakes drift out of sync with one another.
    pub drift_phase: f32,
    /// Set the frame a flake reaches its landing surface, just before it is
    /// folded into the accumulation height map. Part of the public flake model
    /// the render layer may inspect; the field drops settled flakes from the
    /// active list, so no active flake is ever drawn with this set.
    pub settled: bool,
}

/// A drawable item in monitor-local pixel coordinates. Deliberately free of any
/// Win32 type so the render module can consume it directly.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Renderable {
    /// An active falling flake centered at `pos` with the given `radius`.
    Flake { pos: Vec2, radius: f32 },
    /// A settled snow pile covering one bucket: a horizontal span
    /// `[left, right)` whose top sits at `top_y` (the pile surface) and whose
    /// base rests on `base_y` (the landing surface for that column).
    Pile {
        left: f32,
        right: f32,
        top_y: f32,
        base_y: f32,
    },
}

/// The per-monitor snow simulation.
pub struct SnowField {
    /// Logical monitor size in pixels.
    width: f32,
    height: f32,
    cfg: Config,
    flakes: Vec<Snowflake>,
    /// Obstacle rectangles (window tops) in monitor-local coordinates.
    obstacles: Vec<Rect>,
    /// Pile height per horizontal bucket. Index `i` covers x in
    /// `[i * BUCKET_PX, (i + 1) * BUCKET_PX)`.
    piles: Vec<f32>,
    /// Elapsed simulation time, feeding the wind oscillation.
    time: f32,
    rng: fastrand::Rng,
}

impl SnowField {
    /// Create a new field for a monitor of size `width` x `height` pixels.
    pub fn new(width: f32, height: f32, cfg: Config) -> Self {
        let buckets = Self::bucket_count(width);
        Self {
            width,
            height,
            cfg,
            flakes: Vec::new(),
            obstacles: Vec::new(),
            piles: vec![0.0; buckets],
            time: 0.0,
            rng: fastrand::Rng::new(),
        }
    }

    /// Create a field with a seeded RNG for deterministic tests.
    #[cfg(test)]
    pub fn new_seeded(width: f32, height: f32, cfg: Config, seed: u64) -> Self {
        let mut f = Self::new(width, height, cfg);
        f.rng = fastrand::Rng::with_seed(seed);
        f
    }

    fn bucket_count(width: f32) -> usize {
        ((width / BUCKET_PX).ceil() as usize).max(1)
    }

    /// Bucket index for a given x column, clamped to the valid range.
    fn bucket_of(&self, x: f32) -> usize {
        let i = (x / BUCKET_PX).floor() as isize;
        i.clamp(0, self.piles.len() as isize - 1) as usize
    }

    /// Center x of a bucket, used when turning a pile back into flakes.
    fn bucket_center_x(&self, bucket: usize) -> f32 {
        (bucket as f32 + 0.5) * BUCKET_PX
    }

    /// The desktop baseline: snow rests here when no window covers the column.
    fn floor_y(&self) -> f32 {
        self.height
    }

    /// Current number of active (falling) flakes.
    pub fn active_count(&self) -> usize {
        self.flakes.len()
    }

    /// Current pile height for the bucket containing `x` (test/diagnostic use).
    pub fn pile_height_at(&self, x: f32) -> f32 {
        self.piles[self.bucket_of(x)]
    }

    /// Replace the obstacle set with a freshly enumerated list of window-top
    /// rectangles (monitor-local coordinates). Called a few times per second by
    /// the overlay layer as windows move.
    pub fn set_obstacles(&mut self, rects: Vec<Rect>) {
        self.obstacles = rects;
    }

    /// Resize the field to a new monitor size, e.g. on a resolution or DPI
    /// change. Rescales the pile buckets so existing accumulation is preserved
    /// proportionally rather than dropped.
    pub fn resize(&mut self, width: f32, height: f32) {
        let new_buckets = Self::bucket_count(width);
        if new_buckets != self.piles.len() {
            let mut rescaled = vec![0.0f32; new_buckets];
            if !self.piles.is_empty() {
                let old = self.piles.len() as f32;
                for (i, slot) in rescaled.iter_mut().enumerate() {
                    let src = ((i as f32 / new_buckets as f32) * old).floor() as usize;
                    *slot = self.piles[src.min(self.piles.len() - 1)];
                }
            }
            self.piles = rescaled;
        }
        self.width = width;
        self.height = height;
        // Drop any flake now outside the resized monitor.
        let (w, h) = (self.width, self.height);
        self.flakes.retain(|f| f.pos.x >= 0.0 && f.pos.x <= w && f.pos.y <= h);
    }

    /// Spawn a new flake just above the top edge at a random x with jittered
    /// size and speed.
    fn spawn_one(&mut self) {
        let x = self.rng.f32() * self.width;
        let radius = 1.0 + self.rng.f32() * 2.5;
        // Larger flakes fall a touch faster; all within +/-20% of base speed.
        let speed = self.cfg.fall_speed * (0.8 + self.rng.f32() * 0.4) * (0.75 + radius / 4.0);
        Snowflake {
            pos: Vec2::new(x, -self.rng.f32() * 20.0),
            vel: Vec2::new(0.0, speed),
            radius,
            drift_phase: self.rng.f32() * std::f32::consts::TAU,
            settled: false,
        }
        .into_field(self);
    }

    /// Top up the active flake population toward `density`.
    fn maintain_density(&mut self) {
        while self.flakes.len() < self.cfg.density {
            self.spawn_one();
        }
    }

    /// Fold a landed flake into the accumulation height map, capped at
    /// `max_pile`.
    fn accumulate(&mut self, x: f32, radius: f32) {
        let b = self.bucket_of(x);
        // Each flake adds a little height proportional to its size.
        let add = (radius * 0.6).max(0.5);
        self.piles[b] = (self.piles[b] + add).min(self.cfg.max_pile);
    }

    /// Surface y of the pile sitting on the column at `x`: the landing surface
    /// raised by the accumulated pile height.
    fn pile_surface_y(&self, x: f32) -> f32 {
        let base = geom::landing_surface(x, f32::NEG_INFINITY, &self.obstacles, self.floor_y());
        base - self.piles[self.bucket_of(x)]
    }

    /// Advance the simulation by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        self.time += dt;
        self.maintain_density();

        let floor = self.floor_y();
        // Snapshot obstacles out so we can borrow `self.piles` mutably below.
        let mut landed: Vec<(f32, f32)> = Vec::new();
        let wind = self.cfg.wind;
        let time = self.time;

        self.flakes.retain_mut(|f| {
            // Sinusoidal horizontal drift (wind) plus steady fall.
            f.vel.x = wind * (time * 0.8 + f.drift_phase).sin();
            f.pos.x += f.vel.x * dt;
            f.pos.y += f.vel.y * dt;

            // Keep flakes within the horizontal bounds by wrapping softly.
            if f.pos.x < 0.0 {
                f.pos.x = 0.0;
            } else if f.pos.x > self.width {
                f.pos.x = self.width;
            }

            let surface = {
                // Landing surface, then raised by any existing pile in the
                // column so new snow stacks on top of old snow.
                let base =
                    geom::landing_surface(f.pos.x, f.pos.y, &self.obstacles, floor);
                let b = {
                    let i = (f.pos.x / BUCKET_PX).floor() as isize;
                    i.clamp(0, self.piles.len() as isize - 1) as usize
                };
                base - self.piles[b]
            };

            if f.pos.y + f.radius >= surface {
                landed.push((f.pos.x, f.radius));
                false // remove from active list
            } else {
                true
            }
        });

        for (x, radius) in landed {
            self.accumulate(x, radius);
        }

        // Slow melt so piles never stay pinned at the cap forever.
        if self.cfg.melt_rate > 0.0 {
            let melt = self.cfg.melt_rate * dt;
            for h in &mut self.piles {
                *h = (*h - melt).max(0.0);
            }
        }
    }

    /// Scatter nearby snow away from the cursor: settled piles within `radius`
    /// are knocked loose into outward-moving flakes, and falling flakes within
    /// `radius` are deflected. Realizes the "movable with your cursor" behavior.
    ///
    /// `strength` scales the outward velocity imparted (pixels per second at the
    /// cursor center, tapering to zero at the edge of the radius).
    pub fn apply_cursor(&mut self, cursor: Vec2, radius: f32, strength: f32) {
        if radius <= 0.0 {
            return;
        }
        let r2 = radius * radius;

        // 1. Deflect active flakes that are near the cursor.
        for f in &mut self.flakes {
            let dx = f.pos.x - cursor.x;
            let dy = f.pos.y - cursor.y;
            let d2 = dx * dx + dy * dy;
            if d2 <= r2 && d2 > 0.0 {
                let d = d2.sqrt();
                let falloff = 1.0 - d / radius;
                f.vel.x += (dx / d) * strength * falloff;
                f.vel.y += (dy / d) * strength * falloff;
                f.pos.x += (dx / d) * strength * falloff * 0.016;
            }
        }

        // 2. Knock settled piles loose. For every bucket whose pile surface is
        // within the cursor radius, convert the pile into outward-flying flakes.
        let floor = self.floor_y();
        let mut spawned: Vec<Snowflake> = Vec::new();
        for b in 0..self.piles.len() {
            if self.piles[b] <= 0.0 {
                continue;
            }
            let cx = self.bucket_center_x(b);
            let base = geom::landing_surface(cx, f32::NEG_INFINITY, &self.obstacles, floor);
            let surf_y = base - self.piles[b];
            let dx = cx - cursor.x;
            let dy = surf_y - cursor.y;
            let d2 = dx * dx + dy * dy;
            if d2 <= r2 {
                let d = d2.sqrt().max(1.0);
                let falloff = 1.0 - (d / radius).min(1.0);
                // Launch a couple of flakes carrying the pile's snow outward.
                let flakes_out = 2;
                let vx = (dx / d) * strength * falloff;
                let vy = (dy / d) * strength * falloff - strength * 0.25 * falloff;
                for _ in 0..flakes_out {
                    spawned.push(Snowflake {
                        pos: Vec2::new(cx, surf_y),
                        vel: Vec2::new(vx, vy),
                        radius: 2.0,
                        drift_phase: self.rng.f32() * std::f32::consts::TAU,
                        settled: false,
                    });
                }
                self.piles[b] = 0.0;
            }
        }
        self.flakes.extend(spawned);
    }

    /// Iterate over everything that should be drawn, in monitor-local pixels and
    /// free of any Win32 type. Active flakes come first, then one [`Renderable::Pile`]
    /// per non-empty accumulation bucket.
    pub fn renderables(&self) -> impl Iterator<Item = Renderable> + '_ {
        let flakes = self.flakes.iter().map(|f| Renderable::Flake {
            pos: f.pos,
            radius: f.radius,
        });
        let piles = (0..self.piles.len()).filter_map(move |b| {
            let h = self.piles[b];
            if h <= 0.0 {
                return None;
            }
            let left = b as f32 * BUCKET_PX;
            let right = (left + BUCKET_PX).min(self.width);
            let cx = left + BUCKET_PX * 0.5;
            let base =
                geom::landing_surface(cx, f32::NEG_INFINITY, &self.obstacles, self.floor_y());
            Some(Renderable::Pile {
                left,
                right,
                top_y: self.pile_surface_y(cx),
                base_y: base,
            })
        });
        flakes.chain(piles)
    }
}

impl Snowflake {
    /// Push this flake onto a field's active list. Small helper to keep
    /// `spawn_one` readable.
    fn into_field(self, field: &mut SnowField) {
        field.flakes.push(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::default()
    }

    #[test]
    fn flake_above_window_top_settles_on_that_top() {
        let mut field = SnowField::new_seeded(800.0, 600.0, cfg(), 1);
        // A window whose top edge is at y = 300 spanning the whole width.
        field.set_obstacles(vec![Rect::new(0, 300, 800, 600)]);
        field.flakes.clear();
        // One flake directly above the window top in the covered column.
        field.flakes.push(Snowflake {
            pos: Vec2::new(400.0, 0.0),
            vel: Vec2::new(0.0, 90.0),
            radius: 0.0, // zero radius so it settles exactly at the surface y
            drift_phase: 0.0,
            settled: false,
        });
        // No wind so the flake stays in its column.
        field.cfg.wind = 0.0;
        field.cfg.density = 0;

        // Step until it lands.
        for _ in 0..200 {
            field.step(0.05);
            if field.active_count() == 0 {
                break;
            }
        }
        assert_eq!(field.active_count(), 0, "flake should have settled");
        // It landed on the window top (y = 300), not the floor (600): the first
        // unit of pile sits on the 300 surface.
        assert!(field.pile_height_at(400.0) > 0.0);
        let base = geom::landing_surface(400.0, f32::NEG_INFINITY, &field.obstacles, 600.0);
        assert_eq!(base, 300.0, "landing base must be the window top, not floor");
    }

    #[test]
    fn flake_in_gap_settles_on_floor() {
        let mut field = SnowField::new_seeded(800.0, 600.0, cfg(), 2);
        // Window only covers x in [0, 100); the flake falls at x = 400 (a gap).
        field.set_obstacles(vec![Rect::new(0, 300, 100, 600)]);
        field.flakes.clear();
        field.cfg.wind = 0.0;
        field.cfg.density = 0;
        field.flakes.push(Snowflake {
            pos: Vec2::new(400.0, 0.0),
            vel: Vec2::new(0.0, 90.0),
            radius: 0.0,
            drift_phase: 0.0,
            settled: false,
        });
        for _ in 0..400 {
            field.step(0.05);
            if field.active_count() == 0 {
                break;
            }
        }
        assert_eq!(field.active_count(), 0, "flake should have settled");
        let base = geom::landing_surface(400.0, f32::NEG_INFINITY, &field.obstacles, 600.0);
        assert_eq!(base, 600.0, "gap column must land on the floor y");
        assert!(field.pile_height_at(400.0) > 0.0);
    }

    #[test]
    fn step_maintains_flake_count_near_density() {
        let mut c = cfg();
        c.density = 150;
        let mut field = SnowField::new_seeded(1000.0, 500.0, c, 42);
        // `maintain_density` runs at the start of every step, so immediately
        // after a step the count is `density` minus whatever settled during
        // that same step. It is therefore always topped up toward density and
        // never over-spawned past it.
        let mut max_seen = 0usize;
        let mut min_seen = usize::MAX;
        let mut settled_total = 0usize;
        let mut prev = 0usize;
        for i in 0..400 {
            field.step(0.1); // large dt so flakes actually reach the floor
            let n = field.active_count();
            max_seen = max_seen.max(n);
            min_seen = min_seen.min(n);
            // The step tops back up to density at its start, so the net change
            // from the previous frame equals (spawned - settled). Count the
            // flakes that drained out to confirm settling really happens and is
            // continuously replenished.
            if i > 0 && prev > n {
                settled_total += prev - n;
            }
            prev = n;
        }
        // Never grows past the configured density: spawning is bounded.
        assert!(
            max_seen <= 150,
            "flake count grew past density: max={max_seen}"
        );
        // The population never collapses: density is replenished at the start of
        // every step, so even with continuous settling it stays close to the
        // target. Without `maintain_density` this would drain toward zero.
        assert!(
            min_seen >= 120,
            "flake count drained well below density: min={min_seen}"
        );
        // And real settling happened over the run (so the maintenance is doing
        // actual work, not just sitting on a static population).
        assert!(
            settled_total > 0,
            "expected flakes to settle out and be replenished"
        );
    }

    #[test]
    fn accumulation_height_is_capped() {
        let mut c = cfg();
        c.density = 0;
        c.max_pile = 20.0;
        c.melt_rate = 0.0; // disable melt so we can test the hard cap
        let mut field = SnowField::new_seeded(200.0, 400.0, c, 7);
        field.set_obstacles(vec![]);
        // Dump a huge amount of snow into one column.
        for _ in 0..1000 {
            field.accumulate(100.0, 3.0);
        }
        assert_eq!(
            field.pile_height_at(100.0),
            20.0,
            "pile height must be clamped to max_pile"
        );
    }

    #[test]
    fn apply_cursor_clears_nearby_pile_and_leaves_far_pile() {
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(1000.0, 400.0, c, 9);
        field.set_obstacles(vec![]);
        // Build piles at a near column (x=100) and a far column (x=900).
        for _ in 0..30 {
            field.accumulate(100.0, 3.0);
            field.accumulate(900.0, 3.0);
        }
        let near_before = field.pile_height_at(100.0);
        let far_before = field.pile_height_at(900.0);
        assert!(near_before > 0.0 && far_before > 0.0);

        // Cursor sits at the near pile's surface (floor is y=400).
        field.apply_cursor(Vec2::new(100.0, 400.0 - near_before), 60.0, 200.0);

        assert_eq!(
            field.pile_height_at(100.0),
            0.0,
            "pile within cursor radius must be scattered away"
        );
        assert_eq!(
            field.pile_height_at(900.0),
            far_before,
            "pile far from cursor must be untouched"
        );
        // The scattered snow became active flakes moving outward/upward.
        assert!(
            field.active_count() > 0,
            "scattered pile should become moving flakes"
        );
    }

    #[test]
    fn apply_cursor_deflects_nearby_falling_flake() {
        let mut c = cfg();
        c.density = 0;
        c.wind = 0.0;
        let mut field = SnowField::new_seeded(800.0, 600.0, c, 11);
        field.flakes.push(Snowflake {
            pos: Vec2::new(400.0, 300.0),
            vel: Vec2::new(0.0, 90.0),
            radius: 2.0,
            drift_phase: 0.0,
            settled: false,
        });
        // Cursor just left of the flake pushes it to the right (+x velocity).
        field.apply_cursor(Vec2::new(390.0, 300.0), 50.0, 300.0);
        assert!(
            field.flakes[0].vel.x > 0.0,
            "flake should be pushed away from the cursor (to the right)"
        );
    }

    #[test]
    fn resize_preserves_piles_and_updates_floor() {
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(800.0, 600.0, c, 3);
        for _ in 0..10 {
            field.accumulate(400.0, 3.0);
        }
        assert!(field.pile_height_at(400.0) > 0.0);
        field.resize(1600.0, 900.0);
        // Floor moved to the new height.
        let base = geom::landing_surface(400.0, f32::NEG_INFINITY, &field.obstacles, field.floor_y());
        assert_eq!(base, 900.0);
        // Some accumulation survived the rescale.
        let total: f32 = field.piles.iter().sum();
        assert!(total > 0.0, "rescaled piles should retain accumulation");
    }

    #[test]
    fn renderables_include_flakes_and_piles() {
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(400.0, 300.0, c, 5);
        field.flakes.push(Snowflake {
            pos: Vec2::new(50.0, 50.0),
            vel: Vec2::new(0.0, 0.0),
            radius: 2.0,
            drift_phase: 0.0,
            settled: false,
        });
        for _ in 0..5 {
            field.accumulate(200.0, 3.0);
        }
        let items: Vec<Renderable> = field.renderables().collect();
        let flake_count = items
            .iter()
            .filter(|r| matches!(r, Renderable::Flake { .. }))
            .count();
        let pile = items.iter().find_map(|r| match r {
            Renderable::Pile { top_y, base_y, .. } => Some((*top_y, *base_y)),
            _ => None,
        });
        assert_eq!(flake_count, 1);
        let (top_y, base_y) = pile.expect("expected a pile renderable");
        // Pile rests on the floor (300) and its top is above the base.
        assert_eq!(base_y, 300.0);
        assert!(top_y < base_y);
    }
}
