//! Snowflake physics, accumulation, and cursor-push simulation.
//!
//! Platform-independent (no Win32 types) and unit-tested on any host. The
//! overlay layer drives this module: it feeds in the current top-level windows
//! via [`SnowField::set_windows`], advances time with [`SnowField::step`],
//! pushes snow around with [`SnowField::apply_cursor`], and reads back
//! drawable items with [`SnowField::renderables`].
//!
//! # Two layers
//!
//! The snow is split into two layers relative to your application windows:
//!
//! * **Behind windows:** falling flakes and the snow resting on the desktop
//!   floor (the top of the taskbar). Flakes fall straight past windows and only
//!   stop at the floor. The renderer hides this layer wherever a window covers
//!   it, so flakes disappear behind a window's top edge (which reads as landing
//!   on it) and reappear below its bottom edge.
//! * **On top of windows:** the snow piled on each window's top edge. Each
//!   window owns its pile, stored relative to the window, so dragging a window
//!   carries its snow along. Resizing, minimizing or closing a window shakes
//!   its snow off into falling flakes.
//!
//! Piles grow on a timer (a dusting creeping up toward
//! [`Config::dusting_cap`]) rather than flake by flake, gated on snow actually
//! falling in that column.
//!
//! All coordinates are monitor-local pixels with `y` growing downward, matching
//! [`crate::geom`].
//
// On non-Windows hosts `main` is empty, so this platform-independent core has
// no non-test consumers there.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

use crate::geom::{Rect, Vec2};

/// Horizontal size in pixels of one accumulation bucket. Settled snow is
/// tracked as a pile height per bucket rather than per individual flake, which
/// keeps memory bounded regardless of how long the app runs.
const BUCKET_PX: f32 = 8.0;

/// Default low "dusting" cap for a pile, in pixels. Small on purpose so the
/// accumulation reads as a thin dusting rather than a snowbank.
const DEFAULT_DUSTING_CAP: f32 = 11.0;

/// Default growth rate, in pixels per second, at which a pile creeps toward
/// [`Config::dusting_cap`] once its growth delay has elapsed.
const DEFAULT_GROWTH_RATE: f32 = 4.0;

/// Default passive melt rate. Zero: piles persist until the cursor knocks them
/// loose or their window shakes them off.
const DEFAULT_MELT_RATE: f32 = 0.0;

/// Default fixed part of the delay, in seconds, before a pile may start
/// growing. The full delay adds the time a flake needs to fall from the top of
/// the screen to the surface (see [`SnowField::growth_delay_for`]).
const DEFAULT_BASE_GROWTH_DELAY: f32 = 1.0;

/// Default sideways speed, in pixels per second, of snow shaken off a window
/// that is resized, minimized or closed.
const DEFAULT_SHAKE_STRENGTH: f32 = 60.0;

/// A window whose width or height changes by more than this many pixels since
/// its snow was laid down counts as resized and shakes its snow off. Small
/// enough to catch any deliberate resize, large enough to ignore the odd
/// one-pixel wobble in reported bounds.
const RESIZE_THRESHOLD_PX: i32 = 2;

/// Margin, in pixels, above the top of the screen past which a flake is culled,
/// so snow flung upward can never pile up off-screen and starve the spawner.
const TOP_CULL_MARGIN_PX: f32 = 20.0;

/// Downward acceleration, in pixels per second squared, applied to every
/// flake. A flake pushed upward by the cursor or a shake arcs over and falls
/// back down. Strong enough that a flake reaches its own terminal speed
/// ([`Snowflake::terminal_speed`]) almost immediately.
const GRAVITY: f32 = 600.0;

/// Most loose flakes (snow knocked off a pile or shaken off a window) that may
/// be in flight at once. Loose snow does not count toward [`Config::density`],
/// so it can never starve the snowfall; this cap bounds it instead.
const MAX_DEBRIS: usize = 400;

/// A pile must be at least this tall, in pixels, before the cursor knocks it
/// loose. Stops a pile that is just starting to regrow from being turned into
/// flakes over and over.
const MIN_KNOCK_PX: f32 = 1.0;

/// Seconds of motion assumed per cursor push. The overlay runs at a fixed
/// 60 fps and calls [`SnowField::apply_cursor`] once per frame.
const CURSOR_FRAME_S: f32 = 1.0 / 60.0;

/// Chance that a newly spawned flake is drawn as a six-armed crystal rather
/// than a soft round dot.
const CRYSTAL_CHANCE: f32 = 0.12;

/// Width, in buckets, of the rounded shoulder where a window-top pile tapers
/// down toward each edge of the window. Only shapes the drawn crest; stored
/// heights are untouched. `0.0` disables the taper.
const EDGE_SHOULDER_BUCKETS: f32 = 3.0;

/// Fraction of full height a window-top pile keeps at the very edge of the
/// window. `0.0` tapers all the way down to the window top.
const EDGE_SHOULDER_MIN_FRACTION: f32 = 0.0;

/// Snow one loose flake carries, as the height it adds to a bucket.
const FLAKE_SNOW: f32 = 3.0;

/// How quickly loose snow that settles loses its sideways push, per second.
const DRAG: f32 = 1.5;

/// How much snow slides off the leading end of a window pushed towards another:
/// height per pixel moved, over this many buckets.
const SPILL_RATE: f32 = 0.1;
const SPILL_BUCKETS: usize = 12;

/// Snow can hop onto a window whose top is this much higher.
const SPILL_RISE: i32 = 60;

/// Seconds before snow gathers again where it was swept away.
#[cfg(target_os = "macos")]
const SWEPT_SECONDS: f32 = 60.0;

/// The [`Window::id`] of the macOS Dock, which has a switch of its own and so
/// ignores [`Config::snow_on_windows`].
pub const DOCK: u64 = u64::MAX;

/// Tunable parameters controlling how the snow looks and moves.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Target number of active (falling) flakes to maintain.
    pub density: usize,
    /// Base downward speed in pixels per second.
    pub fall_speed: f32,
    /// Horizontal wind amplitude in pixels per second (sinusoidal drift).
    pub wind: f32,
    /// Hard maximum pile height in pixels.
    pub max_pile: f32,
    /// Passive melt rate in pixels per second applied to every pile. Zero by
    /// default, so piles persist.
    pub melt_rate: f32,
    /// Height, in pixels, that timer-driven growth creeps a pile toward.
    pub dusting_cap: f32,
    /// Speed, in pixels per second, at which a pile grows toward `dusting_cap`.
    pub growth_rate: f32,
    /// Fixed part of the delay, in seconds, before a pile may begin growing.
    pub base_growth_delay: f32,
    /// Sideways speed (pixels/second) of snow shaken off a window.
    pub shake_strength: f32,
    /// Whether the falling flakes are simulated one by one. If not, the front end
    /// draws the snowfall itself: `density` only says whether it snows, piles
    /// grow evenly, and the only flakes here are loose snow.
    pub simulate_snowfall: bool,
    /// Whether snow settles on windows, and on the floor.
    pub snow_on_windows: bool,
    pub snow_on_floor: bool,
    /// Whether loose snow comes to rest on the windows it falls on, and a window
    /// pushed towards another spills snow onto it.
    pub loose_snow_settles: bool,
    /// Whether a window that is resized keeps the snow on the part that is left,
    /// instead of losing all of it.
    pub resize_keeps_snow: bool,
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
            shake_strength: DEFAULT_SHAKE_STRENGTH,
            simulate_snowfall: true,
            snow_on_windows: true,
            snow_on_floor: true,
            loose_snow_settles: false,
            resize_keeps_snow: false,
        }
    }
}

/// A single falling snowflake. Once it reaches the floor it is removed from the
/// active list, so a `Snowflake` is always in flight.
#[derive(Clone, Copy, Debug)]
pub struct Snowflake {
    pub pos: Vec2,
    pub vel: Vec2,
    pub radius: f32,
    /// Phase offset so flakes drift out of sync with one another.
    pub drift_phase: f32,
    /// This flake's own steady fall speed, in pixels per second. Gravity never
    /// pushes it faster. Varies per flake so flakes keep drifting apart; with
    /// one shared terminal speed they would fall in lockstep and the snow would
    /// come down in bands.
    pub terminal_speed: f32,
    /// Loose snow knocked off a pile or shaken off a window, rather than part
    /// of the snowfall. Counted against [`MAX_DEBRIS`], not the density.
    pub debris: bool,
    /// Drawn as a six-armed crystal instead of a round dot.
    pub crystal: bool,
    /// Id of the window it came off, where it does not settle again, or 0.
    pub from: u64,
    /// Height it adds to a bucket of the window it settles on.
    pub snow: f32,
}

/// A top-level application window as the simulation sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    /// Stable identity (the window handle), used to keep a window's snow with
    /// it as it moves.
    pub id: u64,
    /// The window's bounds in monitor-local pixels. Not clipped to the
    /// monitor, so a window dragged partly off-screen keeps its size.
    pub rect: Rect,
}

/// A drawable item in monitor-local pixel coordinates. Deliberately free of any
/// Win32 type so the render module can consume it directly.
///
/// Every item names how many of the frontmost windows (from
/// [`SnowField::window_rects`], in z-order) are in front of it. The renderer
/// hides the parts of the item that those windows cover.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Renderable {
    /// A falling flake centered at `pos`. It is behind every window.
    /// `crystal` flakes are drawn as a six-armed star turned by `angle`
    /// radians; the rest are soft round dots.
    Flake {
        pos: Vec2,
        radius: f32,
        crystal: bool,
        angle: f32,
    },
    /// A settled snow pile covering one bucket: a horizontal span
    /// `[left, right)` whose top sits at `top_y` and whose base rests on
    /// `base_y`.
    ///
    /// `left_top_y` and `right_top_y` carry the pile-surface y at the centers
    /// of the neighbouring buckets (or this bucket's own `top_y` where there is
    /// no neighbouring pile), so the renderer can draw a continuous crest.
    Pile {
        left: f32,
        right: f32,
        top_y: f32,
        base_y: f32,
        left_top_y: f32,
        right_top_y: f32,
        /// Number of frontmost windows drawn in front of this pile.
        behind: usize,
        /// x of the surface this pile rests on (the window's left edge, or 0
        /// for the floor). The renderer keys the crest's lumps off `x - anchor_x`
        /// so they travel with a dragged window instead of shimmering.
        anchor_x: f32,
        /// Full height of a settled pile, in pixels, so the renderer can make
        /// a thin, fresh dusting smoother than a full one.
        full_height: f32,
        /// The left and right edges of the window this pile rests on, so the
        /// renderer can follow its rounded corners. `None` for the floor.
        window_edges: Option<(f32, f32)>,
    },
}

/// The snow resting on one window's top edge.
#[derive(Clone, Debug)]
struct WindowSnow {
    id: u64,
    rect: Rect,
    /// Window size when this snow started gathering. A change beyond
    /// [`RESIZE_THRESHOLD_PX`] shakes the snow off.
    anchor_size: (i32, i32),
    /// Pile height per bucket. Bucket `i` covers
    /// `rect.left + [i * BUCKET_PX, (i + 1) * BUCKET_PX)`, so the snow moves
    /// with the window.
    piles: Vec<f32>,
    /// Seconds since this pile started gathering.
    elapsed: f32,
    /// How far the left edge moved past whole buckets while resizing.
    slid: f32,
}

impl WindowSnow {
    fn new(w: Window) -> Self {
        Self {
            id: w.id,
            rect: w.rect,
            anchor_size: (w.rect.width(), w.rect.height()),
            piles: vec![0.0; bucket_count(w.rect.width() as f32)],
            elapsed: 0.0,
            slid: 0.0,
        }
    }

    /// Center x of bucket `i`, in monitor-local pixels.
    fn bucket_center_x(&self, i: usize) -> f32 {
        self.rect.left as f32 + (i as f32 + 0.5) * BUCKET_PX
    }

    /// Fit the snow to a resized window. Returns the columns that are gone, as
    /// their center x and height.
    fn fit(&mut self, rect: Rect) -> Vec<(f32, f32)> {
        let mut lost = Vec::new();
        if rect.right == self.rect.right {
            self.slid += (rect.left - self.rect.left) as f32;
            let whole = (self.slid / BUCKET_PX).trunc();
            self.slid -= whole * BUCKET_PX;
            if whole >= 0.0 {
                let gone = (whole as usize).min(self.piles.len());
                lost.extend((0..gone).map(|i| (self.bucket_center_x(i), self.piles[i])));
                self.piles.drain(..gone);
            } else {
                let more = vec![0.0; -whole as usize];
                self.piles.splice(0..0, more);
            }
        }
        self.rect = rect;
        self.anchor_size = (rect.width(), rect.height());
        let count = bucket_count(rect.width() as f32);
        lost.extend((count..self.piles.len()).map(|i| (self.bucket_center_x(i), self.piles[i])));
        self.piles.resize(count, 0.0);
        lost
    }

    fn resized_to(&self, rect: &Rect) -> bool {
        (rect.width() - self.anchor_size.0).abs() > RESIZE_THRESHOLD_PX
            || (rect.height() - self.anchor_size.1).abs() > RESIZE_THRESHOLD_PX
    }
}

fn bucket_count(width: f32) -> usize {
    ((width / BUCKET_PX).ceil() as usize).max(1)
}

/// Smoothstep taper for the rounded shoulder at a window edge: the fraction of
/// full pile height to draw for a bucket `dist` buckets in from the edge.
fn shoulder_fraction(dist: usize) -> f32 {
    if EDGE_SHOULDER_BUCKETS <= 0.0 {
        return 1.0;
    }
    let t = (dist as f32 / EDGE_SHOULDER_BUCKETS).clamp(0.0, 1.0);
    let eased = t * t * (3.0 - 2.0 * t);
    let min = EDGE_SHOULDER_MIN_FRACTION.clamp(0.0, 1.0);
    min + (1.0 - min) * eased
}

/// Let loose flake `f`, which fell from `from_y`, join the snow on the visible
/// top edge it crossed, if any.
fn settle(windows: &mut [WindowSnow], f: &Snowflake, from_y: f32, max_pile: f32) -> bool {
    let x = f.pos.x;
    let landed = (0..windows.len()).find_map(|i| {
        let w = &windows[i];
        let top = w.rect.top as f32;
        let offset = x - w.rect.left as f32;
        if w.id == f.from || offset < 0.0 || x >= w.rect.right as f32 {
            return None;
        }
        let k = ((offset / BUCKET_PX) as usize).min(w.piles.len() - 1);
        let crossed = from_y < top && f.pos.y + f.radius >= top - w.piles[k];
        let hidden = windows[..i].iter().any(|w| w.rect.contains(x, top - 0.5));
        (crossed && !hidden).then_some((i, k))
    });
    let Some((i, k)) = landed else {
        return false;
    };
    // Spread a little, so it does not build up in spikes.
    let piles = &mut windows[i].piles;
    let last = piles.len() - 1;
    for (k, part) in [(k, 0.5), (k.saturating_sub(1), 0.25), ((k + 1).min(last), 0.25)] {
        piles[k] = (piles[k] + f.snow * part).min(max_pile);
    }
    true
}

/// The per-monitor snow simulation.
pub struct SnowField {
    /// Monitor size in pixels.
    width: f32,
    height: f32,
    /// The desktop floor where falling snow comes to rest. Defaults to
    /// `height`; the overlay sets it to the top of the taskbar with
    /// [`set_floor`](SnowField::set_floor).
    floor: f32,
    cfg: Config,
    flakes: Vec<Snowflake>,
    /// Windows on this monitor in z-order, frontmost first, each with its snow.
    windows: Vec<WindowSnow>,
    /// Snow on the desktop floor, one height per bucket across the monitor.
    /// Bucket `i` covers x in `[i * BUCKET_PX, (i + 1) * BUCKET_PX)`.
    ground: Vec<f32>,
    /// Seconds the floor has been collecting snow.
    ground_elapsed: f32,
    /// Whether the first batch of flakes has been spawned. That batch is spread
    /// over the whole height so snow is already falling everywhere, instead of
    /// starting as one band at the top.
    primed: bool,
    /// Whether the field is producing snow this step (`cfg.density > 0`).
    /// Piles only grow while it snows.
    snowing: bool,
    /// Per floor bucket: whether a flake is falling through that column this
    /// step. Piles only grow in columns where snow is actually coming down.
    falling_in_bucket: Vec<bool>,
    /// Where the cursor is this frame and its radius, set by
    /// [`apply_cursor`](SnowField::apply_cursor) and consumed by the next
    /// [`step`](SnowField::step). No snow gathers where the cursor could knock
    /// it loose, so a resting cursor cannot keep turning a regrowing pile into
    /// a stream of flakes.
    cursor: Option<(Vec2, f32)>,
    /// Elapsed simulation time, feeding the wind oscillation.
    time: f32,
    rng: fastrand::Rng,
}

impl SnowField {
    /// Create a new field for a monitor of size `width` x `height` pixels.
    pub fn new(width: f32, height: f32, cfg: Config) -> Self {
        let buckets = bucket_count(width);
        Self {
            width,
            height,
            floor: height,
            cfg,
            flakes: Vec::new(),
            windows: Vec::new(),
            ground: vec![0.0; buckets],
            ground_elapsed: 0.0,
            primed: false,
            snowing: false,
            falling_in_bucket: vec![false; buckets],
            cursor: None,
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

    /// Test helper: advance only the timer-driven growth by `dt`, as if it
    /// were snowing with flakes falling through exactly the given columns.
    #[cfg(test)]
    fn grow_with_snow_at(&mut self, dt: f32, columns: &[f32]) {
        self.snowing = true;
        self.falling_in_bucket.fill(false);
        for &x in columns {
            if let Some(b) = self.ground_bucket(x) {
                self.falling_in_bucket[b] = true;
            }
        }
        self.grow_piles(dt);
    }

    /// Floor bucket index for column `x`, or `None` when `x` is off the
    /// monitor.
    fn ground_bucket(&self, x: f32) -> Option<usize> {
        if x < 0.0 || x >= self.width {
            return None;
        }
        Some(((x / BUCKET_PX) as usize).min(self.ground.len() - 1))
    }

    /// The desktop floor (monitor-local y) where falling snow comes to rest.
    #[cfg(test)]
    fn floor_y(&self) -> f32 {
        self.floor
    }

    /// Replace the tunable configuration, e.g. when the user changes the snow
    /// intensity in the settings window.
    ///
    /// Only the stored [`Config`] is swapped; nothing is reset. A lower
    /// `density` lets the active flake count fall naturally as flakes reach the
    /// floor (the field never force-culls to shrink), while a higher `density`
    /// is topped up by [`maintain_density`](SnowField::maintain_density) on the
    /// next [`step`](SnowField::step). Existing piles are untouched. This is the
    /// hook the Windows live-apply path pushes `Look::sim_config()` into.
    pub fn set_config(&mut self, cfg: Config) {
        if self.cfg.loose_snow_settles && !cfg.loose_snow_settles {
            // What had piled up goes back to an ordinary layer.
            for pile in self.windows.iter_mut().flat_map(|w| &mut w.piles) {
                *pile = pile.min(cfg.dusting_cap);
            }
        }
        self.cfg = cfg;
    }

    #[cfg(target_os = "macos")]
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// Set the desktop floor (monitor-local y), e.g. the top of the taskbar.
    /// A value outside `(0, height]` falls back to the bottom of the field.
    #[cfg_attr(target_os = "macos", allow(dead_code))] // The Dock is no floor.
    pub fn set_floor(&mut self, y: f32) {
        self.floor = if y > 0.0 && y <= self.height {
            y
        } else {
            self.height
        };
    }

    /// Replace the set of windows on this monitor, frontmost first.
    ///
    /// Windows are matched to the previous call by id. A window that kept its
    /// size keeps its snow (stored relative to the window, so a moved window
    /// carries it along). A window that was resized, or that is no longer in
    /// the list (closed, minimized, hidden), shakes its snow off into falling
    /// flakes.
    pub fn set_windows(&mut self, windows: &[Window]) {
        let mut previous = std::mem::take(&mut self.windows);
        let mut next = Vec::with_capacity(windows.len());
        for &w in windows {
            let Some(pos) = previous.iter().position(|s| s.id == w.id) else {
                next.push(WindowSnow::new(w));
                continue;
            };
            let mut snow = previous.swap_remove(pos);
            if self.cfg.resize_keeps_snow && snow.resized_to(&w.rect) {
                let lost = snow.fit(w.rect);
                self.tumble(lost, w.rect.top as f32, w.id);
            } else if snow.resized_to(&w.rect) {
                self.shake_off(&snow);
                snow = WindowSnow::new(w);
            } else {
                let moved = w.rect.left - snow.rect.left;
                snow.rect = w.rect;
                if self.cfg.loose_snow_settles && moved != 0 {
                    self.spill(&mut snow, moved, windows);
                }
                snow.piles.resize(bucket_count(w.rect.width() as f32), 0.0);
            }
            next.push(snow);
        }
        for gone in &previous {
            self.shake_off(gone);
        }
        self.windows = next;
    }

    /// The current windows' rectangles, frontmost first. The renderer uses
    /// them to hide snow that is behind a window.
    pub fn window_rects(&self) -> impl Iterator<Item = Rect> + '_ {
        self.windows.iter().map(|w| w.rect)
    }

    /// Whether the point `(x, y)` is covered by any of the frontmost `count`
    /// windows.
    fn covered_by_front(&self, count: usize, x: f32, y: f32) -> bool {
        self.windows[..count].iter().any(|w| w.rect.contains(x, y))
    }

    /// Whether window `index`'s top edge is visible at column `x`, i.e. not
    /// covered by a window in front of it. Tested just above the edge, where
    /// the snow sits.
    fn top_visible(&self, index: usize, x: f32) -> bool {
        let y = self.windows[index].rect.top as f32 - 0.5;
        !self.covered_by_front(index, x, y)
    }

    /// Current number of active (falling) flakes.
    #[cfg(any(windows, test))]
    pub fn active_count(&self) -> usize {
        self.flakes.len()
    }

    /// Current floor pile height for the bucket containing `x`.
    #[cfg(test)]
    pub fn ground_height_at(&self, x: f32) -> f32 {
        self.ground_bucket(x).map_or(0.0, |b| self.ground[b])
    }

    /// Current pile height on window `id`'s top edge at column `x`.
    #[cfg(test)]
    pub fn window_pile_at(&self, id: u64, x: f32) -> f32 {
        let Some(w) = self.windows.iter().find(|w| w.id == id) else {
            return 0.0;
        };
        let offset = x - w.rect.left as f32;
        if offset < 0.0 {
            return 0.0;
        }
        w.piles.get((offset / BUCKET_PX) as usize).copied().unwrap_or(0.0)
    }

    /// Resize the field to a new monitor size, e.g. on a resolution or DPI
    /// change. Rescales the floor buckets so existing snow is preserved
    /// proportionally. Window piles are kept; the caller sends fresh window
    /// positions on the next frame.
    pub fn resize(&mut self, width: f32, height: f32) {
        let new_buckets = bucket_count(width);
        if new_buckets != self.ground.len() {
            let old = self.ground.len();
            self.ground = (0..new_buckets)
                .map(|i| self.ground[(i * old / new_buckets).min(old - 1)])
                .collect();
            self.falling_in_bucket = vec![false; new_buckets];
        }
        self.width = width;
        self.height = height;
        // The caller sets the real floor again after a resize.
        self.floor = height;
        let (w, h) = (self.width, self.height);
        self.flakes
            .retain(|f| f.pos.x >= 0.0 && f.pos.x <= w && f.pos.y <= h);
    }

    /// Spawn a new flake just above the top edge at a random x with jittered
    /// size and speed.
    fn spawn_one(&mut self) {
        let x = self.rng.f32() * self.width;
        let radius = 1.0 + self.rng.f32() * 2.5;
        // Larger flakes fall a touch faster.
        let speed = self.random_fall_speed() * (0.75 + radius / 4.0);
        // The first batch fills the screen; later flakes enter from the top.
        let y = if self.primed {
            -self.rng.f32() * 20.0
        } else {
            self.rng.f32() * self.floor
        };
        let flake = Snowflake {
            pos: Vec2::new(x, y),
            vel: Vec2::new(0.0, speed),
            radius,
            drift_phase: self.rng.f32() * std::f32::consts::TAU,
            terminal_speed: speed,
            debris: false,
            // Only the larger flakes (radius over 2, about 60% of them) can be
            // crystals; scale the chance so CRYSTAL_CHANCE holds overall.
            crystal: radius > 2.0 && self.rng.f32() < CRYSTAL_CHANCE / 0.6,
            from: 0,
            snow: 0.0,
        };
        self.flakes.push(flake);
    }

    /// A fall speed within +/-20% of [`Config::fall_speed`].
    fn random_fall_speed(&mut self) -> f32 {
        self.cfg.fall_speed.max(0.0) * (0.8 + self.rng.f32() * 0.4)
    }

    /// Number of snowfall (non-debris) flakes in flight.
    fn snowfall_count(&self) -> usize {
        self.flakes.iter().filter(|f| !f.debris).count()
    }

    /// Number of loose (debris) flakes in flight.
    fn debris_count(&self) -> usize {
        self.flakes.len() - self.snowfall_count()
    }

    /// Top up the snowfall toward `density`. Loose snow knocked off piles is
    /// not counted, so it can never use up the budget and stop the snowfall.
    fn maintain_density(&mut self) {
        let mut have = self.snowfall_count();
        while have < self.cfg.density {
            self.spawn_one();
            have += 1;
        }
        self.primed = true;
    }

    /// Add a loose flake at `pos` moving with `vel`, unless [`MAX_DEBRIS`] are
    /// already in flight. `debris` is the current loose-flake count, updated.
    /// It carries `snow` from the window `from`.
    fn push_debris(
        &mut self,
        debris: &mut usize,
        pos: Vec2,
        vel: Vec2,
        (from, snow): (u64, f32),
    ) {
        if *debris >= MAX_DEBRIS {
            return;
        }
        *debris += 1;
        let radius = 1.5 + self.rng.f32();
        let drift_phase = self.rng.f32() * std::f32::consts::TAU;
        let terminal_speed = self.random_fall_speed();
        self.flakes.push(Snowflake {
            pos,
            vel,
            radius,
            drift_phase,
            terminal_speed,
            debris: true,
            crystal: false,
            from,
            snow,
        });
    }

    /// Let snow slide off the leading end of a window that `moved` sideways
    /// towards another of `windows` (frontmost first), and onto that one.
    fn spill(&mut self, snow: &mut WindowSnow, moved: i32, windows: &[Window]) {
        let (rect, n) = (snow.rect, snow.piles.len());
        let direction = moved.signum() as f32;
        let edge = if moved > 0 { rect.right } else { rect.left } as f32;
        let landing = edge + direction * 40.0;
        // The one whose top edge shows there.
        let next_to = windows.iter().enumerate().find(|(i, w)| {
            let top = w.rect.top as f32;
            w.id != snow.id
                && (w.rect.left as f32..w.rect.right as f32).contains(&landing)
                && w.rect.top >= rect.top - SPILL_RISE
                && !windows[..*i].iter().any(|f| f.rect.contains(landing, top - 0.5))
        });
        let Some((_, next_to)) = next_to else {
            return;
        };
        let most = SPILL_RATE * moved.abs() as f32;
        let mut slid = 0.0;
        for i in 0..SPILL_BUCKETS.min(n) {
            let pile = &mut snow.piles[if moved > 0 { n - 1 - i } else { i }];
            let loss = pile.min(most);
            *pile -= loss;
            slid += loss;
        }
        let rise = (rect.top - next_to.rect.top).max(0) as f32;
        let hop = (2.0 * GRAVITY * (rise + 14.0)).sqrt();
        let mut debris = self.debris_count();
        // The fraction decides by chance, so slow moves spill just as much.
        for _ in 0..(slid / FLAKE_SNOW + self.rng.f32()) as usize {
            let pos = Vec2::new(edge - direction * self.rng.f32() * 16.0, rect.top as f32 - 4.0);
            let vel = Vec2::new(direction * (50.0 + self.rng.f32() * 90.0), -hop);
            self.push_debris(&mut debris, pos, vel, (snow.id, FLAKE_SNOW));
        }
    }

    /// Turn a window's snow into flakes that tumble off its top edge.
    fn shake_off(&mut self, snow: &WindowSnow) {
        let columns: Vec<_> = (0..snow.piles.len())
            .map(|i| (snow.bucket_center_x(i), snow.piles[i]))
            .collect();
        self.tumble(columns, snow.rect.top as f32, snow.id);
    }

    /// Turn `columns` of snow (center x and height) at the `top` edge of window
    /// `from` into flakes.
    fn tumble(&mut self, columns: Vec<(f32, f32)>, top: f32, from: u64) {
        let strength = self.cfg.shake_strength;
        let mut debris = self.debris_count();
        for (x, h) in columns {
            if h <= 0.0 {
                continue;
            }
            if x < 0.0 || x >= self.width {
                continue;
            }
            // One flake per few pixels of snow, each with a random sideways
            // push and a small hop so the pile visibly breaks apart.
            let count = 1 + (h / 3.0) as usize;
            for _ in 0..count {
                let vx = (self.rng.f32() * 2.0 - 1.0) * strength;
                let vy = -self.rng.f32() * strength * 0.5;
                let pos = Vec2::new(x + (self.rng.f32() - 0.5) * BUCKET_PX, top - h);
                let carried = (from, h / count as f32);
                self.push_debris(&mut debris, pos, Vec2::new(vx, vy), carried);
            }
        }
    }

    /// The delay, in seconds, before a pile on a surface at `surface_y` may
    /// start growing: the base delay plus the time a flake needs to fall from
    /// the top of the screen to that surface.
    fn growth_delay_for(&self, surface_y: f32) -> f32 {
        let fall_speed = self.cfg.fall_speed.max(1.0);
        self.cfg.base_growth_delay + surface_y.max(0.0) / fall_speed
    }

    /// Advance the timer-driven growth of every pile by `dt`.
    ///
    /// A pile grows only while it is snowing, once its delay has passed, and in
    /// columns where a flake is falling. A window's pile also only grows where
    /// its top edge is visible: snow does not gather on the hidden part of a
    /// window that is behind another one.
    fn grow_piles(&mut self, dt: f32) {
        let cap = self.cfg.dusting_cap.min(self.cfg.max_pile).max(0.0);
        let step = self.cfg.growth_rate.max(0.0) * dt;
        let cursor = self.cursor;
        // Whether the cursor could reach a pile in column `x` on a surface at
        // `base`, at any height up to the cap. Snow does not gather there:
        // otherwise a resting cursor would knock every fresh sliver loose
        // again, frame after frame, and pour out an endless stream of flakes.
        let near_cursor = move |x: f32, base: f32| {
            cursor.is_some_and(|(c, r)| {
                let dx = x - c.x;
                let dy = c.y.clamp(base - cap, base) - c.y;
                dx * dx + dy * dy <= r * r
            })
        };

        self.ground_elapsed += dt;
        let ground_ready = self.ground_elapsed >= self.growth_delay_for(self.floor);
        for (b, (h, &falling)) in self.ground.iter_mut().zip(&self.falling_in_bucket).enumerate() {
            let x = (b as f32 + 0.5) * BUCKET_PX;
            if self.snowing && ground_ready && falling && *h < cap && !near_cursor(x, self.floor) {
                *h = (*h + step).min(cap);
            }
        }

        for i in 0..self.windows.len() {
            self.windows[i].elapsed += dt;
            let w = &self.windows[i];
            let top = w.rect.top as f32;
            // A top that is off-screen or at/below the floor (the taskbar
            // itself) gathers nothing; the floor already holds that snow.
            if !self.snowing || top <= 0.0 || top >= self.floor {
                continue;
            }
            if w.elapsed < self.growth_delay_for(top) {
                continue;
            }
            let growing: Vec<bool> = (0..w.piles.len())
                .map(|k| {
                    let x = w.bucket_center_x(k);
                    self.ground_bucket(x)
                        .is_some_and(|b| self.falling_in_bucket[b])
                        && self.top_visible(i, x)
                        && !near_cursor(x, top)
                })
                .collect();
            for (h, grow) in self.windows[i].piles.iter_mut().zip(growing) {
                if grow && *h < cap {
                    *h = (*h + step).min(cap);
                }
            }
        }
    }

    /// Advance the simulation by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        self.time += dt;
        self.snowing = self.cfg.density > 0;
        if self.cfg.simulate_snowfall {
            self.maintain_density();
        }

        let floor = self.floor;
        let wind = self.cfg.wind;
        let time = self.time;
        let width = self.width;
        let settles = self.cfg.loose_snow_settles;
        let max_pile = self.cfg.max_pile;
        let windows = &mut self.windows;
        let ground = &self.ground;
        let falling_in_bucket = &mut self.falling_in_bucket;
        falling_in_bucket.fill(!self.cfg.simulate_snowfall);

        // Flakes fall behind windows all the way to the floor (raised by the
        // snow already there), where they are retired.
        self.flakes.retain_mut(|f| {
            let drift = wind * (time * 0.8 + f.drift_phase).sin();
            if settles && f.debris {
                f.vel.x += (drift - f.vel.x) * (DRAG * dt).min(1.0);
            } else {
                f.vel.x = drift;
            }
            let from_y = f.pos.y;
            // Gravity, clamped to the flake's own terminal speed: normal snow
            // keeps its pace while anything flung upward arcs back down.
            f.vel.y = (f.vel.y + GRAVITY * dt).min(f.terminal_speed);
            f.pos.x = (f.pos.x + f.vel.x * dt).clamp(0.0, width);
            f.pos.y += f.vel.y * dt;

            if f.pos.y + f.radius < -TOP_CULL_MARGIN_PX {
                return false;
            }
            if settles && f.debris && f.vel.y > 0.0 && settle(windows, f, from_y, max_pile) {
                return false;
            }
            let b = ((f.pos.x / BUCKET_PX) as usize).min(ground.len() - 1);
            let keep = f.pos.y + f.radius < floor - ground[b];
            if keep {
                falling_in_bucket[b] = true;
            }
            keep
        });

        self.grow_piles(dt);
        if !self.cfg.snow_on_windows {
            for w in self.windows.iter_mut().filter(|w| w.id != DOCK) {
                w.piles.fill(0.0);
            }
        }
        if !self.cfg.snow_on_floor {
            self.ground.fill(0.0);
        }
        // The cursor is reported afresh every frame it is on this monitor.
        self.cursor = None;

        if self.cfg.melt_rate > 0.0 {
            let melt = self.cfg.melt_rate * dt;
            let piles = self
                .ground
                .iter_mut()
                .chain(self.windows.iter_mut().flat_map(|w| w.piles.iter_mut()));
            for h in piles {
                *h = (*h - melt).max(0.0);
            }
        }
    }

    /// Scatter nearby snow away from the cursor: visible piles within `radius`
    /// are knocked loose into outward-moving flakes, and falling flakes within
    /// `radius` slide sideways around it. Snow hidden behind a window is left
    /// alone. Call once per frame, before [`step`](SnowField::step).
    ///
    /// `strength` scales the push (pixels per second at the cursor center,
    /// tapering to zero at the edge of the radius).
    ///
    /// Falling flakes are only ever pushed sideways, never up: the cursor acts
    /// like a solid ball that snow flows around. An earlier version added
    /// upward velocity every frame, which outweighed gravity above the cursor,
    /// so flakes hovered there forever and piled up until they used up the
    /// whole snowfall budget.
    pub fn apply_cursor(&mut self, cursor: Vec2, radius: f32, strength: f32) {
        if radius <= 0.0 {
            return;
        }
        self.cursor = Some((cursor, radius));
        let r2 = radius * radius;
        let width = self.width;

        for f in &mut self.flakes {
            let dx = f.pos.x - cursor.x;
            let dy = f.pos.y - cursor.y;
            let d2 = dx * dx + dy * dy;
            if d2 > r2 {
                continue;
            }
            let d = d2.sqrt();
            let falloff = 1.0 - d / radius;
            // Straight above or below the cursor, pick a side per flake.
            let side = if dx.abs() > 0.01 {
                dx.signum()
            } else if f.drift_phase < std::f32::consts::PI {
                -1.0
            } else {
                1.0
            };
            // At least a gentle nudge so a flake on the rim still slides off.
            let push = strength * falloff.max(0.15);
            f.vel.x = side * push;
            f.pos.x = (f.pos.x + side * push * CURSOR_FRAME_S).clamp(0.0, width);
        }

        // The flung velocity for a pile surface at `(x, y)`, or `None` if it
        // is outside the cursor radius.
        let fling = |x: f32, y: f32| -> Option<Vec2> {
            let (dx, dy) = (x - cursor.x, y - cursor.y);
            let d2 = dx * dx + dy * dy;
            if d2 > r2 {
                return None;
            }
            let d = d2.sqrt().max(1.0);
            let speed = strength * (1.0 - (d / radius).min(1.0));
            Some(Vec2::new((dx / d) * speed, (dy / d) * speed - speed * 0.25))
        };

        let all = self.windows.len();
        // (position, velocity, pile height knocked loose, window)
        let mut spawned = Vec::new();
        for b in 0..self.ground.len() {
            let h = self.ground[b];
            if h < MIN_KNOCK_PX {
                continue;
            }
            let x = (b as f32 + 0.5) * BUCKET_PX;
            let y = self.floor - h;
            if self.covered_by_front(all, x, y - 0.5) {
                continue;
            }
            if let Some(vel) = fling(x, y) {
                spawned.push((Vec2::new(x, y), vel, h, 0));
                self.ground[b] = 0.0;
            }
        }
        for i in 0..self.windows.len() {
            for k in 0..self.windows[i].piles.len() {
                let h = self.windows[i].piles[k];
                if h < MIN_KNOCK_PX {
                    continue;
                }
                let x = self.windows[i].bucket_center_x(k);
                if !self.top_visible(i, x) {
                    continue;
                }
                let y = self.windows[i].rect.top as f32 - h;
                if let Some(vel) = fling(x, y) {
                    spawned.push((Vec2::new(x, y), vel, h, self.windows[i].id));
                    self.windows[i].piles[k] = 0.0;
                }
            }
        }
        let mut debris = self.debris_count();
        for (pos, vel, h, from) in spawned {
            // One flake per few pixels of snow, like a shaken-off pile.
            let count = 1 + (h / 4.0) as usize;
            for _ in 0..count {
                let jitter = Vec2::new(
                    (self.rng.f32() - 0.5) * strength * 0.4,
                    -self.rng.f32() * strength * 0.2,
                );
                let pos = Vec2::new(pos.x + (self.rng.f32() - 0.5) * BUCKET_PX, pos.y);
                let vel = Vec2::new(vel.x + jitter.x, vel.y + jitter.y);
                self.push_debris(&mut debris, pos, vel, (from, h / count as f32));
            }
        }
    }

    /// The visible piles whose snow comes within `radius` of `p`: the window
    /// (`None` for the floor) and bucket of each.
    #[cfg(target_os = "macos")]
    fn piles_near(&self, p: Vec2, radius: f32) -> impl Iterator<Item = (Option<usize>, usize)> + '_ {
        let near = move |x: f32, base: f32, h: f32| {
            let dy = p.y.clamp(base - h, base) - p.y;
            h >= MIN_KNOCK_PX && (x - p.x).hypot(dy) <= radius
        };
        let all = self.windows.len();
        let ground = (0..self.ground.len()).filter_map(move |b| {
            let (x, h) = ((b as f32 + 0.5) * BUCKET_PX, self.ground[b]);
            (near(x, self.floor, h) && !self.covered_by_front(all, x, self.floor - h - 0.5))
                .then_some((None, b))
        });
        let windows = self.windows.iter().enumerate().flat_map(move |(i, w)| {
            (0..w.piles.len()).filter_map(move |k| {
                let x = w.bucket_center_x(k);
                (near(x, w.rect.top as f32, w.piles[k]) && self.top_visible(i, x))
                    .then_some((Some(i), k))
            })
        });
        ground.chain(windows)
    }

    /// Whether there is settled snow within `radius` of `p`.
    #[cfg(target_os = "macos")]
    pub fn has_snow_near(&self, p: Vec2, radius: f32) -> bool {
        self.piles_near(p, radius).next().is_some()
    }

    /// Pick up the settled snow within `radius` of `p`. Returns how much, as an
    /// area in square pixels.
    #[cfg(target_os = "macos")]
    pub fn gather(&mut self, p: Vec2, radius: f32) -> f32 {
        let near: Vec<_> = self.piles_near(p, radius).collect();
        near.into_iter()
            .map(|(window, k)| {
                let pile = match window {
                    Some(i) => &mut self.windows[i].piles[k],
                    None => &mut self.ground[k],
                };
                std::mem::take(pile) * BUCKET_PX
            })
            .sum()
    }

    #[cfg(target_os = "macos")]
    fn pile_index(&self, on: Option<u64>) -> Option<usize> {
        self.windows.iter().position(|w| Some(w.id) == on)
    }

    /// Height of the top edge of a window, or of the floor (`None`), if it is
    /// there.
    #[cfg(target_os = "macos")]
    pub fn surface_y(&self, on: Option<u64>) -> Option<f32> {
        match on {
            None => Some(self.floor),
            Some(_) => self.pile_index(on).map(|i| self.windows[i].rect.top as f32),
        }
    }

    /// From where to where there is visible snow on a surface.
    #[cfg(target_os = "macos")]
    pub fn snowy_span(&self, on: Option<u64>) -> Option<(f32, f32)> {
        let mut snowy: Vec<f32> = match on {
            None => (0..self.ground.len())
                .filter(|&b| self.ground[b] >= MIN_KNOCK_PX)
                .map(|b| (b as f32 + 0.5) * BUCKET_PX)
                .filter(|&x| !self.covered_by_front(self.windows.len(), x, self.floor - 0.5))
                .collect(),
            Some(_) => {
                let i = self.pile_index(on)?;
                let w = &self.windows[i];
                (0..w.piles.len())
                    .filter(|&k| w.piles[k] >= MIN_KNOCK_PX)
                    .map(|k| w.bucket_center_x(k))
                    .filter(|&x| x >= 0.0 && x < self.width && self.top_visible(i, x))
                    .collect()
            }
        };
        let last = snowy.pop()?;
        Some((snowy.first().copied().unwrap_or(last), last))
    }

    /// Sweep away the snow between `left` and `right` on a surface, towards
    /// `direction`. Nothing gathers on that surface for a while.
    #[cfg(target_os = "macos")]
    pub fn sweep(&mut self, on: Option<u64>, left: f32, right: f32, direction: f32) {
        let mut swept = Vec::new();
        let mut take = |x: f32, pile: &mut f32| {
            if (left..=right).contains(&x) && *pile > 0.0 {
                swept.push((x, std::mem::take(pile)));
            }
        };
        let base = match self.pile_index(on) {
            Some(i) => {
                let w = &mut self.windows[i];
                w.elapsed = -SWEPT_SECONDS;
                let first = w.rect.left as f32 + 0.5 * BUCKET_PX;
                for (k, pile) in w.piles.iter_mut().enumerate() {
                    take(first + k as f32 * BUCKET_PX, pile);
                }
                w.rect.top as f32
            }
            None if on.is_none() => {
                self.ground_elapsed = -SWEPT_SECONDS;
                for (b, pile) in self.ground.iter_mut().enumerate() {
                    take((b as f32 + 0.5) * BUCKET_PX, pile);
                }
                self.floor
            }
            None => return,
        };
        let mut debris = self.debris_count();
        for (x, h) in swept {
            for _ in 0..1 + (h / 4.0) as usize {
                let vel = Vec2::new(
                    direction * (60.0 + self.rng.f32() * 120.0),
                    -80.0 - self.rng.f32() * 120.0,
                );
                // It carries nothing: swept snow is not to pile up elsewhere.
                self.push_debris(&mut debris, Vec2::new(x, base - h), vel, (on.unwrap_or(0), 0.0));
            }
        }
    }

    /// Blow away all that has settled. Returns where the visible part of it was,
    /// at most `most` places. Nothing gathers for a while.
    #[cfg(target_os = "macos")]
    pub fn blow(&mut self, most: usize) -> Vec<Vec2> {
        const CALM_SECONDS: f32 = 15.0;
        let mut places = Vec::new();
        for (i, w) in self.windows.iter().enumerate() {
            for (k, &h) in w.piles.iter().enumerate().filter(|p| *p.1 >= MIN_KNOCK_PX) {
                let x = w.bucket_center_x(k);
                if x >= 0.0 && x < self.width && self.top_visible(i, x) {
                    places.push((x, w.rect.top as f32, h));
                }
            }
        }
        for (b, &h) in self.ground.iter().enumerate().filter(|p| *p.1 >= MIN_KNOCK_PX) {
            let x = (b as f32 + 0.5) * BUCKET_PX;
            if !self.covered_by_front(self.windows.len(), x, self.floor - 0.5) {
                places.push((x, self.floor, h));
            }
        }
        for w in &mut self.windows {
            w.piles.fill(0.0);
            w.elapsed = -CALM_SECONDS;
        }
        self.ground.fill(0.0);
        self.ground_elapsed = -CALM_SECONDS;
        self.rng.shuffle(&mut places);
        // High piles give more.
        let bits = places.iter().flat_map(|&(x, base, h)| {
            let n = 1 + (h / 8.0) as usize;
            (0..n).map(move |i| Vec2::new(x, base - h * (i as f32 + 0.5) / n as f32))
        });
        bits.take(most).collect()
    }

    /// Pour `snow`, an area in square pixels, onto a surface around `x`, as a
    /// dune.
    #[cfg(target_os = "macos")]
    pub fn heap(&mut self, on: Option<u64>, x: f32, snow: f32) {
        // How many times as wide as high.
        const FLAT: f32 = 3.2;
        let high = (snow / FLAT).sqrt();
        let wide = high * FLAT;
        let max = self.cfg.max_pile;
        let (first, piles) = match (self.pile_index(on), on) {
            (Some(i), _) => (self.windows[i].rect.left as f32, &mut self.windows[i].piles),
            (None, None) => (0.0, &mut self.ground),
            _ => return,
        };
        for (k, pile) in piles.iter_mut().enumerate() {
            let away = (first + (k as f32 + 0.5) * BUCKET_PX - x) / wide;
            if away.abs() < 1.0 {
                let part = (away * std::f32::consts::FRAC_PI_2).cos().powi(2);
                *pile = (*pile + high * part).min(max);
            }
        }
    }

    /// Width, and height of the floor.
    #[cfg(target_os = "macos")]
    pub fn size(&self) -> (f32, f32) {
        (self.width, self.floor)
    }

    /// Everything to draw, in monitor-local pixels: falling flakes, then the
    /// floor snow, then each window's snow from the back window forward, so
    /// later items are drawn over earlier ones.
    pub fn renderables(&self) -> impl Iterator<Item = Renderable> + '_ {
        let all = self.windows.len();
        let time = self.time;
        let flakes = self.flakes.iter().map(move |f| Renderable::Flake {
            pos: f.pos,
            radius: f.radius,
            crystal: f.crystal,
            // Each crystal turns slowly, in its own direction and phase.
            angle: f.drift_phase + time * (f.drift_phase - std::f32::consts::PI) * 0.15,
        });
        let full_height = self.cfg.dusting_cap.min(self.cfg.max_pile).max(1.0);

        let ground = (0..self.ground.len()).filter_map(move |b| {
            let h = self.ground[b];
            if h <= 0.0 {
                return None;
            }
            let top_y = self.floor - h;
            let neighbour = |n: Option<usize>| {
                n.and_then(|n| self.ground.get(n))
                    .filter(|&&nh| nh > 0.0)
                    .map_or(top_y, |nh| self.floor - nh)
            };
            let left = b as f32 * BUCKET_PX;
            Some(Renderable::Pile {
                left,
                right: (left + BUCKET_PX).min(self.width),
                top_y,
                base_y: self.floor,
                left_top_y: neighbour(b.checked_sub(1)),
                right_top_y: neighbour(Some(b + 1)),
                behind: all,
                anchor_x: 0.0,
                full_height,
                window_edges: None,
            })
        });

        let windows = self
            .windows
            .iter()
            .enumerate()
            .rev()
            .flat_map(move |(i, w)| {
                let base = w.rect.top as f32;
                let n = w.piles.len();
                // Crest y for bucket `k`, tapered into a rounded shoulder near
                // the window's left and right edges.
                let crest = move |k: usize| {
                    let dist = k.min(n - 1 - k);
                    base - w.piles[k] * shoulder_fraction(dist)
                };
                (0..n).filter_map(move |k| {
                    if w.piles[k] <= 0.0 {
                        return None;
                    }
                    let top_y = crest(k);
                    let neighbour = |m: Option<usize>| {
                        m.filter(|&m| m < n && w.piles[m] > 0.0)
                            .map_or(top_y, crest)
                    };
                    let left = w.rect.left as f32 + k as f32 * BUCKET_PX;
                    Some(Renderable::Pile {
                        left,
                        right: (left + BUCKET_PX).min(w.rect.right as f32),
                        top_y,
                        base_y: base,
                        left_top_y: neighbour(k.checked_sub(1)),
                        right_top_y: neighbour(Some(k + 1)),
                        behind: i,
                        anchor_x: w.rect.left as f32,
                        full_height,
                        window_edges: Some((w.rect.left as f32, w.rect.right as f32)),
                    })
                })
            });

        flakes.chain(ground).chain(windows)
    }
}

#[cfg(test)]
mod tests;
