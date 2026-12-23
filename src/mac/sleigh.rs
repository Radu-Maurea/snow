//! Santa's sleigh: crosses the sky now and then, behind the app windows, and
//! drops presents when a snowball hits it. In other seasons a bird or a witch.

use objc2::rc::Retained;
use objc2_core_foundation::{CFData, CFRetained, CGAffineTransform};
use objc2_core_graphics::{CGColorRenderingIntent, CGDataProvider, CGImage};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::{kCAFilterNearest, CALayer};

use super::art;
use super::season::{self, Flyer};
use super::sky::{image, image_layer};
use crate::geom::Vec2;
use crate::raster;

/// Seconds from the start of one flight to the start of the next, unless Eco
/// mode decides.
const FLIGHT_EVERY: f32 = 50.0;

/// Points per second.
const SPEED: f32 = 230.0;

/// Size on screen: 1.5 points, 3 Retina pixels, for each pixel of the picture.
const SIZE: (f32, f32) = (243.0, 93.0);

/// The picture holds this many side by side, Santa's arm from out to up.
const ARM_FRAMES: usize = 3;

/// Presents lost per hit, and how fast they fall (points per second squared).
const PRESENTS: usize = 5;
const PRESENT_GRAVITY: f32 = 500.0;
const PRESENT_SIZE: i32 = 14;

struct Flight {
    layer: Retained<CALayer>,
    /// Center, in top-left points.
    pos: Vec2,
    /// Height it bobs around.
    level: f32,
    /// 1 to the right, -1 to the left.
    direction: f32,
    time: f32,
    /// Seconds since the last snowball hit.
    since_hit: Option<f32>,
}

struct Present {
    layer: Retained<CALayer>,
    pos: Vec2,
    vel: Vec2,
}

/// When the sleigh sets off.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Santa {
    /// Never: switched off.
    Off,
    /// Every [`FLIGHT_EVERY`] seconds.
    Regular,
    /// Not now, or right now: Eco mode decides.
    Wait,
    Now,
}

/// The sleigh over one display. Everything is drawn into the sky's layer.
pub struct Sleigh {
    picture: Option<CFRetained<CGImage>>,
    /// On screen.
    size: (f32, f32),
    who: Flyer,
    flight: Option<Flight>,
    presents: Vec<Present>,
    until_next: f32,
}

impl Sleigh {
    pub fn new(who: Flyer) -> Self {
        let (w, h) = art::FLYER;
        let (picture, size) = match who {
            Flyer::Santa => (decode_png(include_bytes!("../../assets/sleigh.png")), SIZE),
            _ => (
                Some(image(w * art::FRAMES, h, &art::flyer(who))),
                // 2 points for each pixel.
                (w as f32 * 2.0, h as f32 * 2.0),
            ),
        };
        Self {
            picture,
            size,
            who,
            flight: None,
            presents: Vec::new(),
            // The first one soon, so it is clear that there is one.
            until_next: 5.0,
        }
    }

    pub fn who(&self) -> Flyer {
        self.who
    }

    /// Move on by `dt` seconds in a sky of `size` points shown by `view`.
    pub fn advance(&mut self, view: &CALayer, size: (f32, f32), santa: Santa, dt: f32) {
        self.until_next -= dt;
        let mut due = santa == Santa::Now;
        if self.until_next <= 0.0 {
            self.until_next = FLIGHT_EVERY;
            due |= santa == Santa::Regular;
        }
        if due && self.flight.is_none() {
            self.take_off(view, size);
        }
        if santa == Santa::Off {
            self.clear();
        }

        if let Some(f) = &mut self.flight {
            f.time += dt;
            f.pos.x += f.direction * SPEED * dt;
            f.pos.y = f.level + (f.time * 1.6).sin() * 9.0;
            let mut tilt = (f.time * 1.6).cos() * 0.04;
            if let Some(t) = &mut f.since_hit {
                *t += dt;
                tilt += (*t * 11.0).sin() * 0.4 * (-*t * 1.6).exp();
            }
            f.layer.setContentsRect(frame_rect(match self.who {
                Flyer::Santa => arm_frame(f.time),
                _ => wing_frame(f.time),
            }));
            f.layer.setPosition(in_layer(f.pos, size.1));
            let (sin, cos) = (tilt as f64).sin_cos();
            let flip = f.direction as f64;
            f.layer.setAffineTransform(CGAffineTransform {
                a: cos * flip,
                b: sin * flip,
                c: -sin,
                d: cos,
                tx: 0.0,
                ty: 0.0,
            });
            let gone = if f.direction > 0.0 {
                f.pos.x > size.0 + self.size.0
            } else {
                f.pos.x < -self.size.0
            };
            if gone {
                f.layer.removeFromSuperlayer();
                self.flight = None;
            }
        }

        self.presents.retain_mut(|p| {
            p.vel.y += PRESENT_GRAVITY * dt;
            p.pos.x += p.vel.x * dt;
            p.pos.y += p.vel.y * dt;
            p.layer.setPosition(in_layer(p.pos, size.1));
            let keep = p.pos.y < size.1 + PRESENT_SIZE as f32;
            if !keep {
                p.layer.removeFromSuperlayer();
            }
            keep
        });
    }

    fn take_off(&mut self, view: &CALayer, size: (f32, f32)) {
        let Some(picture) = &self.picture else {
            return;
        };
        let layer = image_layer(picture);
        // Pixel art: enlarge it without blurring.
        // SAFETY: a constant exported by QuartzCore.
        layer.setMagnificationFilter(unsafe { kCAFilterNearest });
        layer.setBounds(NSRect::new(
            NSPoint::ZERO,
            NSSize::new(self.size.0 as f64, self.size.1 as f64),
        ));
        view.addSublayer(&layer);
        let direction = if fastrand::bool() { 1.0 } else { -1.0 };
        let start = if direction > 0.0 {
            -self.size.0
        } else {
            size.0 + self.size.0
        };
        let level = size.1 * (0.12 + fastrand::f32() * 0.5);
        self.flight = Some(Flight {
            layer,
            pos: Vec2::new(start, level),
            level,
            direction,
            time: 0.0,
            since_hit: None,
        });
    }

    pub fn flying(&self) -> bool {
        self.flight.is_some() || !self.presents.is_empty()
    }

    /// Whether a snowball at `p` (top-left points) touches the sleigh. If so it
    /// wobbles and loses some presents, drawn into `view`, `height` points tall.
    pub fn hit(&mut self, p: Vec2, view: &CALayer, height: f32) -> bool {
        let Some(f) = &mut self.flight else {
            return false;
        };
        if (p.x - f.pos.x).abs() > self.size.0 / 2.0 || (p.y - f.pos.y).abs() > self.size.1 / 2.0 {
            return false;
        }
        f.since_hit = Some(0.0);
        // The sack is at the back.
        let from = Vec2::new(f.pos.x - f.direction * self.size.0 * 0.38, f.pos.y);
        for i in 0..PRESENTS {
            let colors = [(179, 36, 47), (47, 138, 90), (90, 169, 255)];
            let pixels = match self.who {
                Flyer::Santa => raster::present_sprite(PRESENT_SIZE * 2, colors[i % colors.len()]),
                _ => art::charm(season::current(), PRESENT_SIZE * 2, i),
            };
            let layer = image_layer(&image(PRESENT_SIZE * 2, PRESENT_SIZE * 2, &pixels));
            let side = PRESENT_SIZE as f64;
            layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
            layer.setPosition(in_layer(from, height));
            view.addSublayer(&layer);
            self.presents.push(Present {
                layer,
                pos: from,
                vel: Vec2::new(
                    f.direction * SPEED * 0.5 + (fastrand::f32() - 0.5) * 160.0,
                    -60.0 - fastrand::f32() * 140.0,
                ),
            });
        }
        true
    }

    pub fn clear(&mut self) {
        for layer in self
            .flight
            .take()
            .map(|f| f.layer)
            .into_iter()
            .chain(self.presents.drain(..).map(|p| p.layer))
        {
            layer.removeFromSuperlayer();
        }
    }
}

/// Santa waves a few times, holds the arm up, and starts over.
fn arm_frame(time: f32) -> usize {
    const SWING: [usize; 4] = [2, 1, 0, 1];
    let t = time % 2.6;
    if t < 1.92 {
        SWING[(t / 0.12) as usize % SWING.len()]
    } else {
        2
    }
}

/// Wings beat down, up and down again, or a cloak flaps.
fn wing_frame(time: f32) -> usize {
    [0, 1, 2, 1][(time * 7.0) as usize % 4]
}

/// The part of the picture that shows `frame`, as a fraction of it.
fn frame_rect(frame: usize) -> NSRect {
    let width = 1.0 / ARM_FRAMES as f64;
    NSRect::new(
        NSPoint::new(frame as f64 * width, 0.0),
        NSSize::new(width, 1.0),
    )
}

/// Top-left point to a position in a layer `height` points tall, whose y axis
/// points up.
pub fn in_layer(p: Vec2, height: f32) -> NSPoint {
    NSPoint::new(p.x as f64, (height - p.y) as f64)
}

pub fn decode_png(bytes: &[u8]) -> Option<CFRetained<CGImage>> {
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(bytes)));
    // SAFETY: a null decode array means the default.
    unsafe {
        CGImage::with_png_data_provider(
            provider.as_deref(),
            std::ptr::null(),
            true,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn santa_waves_through_every_frame() {
        let frames: Vec<usize> = (0..260).map(|i| arm_frame(i as f32 * 0.01)).collect();
        for frame in 0..ARM_FRAMES {
            assert!(frames.contains(&frame));
        }
        assert!(frames.iter().all(|&f| f < ARM_FRAMES));
        assert_eq!([0.0, 0.15, 0.3, 0.45, 0.6].map(wing_frame), [0, 1, 2, 1, 0]);
    }

    #[test]
    fn the_picture_matches_its_size_on_screen() {
        let picture = decode_png(include_bytes!("../../assets/sleigh.png")).unwrap();
        let frame = CGImage::width(Some(&picture)) / ARM_FRAMES;
        assert_eq!(frame as f32 * 1.5, SIZE.0);
        assert_eq!(CGImage::height(Some(&picture)) as f32 * 1.5, SIZE.1);
    }
}
