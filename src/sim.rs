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

/// Default low "dusting" cap for a pile, in pixels. Deliberately small so the
/// accumulation reads as a thin, non-distracting dusting rather than a
/// snowbank, while staying tall enough to interact with the cursor. This is the
/// conservative default for [`Config::dusting_cap`].
const DEFAULT_DUSTING_CAP: f32 = 6.0;

/// Default growth rate, in pixels per second, at which a bucket's pile creeps
/// toward [`Config::dusting_cap`] once its growth delay has elapsed. Kept low
/// so the dusting builds gradually and never pops in, but comfortably above the
/// default [`Config::melt_rate`] so accumulation can actually form and then
/// hover near the cap (melt only trims it back). Default for
/// [`Config::growth_rate`].
const DEFAULT_GROWTH_RATE: f32 = 3.0;

/// Default base growth delay, in seconds: the fixed part of the per-bucket wait
/// before a pile may start growing. The full delay also adds the time a flake
/// needs to fall from the top of the screen down to that bucket's surface (see
/// [`SnowField::growth_delay_for`]), so a pile never grows before falling snow
/// could plausibly have reached it. Default for [`Config::base_growth_delay`].
const DEFAULT_BASE_GROWTH_DELAY: f32 = 1.0;

/// Default outward push strength (pixels/second) used when a moving window
/// disperses the snow resting under it. Gentle by design: a window move should
/// nudge a little settled snow loose, not sweep the region clean. Default for
/// [`Config::dispersal_strength`].
const DEFAULT_DISPERSAL_STRENGTH: f32 = 60.0;

/// Fraction of a bucket's pile that a window-move dispersal knocks loose into
/// flakes. Low so dispersal is a subtle shedding rather than a full clear.
const DISPERSAL_SHED_FRACTION: f32 = 0.5;

/// Tunable parameters controlling how the snow looks and moves.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Target number of active (falling) flakes to maintain.
    pub density: usize,
    /// Base downward speed in pixels per second.
    pub fall_speed: f32,
    /// Horizontal wind amplitude in pixels per second (sinusoidal drift).
    pub wind: f32,
    /// Maximum pile height in pixels for any single accumulation bucket. The
    /// timer-driven growth never targets more than this; it is the hard clamp
    /// shared by growth and cursor/dispersal physics.
    pub max_pile: f32,
    /// Melt rate in pixels per second applied to every pile (slow decay keeps
    /// piles from permanently maxing out and bounds long-run memory/visuals).
    pub melt_rate: f32,
    /// Low "dusting" height, in pixels, that timer-driven growth creeps a pile
    /// toward. Kept well under `max_pile` so accumulation reads as a thin
    /// dusting rather than a snowbank. Dial this up for a heavier look.
    pub dusting_cap: f32,
    /// Speed, in pixels per second, at which a pile grows toward `dusting_cap`
    /// once its per-bucket growth delay has elapsed.
    pub growth_rate: f32,
    /// Fixed part of the per-bucket delay, in seconds, before a pile may begin
    /// growing. The time for a flake to fall from the top of the screen down to
    /// that bucket's surface is added on top (see
    /// [`SnowField::growth_delay_for`]).
    pub base_growth_delay: f32,
    /// Outward push strength (pixels/second) applied by [`SnowField::disperse_region`]
    /// when a window move sheds settled snow into drifting flakes.
    pub dispersal_strength: f32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            density: 300,
            fall_speed: 90.0,
            wind: 25.0,
            max_pile: 40.0,
            melt_rate: 1.5,
            dusting_cap: DEFAULT_DUSTING_CAP,
            growth_rate: DEFAULT_GROWTH_RATE,
            base_growth_delay: DEFAULT_BASE_GROWTH_DELAY,
            dispersal_strength: DEFAULT_DISPERSAL_STRENGTH,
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
    ///
    /// `left_top_y` and `right_top_y` carry the pile-surface y at the *centers*
    /// of the neighbouring buckets (clamped to this bucket's own `top_y` at the
    /// field edges, or where a neighbour is empty). They let the renderer
    /// interpolate a continuous, non-staircase top surface across bucket seams
    /// without owning the height model itself: `sim` remains the sole owner of
    /// pile heights, and this is purely read-only neighbour context.
    Pile {
        left: f32,
        right: f32,
        top_y: f32,
        base_y: f32,
        left_top_y: f32,
        right_top_y: f32,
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
    /// Per-bucket elapsed time, in seconds, since this bucket's current landing
    /// surface was established. Growth is gated on this reaching the bucket's
    /// computed [`growth_delay_for`](SnowField::growth_delay_for), so a pile
    /// never grows before a flake could plausibly have reached that surface.
    /// Reset to `0` whenever a bucket's surface moves (a window appears,
    /// disappears, or shifts over the column).
    growth_elapsed: Vec<f32>,
    /// The landing-surface y last seen for each bucket, used to detect when a
    /// bucket's surface changed so its growth timer can be reset.
    last_surface_y: Vec<f32>,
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
            growth_elapsed: vec![0.0; buckets],
            // NaN marks "no surface observed yet"; the first step establishes
            // each bucket's surface and resets its timer.
            last_surface_y: vec![f32::NAN; buckets],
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

    /// The configured gentle dispersal strength ([`Config::dispersal_strength`]).
    /// Exposed so the app can pass it straight to [`disperse_region`](Self::disperse_region)
    /// without owning a copy of the field's [`Config`].
    pub fn dispersal_strength(&self) -> f32 {
        self.cfg.dispersal_strength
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
            // Growth timers are per-bucket and surface-dependent; after a resize
            // the surfaces are recomputed from scratch, so start the timers
            // fresh rather than trying to rescale an abstract clock.
            self.growth_elapsed = vec![0.0; new_buckets];
            self.last_surface_y = vec![f32::NAN; new_buckets];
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

    /// Pile-surface y at the center of a neighbouring bucket, for the renderer
    /// to interpolate a continuous crest across seams. `neighbor` is the
    /// neighbour's index (`None` at a field edge). When the neighbour is off
    /// the field it falls back to this bucket's own `own_top_y` so edge seams
    /// stay flat; when the neighbour exists but holds no pile, its bare landing
    /// surface (its base) is returned so the crest slopes down to meet the
    /// surface instead of ending in a vertical cliff.
    fn neighbor_top_y(&self, _bucket: usize, neighbor: Option<usize>, own_top_y: f32) -> f32 {
        match neighbor {
            Some(n) if n < self.piles.len() => {
                let cx = self.bucket_center_x(n);
                let base =
                    geom::landing_surface(cx, f32::NEG_INFINITY, &self.obstacles, self.floor_y());
                base - self.piles[n]
            }
            _ => own_top_y,
        }
    }

    /// The bare landing surface (window top where covered, else floor) at the
    /// center of `bucket`, ignoring any accumulated pile. This is the single
    /// quantity used both to settle flakes onto a column and to place/render
    /// that column's pile, so the two can never disagree (point 1: a pile is
    /// always anchored on the same surface a flake would settle on, and never
    /// inside a window body).
    fn surface_of_bucket(&self, bucket: usize) -> f32 {
        let cx = self.bucket_center_x(bucket);
        geom::landing_surface(cx, f32::NEG_INFINITY, &self.obstacles, self.floor_y())
    }

    /// The per-bucket delay, in seconds, before a pile on `surface_y` may start
    /// growing: the base delay plus the time a flake needs to fall from the top
    /// of the screen (`y = 0`) down to that surface at `fall_speed`.
    ///
    /// This is the *fall distance to the surface* over the fall speed, not the
    /// covering window's own height, so it scales correctly across resolutions
    /// and with how far down a given window sits.
    fn growth_delay_for(&self, surface_y: f32) -> f32 {
        let fall_speed = self.cfg.fall_speed.max(1.0);
        let distance = surface_y.max(0.0); // distance from screen top (y = 0).
        self.cfg.base_growth_delay + distance / fall_speed
    }

    /// Advance the timer-driven dusting growth for every bucket by `dt`.
    ///
    /// Growth is decoupled from which flake landed where (point 2): the falling
    /// snow is the visual illusion, while piles creep up on a per-bucket clock.
    /// A bucket only begins growing once its elapsed time passes
    /// [`growth_delay_for`](Self::growth_delay_for) for its current surface, and
    /// a bucket whose surface moved (window appeared/disappeared/shifted) has
    /// its clock reset so it waits afresh for the new, possibly farther surface.
    fn grow_piles(&mut self, dt: f32) {
        let cap = self.cfg.dusting_cap.min(self.cfg.max_pile).max(0.0);
        let rate = self.cfg.growth_rate.max(0.0);
        for b in 0..self.piles.len() {
            let surface = self.surface_of_bucket(b);
            // Reset the timer when the surface changed meaningfully (or on the
            // first observation, where the stored value is NaN).
            let prev = self.last_surface_y[b];
            if !(prev == surface) {
                self.growth_elapsed[b] = 0.0;
                self.last_surface_y[b] = surface;
            }
            self.growth_elapsed[b] += dt;

            if self.growth_elapsed[b] < self.growth_delay_for(surface) {
                continue;
            }
            if self.piles[b] < cap {
                self.piles[b] = (self.piles[b] + rate * dt).min(cap);
            }
        }
    }

    /// Advance the simulation by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        self.time += dt;
        self.maintain_density();

        let floor = self.floor_y();
        let wind = self.cfg.wind;
        let time = self.time;

        // Move flakes and retire any that reach their column's pile surface.
        // Point 2: a landed flake is simply removed (it is the moving illusion);
        // it no longer increments the pile. Piles grow on the timer below.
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
                // Point 1 (no fall-through): the settle surface must be the
                // SAME quantity the pile is placed/rendered on, namely the
                // topmost window covering this column (or the floor), raised by
                // the existing pile. Querying with `NEG_INFINITY` (not the live
                // `flake_y`) means a flake that steps slightly past a window top
                // in one frame still settles on that top instead of slipping
                // into the window body and falling through to the floor.
                let base =
                    geom::landing_surface(f.pos.x, f32::NEG_INFINITY, &self.obstacles, floor);
                let b = {
                    let i = (f.pos.x / BUCKET_PX).floor() as isize;
                    i.clamp(0, self.piles.len() as isize - 1) as usize
                };
                base - self.piles[b]
            };

            // Retire flakes that have reached the surface.
            f.pos.y + f.radius < surface
        });

        // Timer-driven dusting growth, decoupled from individual collisions.
        self.grow_piles(dt);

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
        // within the cursor radius, convert the pile entirely into outward-
        // flying flakes (a full clear, the long-standing cursor behavior).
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
                let speed = strength * falloff;
                let vel = Vec2::new(
                    (dx / d) * speed,
                    (dy / d) * speed - speed * 0.25,
                );
                Self::scatter_bucket(&mut spawned, &mut self.rng, Vec2::new(cx, surf_y), vel, 2);
                // Cursor sweeps the column clean.
                self.piles[b] = 0.0;
            }
        }
        self.flakes.extend(spawned);
    }

    /// Spawn `count` flakes carrying a pile's snow loose from `pos`, each flung
    /// with velocity `vel`. Shared by the cursor scatter and the window-move
    /// dispersal so both fling snow the same way; callers bake any upward puff
    /// bias into `vel`.
    fn scatter_bucket(
        out: &mut Vec<Snowflake>,
        rng: &mut fastrand::Rng,
        pos: Vec2,
        vel: Vec2,
        count: usize,
    ) {
        for _ in 0..count {
            out.push(Snowflake {
                pos,
                vel,
                radius: 2.0,
                drift_phase: rng.f32() * std::f32::consts::TAU,
                settled: false,
            });
        }
    }

    /// Lightly disperse settled snow across a monitor-local `region` when the
    /// window over it moves (point 5). Each affected bucket sheds a gentle
    /// fraction of its pile into outward-drifting flakes while the rest of the
    /// dusting stays put, so a window move leaves a soft scatter rather than a
    /// swept-clean strip.
    ///
    /// `region` is the window's new rectangle in this monitor's local pixels;
    /// every bucket whose center column falls within the region's horizontal
    /// span is nudged. `strength` scales the outward flake velocity (pixels per
    /// second); pass [`Config::dispersal_strength`] for the default gentle
    /// feel. This is independent of [`apply_cursor`](Self::apply_cursor), which
    /// is left unchanged.
    pub fn disperse_region(&mut self, region: Rect, strength: f32) {
        if strength <= 0.0 {
            return;
        }
        let center_x = (region.left as f32 + region.right as f32) * 0.5;
        let mut spawned: Vec<Snowflake> = Vec::new();
        for b in 0..self.piles.len() {
            if self.piles[b] <= 0.0 {
                continue;
            }
            let cx = self.bucket_center_x(b);
            if !region.covers_column(cx) {
                continue;
            }
            let surf_y = self.pile_surface_y(cx);
            // Push away from the region's center so snow drifts outward to the
            // sides of the moving window; columns at the exact center get a
            // small deterministic nudge so they still shed.
            let dir = cx - center_x;
            let ux = if dir.abs() < f32::EPSILON {
                if cx < center_x { -1.0 } else { 1.0 }
            } else {
                dir.signum()
            };
            // Gentle outward puff: sideways push with a slight lift.
            let vel = Vec2::new(ux * strength, -strength * 0.25);
            Self::scatter_bucket(&mut spawned, &mut self.rng, Vec2::new(cx, surf_y), vel, 1);
            // Shed only a fraction so the dusting is thinned, not cleared.
            self.piles[b] *= 1.0 - DISPERSAL_SHED_FRACTION;
            if self.piles[b] < 0.05 {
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
            let top_y = self.pile_surface_y(cx);
            Some(Renderable::Pile {
                left,
                right,
                top_y,
                base_y: base,
                left_top_y: self.neighbor_top_y(b, b.checked_sub(1), top_y),
                right_top_y: self.neighbor_top_y(b, Some(b + 1), top_y),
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

        // Step well past the flake's landing AND past this surface's growth
        // delay. Growth is now timer-driven (not per-flake), so we must keep
        // the clock running after the flake retires for the dusting to build;
        // 200 * 0.05 = 10s comfortably exceeds the ~4.3s delay at y=300.
        for _ in 0..200 {
            field.step(0.05);
        }
        assert_eq!(field.active_count(), 0, "flake should have settled");
        // Growth is now timer-driven rather than per-flake, but over the ~10s
        // simulated here (> the ~4.3s delay for a surface at y=300) the covered
        // column's dusting has begun to build.
        assert!(field.pile_height_at(400.0) > 0.0);
        // The settling surface and the pile's base are the same quantity: the
        // window top (y = 300), never the floor (600) and never inside the body.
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
        // Keep the clock running past the floor surface's growth delay
        // (~7.7s at y=600); 400 * 0.05 = 20s is well beyond it.
        for _ in 0..400 {
            field.step(0.05);
        }
        assert_eq!(field.active_count(), 0, "flake should have settled");
        let base = geom::landing_surface(400.0, f32::NEG_INFINITY, &field.obstacles, 600.0);
        assert_eq!(base, 600.0, "gap column must land on the floor y");
        // Timer-driven growth: over the ~20s simulated here (> the ~7.7s delay
        // for a floor surface at y=600) the gap column's dusting has started.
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
    fn covered_column_settles_at_window_top_not_inside_body() {
        // Point 1: a flake above a window top settles on that top, and the
        // settle surface equals the pile's render base (never inside the body).
        let mut c = cfg();
        c.wind = 0.0;
        c.density = 0;
        let mut field = SnowField::new_seeded(400.0, 600.0, c, 21);
        // Window body spans y in [300, 600); its top edge is y = 300.
        field.set_obstacles(vec![Rect::new(0, 300, 400, 600)]);
        field.flakes.push(Snowflake {
            pos: Vec2::new(200.0, 0.0),
            vel: Vec2::new(0.0, 90.0),
            radius: 0.0,
            drift_phase: 0.0,
            settled: false,
        });
        let mut settle_y = None;
        for _ in 0..400 {
            field.step(0.05);
            if field.active_count() == 0 {
                break;
            }
            settle_y = Some(field.flakes[0].pos.y);
        }
        assert_eq!(field.active_count(), 0, "flake should have settled");
        // The last in-flight y the flake reached was at/above the window top,
        // never down inside the body (y would have exceeded 300 only once it
        // was retired exactly at the surface).
        let last = settle_y.expect("flake moved before settling");
        assert!(
            last <= 300.0 + 1e-3,
            "flake should never descend into the window body (last y = {last})"
        );
        // Settle surface == pile base == the window top.
        let base = geom::landing_surface(200.0, f32::NEG_INFINITY, &field.obstacles, 600.0);
        assert_eq!(base, 300.0);
    }

    #[test]
    fn piles_grow_only_after_the_per_surface_delay() {
        // Point 2: a bucket's pile stays at 0 until 1.0s + distance/fall_speed
        // has elapsed, then grows; and a farther (lower) surface starts later.
        let mut c = cfg();
        c.density = 0; // no spawning; isolate the timer-driven growth.
        c.melt_rate = 0.0;
        c.fall_speed = 100.0;
        c.base_growth_delay = 1.0;
        c.growth_rate = 1.0;
        // High surface at x=50 (window top y=100) and the bare floor (y=500) at
        // x=350. Delays: high = 1.0 + 100/100 = 2.0s; floor = 1.0 + 500/100 = 6.0s.
        let mut field = SnowField::new_seeded(400.0, 500.0, c, 31);
        field.set_obstacles(vec![Rect::new(0, 100, 100, 500)]);

        // Just before the high surface's 2.0s delay: still nothing.
        field.step(1.9);
        assert_eq!(field.pile_height_at(50.0), 0.0, "high surface not started yet");
        assert_eq!(field.pile_height_at(350.0), 0.0, "floor not started yet");

        // Cross the high-surface delay but stay under the floor delay.
        field.step(0.5); // elapsed = 2.4s
        let high = field.pile_height_at(50.0);
        let floor = field.pile_height_at(350.0);
        assert!(high > 0.0, "high (nearer) surface should have begun growing");
        assert_eq!(floor, 0.0, "farther floor surface should start later");

        // Cross the floor delay too; now both grow, high still ahead.
        field.step(4.0); // elapsed = 6.4s
        let high2 = field.pile_height_at(50.0);
        let floor2 = field.pile_height_at(350.0);
        assert!(floor2 > 0.0, "floor surface should have begun growing");
        assert!(
            high2 > floor2,
            "nearer surface that started earlier should be taller ({high2} vs {floor2})"
        );
    }

    #[test]
    fn timer_growth_is_capped_at_the_dusting_cap() {
        // Point 2: growth never exceeds the low dusting cap.
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        c.fall_speed = 100.0;
        c.base_growth_delay = 0.0;
        c.dusting_cap = 4.0;
        c.growth_rate = 100.0; // fast so it would blow past the cap if unclamped.
        let mut field = SnowField::new_seeded(200.0, 100.0, c, 41);
        field.set_obstacles(vec![]);
        for _ in 0..200 {
            field.step(0.1);
        }
        let h = field.pile_height_at(100.0);
        assert!(
            (h - 4.0).abs() < 1e-3,
            "pile must saturate at the dusting cap, got {h}"
        );
    }

    #[test]
    fn surface_change_resets_a_buckets_growth_timer() {
        // Point 2: when a bucket's surface changes (window appears), its growth
        // clock restarts so it waits afresh for the new, farther surface.
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        c.fall_speed = 100.0;
        c.base_growth_delay = 1.0;
        c.growth_rate = 1.0;
        let mut field = SnowField::new_seeded(200.0, 500.0, c, 51);
        // Start with a high surface (window top y=100): delay = 2.0s.
        field.set_obstacles(vec![Rect::new(0, 100, 200, 500)]);
        field.step(3.0);
        assert!(field.pile_height_at(100.0) > 0.0, "grew on the high surface");

        // Window disappears: surface drops to the floor (y=500, delay 6.0s) and
        // the timer resets, so a short step right after must not grow further.
        field.set_obstacles(vec![]);
        let before = field.pile_height_at(100.0);
        field.step(0.5);
        assert_eq!(
            field.pile_height_at(100.0),
            before,
            "surface change should reset the timer; no immediate growth"
        );
    }

    #[test]
    fn disperse_region_thins_affected_buckets_only() {
        // Point 5: a window move sheds a gentle amount of pile into flakes
        // across the moved region, leaving buckets outside it untouched.
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(1000.0, 400.0, c, 61);
        field.set_obstacles(vec![]);
        // Build dusting inside the region (x around 200) and outside (x=900).
        for _ in 0..10 {
            field.accumulate(180.0, 3.0);
            field.accumulate(220.0, 3.0);
            field.accumulate(900.0, 3.0);
        }
        let inside_a = field.pile_height_at(180.0);
        let inside_b = field.pile_height_at(220.0);
        let outside = field.pile_height_at(900.0);
        assert!(inside_a > 0.0 && inside_b > 0.0 && outside > 0.0);

        // A window occupying x in [100, 300) moved here.
        field.disperse_region(Rect::new(100, 0, 300, 400), field.cfg.dispersal_strength);

        assert!(
            field.pile_height_at(180.0) < inside_a,
            "dispersed bucket should be thinned"
        );
        assert!(
            field.pile_height_at(220.0) < inside_b,
            "dispersed bucket should be thinned"
        );
        // Gentle, not a full clear: some dusting remains.
        assert!(
            field.pile_height_at(180.0) > 0.0,
            "dispersal should be gentle, not a full clear"
        );
        assert_eq!(
            field.pile_height_at(900.0),
            outside,
            "buckets outside the region must be untouched"
        );
        assert!(
            field.active_count() > 0,
            "dispersal should produce moving flakes"
        );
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
