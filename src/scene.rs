//! What is in the sky besides snow: what drifts in the other seasons, rain,
//! whoever flies by, the sun and a string of lights along the top.
//!
//! Windows draws all of it into the overlay's own buffer. No Win32 here, so it
//! is tested on any host. Sizes and speeds are in points, a pixel at 96 DPI.

#![cfg_attr(not(windows), allow(dead_code))]

use std::time::Duration;

use crate::art;
use crate::config::Settings;
use crate::drift::{self, count, Drifter};
use crate::geom::{spaced, swag, Vec2};
use crate::raster::{self, Bgra, Ground, Painter, Picture, Placing, Rgb, BULB_COLORS};
use crate::season::{self, Drift, Flyer, Season, CHOICES};
use crate::sim::{Config, Renderable};

/// The date and time, and whose Easter it is.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub orthodox: bool,
}

/// Everything that decides what is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub season: Season,
    pub night: bool,
    pub density: usize,
    pub lights: bool,
    pub visitors: bool,
    pub rain: bool,
}

impl Look {
    pub fn new(settings: &Settings, clock: &Clock) -> Self {
        let extras = &settings.extras;
        let chosen = CHOICES.iter().find(|c| c.2 == extras.season);
        let by_date = || season::on(clock.year, clock.month, clock.day, clock.orthodox);
        let season = chosen.and_then(|c| c.0).unwrap_or_else(by_date);
        Self {
            season,
            night: season::dark(clock.hour),
            density: settings.intensity.density(),
            lights: extras.lights,
            visitors: extras.visitors,
            rain: extras.rain && matches!(season, Season::Autumn | Season::Halloween),
        }
    }

    pub fn sim_config(&self) -> Config {
        Config {
            density: self.density,
            // What falls in the other seasons is drawn here; only piles are left.
            simulate_snowfall: self.season == Season::Winter,
            ..Config::default()
        }
    }
}

/// One of the things that hang still.
struct Hung {
    picture: usize,
    left: i32,
    top: i32,
}

struct Drop {
    pos: Vec2,
    speed: f32,
}

struct Flight {
    x: f32,
    level: f32,
    /// 1 to the right, -1 to the left.
    direction: f32,
    time: f32,
}

/// Seconds from the start of one flight to the start of the next.
const FLIGHT_EVERY: f32 = 50.0;
const FLIGHT_SPEED: f32 = 230.0;

const SUN_SIZE: f32 = 120.0;
const SUN_FROM_CORNER: (f32, f32) = (28.0, 44.0);

const BULB_SIZE: f32 = 30.0;
/// About how wide each arc of the string is, and how deep it hangs.
const ARC: (f32, f32) = (280.0, 26.0);
/// Seconds between twinkles.
const TWINKLE: f32 = 0.7;

/// Length of a drop of rain.
const DROP: f32 = 18.0;

/// All of it on one display.
pub struct Scene {
    look: Option<Look>,
    /// Of the display, in pixels.
    size: (i32, i32),
    /// Pixels in a point.
    scale: f32,
    /// Where the string of lights hangs, in pixels: below a taskbar at the top.
    top: i32,
    time: f32,
    drifters: Vec<(Drifter, usize)>,
    drifting: Vec<Picture>,
    drops: Vec<Drop>,
    drop: Option<Picture>,
    sun: Option<Picture>,
    wires: Vec<Hung>,
    wire: Vec<Picture>,
    bulbs: Vec<Hung>,
    bulb: Vec<Picture>,
    /// Loose bits of what lies on the windows, other than snow.
    bit: Option<Picture>,
    /// Whoever flies by, moving, and how many points each of its pixels is.
    flyer: Vec<Picture>,
    flyer_scale: f32,
    flight: Option<Flight>,
    until_flight: f32,
}

impl Scene {
    pub fn new(size: (i32, i32), scale: f32, top: i32) -> Self {
        Self {
            look: None,
            size,
            scale,
            top,
            time: 0.0,
            drifters: Vec::new(),
            drifting: Vec::new(),
            drops: Vec::new(),
            drop: None,
            sun: None,
            wires: Vec::new(),
            wire: Vec::new(),
            bulbs: Vec::new(),
            bulb: Vec::new(),
            bit: None,
            flyer: Vec::new(),
            flyer_scale: 1.0,
            flight: None,
            // The first one soon, so it is clear that there is one.
            until_flight: 5.0,
        }
    }

    /// Cover a display of another size.
    pub fn resize(&mut self, size: (i32, i32), scale: f32, top: i32) {
        if (self.size, self.scale, self.top) != (size, scale, top) {
            let look = self.look;
            *self = Self::new(size, scale, top);
            if let Some(look) = look {
                self.set_look(look);
            }
        }
    }

    /// Show `look`. Whether it differs from the one before.
    pub fn set_look(&mut self, look: Look) -> bool {
        let old = self.look.replace(look);
        if old == Some(look) {
            return false;
        }
        let room = self.room();
        let scale = self.scale;
        let pixels = |points: f32| (points * scale).round().max(1.0) as i32;

        self.drifters.clear();
        self.drifting.clear();
        let drifts = season::awake(look.season.drifts(), look.night);
        for &drift in &drifts {
            let (range, size) = art::variety(drift, true);
            let mut which: Vec<usize> = range.collect();
            fastrand::shuffle(&mut which);
            which.truncate(count(drift, look.density, drifts.len()));
            let first = self.drifting.len();
            // The largest is drawn in its own size.
            let side = pixels(size as f32 * LARGEST);
            for &i in &which {
                let picture = Picture::new(side, side, art::drifter(drift, side, i));
                self.drifting.push(picture);
            }
            for i in 0..count(drift, look.density, drifts.len()) {
                let size = LARGEST - 0.5 * fastrand::f32();
                let drifter = Drifter::new(drift, size, room);
                self.drifters.push((drifter, first + i % which.len()));
            }
        }

        self.drops.clear();
        self.drop = None;
        if look.rain && look.density > 0 {
            self.drops.extend((0..look.density / 4 + 20).map(|_| Drop {
                pos: Vec2::new(room.0 * fastrand::f32(), room.1 * fastrand::f32()),
                speed: 620.0 + 260.0 * fastrand::f32(),
            }));
            let (w, h) = (pixels(4.0), pixels(DROP));
            self.drop = Some(Picture::new(
                w,
                h,
                raster::paint(w, h, |x, y| {
                    // Leaning a little, and brighter at its lower end.
                    let t = y / h as f32;
                    let inside = 1.0 - (x - (w as f32 - 1.0 - t * w as f32 / 2.0)).abs();
                    (inside > 0.0).then_some((Rgb(176.0, 204.0, 236.0), 0.7 * t * inside))
                }),
            ));
        }

        self.sun = look.season.has_sun().then(|| {
            let side = pixels(SUN_SIZE);
            Picture::new(side, side, art::sun(side, look.night))
        });
        self.hang_lights(&look);

        let bit = pixels(12.0);
        self.bit = match look.season.ground() {
            Ground::Snow => None,
            Ground::Petals | Ground::Eggs => Some(art::drifter(Drift::Petals, bit, 0)),
            Ground::Leaves => Some(art::drifter(Drift::Leaves, bit, 1)),
            Ground::Sand => Some(art::grain(bit)),
        }
        .map(|pixels| Picture::new(bit, bit, pixels));

        let who = |look: Look| look.visitors.then(|| look.season.flyer(look.night));
        if old.and_then(who) != who(look) {
            self.flight = None;
            self.until_flight = 5.0;
            (self.flyer, self.flyer_scale) = match who(look) {
                Some(who) => flyer_pictures(who),
                None => (Vec::new(), 1.0),
            };
        }
        true
    }

    /// In points.
    fn room(&self) -> (f32, f32) {
        let (w, h) = self.size;
        (w as f32 / self.scale, h as f32 / self.scale)
    }

    fn hang_lights(&mut self, look: &Look) {
        for hung in [&mut self.wires, &mut self.bulbs] {
            hung.clear();
        }
        self.wire.clear();
        self.bulb.clear();
        if !look.lights {
            return;
        }
        let scale = self.scale;
        let side = (BULB_SIZE * scale).round() as i32;
        self.bulb.extend((0..BULB_COLORS.len()).map(|i| {
            let pixels = match look.season {
                Season::Winter => raster::bulb_sprite(side, BULB_COLORS[i]),
                season => art::charm(season, side, i),
            };
            Picture::new(side, side, pixels)
        }));

        // The same arc again and again, a pixel wider here and there.
        let width = self.size.0;
        let arcs = (width as f32 / (ARC.0 * scale)).round().max(1.0) as i32;
        let sag = ARC.1 * scale;
        let (w, h) = (width / arcs + 1, (sag + 4.0 * scale).ceil() as i32);
        let thick = 1.3 * scale;
        let wire = raster::paint(w, h, |x, y| {
            let t = x / w as f32;
            let edge = thick - (y - thick - 4.0 * t * (1.0 - t) * sag).abs();
            (edge > 0.0).then_some((Rgb(28.0, 74.0, 48.0), edge.min(1.0)))
        });
        self.wire.push(Picture::new(w, h, wire));
        for arc in 0..arcs {
            let (left, right) = (width * arc / arcs, width * (arc + 1) / arcs);
            self.wires.push(Hung {
                picture: 0,
                left,
                top: self.top,
            });
            let path = swag((left as f32, thick), (right as f32, thick), sag);
            for (x, y) in spaced(&path, 34.0 * scale) {
                // The socket is a little above the middle of the picture.
                self.bulbs.push(Hung {
                    picture: self.bulbs.len() % BULB_COLORS.len(),
                    left: (x - side as f32 / 2.0).round() as i32,
                    top: self.top + (y + 7.0 * scale - side as f32 / 2.0).round() as i32,
                });
            }
        }
    }

    /// Time between frames that is enough for what is in the sky now.
    pub fn frame(&self) -> Duration {
        if self.flight.is_some() || !self.drops.is_empty() {
            return Duration::from_nanos(1_000_000_000 / 60);
        }
        let drifts = self.drifters.iter().map(|(d, _)| drift::frame(d.drift));
        // The string of lights only twinkles.
        drifts.min().unwrap_or(Duration::from_millis(100))
    }

    /// Move on by `dt` seconds.
    pub fn advance(&mut self, dt: f32) {
        self.time += dt;
        let room = self.room();
        for (drifter, _) in &mut self.drifters {
            drifter.advance(dt, room);
        }
        for drop in &mut self.drops {
            drop.pos.y += drop.speed * dt;
            drop.pos.x -= drop.speed * dt * 0.11;
            if drop.pos.y > room.1 + DROP {
                drop.pos = Vec2::new(room.0 * 1.1 * fastrand::f32(), -DROP);
            }
        }
        self.fly(dt, room);
    }

    fn fly(&mut self, dt: f32, room: (f32, f32)) {
        let Some(picture) = self.flyer.first() else {
            return;
        };
        let half = picture.width as f32 * self.flyer_scale / 2.0;
        self.until_flight -= dt;
        if self.until_flight <= 0.0 {
            self.until_flight = FLIGHT_EVERY;
            let direction = if fastrand::bool() { 1.0 } else { -1.0 };
            self.flight.get_or_insert(Flight {
                x: room.0 * (0.5 - direction * 0.5) - direction * half,
                level: room.1 * (0.12 + 0.5 * fastrand::f32()),
                direction,
                time: 0.0,
            });
        }
        if let Some(f) = &mut self.flight {
            f.time += dt;
            f.x += f.direction * FLIGHT_SPEED * dt;
            if !(-half..=room.0 + half).contains(&f.x) {
                self.flight = None;
            }
        }
    }

    /// Draw what is behind the piles.
    pub fn draw_behind(&self, painter: &mut Painter, buf: &mut [Bgra]) {
        if let Some(sun) = &self.sun {
            let left = (SUN_FROM_CORNER.0 * self.scale) as i32;
            let top = self.top + (SUN_FROM_CORNER.1 * self.scale) as i32;
            painter.blit(buf, sun, left, top, 1.0);
        }
        if let Some(f) = &self.flight {
            let frame = match self.flyer_scale {
                SANTA_SCALE => art::arm_frame(f.time),
                _ => art::wing_frame(f.time),
            };
            let bob = f.time * 1.6;
            let size = self.flyer_scale * self.scale;
            let placing = Placing {
                at: self.pixels(Vec2::new(f.x, f.level + bob.sin() * 9.0)),
                angle: bob.cos() * -0.04,
                scale: (size * f.direction, size),
                opacity: 1.0,
                sharp: true,
            };
            painter.sprite(buf, &self.flyer[frame], &placing);
        }
    }

    /// Draw what is in front of the piles.
    pub fn draw_in_front(&self, painter: &mut Painter, buf: &mut [Bgra]) {
        for (drifter, picture) in &self.drifters {
            let pose = drifter.pose(self.time);
            let at = Vec2::new(drifter.pos.x + pose.sway.x, drifter.pos.y + pose.sway.y);
            let size = drifter.size / LARGEST;
            let placing = Placing {
                at: self.pixels(at),
                angle: pose.angle,
                scale: (pose.width * size, size),
                opacity: pose.opacity,
                sharp: false,
            };
            painter.sprite(buf, &self.drifting[*picture], &placing);
        }
        if let Some(picture) = &self.drop {
            for drop in &self.drops {
                let at = self.pixels(drop.pos);
                painter.blit(buf, picture, at.x as i32, at.y as i32, 1.0);
            }
        }
        for wire in &self.wires {
            painter.blit(buf, &self.wire[wire.picture], wire.left, wire.top, 1.0);
        }
        let phase = (self.time / TWINKLE) as usize;
        for (i, bulb) in self.bulbs.iter().enumerate() {
            let lit = !(i + phase).is_multiple_of(3);
            let opacity = if lit { 1.0 } else { 0.4 };
            painter.blit(buf, &self.bulb[bulb.picture], bulb.left, bulb.top, opacity);
        }
    }

    /// Draw a loose `flake` as what lies on the windows. Whether it is not snow.
    pub fn draw_bit(&self, painter: &mut Painter, buf: &mut [Bgra], flake: &Renderable) -> bool {
        let (Some(bit), &Renderable::Flake { pos, radius, .. }) = (&self.bit, flake) else {
            return false;
        };
        let placing = Placing {
            at: pos,
            // Turns as it falls.
            angle: pos.y * 0.03 + radius * 9.0,
            scale: (radius / 3.0, radius / 3.0),
            opacity: 1.0,
            sharp: false,
        };
        painter.sprite(buf, bit, &placing);
        true
    }

    fn pixels(&self, points: Vec2) -> Vec2 {
        Vec2::new(points.x * self.scale, points.y * self.scale)
    }
}

/// The largest of what drifts, compared to its usual size.
const LARGEST: f32 = 1.15;

/// Points for each pixel of Santa's picture, and of the others'.
const SANTA_SCALE: f32 = 1.5;
const OTHERS_SCALE: f32 = 2.0;

/// The pictures of `who` in motion, and how many points each pixel is.
fn flyer_pictures(who: Flyer) -> (Vec<Picture>, f32) {
    let (strip, scale) = match who {
        Flyer::Santa => match decode_png(include_bytes!("../assets/sleigh.png")) {
            Some(strip) => (strip, SANTA_SCALE),
            None => return (Vec::new(), SANTA_SCALE),
        },
        _ => {
            let (w, h) = (art::FLYER.0 * art::FRAMES, art::FLYER.1);
            (Picture::new(w, h, art::flyer(who)), OTHERS_SCALE)
        }
    };
    let width = strip.width / art::FRAMES;
    let part = |i: i32| {
        let rows = strip.pixels.chunks_exact(strip.width as usize);
        let columns = (i * width) as usize..((i + 1) * width) as usize;
        let pixels = rows.flat_map(|row| row[columns.clone()].to_vec()).collect();
        Picture::new(width, strip.height, pixels)
    };
    ((0..art::FRAMES).map(part).collect(), scale)
}

/// An RGBA picture of 8 bits, made ready to draw.
fn decode_png(bytes: &[u8]) -> Option<Picture> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .ok()?;
    let mut rgba = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut rgba).ok()?;
    if (info.color_type, info.bit_depth) != (png::ColorType::Rgba, png::BitDepth::Eight) {
        return None;
    }
    let of = |c: u8, a: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
    let pixels = rgba[..info.buffer_size()].chunks_exact(4).map(|p| Bgra {
        b: of(p[2], p[3]),
        g: of(p[1], p[3]),
        r: of(p[0], p[3]),
        a: p[3],
    });
    let pixels = pixels.collect();
    Some(Picture::new(info.width as i32, info.height as i32, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Rect;

    const SIZE: (i32, i32) = (1280, 720);

    fn look(season: Season) -> Look {
        Look {
            season,
            night: false,
            density: 300,
            lights: true,
            visitors: true,
            rain: matches!(season, Season::Autumn | Season::Halloween),
        }
    }

    fn drawn(scene: &Scene, windows: &[Rect]) -> (Painter, Vec<Bgra>) {
        let mut painter = Painter::new(SIZE.0, SIZE.1);
        let mut buf = vec![Bgra::default(); (SIZE.0 * SIZE.1) as usize];
        painter.begin_frame(&mut buf);
        painter.hide_behind(windows.iter().copied());
        scene.draw_behind(&mut painter, &mut buf);
        scene.draw_in_front(&mut painter, &mut buf);
        (painter, buf)
    }

    fn seen(buf: &[Bgra]) -> usize {
        buf.iter().filter(|p| p.a > 0).count()
    }

    #[test]
    fn every_season_is_drawn_hidden_by_windows_and_erased() {
        for (season, ..) in CHOICES {
            let Some(season) = season else { continue };
            for scale in [1.0, 1.5] {
                let mut scene = Scene::new(SIZE, scale, 0);
                assert!(scene.set_look(look(season)) && !scene.set_look(look(season)));
                let mut flew = false;
                for _ in 0..400 {
                    scene.advance(1.0 / 30.0);
                    flew |= scene.flight.is_some();
                }
                assert!(flew, "{season:?}");
                scene.flight = None;
                let slow = scene.drops.is_empty();
                assert_eq!(
                    scene.frame() > Duration::from_millis(17),
                    slow,
                    "{season:?}"
                );
                let (mut painter, mut buf) = drawn(&scene, &[]);
                assert!(seen(&buf) > 5000, "{season:?} {}", seen(&buf));
                // Premultiplied: no colour is brighter than its opacity.
                assert!(buf
                    .iter()
                    .all(|p| p.r.max(p.g).max(p.b) <= p.a.saturating_add(1)));
                painter.begin_frame(&mut buf);
                assert_eq!(seen(&buf), 0, "{season:?}");
                let whole = Rect::new(0, 0, SIZE.0, SIZE.1);
                assert_eq!(seen(&drawn(&scene, &[whole]).1), 0, "{season:?}");
            }
        }
    }

    #[test]
    fn the_look_follows_the_date_and_the_choices() {
        let clock = |month, day, hour| Clock {
            year: 2027,
            month,
            day,
            hour,
            orthodox: true,
        };
        let mut settings = Settings::default();
        let winter = Look::new(&settings, &clock(12, 23, 21));
        assert_eq!((winter.season, winter.night), (Season::Winter, true));
        assert!(winter.lights && winter.visitors && !winter.rain);
        assert!(winter.sim_config().simulate_snowfall);
        settings.extras.rain = true;
        assert!(!Look::new(&settings, &clock(7, 1, 12)).rain);
        settings.extras.season = "autumn".into();
        let autumn = Look::new(&settings, &clock(7, 1, 12));
        assert_eq!((autumn.season, autumn.rain), (Season::Autumn, true));
        assert!(!autumn.sim_config().simulate_snowfall);
    }

    #[test]
    fn santa_has_a_picture_for_each_move_of_his_arm() {
        let (pictures, _) = flyer_pictures(Flyer::Santa);
        assert_eq!(pictures.len(), 3);
        assert!(pictures.iter().all(|p| seen(&p.pixels) > 1000));
        assert_ne!(pictures[0].pixels, pictures[2].pixels);
    }
}
