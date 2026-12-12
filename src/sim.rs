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
/// so the dusting builds gradually and never pops in. Passive melt defaults off
/// (see [`DEFAULT_MELT_RATE`]), so a formed dusting persists at its cap until
/// actively removed by the cursor or a window move rather than being trimmed
/// back. Default for [`Config::growth_rate`].
const DEFAULT_GROWTH_RATE: f32 = 3.0;

/// Default passive melt rate, in pixels per second. Zero by default so a formed
/// pile PERSISTS at its cap and gathers like settled snow, rather than slowly
/// decaying once active snowfall moves off its column. Removal is left entirely
/// to the cursor ([`SnowField::apply_cursor`]) and window-move dispersal
/// ([`SnowField::disperse_region`]); [`Config::dusting_cap`] still bounds how
/// tall a pile can grow. Kept as a tunable so a user can dial in a slow melt by
/// raising [`Config::melt_rate`] above zero. Default for [`Config::melt_rate`].
const DEFAULT_MELT_RATE: f32 = 0.0;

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

/// Historical fraction of a bucket's pile that a window-move dispersal used to
/// knock loose while leaving the rest in place. Retained as a named reference
/// constant for callers and tests, but a window MOVE now removes the covered
/// region's pile in full and atomically (see [`SnowField::disperse_region`]):
/// leaving any fraction behind caused the Issue 1 "hang -> drop -> scatter"
/// staccato, because the leftover block would hang on the stale obstacle and
/// then free-fall on the next rescan.
const DISPERSAL_SHED_FRACTION: f32 = 0.5;

/// Margin, in pixels, above the top of the screen (`y = 0`) past which a flake
/// is culled. A window-move dispersal flings some snow gently upward; those
/// flakes keep their negative `vel.y` and would otherwise fly off the top of
/// the screen and live forever, permanently occupying active-flake slots and
/// starving [`SnowField::maintain_density`] so snowfall halts. Culling them
/// once they rise this far above the top frees those slots so falling snow
/// resumes and continues indefinitely, while leaving the brief upward scatter
/// visible on screen.
const TOP_CULL_MARGIN_PX: f32 = 20.0;

/// Downward gravitational acceleration, in pixels per second squared, applied
/// to every active flake each step. This is the fix for the "infinite upwards
/// flinging": before it, `step` only ever rewrote `vel.x` from the wind and
/// never touched `vel.y`, so any upward velocity handed to a flake by
/// [`SnowField::apply_cursor`] or [`SnowField::disperse_region`] persisted
/// forever and the flake rose until it was culled off the top of the screen.
/// With gravity, an upward-flung flake decelerates, arcs over, and falls back
/// down: a brief disperse instead of permanent ascent. Tuned together with
/// [`MAX_FALL_SPEED_SCALE`] so steady-state falling snow still looks like it
/// did before (a flake started at its spawn speed reaches the terminal clamp
/// almost immediately and keeps falling at essentially the same rate).
const GRAVITY: f32 = 600.0;

/// Terminal downward speed, as a multiple of [`Config::fall_speed`], that
/// gravity accelerates a flake toward but never past. Flakes spawn falling at
/// up to ~`1.2 * (0.75 + radius/4)` times `fall_speed` (the largest flakes a
/// touch faster than `fall_speed`), so this headroom keeps normal snowfall at
/// its original pace rather than letting gravity drag every flake down to a new
/// faster terminal velocity. It only bounds how fast a flake may fall; the
/// upward puff from the cursor or a window move is still fully reversed by
/// [`GRAVITY`] on the way up.
///
/// Chosen to match the average spawn fall speed of the old no-gravity model
/// (`fall_speed * ~1.3`, from the size/jitter factors in [`SnowField::spawn_one`]),
/// so the steady-state look of normal snowfall is essentially unchanged.
const MAX_FALL_SPEED_SCALE: f32 = 1.3;

/// Shoulder width, in buckets, over which a window-top pile's RENDERED crest
/// tapers down toward the window-top surface as it approaches each edge of the
/// window's covered span (Issue 3). This is a look knob, not a physics change:
/// the stored pile heights in [`SnowField::piles`] are untouched (persistence,
/// cap, cursor and dispersal logic keep operating on the real heights). The
/// taper only shapes the `top_y` exposed through [`Renderable::Pile`] so the
/// outermost covered buckets read as a soft, rounded settled-snow shoulder
/// instead of a flat-topped vertical cliff at the window edge. Widen this for a
/// longer, more gradual shoulder; set it to `0.0` to disable the shoulder and
/// render a flat crest right up to the edge.
const EDGE_SHOULDER_BUCKETS: f32 = 3.0;

/// Fraction of a pile's full height that its RENDERED crest tapers down to at
/// the outermost covered bucket, right at a window edge (Issue 3). `0.0` brings
/// the shoulder all the way down to the window-top surface at the edge; a small
/// positive value (e.g. `0.15`) leaves a rounded lip of snow at the very edge.
/// Kept strictly in `[0.0, 1.0]`; values outside that are clamped. This is a
/// companion look knob to [`EDGE_SHOULDER_BUCKETS`] and, like it, never changes
/// the stored pile heights, only the exposed `top_y`.
const EDGE_SHOULDER_MIN_FRACTION: f32 = 0.0;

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
    /// Passive melt rate in pixels per second applied to every pile each step.
    /// Defaults to `0.0` (see [`DEFAULT_MELT_RATE`]) so piles PERSIST at their
    /// cap and gather like settled snow; removal is then only via the cursor
    /// ([`SnowField::apply_cursor`]) or a window move
    /// ([`SnowField::disperse_region`]). Raise this above zero to re-enable a
    /// slow decay; the melt step in [`SnowField::step`] is guarded on
    /// `melt_rate > 0.0`, so the field stays a functional tunable knob.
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
            melt_rate: DEFAULT_MELT_RATE,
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
    /// Whether the field is actively producing snow during the current step
    /// (`cfg.density > 0` and `dt > 0`). Growth is gated on this: a field that
    /// is not snowing never grows a pile. A monitor paused on a maximized
    /// window and the tray-off path are not stepped at all, so this also stays
    /// stale-safe (growth only runs inside `step`).
    snowing: bool,
    /// Per-bucket evidence that a falling (not-yet-settled) flake passed
    /// through the column this step. Recomputed every step; a bucket may only
    /// grow when a flake is actually falling in its column, so piles never
    /// build in columns where no snow is coming down.
    falling_in_bucket: Vec<bool>,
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
            snowing: false,
            falling_in_bucket: vec![false; buckets],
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

    /// Test helper: deterministically mark that falling snow is passing through
    /// the column at `x` for the current step, so growth gating (Issue C) can
    /// be exercised without relying on the random spawn landing in a specific
    /// bucket. Must be followed by `grow_piles` (or `step`) to take effect; a
    /// real `step` clears this at its start, so tests that need it drive growth
    /// via `grow_piles` directly after seeding both the flag and `snowing`.
    #[cfg(test)]
    fn mark_falling_at(&mut self, x: f32) {
        let b = self.bucket_of(x);
        self.falling_in_bucket[b] = true;
    }

    /// Test helper: advance only the timer-driven growth by `dt`, as if snow
    /// were actively falling in the given columns. Isolates the growth clock
    /// from the random flake spawn so the per-surface delay can be asserted
    /// precisely while still honouring the Issue C active-snowfall gate.
    #[cfg(test)]
    fn grow_with_snow_at(&mut self, dt: f32, columns: &[f32]) {
        self.snowing = true;
        for b in self.falling_in_bucket.iter_mut() {
            *b = false;
        }
        for &x in columns {
            self.mark_falling_at(x);
        }
        self.grow_piles(dt);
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
            self.falling_in_bucket = vec![false; new_buckets];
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
    /// to interpolate a continuous crest across seams. `bucket` is this
    /// bucket's index and `neighbor` is the neighbour's index (`None` at a
    /// field edge).
    ///
    /// Smoothing is only valid between two piles resting on the *same* landing
    /// surface. Interpolating toward a neighbour on a different surface (a
    /// window top next to the far-below desktop floor) or toward an empty
    /// neighbour would drag the crest down across that discontinuity, producing
    /// the spurious slope/tendril that appears to attach to the window edge and
    /// extend past it. So the rule is:
    ///
    /// - neighbour off the field => return `own_top_y` (flat edge seam);
    /// - neighbour on a *different* bare landing surface than this bucket =>
    ///   return `own_top_y` (break smoothing exactly at the discontinuity so
    ///   the crest stays a clean flat strip and never slopes into or past the
    ///   adjacent column);
    /// - neighbour with no pile (height <= 0) => return `own_top_y` (nothing to
    ///   smooth toward);
    /// - neighbour on the *same* surface *with* a pile => return its actual
    ///   pile-surface y so same-surface piles still join smoothly.
    fn neighbor_top_y(&self, bucket: usize, neighbor: Option<usize>, own_top_y: f32) -> f32 {
        match neighbor {
            Some(n) if n < self.piles.len() => {
                let own_surface = self.surface_of_bucket(bucket);
                let neighbor_surface = self.surface_of_bucket(n);
                // Break smoothing at a surface discontinuity or where the
                // neighbour holds no pile: keep the crest flat here. This is the
                // no-tendril guarantee (Issue A) and it is preserved verbatim:
                // across a window edge the crest never slopes toward the
                // far-below floor, so the shoulder stays contained inside the
                // span.
                if neighbor_surface != own_surface || self.piles[n] <= 0.0 {
                    return own_top_y;
                }
                // Same surface with a pile: hand back the neighbour's
                // SHOULDER-ADJUSTED crest so the rounded taper is self-
                // consistent across the seam (Issue 3). Within a window span the
                // neighbour is itself tapered near the edge, so interpolating
                // toward its shoulder-adjusted top keeps the rounded falloff
                // smooth rather than reintroducing the untapered full height.
                self.shoulder_adjusted_top_y(n)
            }
            _ => own_top_y,
        }
    }

    /// Number of buckets from `bucket` to the nearest edge of the contiguous
    /// run of buckets sharing its landing surface, counting outward in the
    /// cheaper direction. The outermost bucket of a covered span returns `0`
    /// (it sits right at an edge); an interior bucket returns how many buckets
    /// lie between it and the closest edge. A field-edge bucket counts the
    /// field boundary as an edge too.
    ///
    /// Used only to shape the RENDERED shoulder (Issue 3); it reads
    /// [`surface_of_bucket`](Self::surface_of_bucket), so the run it measures is
    /// exactly the window's covered horizontal span (a different surface on
    /// either side is the span boundary).
    fn edge_distance_buckets(&self, bucket: usize) -> usize {
        let own_surface = self.surface_of_bucket(bucket);
        let len = self.piles.len();

        // Distance to the left boundary (a differing surface or the field edge).
        let mut left = 0usize;
        let mut i = bucket;
        while i > 0 && self.surface_of_bucket(i - 1) == own_surface {
            left += 1;
            i -= 1;
        }

        // Distance to the right boundary.
        let mut right = 0usize;
        let mut j = bucket;
        while j + 1 < len && self.surface_of_bucket(j + 1) == own_surface {
            right += 1;
            j += 1;
        }

        left.min(right)
    }

    /// The RENDER-SURFACE-adjusted exposed `top_y` for `bucket`: the pile's
    /// crest after the edge shoulder (Issue 3) is applied.
    ///
    /// For a bucket resting on the bare floor (a continuous surface) this is
    /// exactly [`pile_surface_y`](Self::pile_surface_y) with no shoulder: the
    /// floor has no window edge to round off. For a bucket covered by a window
    /// (a raised surface), the crest tapers DOWN toward the window-top surface
    /// over the last [`EDGE_SHOULDER_BUCKETS`] buckets near each edge, using a
    /// smoothstep (rounded) falloff so the shoulder reads as settled snow rather
    /// than a linear ramp. The taper only lowers the crest within the covered
    /// span: it is bounded to `[surface, surface - pile_height]`, so it never
    /// drops below the window-top surface and never rises above the untapered
    /// crest, and it is never computed for an uncovered column, so it can never
    /// slope onto the adjacent desktop bucket (no tendril).
    ///
    /// The stored `self.piles[bucket]` height is never modified here; this is a
    /// pure read-side shaping of the exposed surface, so persistence, the
    /// dusting cap, the cursor scatter and the window-move dispersal all keep
    /// operating on the real accumulated heights.
    fn shoulder_adjusted_top_y(&self, bucket: usize) -> f32 {
        let surface = self.surface_of_bucket(bucket);
        let height = self.piles[bucket];
        let full_top = surface - height;

        // No shoulder on the continuous bare floor, with no pile, or when the
        // knob disables it: expose the untapered crest.
        if EDGE_SHOULDER_BUCKETS <= 0.0 || height <= 0.0 || surface >= self.floor_y() {
            return full_top;
        }

        let dist = self.edge_distance_buckets(bucket) as f32;
        if dist >= EDGE_SHOULDER_BUCKETS {
            return full_top; // interior bucket: full, untapered height.
        }

        // Rounded (smoothstep) ease from the edge inward: `t` is 0 at the
        // outermost covered bucket and 1 once we are EDGE_SHOULDER_BUCKETS in.
        let t = (dist / EDGE_SHOULDER_BUCKETS).clamp(0.0, 1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        let min_fraction = EDGE_SHOULDER_MIN_FRACTION.clamp(0.0, 1.0);
        // Crest height fraction grows from `min_fraction` at the edge to the
        // full `1.0` at the inner end of the shoulder band.
        let fraction = min_fraction + (1.0 - min_fraction) * eased;
        let shaped_height = height * fraction;
        // Bounded within the span: never below the surface, never above the
        // untapered crest.
        surface - shaped_height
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

            // Gate growth on active snowfall: the field must be snowing AND a
            // flake must actually be falling through this column this step.
            // This keeps piles from building when it is not snowing or in
            // columns where no snow is coming down, on top of the existing
            // per-surface delay (snow must have had time to reach the surface).
            if !self.snowing || !self.falling_in_bucket[b] {
                continue;
            }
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
        // The field is actively producing snow this step only when there is a
        // positive density target to maintain. Growth is gated on this.
        self.snowing = self.cfg.density > 0;
        self.maintain_density();

        let floor = self.floor_y();
        let wind = self.cfg.wind;
        let time = self.time;
        // Terminal downward speed gravity accelerates toward but never past, so
        // normal falling snow keeps its original pace while an upward-flung
        // flake is still pulled back down (see GRAVITY / MAX_FALL_SPEED_SCALE).
        let max_fall_speed = self.cfg.fall_speed.max(0.0) * MAX_FALL_SPEED_SCALE;

        // Reset the per-bucket falling-snow evidence for this step; it is
        // repopulated as flakes move through their columns below.
        for b in self.falling_in_bucket.iter_mut() {
            *b = false;
        }

        // Move flakes and retire any that reach their column's pile surface.
        // Point 2: a landed flake is simply removed (it is the moving illusion);
        // it no longer increments the pile. Piles grow on the timer below.
        //
        // Borrow note: the closure needs `&mut self.falling_in_bucket` while
        // `retain_mut` holds `&mut self.flakes`, so take local references to the
        // fields it touches up front to avoid borrowing all of `self`.
        let width = self.width;
        let obstacles = &self.obstacles;
        let piles = &self.piles;
        let bucket_len = piles.len();
        let falling_in_bucket = &mut self.falling_in_bucket;
        self.flakes.retain_mut(|f| {
            // Sinusoidal horizontal drift (wind) plus steady fall.
            f.vel.x = wind * (time * 0.8 + f.drift_phase).sin();
            // Gravity pulls vel.y downward every step and is clamped to a
            // terminal fall speed. This reverses any upward velocity an
            // apply_cursor / disperse_region puff gave the flake (so it arcs
            // over and comes back down instead of rising forever), while the
            // clamp keeps normal falling snow at its spawned pace.
            f.vel.y = (f.vel.y + GRAVITY * dt).min(max_fall_speed);
            f.pos.x += f.vel.x * dt;
            f.pos.y += f.vel.y * dt;

            // Keep flakes within the horizontal bounds by wrapping softly.
            if f.pos.x < 0.0 {
                f.pos.x = 0.0;
            } else if f.pos.x > width {
                f.pos.x = width;
            }

            // Cull flakes that have risen above the top of the screen (Issue B):
            // a window-move dispersal flings some snow gently upward, and those
            // flakes keep their negative `vel.y` forever. Without this they fly
            // off the top, never settle, and permanently occupy active slots so
            // `maintain_density` stops spawning falling snow. Retiring them once
            // off-screen-top frees those slots so snowfall resumes.
            if f.pos.y + f.radius < -TOP_CULL_MARGIN_PX {
                return false;
            }

            let b = {
                let i = (f.pos.x / BUCKET_PX).floor() as isize;
                i.clamp(0, bucket_len as isize - 1) as usize
            };

            let surface = {
                // Point 1 (no fall-through): the settle surface must be the
                // SAME quantity the pile is placed/rendered on, namely the
                // topmost window covering this column (or the floor), raised by
                // the existing pile. Querying with `NEG_INFINITY` (not the live
                // `flake_y`) means a flake that steps slightly past a window top
                // in one frame still settles on that top instead of slipping
                // into the window body and falling through to the floor.
                let base = geom::landing_surface(f.pos.x, f32::NEG_INFINITY, obstacles, floor);
                base - piles[b]
            };

            let keep = f.pos.y + f.radius < surface;
            if keep {
                // Record that a flake is actively falling through this column
                // this step (above its pile surface). Only such columns are
                // allowed to grow, so piles never build where no snow falls.
                falling_in_bucket[b] = true;
            }
            // Retire flakes that have reached the surface.
            keep
        });

        // Timer-driven dusting growth, gated on active snowfall (Issue C).
        self.grow_piles(dt);

        // Optional passive melt. Off by default (melt_rate = 0.0) so piles
        // persist at their cap and gather like settled snow; guarded so a
        // user-set positive melt_rate still slowly decays every pile.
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

    /// Disperse the settled snow across a monitor-local `region` when the
    /// window over it moves (point 5). Each affected bucket spawns a gentle
    /// outward-drifting flake AND has its pile fully removed in the SAME call,
    /// so a window move leaves one soft scatter with no leftover block.
    ///
    /// # Why full, atomic removal (Issue 1)
    ///
    /// The overlay only rescans window rects a few times per second
    /// (`app::RESCAN_INTERVAL`). During a drag the stale rect is still fed as an
    /// obstacle, so the pile hangs where the window used to be; on the next
    /// rescan the obstacle for that span vanishes and, if any pile remained, the
    /// block would free-fall toward the floor a frame before the scatter was
    /// visible. That produced the staccato "hang -> drop -> scatter". Removing
    /// the moved region's pile fully and atomically in the same step dispersal
    /// fires means there is nothing left to hang or free-fall as a block: the
    /// region is at height `0` the instant the move is detected, so the only
    /// visible result is the one gentle scatter.
    ///
    /// The scatter velocity is unchanged (outward `strength` with the small
    /// upward puff), keeping the gentle "lightly disperse" feel; only the
    /// leftover fraction is dropped. Buckets OUTSIDE the region are untouched.
    ///
    /// `region` is the window's new rectangle in this monitor's local pixels;
    /// every bucket whose center column falls within the region's horizontal
    /// span is dispersed. `strength` scales the outward flake velocity (pixels
    /// per second); pass [`Config::dispersal_strength`] for the default gentle
    /// feel. This is independent of [`apply_cursor`](Self::apply_cursor), which
    /// already fully clears its radius and is left unchanged.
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
            // Gentle outward puff: sideways push with a slight lift. Unchanged
            // so the visible scatter stays soft (DISPERSAL_SHED_FRACTION is
            // retained as a named reference constant for callers/tests even
            // though a move now removes the whole pile).
            let _shed = DISPERSAL_SHED_FRACTION;
            let vel = Vec2::new(ux * strength, -strength * 0.25);
            Self::scatter_bucket(&mut spawned, &mut self.rng, Vec2::new(cx, surf_y), vel, 1);
            // Atomic full removal: the moved region ends at height 0 so nothing
            // is left to hang on the stale obstacle or free-fall as a block on
            // the next rescan (Issue 1). The scatter above is the only motion.
            self.piles[b] = 0.0;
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
            // Expose the shoulder-adjusted crest (Issue 3): within a window's
            // covered span the outermost buckets taper down to a rounded
            // shoulder, while bare-floor and interior buckets keep full height.
            // Neighbour context is derived from the same shoulder-adjusted
            // surface so the rendered crest is self-consistent, with the
            // cross-surface break at the edge still preserved by neighbor_top_y.
            let top_y = self.shoulder_adjusted_top_y(b);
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
        // Growth is now gated on active snowfall (Issue C): with density = 0 the
        // field is not snowing, so `step` alone no longer grows the pile. Drive
        // the growth clock as if snow were falling in this column to confirm the
        // covered column accumulates once its per-surface delay elapses.
        assert_eq!(
            field.pile_height_at(400.0),
            0.0,
            "no growth while not snowing (density = 0)"
        );
        for _ in 0..200 {
            field.grow_with_snow_at(0.05, &[400.0]);
        }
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
        // Keep the clock running; 400 * 0.05 = 20s well past the floor's
        // ~7.7s delay at y=600.
        for _ in 0..400 {
            field.step(0.05);
        }
        assert_eq!(field.active_count(), 0, "flake should have settled");
        let base = geom::landing_surface(400.0, f32::NEG_INFINITY, &field.obstacles, 600.0);
        assert_eq!(base, 600.0, "gap column must land on the floor y");
        // Growth is gated on active snowfall (Issue C): density = 0 means the
        // field is not snowing, so the gap column does not grow on its own.
        // Drive growth as if snow were falling here to confirm the floor column
        // accumulates once its per-surface delay elapses.
        assert_eq!(
            field.pile_height_at(400.0),
            0.0,
            "no growth while not snowing (density = 0)"
        );
        for _ in 0..400 {
            field.grow_with_snow_at(0.05, &[400.0]);
        }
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
        //
        // Threshold lowered from 120 after gravity was added to `step`: gravity
        // accelerates every flake toward the terminal fall speed, so the slower
        // flakes that used to dawdle now fall at roughly the average rate. With
        // this test's deliberately large dt (0.1s) that means more flakes reach
        // the floor within a single step, so the per-step trough is deeper. The
        // population is still healthy and self-replenishing (it holds around
        // half the target and never drains toward zero), which is what this
        // assertion guards.
        assert!(
            min_seen >= 55,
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

        // Growth is gated on active snowfall (Issue C), so drive the growth
        // clock with `grow_with_snow_at` (density = 0 keeps the random spawn out
        // of the picture) feeding falling snow into both target columns. This
        // isolates the per-surface delay timing while honouring the new gate.
        let columns = [50.0, 350.0];

        // Just before the high surface's 2.0s delay: still nothing.
        field.grow_with_snow_at(1.9, &columns);
        assert_eq!(field.pile_height_at(50.0), 0.0, "high surface not started yet");
        assert_eq!(field.pile_height_at(350.0), 0.0, "floor not started yet");

        // Cross the high-surface delay but stay under the floor delay.
        field.grow_with_snow_at(0.5, &columns); // elapsed = 2.4s
        let high = field.pile_height_at(50.0);
        let floor = field.pile_height_at(350.0);
        assert!(high > 0.0, "high (nearer) surface should have begun growing");
        assert_eq!(floor, 0.0, "farther floor surface should start later");

        // Cross the floor delay too; now both grow, high still ahead.
        field.grow_with_snow_at(4.0, &columns); // elapsed = 6.4s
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
        // Growth is gated on active snowfall (Issue C): drive the growth clock
        // as if snow were falling in this column (density = 0 keeps the random
        // spawn out of it) so the cap behaviour is tested in isolation.
        for _ in 0..200 {
            field.grow_with_snow_at(0.1, &[100.0]);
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
        // Start with a high surface (window top y=100): delay = 2.0s. Growth is
        // gated on active snowfall (Issue C), so feed falling snow into the
        // column via `grow_with_snow_at` (density = 0 keeps the random spawn
        // out) to isolate the surface-change timer reset.
        field.set_obstacles(vec![Rect::new(0, 100, 200, 500)]);
        field.grow_with_snow_at(3.0, &[100.0]);
        assert!(field.pile_height_at(100.0) > 0.0, "grew on the high surface");

        // Window disappears: surface drops to the floor (y=500, delay 6.0s) and
        // the timer resets, so a short step right after must not grow further.
        field.set_obstacles(vec![]);
        let before = field.pile_height_at(100.0);
        field.grow_with_snow_at(0.5, &[100.0]);
        assert_eq!(
            field.pile_height_at(100.0),
            before,
            "surface change should reset the timer; no immediate growth"
        );
    }

    #[test]
    fn disperse_region_thins_affected_buckets_only() {
        // Issue 1: a window MOVE fully clears its region's pile in a single
        // step (covered buckets go to 0.0) so nothing is left to hang on the
        // stale obstacle or free-fall as a block on the next rescan, which is
        // what produced the "hang -> drop -> scatter" staccato. This is a full
        // removal like the cursor path, but driven by a window move rather than
        // the pointer; the gentle outward scatter still fires. Buckets outside
        // the moved region stay untouched.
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

        // Covered buckets are fully removed in the same call (no leftover block).
        assert_eq!(
            field.pile_height_at(180.0),
            0.0,
            "a window move must fully clear its region's pile (no leftover to hang/drop)"
        );
        assert_eq!(
            field.pile_height_at(220.0),
            0.0,
            "a window move must fully clear its region's pile (no leftover to hang/drop)"
        );
        // Buckets outside the moved region are untouched.
        assert_eq!(
            field.pile_height_at(900.0),
            outside,
            "buckets outside the region must be untouched"
        );
        // The scatter still fires: the removed snow became moving flakes.
        assert!(
            field.active_count() > 0,
            "dispersal should produce moving flakes"
        );
    }

    #[test]
    fn disperse_region_fully_removes_covered_buckets_atomically() {
        // Acceptance (a)+(b): after disperse_region returns, EVERY bucket whose
        // center column the region covers is at height 0.0 (atomic full removal
        // in the same call, so there is no leftover block that could later hang
        // on a stale obstacle or free-fall), while buckets outside the region
        // are unchanged, and the gentle outward scatter still spawns flakes.
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(1000.0, 400.0, c, 62);
        field.set_obstacles(vec![]);
        // Fill a run of columns spanning the whole region plus one just outside.
        let inside = [120.0, 160.0, 200.0, 240.0, 280.0];
        for _ in 0..10 {
            for &x in &inside {
                field.accumulate(x, 3.0);
            }
            field.accumulate(340.0, 3.0); // just right of the region.
            field.accumulate(60.0, 3.0); // just left of the region.
        }
        for &x in &inside {
            assert!(field.pile_height_at(x) > 0.0);
        }
        let right_before = field.pile_height_at(340.0);
        let left_before = field.pile_height_at(60.0);
        let flakes_before = field.active_count();

        // Window occupying x in [100, 300) moves here.
        field.disperse_region(Rect::new(100, 0, 300, 400), field.cfg.dispersal_strength);

        // Every covered bucket is exactly 0.0.
        for &x in &inside {
            assert_eq!(
                field.pile_height_at(x),
                0.0,
                "covered bucket at x={x} must be fully removed"
            );
        }
        // Outside-region buckets untouched on both sides of the span.
        assert_eq!(
            field.pile_height_at(340.0),
            right_before,
            "bucket just right of the region must be untouched"
        );
        assert_eq!(
            field.pile_height_at(60.0),
            left_before,
            "bucket just left of the region must be untouched"
        );
        // Gentle visible scatter: active flake count increased.
        assert!(
            field.active_count() > flakes_before,
            "dispersal must spawn outward-moving flakes (gentle visible scatter)"
        );
    }

    #[test]
    fn disperse_region_scatters_flakes_outward_from_center() {
        // The scatter stays gentle and genuinely outward: flakes left of the
        // region center carry -x velocity and flakes to the right carry +x
        // velocity, with the small upward puff on top (negative vel.y). This
        // confirms the removal did not come at the cost of the soft outward
        // motion that makes the move read as a scatter.
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(1000.0, 400.0, c, 63);
        field.set_obstacles(vec![]);
        // Two piles symmetric about the region center (x=200): one left, one right.
        for _ in 0..10 {
            field.accumulate(140.0, 3.0);
            field.accumulate(260.0, 3.0);
        }
        field.disperse_region(Rect::new(100, 0, 300, 400), field.cfg.dispersal_strength);

        // Flakes near x=140 (left of center) go left; near x=260 go right.
        let left = field
            .flakes
            .iter()
            .find(|f| f.pos.x < 200.0)
            .expect("a flake left of center");
        let right = field
            .flakes
            .iter()
            .find(|f| f.pos.x > 200.0)
            .expect("a flake right of center");
        assert!(left.vel.x < 0.0, "left-of-center flake should drift left");
        assert!(right.vel.x > 0.0, "right-of-center flake should drift right");
        assert!(
            left.vel.y < 0.0 && right.vel.y < 0.0,
            "both carry the small upward puff"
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

    // --- Issue A: no cross-surface crest slope ---------------------------

    #[test]
    fn crest_does_not_slope_toward_a_different_surface_neighbour() {
        // A pile sitting on a window top must not slope its crest down toward an
        // adjacent empty desktop column (a different, far-below landing
        // surface). neighbor_top_y must return the pile's own top_y there, so
        // the rendered crest stays a flat strip and never extends past the edge.
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(400.0, 600.0, c, 71);
        // Window top at y = 200 covers x in [0, 200); x >= 200 is bare floor.
        field.set_obstacles(vec![Rect::new(0, 200, 200, 600)]);
        // Build a pile only on the covered side, in the last covered bucket.
        // Bucket width is 8px, so x = 196 is in the bucket just left of the
        // x = 200 window edge; x = 204 is the first floor bucket (empty).
        let edge_x = 196.0;
        for _ in 0..10 {
            field.accumulate(edge_x, 3.0);
        }
        let edge_bucket = field.bucket_of(edge_x);
        let own_top = field.pile_surface_y(edge_x);

        // Right neighbour is the empty floor column (different surface): the
        // crest context must clamp to the pile's own top_y, not slope down to
        // the floor far below.
        let right = field.neighbor_top_y(edge_bucket, Some(edge_bucket + 1), own_top);
        assert_eq!(
            right, own_top,
            "crest must stay flat at a surface discontinuity, not slope to the floor"
        );

        // Sanity: the empty floor neighbour's bare surface is far below the
        // window-top pile's surface, which is exactly the slope we refuse.
        let floor_surface = field.surface_of_bucket(edge_bucket + 1);
        assert!(
            floor_surface > own_top + 100.0,
            "floor neighbour really is a different, far-below surface"
        );
    }

    #[test]
    fn crest_interpolates_between_same_surface_piled_neighbours() {
        // Two neighbouring buckets on the SAME surface, both with piles, DO
        // share interpolated crest context so same-surface piles smooth
        // together (the behaviour we must keep).
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(400.0, 600.0, c, 72);
        field.set_obstacles(vec![]); // all floor: one continuous surface.
        // Different heights in two adjacent buckets (x = 100 and x = 108).
        for _ in 0..10 {
            field.accumulate(100.0, 3.0);
        }
        for _ in 0..4 {
            field.accumulate(108.0, 3.0);
        }
        let b = field.bucket_of(100.0);
        let nb = field.bucket_of(108.0);
        assert_eq!(nb, b + 1, "x=108 should be the next bucket over");
        let own_top = field.pile_surface_y(100.0);
        let neighbour_top = field.pile_surface_y(108.0);
        let right = field.neighbor_top_y(b, Some(nb), own_top);
        // On the same surface with a pile, we return the neighbour's actual
        // pile-surface y (not the flat own_top), so the crest can interpolate.
        assert_eq!(right, neighbour_top);
        assert_ne!(right, own_top, "same-surface piled neighbours should smooth");
    }

    #[test]
    fn empty_same_surface_neighbour_keeps_crest_flat() {
        // Even on the same surface, a neighbour with no pile gives nothing to
        // smooth toward, so the crest stays flat (returns own_top_y) rather than
        // sloping down to the bare surface.
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(400.0, 600.0, c, 73);
        field.set_obstacles(vec![]);
        for _ in 0..10 {
            field.accumulate(100.0, 3.0);
        }
        let b = field.bucket_of(100.0);
        let own_top = field.pile_surface_y(100.0);
        // Right neighbour (x=108) has no pile.
        assert_eq!(field.pile_height_at(108.0), 0.0);
        let right = field.neighbor_top_y(b, Some(b + 1), own_top);
        assert_eq!(right, own_top, "empty neighbour => flat crest, no down-slope");
    }

    // --- Issue 3: rounded edge shoulder contained within the window span -

    /// Build a field with a single window whose top edge sits at `top_y`,
    /// covering x in `[left, right)`, and fill a uniform pile of the given
    /// height across every covered bucket. Returns the field and the inclusive
    /// range of fully-covered bucket indices.
    fn field_with_uniform_covered_pile(
        width: f32,
        height: f32,
        win: Rect,
        pile_h: f32,
    ) -> (SnowField, usize, usize) {
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(width, height, c, 301);
        field.set_obstacles(vec![win]);
        // Fill a uniform pile on every bucket whose centre the window covers.
        let mut first = None;
        let mut last = 0usize;
        for b in 0..field.piles.len() {
            let cx = field.bucket_center_x(b);
            if win.covers_column(cx) {
                field.piles[b] = pile_h;
                first.get_or_insert(b);
                last = b;
            }
        }
        (field, first.expect("window covered no bucket"), last)
    }

    #[test]
    fn edge_buckets_taper_below_interior_crest() {
        // (a) Within a window's covered span, the exposed crest of the outermost
        // covered buckets near each edge is LOWER-height (a larger y, closer to
        // the surface) than the interior buckets: the crest tapers down over the
        // last EDGE_SHOULDER_BUCKETS buckets.
        let win = Rect::new(0, 200, 400, 600); // top at y=200, covers x in [0,400)
        let (field, first, last) = field_with_uniform_covered_pile(800.0, 600.0, win, 10.0);

        let surface = field.surface_of_bucket(first);
        assert_eq!(surface, 200.0, "covered buckets rest on the window top");

        // Interior bucket far from either edge keeps the full crest height.
        let interior = (first + last) / 2;
        let interior_top = field.shoulder_adjusted_top_y(interior);
        assert!(
            (interior_top - (surface - 10.0)).abs() < 1e-4,
            "interior crest should be full height (top_y = surface - pile_h)"
        );

        // Both edge buckets taper to a lower crest (greater y) than the interior.
        let left_edge_top = field.shoulder_adjusted_top_y(first);
        let right_edge_top = field.shoulder_adjusted_top_y(last);
        assert!(
            left_edge_top > interior_top,
            "left edge crest must taper below interior ({left_edge_top} vs {interior_top})"
        );
        assert!(
            right_edge_top > interior_top,
            "right edge crest must taper below interior ({right_edge_top} vs {interior_top})"
        );

        // The taper is monotonic stepping inward from the left edge across the
        // shoulder band (rounded falloff, strictly rising crest = falling y).
        let mut prev = left_edge_top;
        for k in 1..(EDGE_SHOULDER_BUCKETS as usize) {
            let t = field.shoulder_adjusted_top_y(first + k);
            assert!(
                t <= prev + 1e-6,
                "shoulder should rise monotonically inward (bucket {k})"
            );
            prev = t;
        }
    }

    #[test]
    fn shoulder_stays_within_span_and_above_surface() {
        // (b) The taper never goes below the window-top surface and never
        // produces a crest for the adjacent uncovered desktop bucket.
        let win = Rect::new(0, 200, 400, 600);
        let (field, first, last) = field_with_uniform_covered_pile(800.0, 600.0, win, 10.0);
        let surface = field.surface_of_bucket(first);

        // Every covered bucket's shoulder-adjusted crest stays in
        // [surface - pile_h, surface]: never below the surface, never above the
        // untapered crest.
        for b in first..=last {
            let top = field.shoulder_adjusted_top_y(b);
            assert!(
                top <= surface + 1e-6,
                "crest must never drop below the window-top surface (bucket {b})"
            );
            assert!(
                top >= surface - 10.0 - 1e-6,
                "crest must never rise above the untapered pile (bucket {b})"
            );
        }

        // The first uncovered desktop bucket to the right of the span has no
        // pile at all, so renderables() never emits a Pile for it (no tendril).
        let adjacent = last + 1;
        assert!(adjacent < field.piles.len(), "there is a bucket past the span");
        assert_eq!(
            field.pile_height_at(field.bucket_center_x(adjacent)),
            0.0,
            "the adjacent uncovered bucket holds no pile"
        );
        let has_pile_past_edge = field
            .renderables()
            .filter_map(|r| match r {
                Renderable::Pile { left, .. } => Some(left),
                _ => None,
            })
            .any(|l| l >= win.right as f32);
        assert!(
            !has_pile_past_edge,
            "no pile may be rendered past the window edge onto the desktop"
        );
    }

    #[test]
    fn interior_buckets_keep_full_crest_height() {
        // (c) Buckets far from any edge keep the full, un-tapered crest height.
        // Use a wide window so there is a comfortable interior region.
        let win = Rect::new(0, 150, 800, 600);
        let (field, first, last) = field_with_uniform_covered_pile(800.0, 600.0, win, 8.0);
        let surface = field.surface_of_bucket(first);
        let full_top = surface - 8.0;

        // Every bucket at least EDGE_SHOULDER_BUCKETS away from both edges is
        // untapered.
        let band = EDGE_SHOULDER_BUCKETS as usize;
        for b in (first + band)..=(last - band) {
            let top = field.shoulder_adjusted_top_y(b);
            assert!(
                (top - full_top).abs() < 1e-4,
                "interior bucket {b} must keep full crest height ({top} vs {full_top})"
            );
        }
    }

    #[test]
    fn shoulder_preserves_no_cross_surface_slope() {
        // (d) The no-tendril guarantee still holds with the shoulder in place:
        // neighbor_top_y for an edge bucket toward the empty/different-surface
        // desktop neighbour returns that edge bucket's own (shoulder-adjusted)
        // top_y, not a value sloping toward the far-below floor.
        let win = Rect::new(0, 200, 200, 600); // covers x in [0,200)
        let (field, _first, last) = field_with_uniform_covered_pile(400.0, 600.0, win, 10.0);

        let own_top = field.shoulder_adjusted_top_y(last);
        // The right neighbour is the bare floor column (a different surface).
        let right = field.neighbor_top_y(last, Some(last + 1), own_top);
        assert_eq!(
            right, own_top,
            "crest must stay flat at the surface discontinuity, not slope to the floor"
        );
        // Sanity: that neighbour really is a far-below different surface.
        let floor_surface = field.surface_of_bucket(last + 1);
        assert!(
            floor_surface > own_top + 100.0,
            "floor neighbour really is a different, far-below surface"
        );
    }

    #[test]
    fn continuous_bare_floor_is_unaffected_by_shoulder() {
        // The shoulder logic applies only to window-covered spans: a continuous
        // bare-floor surface with no window edges keeps every crest at full
        // height (no spurious taper from the field edges).
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(400.0, 300.0, c, 302);
        field.set_obstacles(vec![]); // all floor: one continuous surface.
        for b in 0..field.piles.len() {
            field.piles[b] = 6.0;
        }
        let floor = field.floor_y();
        for b in 0..field.piles.len() {
            let top = field.shoulder_adjusted_top_y(b);
            assert!(
                (top - (floor - 6.0)).abs() < 1e-4,
                "bare-floor bucket {b} must keep full crest height (no shoulder)"
            );
        }
    }

    // --- Issue B: snowfall resumes after a window-move dispersal ---------

    #[test]
    fn snowfall_resumes_after_dispersal() {
        // After disperse_region flings snow (some upward), the active-flake
        // population must recover to ~density and real falling/settling must
        // continue indefinitely; dispersed upward flakes must be culled once
        // off the top of the screen rather than accumulating without bound.
        let mut c = cfg();
        c.density = 80;
        c.melt_rate = 0.0;
        c.wind = 0.0;
        let mut field = SnowField::new_seeded(1000.0, 400.0, c, 81);
        field.set_obstacles(vec![]);

        // Build some piles across a region, then let density settle in.
        for _ in 0..20 {
            field.accumulate(180.0, 3.0);
            field.accumulate(220.0, 3.0);
            field.accumulate(260.0, 3.0);
        }
        for _ in 0..20 {
            field.step(0.05);
        }

        // A window occupying x in [100, 300) moves, dispersing those piles with
        // the gentle upward puff that previously jammed snowfall forever.
        field.disperse_region(Rect::new(100, 0, 300, 400), field.cfg.dispersal_strength);

        // Now run a good while and track that falling snow keeps settling and
        // the population stays healthy (does not drain toward zero).
        let mut min_after = usize::MAX;
        let mut max_after = 0usize;
        let mut settled_total = 0usize;
        let mut prev = field.active_count();
        for _ in 0..200 {
            field.step(0.05);
            let n = field.active_count();
            if prev > n {
                settled_total += prev - n;
            }
            min_after = min_after.min(n);
            max_after = max_after.max(n);
            prev = n;
        }

        // (a) Population recovered to near the density target (snowfall resumed,
        // not halted). Before, dead upward flakes pinned active_count at density
        // and blocked spawning so settling stopped; now two things free those
        // slots: gravity arcs the upward puff back down so it settles normally
        // (instead of rising forever), and any flake that still clears the top
        // is culled past the margin. Either way the population recovers and
        // settling continues.
        //
        // Threshold lowered from 70 after gravity was added: with gravity,
        // falling snow settles a little faster, so the per-step trough is
        // deeper at this test's dt. The population still stays healthy (well
        // above half the target) and never drains toward zero, which is the
        // point of this check.
        assert!(
            min_after >= 50,
            "snowfall should resume and stay near density: min={min_after}"
        );
        // (b) Real falling/settling kept happening after the dispersal.
        assert!(
            settled_total > 0,
            "falling snow should keep settling after dispersal"
        );
        // Dispersed upward flakes do not accumulate unbounded above the screen:
        // the population never balloons far past the density target.
        assert!(
            max_after <= c.density + 10,
            "dispersed flakes must be culled, not accumulate: max={max_after}"
        );
        // None of the surviving flakes are stuck far above the top of the
        // screen (they were culled past the margin).
        assert!(
            field
                .flakes
                .iter()
                .all(|f| f.pos.y + f.radius >= -TOP_CULL_MARGIN_PX),
            "no flake should survive above the top-cull margin"
        );
    }

    // --- Issue C: growth gated on active snowfall ------------------------

    #[test]
    fn pile_does_not_grow_when_no_snow_falls_in_the_column() {
        // density = 0 means nothing falls, so even after the per-surface delay
        // has elapsed the pile must not grow (Issue C gate).
        let mut c = cfg();
        c.density = 0; // no falling snow anywhere.
        c.melt_rate = 0.0;
        c.fall_speed = 100.0;
        c.base_growth_delay = 0.0;
        c.growth_rate = 10.0;
        let mut field = SnowField::new_seeded(200.0, 100.0, c, 91);
        field.set_obstacles(vec![]);
        // Step long past any delay; with no snowfall there is no growth.
        for _ in 0..200 {
            field.step(0.1);
        }
        assert_eq!(
            field.pile_height_at(100.0),
            0.0,
            "pile must not grow when no snow is falling in the column"
        );
    }

    #[test]
    fn pile_does_not_grow_when_field_is_not_snowing() {
        // Directly exercise the gate: even with a falling-flake flag set for the
        // column and the delay elapsed, a field whose `snowing` flag is false
        // must not grow.
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        c.base_growth_delay = 0.0;
        c.growth_rate = 10.0;
        let mut field = SnowField::new_seeded(200.0, 100.0, c, 92);
        field.set_obstacles(vec![]);
        // snowing stays false (never set by a density>0 step); mark falling
        // evidence anyway and drive growth directly.
        field.snowing = false;
        field.mark_falling_at(100.0);
        for _ in 0..50 {
            field.grow_piles(0.1);
            // grow_piles does not clear the evidence; re-mark to be explicit.
            field.mark_falling_at(100.0);
        }
        assert_eq!(
            field.pile_height_at(100.0),
            0.0,
            "pile must not grow while the field is not snowing"
        );
    }

    #[test]
    fn pile_grows_when_snow_falls_and_delay_elapsed() {
        // The positive case: when the field is snowing, a flake is falling in
        // the column, and the per-surface delay has elapsed, the pile grows.
        let mut c = cfg();
        c.density = 10; // actively snowing.
        c.melt_rate = 0.0;
        c.wind = 0.0;
        c.fall_speed = 100.0;
        c.base_growth_delay = 0.0;
        c.growth_rate = 5.0;
        let mut field = SnowField::new_seeded(80.0, 120.0, c, 93);
        field.set_obstacles(vec![]);
        // Narrow field (80px => 10 buckets) with density 10 so flakes blanket
        // every column; over many steps the floor's short delay elapses and
        // piles build. Assert the field accumulated somewhere.
        for _ in 0..400 {
            field.step(0.05);
        }
        let total: f32 = field.piles.iter().sum();
        assert!(
            total > 0.0,
            "piles should grow while snow is actively falling, got total {total}"
        );
    }

    // --- Issue 2: caps persist by default (passive melt off) -------------

    #[test]
    fn default_config_has_no_passive_melt() {
        // The persist-by-default knob: the shipped default must leave passive
        // melt off so formed caps gather rather than decay.
        assert_eq!(Config::default().melt_rate, 0.0);
    }

    #[test]
    fn pile_persists_over_many_steps_with_default_config() {
        // A formed pile must not decay over many steps under the default config
        // when no cursor or window move acts on it (Issue 2). density = 0 keeps
        // new snowfall out so we measure the existing cap in isolation.
        let mut c = cfg();
        c.density = 0; // no new snowfall, no growth.
        let mut field = SnowField::new_seeded(400.0, 600.0, c, 201);
        field.set_obstacles(vec![]);
        for _ in 0..10 {
            field.accumulate(200.0, 3.0);
        }
        let before = field.pile_height_at(200.0);
        assert!(before > 0.0, "a pile should have formed");
        // Run a long time; with the default melt_rate = 0.0 the height holds.
        for _ in 0..500 {
            field.step(0.05);
        }
        assert_eq!(
            field.pile_height_at(200.0),
            before,
            "pile must persist unchanged with the default (no-melt) config"
        );
    }

    #[test]
    fn persisted_pile_is_cleared_by_cursor() {
        // The persisted pile is still fully removable by the cursor within
        // radius (removal path #1 is unchanged by the no-melt default).
        let mut c = cfg();
        c.density = 0;
        let mut field = SnowField::new_seeded(400.0, 600.0, c, 202);
        field.set_obstacles(vec![]);
        for _ in 0..10 {
            field.accumulate(200.0, 3.0);
        }
        let before = field.pile_height_at(200.0);
        assert!(before > 0.0);
        // Let it persist a while first to prove it is a settled, non-melting cap.
        for _ in 0..100 {
            field.step(0.05);
        }
        assert_eq!(field.pile_height_at(200.0), before, "pile persisted pre-cursor");
        // Cursor at the pile surface clears the column.
        field.apply_cursor(Vec2::new(200.0, field.floor_y() - before), 60.0, 200.0);
        assert_eq!(
            field.pile_height_at(200.0),
            0.0,
            "cursor within radius must clear the persisted pile"
        );
    }

    #[test]
    fn persisted_pile_is_thinned_by_disperse_region() {
        // The persisted pile is still thinned/removed by a window-move
        // dispersal over its region (removal path #2 is unchanged).
        let mut c = cfg();
        c.density = 0;
        let mut field = SnowField::new_seeded(600.0, 400.0, c, 203);
        field.set_obstacles(vec![]);
        for _ in 0..10 {
            field.accumulate(200.0, 3.0);
        }
        let before = field.pile_height_at(200.0);
        assert!(before > 0.0);
        // Persist a while to prove no melt, then disperse the region over it.
        for _ in 0..100 {
            field.step(0.05);
        }
        assert_eq!(field.pile_height_at(200.0), before, "pile persisted pre-dispersal");
        field.disperse_region(Rect::new(100, 0, 300, 400), field.cfg.dispersal_strength);
        assert!(
            field.pile_height_at(200.0) < before,
            "disperse_region must thin the persisted pile"
        );
    }

    #[test]
    fn positive_melt_rate_still_decays_a_pile() {
        // Regression guard: the melt_rate knob remains functional. A user-set
        // positive melt_rate must still decay a pile over steps.
        let mut c = cfg();
        c.density = 0; // no growth to counteract the melt.
        c.melt_rate = 2.0; // user re-enables a slow melt.
        let mut field = SnowField::new_seeded(400.0, 600.0, c, 204);
        field.set_obstacles(vec![]);
        for _ in 0..10 {
            field.accumulate(200.0, 3.0);
        }
        let before = field.pile_height_at(200.0);
        assert!(before > 0.0);
        // A few steps at 2.0 px/s should visibly reduce the height.
        for _ in 0..10 {
            field.step(0.05);
        }
        let after = field.pile_height_at(200.0);
        assert!(
            after < before,
            "a positive melt_rate must still decay the pile ({after} < {before})"
        );
        // And enough melt drives it all the way to zero.
        for _ in 0..200 {
            field.step(0.05);
        }
        assert_eq!(
            field.pile_height_at(200.0),
            0.0,
            "sustained positive melt_rate should fully melt the pile"
        );
    }

    // --- Gravity: upward puffs arc back down, no infinite upward flight ---

    #[test]
    fn gravity_reverses_an_upward_flung_flake_and_it_comes_back_down() {
        // The core fix: a flake given an upward velocity by the cursor /
        // dispersal must not rise forever. Gravity should decelerate it, flip
        // its vel.y back to non-negative (downward), and bring its y back down.
        let mut c = cfg();
        c.density = 0; // isolate the one flake; no spawning.
        c.wind = 0.0; // keep it in its column so only vel.y matters.
        let mut field = SnowField::new_seeded(400.0, 600.0, c, 401);
        // A flake flung hard upward (negative vel.y), as apply_cursor /
        // disperse_region would produce.
        field.flakes.push(Snowflake {
            pos: Vec2::new(200.0, 300.0),
            vel: Vec2::new(0.0, -200.0),
            radius: 2.0,
            drift_phase: 0.0,
            settled: false,
        });

        // Track the highest point it reaches (smallest y) and confirm it later
        // turns around. Step in small increments; the flake must stop rising.
        let mut min_y = field.flakes[0].pos.y;
        let mut turned_downward = false;
        let mut peak_y = f32::INFINITY;
        for _ in 0..200 {
            field.step(0.02);
            if field.flakes.is_empty() {
                // It settled onto the floor after arcing back down: that is the
                // "came back down" outcome, so the test is satisfied.
                turned_downward = true;
                break;
            }
            let f = &field.flakes[0];
            min_y = min_y.min(f.pos.y);
            if f.vel.y >= 0.0 {
                // Gravity has reversed the upward motion to downward.
                peak_y = peak_y.min(min_y);
                turned_downward = true;
            }
        }
        assert!(
            turned_downward,
            "gravity must reverse the upward velocity to downward (flake must stop rising)"
        );
        // It genuinely rose a bit first (a brief arc), not merely fell straight
        // away, so the disperse still reads as a puff.
        assert!(
            min_y < 300.0,
            "flake should have risen briefly before arcing back (min_y={min_y})"
        );
        // And it never escaped off the top of the screen into infinite rise:
        // the highest point stayed on screen (above -TOP_CULL_MARGIN_PX).
        assert!(
            min_y >= -TOP_CULL_MARGIN_PX,
            "flake must not fly off the top of the screen (min_y={min_y})"
        );
    }

    #[test]
    fn apply_cursor_leaves_a_pile_outside_its_radius_untouched() {
        // With the smaller cursor radius, a pile beyond the radius must not be
        // disturbed at all: no height lost and no flakes spawned from it. Mirror
        // of the app's CURSOR_RADIUS feel (you must be close to disperse snow).
        let mut c = cfg();
        c.density = 0;
        c.melt_rate = 0.0;
        let mut field = SnowField::new_seeded(1000.0, 400.0, c, 402);
        field.set_obstacles(vec![]);
        // Build a pile at x = 500.
        for _ in 0..20 {
            field.accumulate(500.0, 3.0);
        }
        let before = field.pile_height_at(500.0);
        assert!(before > 0.0);
        let flakes_before = field.active_count();

        // Cursor far away (x = 900) with a small 35px radius (the app default):
        // the pile at x = 500 is ~400px away, well outside the radius.
        let radius = 35.0;
        field.apply_cursor(Vec2::new(900.0, field.floor_y()), radius, 75.0);

        assert_eq!(
            field.pile_height_at(500.0),
            before,
            "a pile beyond the cursor radius must be untouched"
        );
        assert_eq!(
            field.active_count(),
            flakes_before,
            "no flakes should be knocked loose from a pile outside the radius"
        );
    }

    #[test]
    fn steady_state_fall_speed_stays_near_fall_speed_after_gravity() {
        // Gravity must not wreck normal falling snow: a flake dropped from rest
        // should reach a steady fall speed close to fall_speed (within the
        // terminal-clamp band), not keep accelerating without bound.
        let mut c = cfg();
        c.density = 0;
        c.wind = 0.0;
        c.fall_speed = 90.0;
        // Tall field so the flake never reaches the floor during the test.
        let mut field = SnowField::new_seeded(200.0, 100_000.0, c, 403);
        field.flakes.push(Snowflake {
            pos: Vec2::new(100.0, 0.0),
            vel: Vec2::new(0.0, 0.0), // start from rest to watch it accelerate.
            radius: 2.0,
            drift_phase: 0.0,
            settled: false,
        });

        // Run long enough to reach terminal velocity.
        for _ in 0..200 {
            field.step(0.02);
        }
        let v = field.flakes[0].vel.y;
        let terminal = c.fall_speed * MAX_FALL_SPEED_SCALE;
        // It reached the terminal clamp (so it is not accelerating forever)...
        assert!(
            (v - terminal).abs() < 1e-2,
            "flake should settle at the terminal fall speed ({v} vs {terminal})"
        );
        // ...and that terminal stays within a reasonable band of fall_speed, so
        // normal snowfall looks essentially as it did before gravity.
        assert!(
            v >= c.fall_speed * 0.9 && v <= c.fall_speed * 1.6,
            "steady-state fall speed must stay near fall_speed ({v} vs {})",
            c.fall_speed
        );
    }
}
