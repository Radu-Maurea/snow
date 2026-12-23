//! What drifts through the sky one by one: petals, leaves, dandelion seeds,
//! fireflies, butterflies and soap bubbles. A few dozen at most: each is a layer
//! that only gets moved and turned.

use std::time::Duration;

use objc2::rc::Retained;
use objc2_core_foundation::CGAffineTransform;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;

use super::art;
use super::season::Drift;
use super::sky::{image, image_layer};
use super::sleigh::in_layer;
use crate::geom::Vec2;

/// How many there are of each kind, for `density` flakes and `kinds` of them.
fn count(drift: Drift, density: usize, kinds: usize) -> usize {
    let all = match density {
        0 => return 0,
        1..=150 => 12,
        151..=300 => 22,
        301..=600 => 34,
        _ => 48,
    };
    let share = match drift {
        Drift::Petals | Drift::Leaves => all,
        Drift::Fireflies | Drift::Dandelions => all * 2 / 3,
        Drift::Bubbles => all / 2,
        Drift::Butterflies => all / 5,
    };
    (share / kinds.min(2)).max(2)
}

/// Time between frames that is enough for `drift`: slower than snow, it then
/// moves no further in each of them. Whole numbers of 60 Hz refreshes.
pub fn frame(drift: Drift) -> Duration {
    Duration::from_millis(match drift {
        Drift::Petals | Drift::Leaves | Drift::Butterflies => 50,
        Drift::Dandelions | Drift::Fireflies | Drift::Bubbles => 66,
    })
}

struct Drifter {
    drift: Drift,
    layer: Retained<CALayer>,
    pos: Vec2,
    /// Points per second, sideways and down.
    speed: Vec2,
    /// Makes each move in its own time.
    phase: f32,
    size: f32,
}

/// How one looks at a moment, apart from where it is.
struct Pose {
    /// Beside its path.
    sway: Vec2,
    angle: f32,
    /// How wide it looks, as it turns over or beats its wings.
    width: f32,
    opacity: f32,
}

impl Drifter {
    fn new(drift: Drift, layer: Retained<CALayer>, size: f32, room: (f32, f32)) -> Self {
        let r = fastrand::f32;
        let side = if fastrand::bool() { 1.0 } else { -1.0 };
        let speed = match drift {
            Drift::Petals => Vec2::new(8.0 + 14.0 * r(), 32.0 + 22.0 * r()),
            Drift::Leaves => Vec2::new(-10.0 + 24.0 * r(), 46.0 + 34.0 * r()),
            Drift::Dandelions => Vec2::new(18.0 + 20.0 * r(), 7.0 + 9.0 * r()),
            Drift::Fireflies => Vec2::new(side * (6.0 + 8.0 * r()), 0.0),
            Drift::Butterflies => Vec2::new(side * (34.0 + 26.0 * r()), 0.0),
            Drift::Bubbles => Vec2::new(-6.0 + 12.0 * r(), -22.0 - 20.0 * r()),
        };
        // Those that fall come one after the other from the top, as snow does.
        let y = match drift {
            Drift::Petals | Drift::Leaves => -room.1 * r(),
            Drift::Bubbles => room.1 * (1.0 + r()),
            _ => room.1 * (0.08 + 0.84 * r()),
        };
        let x = match drift {
            Drift::Butterflies => room.0 * (0.5 - side * (0.5 + 0.5 * r())),
            _ => room.0 * r(),
        };
        Self {
            drift,
            layer,
            pos: Vec2::new(x, y),
            speed,
            phase: r() * 100.0,
            size,
        }
    }

    fn pose(&self, time: f32) -> Pose {
        let t = time + self.phase;
        let still = Pose {
            sway: Vec2::new(0.0, 0.0),
            angle: 0.0,
            width: 1.0,
            opacity: 1.0,
        };
        match self.drift {
            // Rocks to and fro, turning over now and then.
            Drift::Petals | Drift::Leaves => Pose {
                sway: Vec2::new((t * 1.4).sin() * 26.0, (t * 2.8).cos() * 5.0),
                angle: self.phase + t * 0.35 + (t * 1.4).cos() * 0.7,
                width: 0.35 + 0.65 * (t * 0.9).cos().abs(),
                ..still
            },
            Drift::Dandelions => Pose {
                sway: Vec2::new(0.0, (t * 0.7).sin() * 14.0),
                angle: 0.25 + (t * 0.9).sin() * 0.22,
                ..still
            },
            Drift::Fireflies => Pose {
                sway: Vec2::new((t * 0.5).sin() * 40.0, (t * 0.83).sin() * 28.0),
                opacity: ((t * 1.5).sin() * 1.4).clamp(0.0, 1.0),
                ..still
            },
            Drift::Butterflies => Pose {
                sway: Vec2::new(0.0, (t * 1.1).sin() * 34.0 + (t * 3.7).sin() * 7.0),
                angle: self.speed.x.signum() * (0.5 + 0.2 * (t * 1.1).cos()),
                width: 0.25 + 0.75 * (t * 7.0).sin().abs(),
                ..still
            },
            Drift::Bubbles => Pose {
                sway: Vec2::new((t * 0.8).sin() * 16.0, 0.0),
                width: 1.0 + 0.04 * (t * 3.0).sin(),
                ..still
            },
        }
    }

    /// Move on by `dt` seconds. Whoever leaves the sky comes in again opposite.
    fn advance(&mut self, dt: f32, room: (f32, f32)) {
        // Sways included.
        const MARGIN: f32 = 60.0;
        self.pos.x += self.speed.x * dt;
        self.pos.y += self.speed.y * dt;
        let wide = room.0 + 2.0 * MARGIN;
        self.pos.x = (self.pos.x + MARGIN).rem_euclid(wide) - MARGIN;
        let gone = match self.speed.y {
            down if down > 0.0 => self.pos.y > room.1 + MARGIN,
            up if up < 0.0 => self.pos.y < -MARGIN,
            _ => false,
        };
        if gone {
            self.pos.y -= (room.1 + 2.0 * MARGIN) * self.speed.y.signum();
            self.pos.x = room.0 * fastrand::f32();
        }
    }

    fn show(&self, time: f32, height: f32) {
        let pose = self.pose(time);
        let at = Vec2::new(self.pos.x + pose.sway.x, self.pos.y + pose.sway.y);
        self.layer.setPosition(in_layer(at, height));
        self.layer.setOpacity(pose.opacity);
        // Layers count angles the other way.
        let (sin, cos) = (-pose.angle as f64).sin_cos();
        let (w, s) = ((pose.width * self.size) as f64, self.size as f64);
        self.layer.setAffineTransform(CGAffineTransform {
            a: cos * w,
            b: sin * w,
            c: -sin * s,
            d: cos * s,
            tx: 0.0,
            ty: 0.0,
        });
    }
}

/// All that drifts over one display.
#[derive(Default)]
pub struct Drifters {
    /// Holds them all; fades with the snowfall.
    whole: Option<Retained<CALayer>>,
    all: Vec<Drifter>,
}

impl Drifters {
    /// Replace them by `drifts` in a sky of `room` points shown by `view`.
    /// `rich` ones look different, nearly each of them.
    pub fn place(
        &mut self,
        view: &CALayer,
        drifts: &[Drift],
        rich: bool,
        density: usize,
        room: (f32, f32),
    ) {
        self.clear();
        let whole = CALayer::new();
        for &drift in drifts {
            let count = count(drift, density, drifts.len());
            let (range, size) = art::variety(drift, rich);
            let side = size * 2;
            let mut which: Vec<usize> = range.collect();
            fastrand::shuffle(&mut which);
            which.truncate(count);
            let picture = |&i: &usize| image(side, side, &art::drifter(drift, side, i));
            let pictures: Vec<_> = which.iter().map(picture).collect();
            for i in 0..count {
                let layer = image_layer(&pictures[i % pictures.len()]);
                let bounds = NSSize::new(size as f64, size as f64);
                layer.setBounds(NSRect::new(NSPoint::ZERO, bounds));
                whole.addSublayer(&layer);
                let size = 0.65 + 0.5 * fastrand::f32();
                self.all.push(Drifter::new(drift, layer, size, room));
            }
        }
        if !self.all.is_empty() {
            view.addSublayer(&whole);
            self.whole = Some(whole);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Move on by `dt` seconds at `time`, pushed by a `gust`, visible from 0 to 1.
    pub fn advance(&mut self, time: f32, dt: f32, gust: f32, visible: f32, room: (f32, f32)) {
        let Some(whole) = &self.whole else { return };
        whole.setHidden(visible == 0.0);
        if visible == 0.0 {
            return;
        }
        whole.setOpacity(visible);
        for drifter in &mut self.all {
            // The small ones farther away less.
            drifter.pos.x += gust * drifter.size * dt;
            drifter.advance(dt, room);
            drifter.show(time, room.1);
        }
    }

    fn clear(&mut self) {
        self.all.clear();
        if let Some(whole) = self.whole.take() {
            whole.removeFromSuperlayer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Drift::*;

    #[test]
    fn they_come_back_and_cross_the_whole_sky() {
        let room = (1000.0, 700.0);
        for drift in [Petals, Leaves, Dandelions, Fireflies, Butterflies, Bubbles] {
            for _ in 0..20 {
                let mut one = Drifter::new(drift, CALayer::new(), 1.0, room);
                let mut seen = false;
                for i in 0..4000 {
                    one.advance(0.05, room);
                    let pose = one.pose(i as f32 * 0.05);
                    assert!((0.0..=1.0).contains(&pose.opacity) && pose.width > 0.2);
                    let inside =
                        (0.0..room.0).contains(&one.pos.x) && (0.0..room.1).contains(&one.pos.y);
                    seen |= inside;
                    assert!(one.pos.x >= -60.0 && one.pos.x <= room.0 + 60.0);
                }
                assert!(seen, "{drift:?}");
            }
        }
    }

    #[test]
    fn none_moves_further_in_a_frame_than_heavy_snow() {
        // As fast as the largest flakes, 30 times a second.
        const SNOW: f32 = 90.0 * 1.75 / 30.0;
        for drift in [Petals, Leaves, Dandelions, Fireflies, Butterflies, Bubbles] {
            let dt = frame(drift).as_secs_f32();
            for _ in 0..50 {
                let mut one = Drifter::new(drift, CALayer::new(), 1.0, (1000.0, 700.0));
                let mut far = 0.0;
                for i in 0..200 {
                    let place =
                        |d: &Drifter, t| (d.pos.x + d.pose(t).sway.x, d.pos.y + d.pose(t).sway.y);
                    let (t, old) = (i as f32 * dt, one.pos);
                    let from = place(&one, t);
                    one.advance(dt, (1000.0, 700.0));
                    if (one.pos.x - old.x).abs() + (one.pos.y - old.y).abs() < 50.0 {
                        let to = place(&one, t + dt);
                        far += (to.0 - from.0).hypot(to.1 - from.1) / 200.0;
                    }
                }
                assert!(far <= SNOW, "{drift:?} {far}");
            }
        }
    }

    #[test]
    fn there_are_never_too_many() {
        for density in [0, 150, 300, 600, 1200] {
            let summer: usize = [Dandelions, Fireflies, Butterflies, Bubbles]
                .map(|d| count(d, density, 4))
                .iter()
                .sum();
            assert!(summer <= 60 && count(Leaves, density, 1) <= 48);
            assert_eq!(summer == 0, density == 0);
        }
    }
}
