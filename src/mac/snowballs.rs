//! Snowballs: hold Option and drag through settled snow to roll one, let go to
//! throw it. It bursts where it lands and leaves a splat on a window. A big one
//! that is let go gently stays where it lands, and three make a snowman. In other
//! seasons it becomes a dune instead, and three make something else on it. A gust
//! of wind blows all of it away.

use objc2::rc::Retained;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::{kCAFilterNearest, CALayer};

use super::season::Drift;
use super::sky::{image, image_layer, loose_bit, turned};
use super::sleigh::in_layer;
use super::{art, season};
use crate::geom::Vec2;
use crate::raster::{self, Ground};
use crate::sim::{SnowField, Window};

/// How close to the cursor snow is picked up.
const REACH: f32 = 20.0;

/// Ball radius in points: with the first snow, and at most.
const MIN_RADIUS: f32 = 5.0;
const MAX_RADIUS: f32 = 24.0;

/// Points per second squared.
const GRAVITY: f32 = 900.0;

/// Fastest throw, in points per second.
const MAX_SPEED: f32 = 2200.0;

/// Seconds a ball flies "towards the screen" before it can hit a window.
const FLIGHT_SECONDS: f32 = 0.35;

/// Seconds a splat takes to slide down and fade out, and how far it slides.
const SPLAT_SECONDS: f32 = 5.0;
const SPLAT_SLIDE: f32 = 40.0;

/// Seconds the crumbs of a burst ball are in the air.
const CRUMB_SECONDS: f32 = 0.7;

/// Splats at once; the oldest go first.
const MAX_SPLATS: usize = 12;

/// A ball let go slower than this, in points per second, and at least this big
/// is for a snowman.
const GENTLE_SPEED: f32 = 260.0;
const SNOWMAN_RADIUS: f32 = 9.0;

/// How far beside a snowman the next ball may be let go.
const STACK_REACH: f32 = 8.0;

/// Snowmen at once; the oldest falls apart.
const MAX_SNOWMEN: usize = 8;

const SPRITE: i32 = 96;

/// What the balls are made of.
fn ground() -> Ground {
    season::ground().unwrap_or(Ground::Snow)
}

/// The mouse during one tick, in local top-left points.
pub struct Mouse<'a> {
    /// The points passed since the last tick, ending at the current one.
    pub path: &'a [Vec2],
    pub pressed: bool,
    /// Whether Option is held (and snowballs are on).
    pub option: bool,
}

struct Ball {
    layer: Retained<CALayer>,
    pos: Vec2,
    vel: Vec2,
    /// Area of the snow in it, in square points.
    snow: f32,
    airborne: f32,
    /// It was let go gently.
    gentle: bool,
}

impl Ball {
    fn radius(&self) -> f32 {
        radius_for(self.snow)
    }

    fn show(&self, height: f32) {
        // The sprite's ball fills 80% of it.
        let side = self.radius() as f64 * 2.0 / 0.8;
        self.layer
            .setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
        self.layer.setPosition(in_layer(self.pos, height));
    }
}

/// Packed snow takes less room than the loose snow it was rolled from.
fn radius_for(snow: f32) -> f32 {
    (snow * 0.3 / std::f32::consts::PI)
        .sqrt()
        .clamp(MIN_RADIUS, MAX_RADIUS)
}

/// Balls on top of each other, a finished snowman if there are three.
struct Snowman {
    /// The window it stands on, or the floor.
    on: Option<u64>,
    /// Its middle, from the left edge of that window or of the screen.
    offset: f32,
    /// From the bottom up.
    balls: Vec<(Retained<CALayer>, f32)>,
    /// On the finished one, each with the ball it belongs to.
    parts: Vec<(Retained<CALayer>, usize)>,
    /// Where it stood last.
    foot: Vec2,
}

impl Snowman {
    /// Heights of the balls' centers above the foot, and of the top.
    fn heights(&self) -> (Vec<f32>, f32) {
        let mut top = 0.0;
        let centers = self
            .balls
            .iter()
            .map(|&(_, r)| {
                // Pressed into the one below.
                let center = f32::max(top - r * 0.25, 0.0) + r * 0.85;
                top = center + r;
                center
            })
            .collect();
        (centers, top)
    }

    fn contains(&self, p: Vec2) -> bool {
        let widest = self.balls.iter().map(|b| b.1).fold(0.0, f32::max);
        let above = self.foot.y - p.y;
        (p.x - self.foot.x).abs() <= widest && above >= 0.0 && above <= self.heights().1
    }

    fn layers(&self) -> impl Iterator<Item = &Retained<CALayer>> {
        let parts = self.parts.iter().map(|p| &p.0);
        self.balls.iter().map(|b| &b.0).chain(parts)
    }
}

struct Splat {
    layer: Retained<CALayer>,
    window: u64,
    /// Relative to the window's top-left corner.
    offset: Vec2,
    age: f32,
}

/// A bit of a burst ball. Drawn in front of the windows, unlike loose snow.
struct Crumb {
    layer: Retained<CALayer>,
    pos: Vec2,
    vel: Vec2,
    age: f32,
    /// Seconds until it is gone.
    life: f32,
    gravity: f32,
}

/// The snowballs on one display.
#[derive(Default)]
pub struct Snowballs {
    held: Option<Ball>,
    flying: Vec<Ball>,
    crumbs: Vec<Crumb>,
    splats: Vec<Splat>,
    snowmen: Vec<Snowman>,
    ball: Option<CFRetained<CGImage>>,
    splat: Option<CFRetained<CGImage>>,
}

impl Snowballs {
    /// Whether the mouse is, or could start, rolling a ball, and so should not
    /// reach the windows below. Only over snow: Option-clicks elsewhere are the
    /// user's.
    pub fn wants_mouse(&self, mouse: &Mouse, field: &SnowField) -> bool {
        self.held.is_some()
            || mouse.option
                && !mouse.pressed
                && mouse
                    .path
                    .last()
                    .is_some_and(|&p| field.has_snow_near(p, REACH))
    }

    /// Whether anything moves fast enough to need more frames.
    pub fn busy(&self) -> bool {
        self.held.is_some() || !self.flying.is_empty() || !self.crumbs.is_empty()
    }

    /// Whether anything is still visible.
    pub fn active(&self) -> bool {
        self.busy() || !self.splats.is_empty()
    }

    /// Move on by `dt` seconds. `captured` is whether the mouse was ours when
    /// its button went down, `windows` are local and frontmost first, and
    /// `hits_sleigh` tests, and scores, a hit at a point of open sky.
    #[allow(clippy::too_many_arguments)]
    pub fn advance(
        &mut self,
        root: &CALayer,
        height: f32,
        mouse: &Mouse,
        captured: bool,
        windows: &[Window],
        field: &mut SnowField,
        mut hits_sleigh: impl FnMut(Vec2) -> bool,
        dt: f32,
    ) {
        if self.held.is_none() && captured && mouse.pressed {
            if let Some(&pos) = mouse.path.last() {
                let picture = self.ball.get_or_insert_with(|| {
                    image(SPRITE, SPRITE, &raster::ball_sprite(SPRITE, ground()))
                });
                let layer = image_layer(picture);
                root.addSublayer(&layer);
                self.held = Some(Ball {
                    layer,
                    pos,
                    vel: Vec2::new(0.0, 0.0),
                    snow: 0.0,
                    airborne: 0.0,
                    gentle: false,
                });
            }
        }

        if let Some(ball) = &mut self.held {
            for &p in mouse.path {
                ball.snow += field.gather(p, REACH.max(ball.radius()));
            }
            if let Some(&now) = mouse.path.last() {
                // Smoothed, so a throw does not hang on the very last tick.
                let blend = 0.35;
                ball.vel.x += ((now.x - ball.pos.x) / dt - ball.vel.x) * blend;
                ball.vel.y += ((now.y - ball.pos.y) / dt - ball.vel.y) * blend;
                ball.pos = now;
            }
            ball.show(height);
        }
        if !mouse.pressed {
            if let Some(mut ball) = self.held.take() {
                let speed = ball.vel.x.hypot(ball.vel.y);
                let limit = (MAX_SPEED / speed.max(1.0)).min(1.0);
                ball.vel = Vec2::new(ball.vel.x * limit, ball.vel.y * limit);
                ball.gentle = speed < GENTLE_SPEED && ball.radius() >= SNOWMAN_RADIUS;
                self.flying.push(ball);
            }
        }

        let (width, floor) = field.size();
        for mut ball in std::mem::take(&mut self.flying) {
            ball.airborne += dt;
            ball.vel.y += GRAVITY * dt;
            ball.pos.x += ball.vel.x * dt;
            ball.pos.y += ball.vel.y * dt;
            if ball.gentle {
                let from_y = ball.pos.y - ball.vel.y * dt;
                if let Some(ball) = self.stack(root, ball, from_y, windows, field) {
                    ball.show(height);
                    self.flying.push(ball);
                }
                continue;
            }
            let p = ball.pos;
            if let Some(i) = self.snowmen.iter().position(|s| s.contains(p)) {
                let snowman = self.snowmen.remove(i);
                self.fall_apart(root, &snowman);
                ball.layer.removeFromSuperlayer();
                continue;
            }
            let window = windows
                .iter()
                .find(|w| w.rect.contains(p.x, p.y))
                .filter(|_| ball.airborne >= FLIGHT_SECONDS);
            let landed = p.y + ball.radius() >= floor;
            let open = !windows.iter().any(|w| w.rect.contains(p.x, p.y));
            // shortcut: a ball belongs to the display it was thrown on and is
            // gone past its sides; hand it over if people throw across displays.
            let gone = p.x < -MAX_RADIUS || p.x > width + MAX_RADIUS;
            let hit = window.is_some() || landed || (open && hits_sleigh(p));
            if !hit && !gone {
                ball.show(height);
                self.flying.push(ball);
                continue;
            }
            ball.layer.removeFromSuperlayer();
            if gone {
                continue;
            }
            self.crumble(root, p, ball.radius());
            if let Some(w) = window {
                self.leave_splat(root, w, p, ball.radius());
            }
        }

        self.stand(root, height, windows, floor);

        self.crumbs.retain_mut(|c| {
            c.age += dt;
            c.vel.y += c.gravity * dt;
            c.pos.x += c.vel.x * dt;
            c.pos.y += c.vel.y * dt;
            c.layer.setPosition(in_layer(c.pos, height));
            c.layer
                .setOpacity((1.0 - (c.age / c.life).powi(2)).max(0.0));
            let keep = c.age < c.life;
            if !keep {
                c.layer.removeFromSuperlayer();
            }
            keep
        });

        self.splats.retain_mut(|s| {
            s.age += dt;
            let window = windows.iter().find(|w| w.id == s.window);
            let keep = s.age < SPLAT_SECONDS && window.is_some();
            if let (true, Some(w)) = (keep, window) {
                let t = s.age / SPLAT_SECONDS;
                let pos = Vec2::new(
                    w.rect.left as f32 + s.offset.x,
                    w.rect.top as f32 + s.offset.y + t * t * SPLAT_SLIDE,
                );
                let top = windows.iter().find(|w| w.rect.contains(pos.x, pos.y));
                s.layer.setHidden(top.is_some_and(|t| t.id != s.window));
                s.layer.setOpacity(1.0 - t * t);
                s.layer.setPosition(in_layer(pos, height));
            } else {
                s.layer.removeFromSuperlayer();
            }
            keep
        });
    }

    /// Let a gently dropped ball, which fell from `from_y`, come to rest on a
    /// snowman, a window or the floor. Returns it if it is still falling.
    fn stack(
        &mut self,
        root: &CALayer,
        ball: Ball,
        from_y: f32,
        windows: &[Window],
        field: &mut SnowField,
    ) -> Option<Ball> {
        let (_, floor) = field.size();
        let (p, r) = (ball.pos, ball.radius());
        // Only snow keeps its shape.
        let falls_apart = ground() != Ground::Snow;
        if falls_apart {
            ball.layer.setOpacity(0.0);
        }
        let unfinished = self.snowmen.iter_mut().find(|s| {
            s.balls.len() < 3
                && (s.foot.x - p.x).abs() <= STACK_REACH + s.balls[0].1
                // Also one let go too low, next to the others.
                && (s.foot.y - s.heights().1..=s.foot.y + r).contains(&(p.y + r))
        });
        if let Some(snowman) = unfinished {
            snowman.balls.push((ball.layer, r));
            if falls_apart {
                field.heap(snowman.on, p.x, ball.snow);
            }
            let built = match snowman.balls.len() {
                3 => art::built(season::current()),
                _ => None,
            };
            if let Some(built) = built {
                // As high as they are.
                let (w, h) = art::BUILT;
                let layer = image_layer(&image(w, h, &built));
                // SAFETY: a constant exported by QuartzCore.
                layer.setMagnificationFilter(unsafe { kCAFilterNearest });
                let height = 2.0 * snowman.heights().0[1] as f64;
                let size = NSSize::new(height * w as f64 / h as f64, height);
                layer.setBounds(NSRect::new(NSPoint::ZERO, size));
                root.addSublayer(&layer);
                snowman.parts.push((layer, 1));
            } else if snowman.balls.len() == 3 {
                let side = SPRITE * 2;
                // The picture, its ball, and how many times as wide it is.
                let parts = [
                    (raster::snowman_arms_sprite(side), 1, 4.0),
                    (raster::snowman_face_sprite(side), 2, 3.0),
                ];
                for (pixels, ball, wider) in parts {
                    let layer = image_layer(&image(side, side, &pixels));
                    let side = snowman.balls[ball].1 as f64 * 2.0 * wider;
                    layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
                    root.addSublayer(&layer);
                    snowman.parts.push((layer, ball));
                }
            }
            return None;
        }
        // Let go at a snowy edge, its middle can already be a little below it.
        let window = windows.iter().enumerate().find(|(i, w)| {
            let top = w.rect.top as f32;
            from_y <= top + r
                && p.y + r >= top
                && (w.rect.left as f32..w.rect.right as f32).contains(&p.x)
                && !windows[..*i]
                    .iter()
                    .any(|f| f.rect.contains(p.x, top - 0.5))
        });
        let (on, offset, y) = match window {
            Some((_, w)) => (Some(w.id), p.x - w.rect.left as f32, w.rect.top as f32),
            None if p.y + r >= floor => (None, p.x, floor),
            None => {
                ball.layer.setOpacity(1.0);
                return Some(ball);
            }
        };
        if falls_apart {
            field.heap(on, p.x, ball.snow);
        }
        if self.snowmen.len() >= MAX_SNOWMEN {
            let oldest = self.snowmen.remove(0);
            self.fall_apart(root, &oldest);
        }
        self.snowmen.push(Snowman {
            on,
            offset,
            balls: vec![(ball.layer, r)],
            parts: Vec::new(),
            foot: Vec2::new(p.x, y),
        });
        None
    }

    /// Keep the snowmen on their windows. One whose window is gone, or no longer
    /// reaches that far, falls apart.
    fn stand(&mut self, root: &CALayer, height: f32, windows: &[Window], floor: f32) {
        for mut snowman in std::mem::take(&mut self.snowmen) {
            let window = windows.iter().position(|w| Some(w.id) == snowman.on);
            let in_front = match window {
                Some(i) => {
                    let rect = windows[i].rect;
                    snowman.foot = Vec2::new(rect.left as f32 + snowman.offset, rect.top as f32);
                    &windows[..i]
                }
                None => windows,
            };
            let lost = match window {
                Some(i) => snowman.offset > windows[i].rect.width() as f32,
                None => snowman.on.is_some(),
            };
            if lost {
                self.fall_apart(root, &snowman);
                continue;
            }
            if snowman.on.is_none() {
                snowman.foot.y = floor;
            }
            let foot = snowman.foot;
            let hidden = in_front
                .iter()
                .any(|w| w.rect.contains(foot.x, foot.y - 1.0));
            let (centers, _) = snowman.heights();
            let parts = snowman.parts.iter().map(|p| centers[p.1]);
            for (layer, up) in snowman.layers().zip(centers.iter().copied().chain(parts)) {
                layer.setHidden(hidden);
                layer.setPosition(in_layer(Vec2::new(foot.x, foot.y - up), height));
            }
            for (layer, r) in &snowman.balls {
                let side = *r as f64 * 2.0 / 0.8;
                layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
            }
            self.snowmen.push(snowman);
        }
    }

    /// Blow what lay at `places` away, to the right if `direction` is positive.
    /// What is finished stands firm.
    pub fn blow(&mut self, root: &CALayer, places: Vec<Vec2>, direction: f32) {
        if ground() != Ground::Snow {
            self.snowmen.retain(|s| {
                let finished = !s.parts.is_empty();
                if !finished {
                    s.layers().for_each(|l| l.removeFromSuperlayer());
                }
                finished
            });
        }
        let drift = match ground() {
            Ground::Petals | Ground::Eggs => Some(Drift::Petals),
            Ground::Leaves => Some(Drift::Leaves),
            Ground::Snow | Ground::Sand => None,
        };
        let pictures: Vec<_> = match drift {
            Some(drift) => {
                let side = art::variety(drift, false).1 * 2;
                let picture = |i| image(side, side, &art::drifter(drift, side, i));
                (0..4).map(picture).collect()
            }
            None => vec![loose_bit()],
        };
        let side = drift.map_or(9.0, |d| art::variety(d, false).1 as f64 * 0.8);
        for (i, pos) in places.into_iter().enumerate() {
            let layer = image_layer(&pictures[i % pictures.len()]);
            layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
            layer.setAffineTransform(turned(fastrand::f64() * std::f64::consts::TAU));
            root.addSublayer(&layer);
            let speed = 350.0 + 900.0 * fastrand::f32();
            self.crumbs.push(Crumb {
                layer,
                pos,
                vel: Vec2::new(direction * speed, -60.0 - 260.0 * fastrand::f32()),
                age: 0.0,
                life: 1.2 + 1.4 * fastrand::f32(),
                gravity: 130.0,
            });
        }
    }

    /// Knock over the snowmen between `left` and `right` on a surface.
    pub fn topple(&mut self, root: &CALayer, on: Option<u64>, left: f32, right: f32) {
        let (hit, kept) = std::mem::take(&mut self.snowmen)
            .into_iter()
            .partition(|s| s.on == on && (left..=right).contains(&s.foot.x));
        self.snowmen = kept;
        let hit: Vec<Snowman> = hit;
        for snowman in &hit {
            self.fall_apart(root, snowman);
        }
    }

    fn fall_apart(&mut self, root: &CALayer, snowman: &Snowman) {
        for (&(_, r), up) in snowman.balls.iter().zip(snowman.heights().0) {
            let center = Vec2::new(snowman.foot.x, snowman.foot.y - up);
            self.crumble(root, center, r);
        }
        for layer in snowman.layers() {
            layer.removeFromSuperlayer();
        }
    }

    fn crumble(&mut self, root: &CALayer, p: Vec2, radius: f32) {
        let picture = self
            .ball
            .get_or_insert_with(|| image(SPRITE, SPRITE, &raster::ball_sprite(SPRITE, ground())));
        for _ in 0..6 + radius as usize {
            let layer = image_layer(picture);
            let side = 4.0 + fastrand::f64() * 5.0;
            layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
            root.addSublayer(&layer);
            let (sin, cos) = (fastrand::f32() * std::f32::consts::TAU).sin_cos();
            let speed = 60.0 + fastrand::f32() * 200.0;
            self.crumbs.push(Crumb {
                layer,
                pos: p,
                vel: Vec2::new(cos * speed, sin * speed - 120.0),
                age: 0.0,
                life: CRUMB_SECONDS,
                gravity: GRAVITY,
            });
        }
    }

    fn leave_splat(&mut self, root: &CALayer, window: &Window, p: Vec2, radius: f32) {
        if self.splats.len() >= MAX_SPLATS {
            self.splats.remove(0).layer.removeFromSuperlayer();
        }
        let picture = self
            .splat
            .get_or_insert_with(|| image(SPRITE, SPRITE, &raster::splat_sprite(SPRITE, ground())));
        let layer = image_layer(picture);
        let side = radius as f64 * 5.0;
        layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
        root.addSublayer(&layer);
        self.splats.push(Splat {
            layer,
            window: window.id,
            offset: Vec2::new(p.x - window.rect.left as f32, p.y - window.rect.top as f32),
            age: 0.0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;
    use crate::sim::Config;

    #[test]
    fn a_ball_is_rolled_thrown_and_splats_on_a_window() {
        let (w, h) = (800.0, 600.0);
        let cfg = Config {
            simulate_snowfall: false,
            ..Config::default()
        };
        let window = Window {
            id: 7,
            rect: Rect::new(100, 100, 700, 560),
        };
        let mut field = SnowField::new(w, h, cfg);
        field.set_windows(&[window]);
        for _ in 0..200 {
            field.step(0.1);
        }
        let root = CALayer::new();
        let mut balls = Snowballs::default();
        fn mouse(path: &[Vec2], pressed: bool) -> Mouse<'_> {
            Mouse {
                path,
                pressed,
                option: true,
            }
        }
        let on_snow = [Vec2::new(200.0, 98.0)];
        let elsewhere = [Vec2::new(400.0, 300.0)];
        assert!(balls.wants_mouse(&mouse(&on_snow, false), &field));
        assert!(!balls.wants_mouse(&mouse(&elsewhere, false), &field));

        let tick = |balls: &mut Snowballs, field: &mut SnowField, path: &[Vec2], pressed| {
            let mouse = mouse(path, pressed);
            balls.advance(&root, h, &mouse, true, &[window], field, |_| false, 0.016);
        };
        // Roll along the window's top: the snow there ends up in the ball.
        for x in 20..60 {
            tick(
                &mut balls,
                &mut field,
                &[Vec2::new(x as f32 * 10.0, 98.0)],
                true,
            );
        }
        assert!(balls
            .held
            .as_ref()
            .is_some_and(|b| b.radius() > 2.0 * MIN_RADIUS));
        assert!(!field.has_snow_near(Vec2::new(400.0, 98.0), REACH));
        // Throw it down, onto the window.
        for i in 0..8 {
            let down = [Vec2::new(590.0, 98.0 + i as f32 * 8.0)];
            tick(&mut balls, &mut field, &down, true);
        }
        // Let go: it flies, then hits the window.
        for _ in 0..30 {
            tick(&mut balls, &mut field, &[], false);
        }
        assert!(balls.flying.is_empty() && !balls.crumbs.is_empty());
        assert_eq!(balls.splats.len(), 1);
        // The splat fades out.
        for _ in 0..400 {
            tick(&mut balls, &mut field, &[], false);
        }
        assert!(!balls.active());
        // SAFETY: the layers are only counted.
        assert!(unsafe { root.sublayers() }.is_none_or(|l| l.is_empty()));
    }

    fn step(
        balls: &mut Snowballs,
        root: &CALayer,
        field: &mut SnowField,
        windows: &[Window],
        ticks: usize,
    ) {
        let mouse = Mouse {
            path: &[],
            pressed: false,
            option: false,
        };
        for _ in 0..ticks {
            balls.advance(root, 600.0, &mouse, false, windows, field, |_| false, 0.016);
        }
    }

    #[test]
    fn three_gentle_balls_make_a_snowman_until_it_is_hit_or_swept() {
        let window = Window {
            id: 7,
            rect: Rect::new(100, 300, 700, 560),
        };
        let build = |on: Option<u64>| {
            let root = CALayer::new();
            let mut balls = Snowballs::default();
            let mut field = SnowField::new(800.0, 600.0, Config::default());
            let drop_y = if on.is_some() { 180.0 } else { 480.0 };
            let x = if on.is_some() { 400.0 } else { 50.0 };
            for (i, snow) in [4000.0, 2500.0, 1500.0].into_iter().enumerate() {
                balls.flying.push(Ball {
                    layer: CALayer::new(),
                    pos: Vec2::new(x + i as f32 * 4.0, drop_y),
                    vel: Vec2::new(0.0, 0.0),
                    snow,
                    airborne: 0.0,
                    gentle: true,
                });
                // The last one is let go too low.
                if i == 2 {
                    balls.flying[0].pos.y = if on.is_some() { 295.0 } else { 595.0 };
                }
                step(&mut balls, &root, &mut field, &[window], 60);
                assert!(balls.flying.is_empty() && balls.snowmen.len() == 1);
                assert_eq!(balls.snowmen[0].balls.len(), i + 1);
            }
            assert!(balls.snowmen[0].on == on && balls.snowmen[0].parts.len() == 2);
            assert!(!balls.active(), "a snowman at rest costs nothing");
            (root, balls, field)
        };
        // Its window carries it along, and closing the window ends it.
        let (root, mut balls, mut field) = build(Some(7));
        let moved = Window {
            id: 7,
            rect: Rect::new(150, 310, 750, 570),
        };
        step(&mut balls, &root, &mut field, &[moved], 1);
        let foot = balls.snowmen[0].foot;
        assert_eq!((foot.x, foot.y), (450.0, 310.0));
        step(&mut balls, &root, &mut field, &[], 1);
        assert!(balls.snowmen.is_empty());

        // The elf sweeps one off the floor.
        let (root, mut balls, _) = build(None);
        balls.topple(&root, Some(7), 0.0, 800.0);
        assert_eq!(balls.snowmen.len(), 1);
        balls.topple(&root, None, 40.0, 60.0);
        assert!(balls.snowmen.is_empty() && !balls.crumbs.is_empty());

        // A thrown ball knocks one over.
        let (root, mut balls, mut field) = build(None);
        balls.flying.push(Ball {
            layer: CALayer::new(),
            pos: Vec2::new(20.0, 560.0),
            vel: Vec2::new(900.0, 0.0),
            snow: 1000.0,
            airborne: 0.0,
            gentle: false,
        });
        step(&mut balls, &root, &mut field, &[], 5);
        assert!(balls.snowmen.is_empty() && balls.flying.is_empty());
    }

    #[test]
    fn balls_grow_with_snow_within_limits() {
        assert_eq!(radius_for(0.0), MIN_RADIUS);
        assert!(radius_for(2000.0) > radius_for(800.0));
        assert_eq!(radius_for(1e9), MAX_RADIUS);
    }

    #[test]
    fn balls_of_leaves_make_dunes_that_the_wind_takes() {
        season::pretend(season::Season::Autumn);
        let window = Window {
            id: 7,
            rect: Rect::new(100, 300, 700, 560),
        };
        let root = CALayer::new();
        let mut balls = Snowballs::default();
        let mut field = SnowField::new(800.0, 600.0, Config::default());
        field.set_windows(&[window]);
        let drop = |balls: &mut Snowballs, field: &mut SnowField| {
            balls.flying.push(Ball {
                layer: CALayer::new(),
                pos: Vec2::new(400.0, 200.0),
                vel: Vec2::new(0.0, 0.0),
                snow: 2000.0,
                airborne: 0.0,
                gentle: true,
            });
            step(balls, &root, field, &[window], 60);
        };
        drop(&mut balls, &mut field);
        let one = field.window_pile_at(7, 400.0);
        assert!(one > 15.0, "{one}");
        drop(&mut balls, &mut field);
        assert!(field.window_pile_at(7, 400.0) > one);
        assert_eq!(
            field.window_pile_at(7, 120.0),
            field.window_pile_at(7, 680.0)
        );

        let places = field.blow(200);
        assert!(!places.is_empty() && places.len() <= 200);
        assert_eq!(field.window_pile_at(7, 400.0), 0.0);
        balls.blow(&root, places, 1.0);
        // Nothing was finished, so nothing stands.
        assert!(balls.snowmen.is_empty() && balls.busy());
        step(&mut balls, &root, &mut field, &[window], 300);
        assert!(!balls.busy());

        // Three make a scarecrow, which stands firm.
        for _ in 0..3 {
            drop(&mut balls, &mut field);
        }
        assert_eq!(balls.snowmen[0].parts.len(), 1);
        let places = field.blow(200);
        balls.blow(&root, places, -1.0);
        assert_eq!(balls.snowmen.len(), 1);
    }
}
