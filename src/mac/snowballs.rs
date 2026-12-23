//! Snowballs: hold Option and drag through settled snow to roll one, let go to
//! throw it. It bursts where it lands and leaves a splat on a window.

use objc2::rc::Retained;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;

use super::sky::{image, image_layer};
use super::sleigh::in_layer;
use crate::geom::Vec2;
use crate::raster;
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

const SPRITE: i32 = 96;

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
}

/// The snowballs on one display.
#[derive(Default)]
pub struct Snowballs {
    held: Option<Ball>,
    flying: Vec<Ball>,
    crumbs: Vec<Crumb>,
    splats: Vec<Splat>,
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
                let picture = self
                    .ball
                    .get_or_insert_with(|| image(SPRITE, SPRITE, &raster::ball_sprite(SPRITE)));
                let layer = image_layer(picture);
                root.addSublayer(&layer);
                self.held = Some(Ball {
                    layer,
                    pos,
                    vel: Vec2::new(0.0, 0.0),
                    snow: 0.0,
                    airborne: 0.0,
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
                self.flying.push(ball);
            }
        }

        let (width, floor) = field.size();
        for mut ball in std::mem::take(&mut self.flying) {
            ball.airborne += dt;
            ball.vel.y += GRAVITY * dt;
            ball.pos.x += ball.vel.x * dt;
            ball.pos.y += ball.vel.y * dt;
            let p = ball.pos;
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

        self.crumbs.retain_mut(|c| {
            c.age += dt;
            c.vel.y += GRAVITY * dt;
            c.pos.x += c.vel.x * dt;
            c.pos.y += c.vel.y * dt;
            c.layer.setPosition(in_layer(c.pos, height));
            c.layer.setOpacity((1.0 - c.age / CRUMB_SECONDS).max(0.0));
            let keep = c.age < CRUMB_SECONDS;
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

    fn crumble(&mut self, root: &CALayer, p: Vec2, radius: f32) {
        let picture = self
            .ball
            .get_or_insert_with(|| image(SPRITE, SPRITE, &raster::ball_sprite(SPRITE)));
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
            });
        }
    }

    fn leave_splat(&mut self, root: &CALayer, window: &Window, p: Vec2, radius: f32) {
        if self.splats.len() >= MAX_SPLATS {
            self.splats.remove(0).layer.removeFromSuperlayer();
        }
        let picture = self
            .splat
            .get_or_insert_with(|| image(SPRITE, SPRITE, &raster::splat_sprite(SPRITE)));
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
        // Hold it still, so it drops onto the window instead of flying past it.
        for _ in 0..20 {
            tick(&mut balls, &mut field, &[Vec2::new(590.0, 98.0)], true);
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

    #[test]
    fn balls_grow_with_snow_within_limits() {
        assert_eq!(radius_for(0.0), MIN_RADIUS);
        assert!(radius_for(2000.0) > radius_for(800.0));
        assert_eq!(radius_for(1e9), MAX_RADIUS);
    }
}
