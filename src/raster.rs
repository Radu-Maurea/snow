//! Platform-independent software rasterizer for the snow.
//!
//! [`Painter`] draws the simulation's [`Renderable`] items into a plain
//! top-down, premultiplied BGRA pixel slice. Each platform's front end owns the
//! memory behind that slice and puts it on screen: a GDI DIB section on Windows
//! (`render.rs`), an `IOSurface` on macOS (`mac.rs`).

// Unused on hosts with no front end, like sim.rs / geom.rs.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

use crate::geom::Rect;
use crate::sim::Renderable;

/// One premultiplied BGRA pixel (little-endian byte order: blue,
/// green, red, alpha).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Bgra {
    pub b: u8,
    pub g: u8,
    pub r: u8,
    pub a: u8,
}

/// Draws frames into one pixel buffer, remembering what it drew so the next
/// frame clears only that. Use one `Painter` per buffer.
pub struct Painter {
    width: i32,
    height: i32,
    /// Boxes drawn into during the last frame; `begin_frame` clears only these.
    drawn: Vec<PixelBox>,
    /// Set when the buffer is new, so the next `begin_frame` clears all of it.
    needs_full_clear: bool,
    /// The field's window rectangles for this frame, frontmost first.
    windows: Vec<Rect>,
    /// The windows in front of the item being drawn that overlap it. Reused
    /// between items to avoid allocating per flake.
    clip: Vec<Rect>,
    /// What the piles are made of; plain snow has none.
    texture: Option<Texture>,
}

/// What settles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ground {
    Snow,
    /// Of cherry trees.
    Petals,
    /// Painted eggs among petals.
    Eggs,
    Sand,
    Leaves,
}

impl Ground {
    /// The bright and the shaded color of a ball of it.
    #[cfg(target_os = "macos")]
    fn tones(self) -> (Rgb, Rgb) {
        match self {
            Ground::Snow => (SNOW_WHITE, Rgb(150.0, 175.0, 215.0)),
            Ground::Petals | Ground::Eggs => (Rgb(255.0, 216.0, 228.0), Rgb(222.0, 120.0, 160.0)),
            Ground::Sand => (Rgb(242.0, 214.0, 160.0), Rgb(184.0, 142.0, 86.0)),
            Ground::Leaves => (Rgb(226.0, 134.0, 48.0), Rgb(126.0, 62.0, 32.0)),
        }
    }
}

/// A picture of what settles, repeated from left to right and drawn only once,
/// so that a pile of leaves costs no more than one of snow.
struct Texture {
    /// Row by row from the bottom up.
    colors: Vec<Rgb>,
    /// How high something in it stands out of a low pile, for each column.
    crest: Vec<f32>,
    /// The columns with the middle of an egg.
    eggs: Vec<f32>,
}

const TEXTURE: (usize, usize) = (256, 48);
/// Half the width of an egg, and a column of the texture far from any.
const EGG_HALF: f32 = 7.0;
const EGGLESS: f32 = 64.0;

impl Texture {
    fn new(ground: Ground) -> Option<Self> {
        let (w, h) = TEXTURE;
        let mut rng = fastrand::Rng::with_seed(7);
        let mut texture = Self {
            colors: vec![Rgb(0.0, 0.0, 0.0); w * h],
            crest: vec![0.0; w],
            eggs: Vec::new(),
        };
        let pinks = [
            Rgb(255.0, 190.0, 212.0),
            Rgb(255.0, 216.0, 228.0),
            Rgb(248.0, 160.0, 192.0),
            Rgb(255.0, 234.0, 240.0),
        ];
        let rust = [
            Rgb(178.0, 72.0, 28.0),
            Rgb(222.0, 120.0, 36.0),
            Rgb(232.0, 172.0, 50.0),
            Rgb(160.0, 44.0, 34.0),
            Rgb(134.0, 84.0, 46.0),
        ];
        match ground {
            Ground::Snow => return None,
            Ground::Sand => {
                for color in &mut texture.colors {
                    let grain = rng.f32();
                    *color = Rgb(238.0, 208.0, 152.0).lerp(Rgb(206.0, 168.0, 110.0), grain * grain);
                }
            }
            Ground::Petals | Ground::Eggs => {
                texture.colors.fill(pinks[2]);
                texture.scatter(&mut rng, &pinks, 1500, (4.2, 2.6))
            }
            Ground::Leaves => {
                texture.colors.fill(rust[4]);
                texture.scatter(&mut rng, &rust, 700, (7.0, 3.4))
            }
        }
        if ground == Ground::Eggs {
            let paints = [
                Rgb(226.0, 62.0, 74.0),
                Rgb(250.0, 200.0, 64.0),
                Rgb(76.0, 172.0, 106.0),
                Rgb(84.0, 140.0, 232.0),
            ];
            for (i, color) in paints.into_iter().enumerate() {
                // Not evenly spaced.
                let x = 30.0 + i as f32 * 64.0 + [0.0, 14.0, -9.0, 6.0][i];
                texture.eggs.push(x);
                texture.oval(x, 9.5, (6.4, 8.6), 0.0, |u, v| {
                    let band = (v.abs() - 0.3).abs() < 0.13;
                    let light = if band { SNOW_WHITE } else { color };
                    light.lerp(Rgb(40.0, 30.0, 60.0), 0.3 * (u * u + v * v))
                });
                for (dx, crest) in (-6i32..=6).map(|dx| (dx, 18.5 - dx.pow(2) as f32 * 0.2)) {
                    texture.crest[(x as i32 + dx) as usize] = crest;
                }
            }
        }
        Some(texture)
    }

    /// Cover it with ovals of these colors, half as large as `size` says.
    fn scatter(&mut self, rng: &mut fastrand::Rng, colors: &[Rgb], n: usize, size: (f32, f32)) {
        for _ in 0..n {
            let color = colors[rng.usize(..colors.len())];
            let (x, y) = (rng.f32() * TEXTURE.0 as f32, rng.f32() * TEXTURE.1 as f32);
            let scale = 0.75 + 0.5 * rng.f32();
            let size = (size.0 * scale, size.1 * scale);
            let angle = (rng.f32() - 0.5) * 2.4;
            self.oval(x, y, size, angle, |u, v| {
                let vein = v.abs() < 0.16;
                let dark = 0.42 * (u * u + v * v).powi(2) + if vein { 0.16 } else { 0.0 };
                color.lerp(Rgb(70.0, 30.0, 30.0), dark)
            });
        }
    }

    fn oval(&mut self, cx: f32, cy: f32, size: (f32, f32), angle: f32, color: impl Fn(f32, f32) -> Rgb) {
        let (w, h) = TEXTURE;
        let reach = size.0.max(size.1).ceil() as i32;
        let (sin, cos) = angle.sin_cos();
        for y in cy as i32 - reach..=cy as i32 + reach {
            for x in cx as i32 - reach..=cx as i32 + reach {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let (u, v) = ((dx * cos + dy * sin) / size.0, (dy * cos - dx * sin) / size.1);
                if u * u + v * v <= 1.0 && (0..h as i32).contains(&y) {
                    self.colors[y as usize * w + x.rem_euclid(w as i32) as usize] = color(u, v);
                }
            }
        }
    }

    /// The color `x` pixels from the start of a pile and `up` from its bottom.
    fn color(&self, x: f32, up: f32) -> Rgb {
        let row = (up.max(0.0) as usize).min(TEXTURE.1 - 1);
        self.colors[row * TEXTURE.0 + Self::column(x)]
    }

    /// How far `column` is from the middle of the egg there, if there is one.
    fn from_egg(&self, column: f32) -> Option<f32> {
        let at = column.rem_euclid(TEXTURE.0 as f32);
        let mut away = self.eggs.iter().map(|egg| at - egg);
        away.find(|d| d.abs() <= EGG_HALF)
    }

    fn column(x: f32) -> usize {
        (x.floor() as i32).rem_euclid(TEXTURE.0 as i32) as usize
    }
}

/// A pixel box `[x0, x1) x [y0, y1)`, not yet clipped to the buffer.
#[derive(Clone, Copy)]
struct PixelBox {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl Painter {
    /// A painter for a fresh buffer of `width * height` pixels (each at least
    /// 1), with no padding between rows.
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
            drawn: Vec::new(),
            needs_full_clear: true,
            windows: Vec::new(),
            clip: Vec::new(),
            texture: None,
        }
    }

    /// The same, for piles of something else than snow.
    pub fn of(ground: Ground, width: i32, height: i32) -> Self {
        Self {
            texture: Texture::new(ground),
            ..Self::new(width, height)
        }
    }

    /// Clear last frame's drawing back to fully transparent. Start of a frame.
    ///
    /// Only the boxes recorded by the previous [`draw`](Self::draw) are
    /// cleared, which is a small fraction of the screen for sparse snow.
    pub fn begin_frame(&mut self, buf: &mut [Bgra]) {
        const CLEAR: Bgra = Bgra {
            b: 0,
            g: 0,
            r: 0,
            a: 0,
        };
        let (width, height) = (self.width, self.height);
        let full = std::mem::take(&mut self.needs_full_clear);
        let drawn = std::mem::take(&mut self.drawn);
        if full {
            buf.fill(CLEAR);
        } else {
            for b in &drawn {
                let (x0, x1) = (b.x0.clamp(0, width), b.x1.clamp(0, width));
                let (y0, y1) = (b.y0.clamp(0, height), b.y1.clamp(0, height));
                if x0 >= x1 {
                    continue;
                }
                for y in y0..y1 {
                    let row = (y * width) as usize;
                    buf[row + x0 as usize..row + x1 as usize].fill(CLEAR);
                }
            }
        }
        // Reuse the allocation for this frame's boxes.
        self.drawn = drawn;
        self.drawn.clear();
    }

    /// Rasterize `items` into the buffer, hidden behind `windows` (frontmost
    /// first) as each item says.
    pub fn draw(
        &mut self,
        buf: &mut [Bgra],
        windows: impl Iterator<Item = Rect>,
        items: impl Iterator<Item = Renderable>,
    ) {
        let (width, height) = (self.width, self.height);
        self.windows.clear();
        self.windows.extend(windows);
        let all = self.windows.len();
        for item in items {
            match item {
                Renderable::Flake {
                    pos,
                    radius,
                    crystal,
                    angle,
                } => {
                    let r = flake_extent(radius, crystal);
                    select_clip(
                        &mut self.clip,
                        &self.windows[..all],
                        (pos.x - r, pos.y - r, pos.x + r + 1.0, pos.y + r + 1.0),
                    );
                    let drawn = if crystal {
                        draw_crystal(buf, width, height, &self.clip, pos.x, pos.y, r, angle)
                    } else {
                        draw_flake(buf, width, height, &self.clip, pos.x, pos.y, radius)
                    };
                    self.drawn.push(drawn);
                }
                Renderable::Pile {
                    left,
                    right,
                    top_y,
                    base_y,
                    left_top_y,
                    right_top_y,
                    behind,
                    anchor_x,
                    full_height,
                    window_edges,
                } => {
                    let crest = top_y.min(left_top_y).min(right_top_y) - PILE_UNEVENNESS_PX - 1.0;
                    let crest = match &self.texture {
                        Some(_) => crest.min(base_y - TEXTURE.1 as f32),
                        None => crest,
                    };
                    select_clip(
                        &mut self.clip,
                        &self.windows[..behind.min(all)],
                        (left, crest, right, base_y + LARGE_CORNER_RADIUS + 1.0),
                    );
                    self.drawn.extend(draw_pile(
                        buf,
                        width,
                        height,
                        &self.clip,
                        left,
                        right,
                        top_y,
                        base_y,
                        left_top_y,
                        right_top_y,
                        anchor_x,
                        full_height,
                        window_edges,
                        self.texture.as_ref(),
                    ));
                }
            }
        }
    }
}

/// A ready-made picture, premultiplied like the buffer it is drawn into.
#[cfg(any(windows, test))]
pub struct Picture {
    pub width: i32,
    pub height: i32,
    /// Row by row from the top.
    pub pixels: Vec<Bgra>,
    /// The parts of its rows that are not clear, as (row, from, to).
    runs: Vec<(i32, i32, i32)>,
}

/// Where and how [`Painter::sprite`] draws a picture.
#[cfg(any(windows, test))]
pub struct Placing {
    /// Where its middle goes.
    pub at: crate::geom::Vec2,
    /// Clockwise, in radians.
    pub angle: f32,
    /// How large across and down; negative to mirror it.
    pub scale: (f32, f32),
    /// 0 to 1.
    pub opacity: f32,
    /// Pixel art: enlarge it without blurring.
    pub sharp: bool,
}

#[cfg(any(windows, test))]
impl Picture {
    pub fn new(width: i32, height: i32, mut pixels: Vec<Bgra>) -> Self {
        assert_eq!(pixels.len(), (width * height) as usize);
        for p in &mut pixels {
            // As `over` needs it; rounding may have made it a little brighter.
            (p.b, p.g, p.r) = (p.b.min(p.a), p.g.min(p.a), p.r.min(p.a));
        }
        let mut runs = Vec::new();
        for (row, line) in pixels.chunks_exact(width as usize).enumerate() {
            let mut x = 0;
            for run in line.chunk_by(|a, b| (a.a > 0) == (b.a > 0)) {
                let from = x;
                x += run.len() as i32;
                if run[0].a > 0 {
                    runs.push((row as i32, from, x));
                }
            }
        }
        Self {
            width,
            height,
            pixels,
            runs,
        }
    }

    /// The pixel at `(x, y)`, clear outside of the picture.
    fn at(&self, x: i32, y: i32) -> Bgra {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            self.pixels[(y * self.width + x) as usize]
        } else {
            Bgra::default()
        }
    }

    /// The colour between the pixels around `(u, v)`.
    fn smooth(&self, u: f32, v: f32) -> Bgra {
        let (u, v) = (u - 0.5, v - 0.5);
        let (x, y) = (u.floor(), v.floor());
        let (fx, fy) = (((u - x) * 16.0) as u32, ((v - y) * 16.0) as u32);
        let (x, y) = (x as i32, y as i32);
        let around = [
            (self.at(x, y), (16 - fx) * (16 - fy)),
            (self.at(x + 1, y), fx * (16 - fy)),
            (self.at(x, y + 1), (16 - fx) * fy),
            (self.at(x + 1, y + 1), fx * fy),
        ];
        let mix = |part: fn(&Bgra) -> u8| {
            let sum: u32 = around.iter().map(|(p, share)| part(p) as u32 * share).sum();
            (sum >> 8) as u8
        };
        Bgra {
            b: mix(|p| p.b),
            g: mix(|p| p.g),
            r: mix(|p| p.r),
            a: mix(|p| p.a),
        }
    }
}

/// Put `src` over `dst`, both premultiplied, `opacity` being 0 to 256. Two
/// colours at a time, which fits as none is brighter than its opacity.
#[cfg(any(windows, test))]
#[inline]
fn over(dst: &mut Bgra, src: Bgra, opacity: u32) {
    if src.a == 255 && opacity == 256 {
        *dst = src;
        return;
    }
    const PAIR: u32 = 0x00ff_00ff;
    let pairs = |p: Bgra| {
        let (b, g, r, a) = (p.b as u32, p.g as u32, p.r as u32, p.a as u32);
        [b | r << 16, g | a << 16]
    };
    let [br, ga] = pairs(src).map(|s| ((s * opacity) >> 8) & PAIR);
    let through = 255 - (ga >> 16);
    let [dst_br, dst_ga] = pairs(*dst).map(|d| {
        let d = d * through + 0x0080_0080;
        ((d + ((d >> 8) & PAIR)) >> 8) & PAIR
    });
    let (br, ga) = (br + dst_br, ga + dst_ga);
    *dst = Bgra {
        b: br as u8,
        g: ga as u8,
        r: (br >> 16) as u8,
        a: (ga >> 16) as u8,
    };
}

#[cfg(any(windows, test))]
impl Painter {
    /// Hide the pictures drawn next behind all of `windows`.
    pub fn hide_behind(&mut self, windows: impl Iterator<Item = Rect>) {
        self.windows.clear();
        self.windows.extend(windows);
    }

    /// The part of `b` that is on screen, unless a window hides all of it. Also
    /// notes it to be cleared, and the windows in front of it.
    fn visible(&mut self, b: PixelBox) -> Option<PixelBox> {
        let b = PixelBox {
            x0: b.x0.max(0),
            y0: b.y0.max(0),
            x1: b.x1.min(self.width),
            y1: b.y1.min(self.height),
        };
        if b.x0 >= b.x1 || b.y0 >= b.y1 {
            return None;
        }
        let edges = (b.x0 as f32, b.y0 as f32, b.x1 as f32, b.y1 as f32);
        select_clip(&mut self.clip, &self.windows, edges);
        let hidden = self.clip.iter().any(|r| {
            r.left <= b.x0 && r.top <= b.y0 && r.right >= b.x1 && r.bottom >= b.y1
        });
        if hidden {
            return None;
        }
        self.drawn.push(b);
        Some(b)
    }

    fn is_covered(&self, x: i32, y: i32) -> bool {
        let inside = |r: &Rect| r.contains(x as f32 + 0.5, y as f32 + 0.5);
        self.clip.iter().any(inside)
    }

    /// Draw `picture` as it is with its top left corner at `(left, top)`.
    pub fn blit(&mut self, buf: &mut [Bgra], picture: &Picture, left: i32, top: i32, opacity: f32) {
        let whole = PixelBox {
            x0: left,
            y0: top,
            x1: left + picture.width,
            y1: top + picture.height,
        };
        let Some(b) = self.visible(whole) else {
            return;
        };
        let opacity = (opacity * 256.0) as u32;
        for &(row, from, to) in &picture.runs {
            let y = top + row;
            let (x0, x1) = ((left + from).max(b.x0), (left + to).min(b.x1));
            if y < b.y0 || y >= b.y1 || x0 >= x1 {
                continue;
            }
            let src = (row * picture.width - left) as isize;
            let src = &picture.pixels[(src + x0 as isize) as usize..(src + x1 as isize) as usize];
            let dst = (y * self.width) as usize;
            let dst = &mut buf[dst + x0 as usize..dst + x1 as usize];
            for ((x, dst), &src) in (x0..).zip(dst).zip(src) {
                if self.clip.is_empty() || !self.is_covered(x, y) {
                    over(dst, src, opacity);
                }
            }
        }
    }

    /// Draw `picture` turned and resized.
    pub fn sprite(&mut self, buf: &mut [Bgra], picture: &Picture, placing: &Placing) {
        let Placing { at, scale, .. } = *placing;
        let opacity = (placing.opacity.clamp(0.0, 1.0) * 256.0) as u32;
        if opacity == 0 || scale.0 == 0.0 || scale.1 == 0.0 {
            return;
        }
        let (sin, cos) = placing.angle.sin_cos();
        let (mid_u, mid_v) = (picture.width as f32 / 2.0, picture.height as f32 / 2.0);
        let (w, h) = (mid_u * scale.0.abs(), mid_v * scale.1.abs());
        let reach_x = w * cos.abs() + h * sin.abs() + 1.0;
        let reach_y = w * sin.abs() + h * cos.abs() + 1.0;
        let Some(b) = self.visible(PixelBox {
            x0: (at.x - reach_x).floor() as i32,
            y0: (at.y - reach_y).floor() as i32,
            x1: (at.x + reach_x).ceil() as i32,
            y1: (at.y + reach_y).ceil() as i32,
        }) else {
            return;
        };
        for y in b.y0..b.y1 {
            let dy = y as f32 + 0.5 - at.y;
            for x in b.x0..b.x1 {
                let dx = x as f32 + 0.5 - at.x;
                let u = (dx * cos + dy * sin) / scale.0 + mid_u;
                let v = (dy * cos - dx * sin) / scale.1 + mid_v;
                let src = match placing.sharp {
                    true => picture.at(u.floor() as i32, v.floor() as i32),
                    false => picture.smooth(u, v),
                };
                if src.a > 0 && !self.is_covered(x, y) {
                    over(&mut buf[(y * self.width + x) as usize], src, opacity);
                }
            }
        }
    }
}

/// An unpremultiplied RGB colour.
#[derive(Clone, Copy)]
pub struct Rgb(pub f32, pub f32, pub f32);

impl Rgb {
    pub fn lerp(self, other: Rgb, t: f32) -> Rgb {
        Rgb(
            lerp(self.0, other.0, t),
            lerp(self.1, other.1, t),
            lerp(self.2, other.2, t),
        )
    }
}

/// Bright, faintly cool white for flakes and the crest of a pile.
const SNOW_WHITE: Rgb = Rgb(250.0, 252.0, 255.0);

/// Pale icy blue for crystals.
const CRYSTAL_BLUE: Rgb = Rgb(214.0, 236.0, 255.0);

/// Soft blue-lavender shade at the bottom of a pile, where it sits in its own
/// shadow.
const PILE_SHADE: Rgb = Rgb(190.0, 210.0, 240.0);

/// Blend one sample of colour `rgb` into `buf` at `(x, y)` with coverage
/// `alpha` in `0..=1`, using premultiplied source-over compositing so
/// overlapping flakes build up smoothly.
///
/// `buf` must be the current frame's pixel slice of exactly `width * height`
/// entries (laid out row-major, top-down). Bounds are checked against
/// `width`/`height`; the slice is never re-derived per call.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn blend(
    buf: &mut [Bgra],
    width: i32,
    height: i32,
    clip: &[Rect],
    x: i32,
    y: i32,
    rgb: Rgb,
    alpha: f32,
) {
    if x < 0 || y < 0 || x >= width || y >= height {
        return;
    }
    // Hidden behind a window in front of this item.
    if clip
        .iter()
        .any(|r| r.contains(x as f32 + 0.5, y as f32 + 0.5))
    {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.0 {
        return;
    }
    let idx = (y as usize) * (width as usize) + (x as usize);
    if idx >= buf.len() {
        return;
    }
    let dst = buf[idx];
    // out = src + dst * (1 - src_a)   (premultiplied source-over)
    let inv = 1.0 - a;
    let over = |s: f32, d: u8| -> u8 { (s * a + d as f32 * inv).round().min(255.0) as u8 };
    buf[idx] = Bgra {
        b: over(rgb.2, dst.b),
        g: over(rgb.1, dst.g),
        r: over(rgb.0, dst.r),
        a: over(255.0, dst.a),
    };
}

/// Half the size, in pixels, of the box a flake of `radius` draws into.
fn flake_extent(radius: f32, crystal: bool) -> f32 {
    let r = radius.max(0.5);
    if crystal {
        r * 2.2 + 1.0
    } else {
        r * FLAKE_GLOW
    }
}

/// How far, as a multiple of a round flake's radius, its soft glow reaches.
const FLAKE_GLOW: f32 = 1.6;

/// Draw a round flake into `buf`: a bright core inside `radius` with a faint
/// glow fading out to [`FLAKE_GLOW`] times the radius.
fn draw_flake(
    buf: &mut [Bgra],
    width: i32,
    height: i32,
    clip: &[Rect],
    cx: f32,
    cy: f32,
    radius: f32,
) -> PixelBox {
    let r = radius.max(0.5);
    let reach = r * FLAKE_GLOW;
    let min_x = (cx - reach).floor() as i32;
    let max_x = (cx + reach).ceil() as i32;
    let min_y = (cy - reach).floor() as i32;
    let max_y = (cy + reach).ceil() as i32;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            let a = if d <= r {
                // Solid core with an anti-aliased rim.
                0.95 - 0.35 * smoothstep(r * 0.4, r, d)
            } else if d <= reach {
                // Glow: from the rim's alpha down to nothing.
                0.6 * (1.0 - smoothstep(r, reach, d)).powi(2)
            } else {
                continue;
            };
            blend(buf, width, height, clip, x, y, SNOW_WHITE, a);
        }
    }
    PixelBox {
        x0: min_x,
        y0: min_y,
        x1: max_x + 1,
        y1: max_y + 1,
    }
}

/// Draw a six-armed snow crystal of half-size `reach` turned by `angle`
/// radians: three anti-aliased bars through the centre, tapering toward their
/// tips, with a small bright hub.
#[allow(clippy::too_many_arguments)]
fn draw_crystal(
    buf: &mut [Bgra],
    width: i32,
    height: i32,
    clip: &[Rect],
    cx: f32,
    cy: f32,
    reach: f32,
    angle: f32,
) -> PixelBox {
    let min_x = (cx - reach).floor() as i32;
    let max_x = (cx + reach).ceil() as i32;
    let min_y = (cy - reach).floor() as i32;
    let max_y = (cy + reach).ceil() as i32;
    let arm = reach - 1.0;
    let axes: [(f32, f32); 3] = std::array::from_fn(|i| {
        let a = angle + i as f32 * std::f32::consts::FRAC_PI_3;
        (a.cos(), a.sin())
    });
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = (dx * dx + dy * dy).sqrt();
            if d > reach {
                continue;
            }
            // Coverage of the nearest arm: distance across the bar, faded
            // toward the tip.
            let mut a: f32 = 0.0;
            for &(ux, uy) in &axes {
                let along = (dx * ux + dy * uy).abs();
                let across = (dx * uy - dy * ux).abs();
                let half_width = 0.75 * (1.0 - 0.5 * (along / arm).min(1.0));
                let cover = (half_width + 0.5 - across).clamp(0.0, 1.0)
                    * (1.0 - smoothstep(arm * 0.7, arm + 0.5, along));
                a = a.max(cover);
            }
            // Bright hub.
            a = a.max(1.0 - smoothstep(0.6, 1.6, d));
            if a > 0.0 {
                let rgb = SNOW_WHITE.lerp(CRYSTAL_BLUE, (d / arm).min(1.0));
                blend(buf, width, height, clip, x, y, rgb, a * 0.95);
            }
        }
    }
    PixelBox {
        x0: min_x,
        y0: min_y,
        x1: max_x + 1,
        y1: max_y + 1,
    }
}

/// A transparent `width * height` image with `count` flakes of about `radius`
/// scattered over it, one in eight a crystal. None touches the edges, so the
/// image tiles.
#[cfg(target_os = "macos")]
pub fn flake_sheet(width: i32, height: i32, count: usize, radius: f32) -> Vec<Bgra> {
    let mut buf = vec![Bgra { b: 0, g: 0, r: 0, a: 0 }; (width * height) as usize];
    let mut rng = fastrand::Rng::new();
    let margin = flake_extent(radius * 1.2, true) + 1.0;
    for _ in 0..count {
        let x = margin + rng.f32() * (width as f32 - 2.0 * margin);
        let y = margin + rng.f32() * (height as f32 - 2.0 * margin);
        let r = radius * (0.8 + rng.f32() * 0.4);
        if radius > 2.0 && rng.f32() < 0.2 {
            let angle = rng.f32() * std::f32::consts::PI;
            draw_crystal(&mut buf, width, height, &[], x, y, flake_extent(r, true), angle);
        } else {
            draw_flake(&mut buf, width, height, &[], x, y, r);
        }
    }
    buf
}

/// How many crystals the picture of them has across and down.
#[cfg(target_os = "macos")]
pub const CRYSTALS: (usize, usize) = (16, 10);

/// The width and height of each, in pixels.
#[cfg(target_os = "macos")]
pub const CRYSTAL: usize = 48;

/// As [`flake_sheet`], with crystals picked and turned at random. `shapes` is the
/// opacity of [`CRYSTALS`].
#[cfg(target_os = "macos")]
pub fn crystal_sheet(
    width: i32,
    height: i32,
    count: usize,
    radius: f32,
    shapes: &[u8],
) -> Vec<Bgra> {
    /// Samples per pixel each way, as the crystals get smaller.
    const FINE: i32 = 3;
    let mut buf = vec![
        Bgra {
            b: 0,
            g: 0,
            r: 0,
            a: 0
        };
        (width * height) as usize
    ];
    let mut rng = fastrand::Rng::new();
    let margin = radius * 1.2 + 1.0;
    for _ in 0..count {
        let cx = margin + rng.f32() * (width as f32 - 2.0 * margin);
        let cy = margin + rng.f32() * (height as f32 - 2.0 * margin);
        let r = radius * (0.8 + rng.f32() * 0.4);
        let (sin, cos) = (rng.f32() * std::f32::consts::TAU).sin_cos();
        let (col, row) = (rng.usize(..CRYSTALS.0), rng.usize(..CRYSTALS.1));
        let opacity = |x: f32, y: f32| {
            let half = CRYSTAL as f32 / 2.0;
            let (u, v) = ((x * cos + y * sin) / r, (y * cos - x * sin) / r);
            if u.abs().max(v.abs()) >= 1.0 {
                return 0.0;
            }
            let (px, py) = ((u * half + half) as usize, (v * half + half) as usize);
            let line = (row * CRYSTAL + py) * CRYSTALS.0 * CRYSTAL;
            shapes[line + col * CRYSTAL + px] as f32 / 255.0
        };
        // The corners of a turned square reach out, but the crystals are round.
        for y in (cy - r) as i32..=(cy + r) as i32 {
            for x in (cx - r) as i32..=(cx + r) as i32 {
                let sum: f32 = (0..FINE * FINE)
                    .map(|i| {
                        let at = |p: i32, i: i32| p as f32 + (i as f32 + 0.5) / FINE as f32;
                        opacity(at(x, i % FINE) - cx, at(y, i / FINE) - cy)
                    })
                    .sum();
                let a = sum / (FINE * FINE) as f32;
                blend(&mut buf, width, height, &[], x, y, SNOW_WHITE, a);
            }
        }
    }
    buf
}

/// A `width * height` image, each pixel as `color_at` its center says: a colour
/// and its opacity, or nothing.
pub fn paint(
    width: i32,
    height: i32,
    mut color_at: impl FnMut(f32, f32) -> Option<(Rgb, f32)>,
) -> Vec<Bgra> {
    let mut buf = vec![Bgra { b: 0, g: 0, r: 0, a: 0 }; (width * height) as usize];
    for y in 0..height {
        for x in 0..width {
            if let Some((rgb, a)) = color_at(x as f32 + 0.5, y as f32 + 0.5) {
                blend(&mut buf, width, height, &[], x, y, rgb, a);
            }
        }
    }
    buf
}

/// A snowball, lit from the top left, filling 80% of the image.
#[cfg(target_os = "macos")]
pub fn ball_sprite(size: i32, ground: Ground) -> Vec<Bgra> {
    let (light, deep) = ground.tones();
    let (c, r) = (size as f32 / 2.0, size as f32 * 0.4);
    paint(size, size, |x, y| {
        let (dx, dy) = ((x - c) / r, (y - c) / r);
        // A slightly lumpy outline.
        let lumps = 1.0 + 0.03 * (dy.atan2(dx) * 7.0).sin();
        let edge = (lumps - dx.hypot(dy)) * r;
        let shade = smoothstep(0.2, 1.7, (dx + 0.4).hypot(dy + 0.5));
        let grain = 0.04 * (x * 1.7).sin() * (y * 1.3).cos();
        (edge > 0.0).then(|| (light.lerp(deep, (shade + grain).clamp(0.0, 1.0)), edge.min(1.0)))
    })
}

/// What a snowball leaves on a window: a blot with drops around it.
#[cfg(target_os = "macos")]
pub fn splat_sprite(size: i32, ground: Ground) -> Vec<Bgra> {
    let (light, deep) = ground.tones();
    let (c, r) = (size as f32 / 2.0, size as f32 * 0.24);
    let drops: Vec<(f32, f32, f32)> = (0..11)
        .map(|i| {
            let (sin, cos) = (i as f32 * 2.4).sin_cos();
            let d = r * (1.15 + 0.6 * ((i * 7 % 11) as f32 / 11.0));
            (c + cos * d, c + sin * d, r * (0.12 + 0.02 * (i % 5) as f32))
        })
        .collect();
    paint(size, size, |x, y| {
        let (dx, dy) = (x - c, y - c);
        let a = dy.atan2(dx);
        let outline = r * (1.0 + 0.16 * (a * 5.0).sin() + 0.1 * (a * 8.0 + 1.0).sin());
        let edge = drops
            .iter()
            .map(|&(px, py, pr)| pr - (x - px).hypot(y - py))
            .fold(outline - dx.hypot(dy), f32::max);
        let rgb = light.lerp(deep, 0.5 * smoothstep(-r, r, dy));
        (edge > 0.0).then(|| (rgb, 0.92 * (edge / 2.0).min(1.0)))
    })
}

/// A wrapped present in the given colour, with a gold ribbon.
#[cfg(target_os = "macos")]
pub fn present_sprite(size: i32, (r, g, b): (u8, u8, u8)) -> Vec<Bgra> {
    let s = size as f32;
    paint(size, size, |x, y| {
        let ribbon = (x - s / 2.0).abs() < s * 0.1 || (y - s / 2.0).abs() < s * 0.1;
        let rgb = if ribbon {
            Rgb(242.0, 193.0, 78.0)
        } else {
            Rgb(r as f32, g as f32, b as f32)
        };
        Some((rgb, 1.0))
    })
}

/// The wire of a string of lights, `x_at(y)` across.
#[cfg(target_os = "macos")]
pub fn wire_sprite(width: i32, height: i32, x_at: impl Fn(f32) -> f32) -> Vec<Bgra> {
    paint(width, height, |x, y| {
        let edge = 1.3 - (x - x_at(y)).abs();
        (edge > 0.0).then_some((Rgb(28.0, 74.0, 48.0), edge.min(1.0)))
    })
}

pub const BULB_COLORS: [(u8, u8, u8); 4] = [
    (255, 72, 66),
    (255, 196, 60),
    (70, 214, 110),
    (84, 156, 255),
];

/// A lit bulb with its glow and socket.
pub fn bulb_sprite(size: i32, (r, g, b): (u8, u8, u8)) -> Vec<Bgra> {
    let c = size as f32 / 2.0;
    let color = Rgb(r as f32, g as f32, b as f32);
    paint(size, size, |x, y| {
        let (dx, dy) = ((x - c) / c, (y - c) / c);
        if dx.abs() < 0.17 && (-0.5..-0.28).contains(&dy) {
            return Some((Rgb(28.0, 74.0, 48.0), 1.0));
        }
        let glass = (dx / 0.3).hypot(dy / 0.36);
        if glass < 1.0 {
            let shine = 1.0 - smoothstep(0.0, 0.3, (dx + 0.08).hypot(dy + 0.1));
            return Some((color.lerp(Rgb(255.0, 255.0, 255.0), 0.25 + 0.65 * shine), 1.0));
        }
        let glow = 1.0 - smoothstep(0.3, 1.0, dx.hypot(dy));
        (glow > 0.0).then_some((color, 0.5 * glow * glow))
    })
}

/// The button that takes a picture off the string.
#[cfg(target_os = "macos")]
pub fn close_sprite(size: i32) -> Vec<Bgra> {
    let c = size as f32 / 2.0;
    paint(size, size, |x, y| {
        let (dx, dy) = ((x - c).abs(), (y - c).abs());
        let edge = c * 0.88 - dx.hypot(dy);
        let cross = dx.max(dy) < c * 0.36 && (dx - dy).abs() < c * 0.16;
        let rgb = if cross { Rgb(255.0, 255.0, 255.0) } else { Rgb(40.0, 44.0, 52.0) };
        (edge > 0.0).then(|| (rgb, 0.92 * edge.min(1.0)))
    })
}

/// A dark board with `text` spelled in small lights of the given colours.
/// Knows only the letters of CLIPBOARD.
#[cfg(target_os = "macos")]
pub fn sign_sprite(width: i32, height: i32, text: &str, colors: &[(u8, u8, u8)]) -> Vec<Bgra> {
    /// Rows from the top, five dots each, the leftmost in the highest bit.
    fn dots(letter: char) -> [u8; 7] {
        match letter {
            'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
            'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
            'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
            'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
            'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
            'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
            'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
            'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
            'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
            _ => [0; 7],
        }
    }
    let letters: Vec<[u8; 7]> = text.chars().map(dots).collect();
    let (w, h) = (width as f32, height as f32);
    let columns = letters.len() as f32 * 6.0 - 1.0;
    let pitch = ((w - h * 0.3) / columns).min(h * 0.72 / 7.0);
    let (left, top) = ((w - columns * pitch) / 2.0, (h - 7.0 * pitch) / 2.0);
    let corner = h * 0.25;
    paint(width, height, |x, y| {
        let (dx, dy) = (
            (corner - x).max(x - (w - corner)).max(0.0),
            (corner - y).max(y - (h - corner)).max(0.0),
        );
        let edge = corner - dx.hypot(dy);
        if edge <= 0.0 {
            return None;
        }
        let board = Rgb(24.0, 27.0, 36.0);
        let (col, row) = ((x - left) / pitch, (y - top) / pitch);
        if col < 0.0 || row < 0.0 || row >= 7.0 || col >= columns {
            return Some((board, 0.9 * edge.min(1.0)));
        }
        let (letter, dot) = (col as usize / 6, col as usize % 6);
        if dot == 5 || letters[letter][row as usize] >> (4 - dot) & 1 == 0 {
            return Some((board, 0.9));
        }
        let (r, g, b) = colors[letter % colors.len()];
        let off = (col.fract() - 0.5).hypot(row.fract() - 0.5);
        let color = Rgb(r as f32, g as f32, b as f32).lerp(Rgb(255.0, 255.0, 255.0), 0.3);
        Some((board.lerp(color, 1.0 - smoothstep(0.32, 0.62, off)), 0.95))
    })
}

/// Peak amplitude, in pixels, of the gentle per-column surface unevenness added
/// to a pile crest. Deliberately sub-pixel-ish (about one pixel) so the dusting
/// still reads as a smooth, thin surface rather than a noisy snowbank. Set to
/// `0.0` to render a perfectly smooth crest.
const PILE_UNEVENNESS_PX: f32 = 2.5;

/// Opacity of the solid body of a pile.
const PILE_BODY_ALPHA: f32 = 0.97;

/// Depth, in pixels, of the bright band along the crest of a pile before the
/// colour starts shading toward [`PILE_SHADE`].
const PILE_HIGHLIGHT_PX: f32 = 2.0;

/// Corner radii of plain windows and of windows with a toolbar. macOS does not
/// say which one a window has, so snow lies on the smaller curve and droops to
/// the larger one: never a gap, at worst a little snow over the corner. Zero
/// elsewhere, which draws a straight base.
const CORNER_RADIUS: f32 = if cfg!(target_os = "macos") { 16.0 } else { 0.0 };
const LARGE_CORNER_RADIUS: f32 = if cfg!(target_os = "macos") { 26.0 } else { 0.0 };

/// How far the outline of a window with corners of `radius` lies below its top
/// edge, `inset` pixels in from its side.
fn corner_drop(radius: f32, inset: f32) -> f32 {
    let from_center = (radius - inset).clamp(0.0, radius);
    radius - (radius * radius - from_center * from_center).sqrt()
}

/// Draw a settled pile span into `buf` as a shaded snow surface whose top
/// is continuous across bucket seams and softly anti-aliased.
///
/// # Approach: neighbour-interpolated crest with sub-pixel top coverage
///
/// `renderables()` yields one [`Renderable::Pile`] per accumulation bucket, so
/// a single call cannot see its neighbours on its own. Rather than feather the
/// seams blindly (option *a*), the sim now hands each span the pile-surface y at
/// the centres of its left and right neighbours (`left_top_y` / `right_top_y`),
/// a minimal read-only extension of the sim->render contract that keeps `sim`
/// the sole owner of heights (option *b*). For every column in the span this
/// function linearly interpolates the surface y between this bucket's centre
/// (`top_y`) and the relevant neighbour's centre, so adjacent buckets of
/// differing height join with a smooth slope instead of a vertical staircase
/// step.
///
/// On top of the interpolated surface a small deterministic per-column
/// perturbation ([`PILE_UNEVENNESS_PX`]) adds gentle realism. The top edge is
/// anti-aliased by fractional vertical coverage: the pixel the sub-pixel
/// surface falls inside gets partial alpha proportional to how much of it the
/// snow covers, so the crest is soft rather than a hard line. The surface is
/// clamped so it never draws above `y = 0` or below `base_y`.
#[allow(clippy::too_many_arguments)]
fn draw_pile(
    buf: &mut [Bgra],
    width: i32,
    height: i32,
    clip: &[Rect],
    left: f32,
    right: f32,
    top_y: f32,
    base_y: f32,
    left_top_y: f32,
    right_top_y: f32,
    anchor_x: f32,
    full_height: f32,
    window_edges: Option<(f32, f32)>,
    texture: Option<&Texture>,
) -> Option<PixelBox> {
    let x0 = left.floor() as i32;
    let x1 = right.ceil() as i32;
    // A window reaching above this display has its snow off-screen.
    if x1 <= x0 || base_y <= 0.0 {
        return None;
    }
    // Bucket centre and the two neighbour centres (one bucket width away).
    let bucket_w = right - left;
    if bucket_w <= 0.0 {
        return None;
    }
    let center = (left + right) * 0.5;
    let (mut min_row, mut max_row) = (i32::MAX, i32::MIN);

    let inset_at = |px: f32| window_edges.map_or(f32::MAX, |(l, r)| (px - l).min(r - px));

    for x in x0..x1 {
        let px = x as f32 + 0.5;
        // An egg on a rounded corner would be bent: petals lie there instead.
        let column = px - anchor_x;
        let column = match texture.and_then(|t| t.from_egg(column)) {
            Some(d) if inset_at(px - d) < LARGE_CORNER_RADIUS + EGG_HALF => EGGLESS + d,
            _ => column,
        };
        // Interpolate the surface between this centre and the neighbour on the
        // side `px` lies on. `t` is 0 at the centre and 1 at the neighbour
        // centre (one bucket width away), clamped so the span never reaches
        // past the midpoint between centres before the neighbour's own span
        // takes over.
        let surface = if px <= center {
            let t = ((center - px) / bucket_w).clamp(0.0, 0.5);
            lerp(top_y, left_top_y, t)
        } else {
            let t = ((px - center) / bucket_w).clamp(0.0, 0.5);
            lerp(top_y, right_top_y, t)
        };

        // Soft lumps, keyed off the column within the surface so they are
        // stable frame to frame, seam-free and move with the window. A thin,
        // fresh dusting is smoother; lumps grow in as the pile fills out.
        let depth = (base_y - surface).max(0.0);
        let lumpiness = (depth / full_height.max(1.0)).min(1.0);
        let surface = surface + pile_wobble(px - anchor_x) * lumpiness;
        let surface = match texture {
            Some(t) if depth > 3.0 => surface.min(base_y - t.crest[Texture::column(column)]),
            _ => surface,
        };

        // Bend the snow around the window's rounded corners, drooping further
        // where there is enough of it.
        let inset = inset_at(px);
        let drop = corner_drop(CORNER_RADIUS, inset);
        let thickness = (base_y - surface).max(0.0);
        let droop = corner_drop(LARGE_CORNER_RADIUS, inset).min(drop + thickness * 3.0);
        let surface = surface + drop;
        let base_y = base_y + if thickness > 0.0 { droop } else { drop };
        let y_end = base_y.ceil() as i32;

        // Keep the crest on-screen and never below the base.
        let surface = surface.clamp(0.0, base_y);
        if surface >= base_y {
            continue;
        }

        // Anti-aliased top: the row the sub-pixel surface falls inside gets
        // coverage equal to the fraction of that pixel below the surface line.
        let top_row = surface.floor() as i32;
        min_row = min_row.min(top_row);
        max_row = max_row.max(y_end);
        let coverage = 1.0 - (surface - surface.floor());
        let color = |y: i32| texture.map(|t| t.color(column, base_y - y as f32 - 0.5));
        let crest = color(top_row).unwrap_or(SNOW_WHITE);
        blend(buf, width, height, clip, x, top_row, crest, coverage * PILE_BODY_ALPHA);

        // Solid body from the next row down to the base: bright along the
        // crest, shading to a soft icy blue toward the bottom.
        let body = (base_y - surface - PILE_HIGHLIGHT_PX).max(1.0);
        for y in top_row + 1..y_end {
            let t = ((y as f32 + 0.5 - surface - PILE_HIGHLIGHT_PX) / body).clamp(0.0, 1.0);
            let rgb = match color(y) {
                Some(rgb) => rgb.lerp(Rgb(60.0, 40.0, 40.0), t * t * 0.22),
                None => SNOW_WHITE.lerp(PILE_SHADE, t * t * 0.85),
            };
            blend(buf, width, height, clip, x, y, rgb, PILE_BODY_ALPHA);
        }
    }
    (min_row < max_row).then_some(PixelBox {
        x0,
        y0: min_row,
        x1,
        y1: max_row,
    })
}

/// Fill `out` with the windows from `front` that overlap the box
/// `(x0, y0, x1, y1)`. Only those can hide any pixel of the item being drawn,
/// so the per-pixel test stays short.
fn select_clip(out: &mut Vec<Rect>, front: &[Rect], (x0, y0, x1, y1): (f32, f32, f32, f32)) {
    out.clear();
    out.extend(front.iter().filter(|r| r.overlaps(x0, y0, x1, y1)));
}

/// Linear interpolation between `a` and `b` by fraction `t`.
#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Deterministic lumps for column `u` (pixels from the surface's left edge),
/// in pixels, peaking at about [`PILE_UNEVENNESS_PX`]. Three incommensurate
/// sines give soft, irregular mounds without an obvious repeat; it depends
/// only on the column, so it is continuous across bucket seams and travels
/// with a dragged window.
#[inline]
fn pile_wobble(u: f32) -> f32 {
    if PILE_UNEVENNESS_PX == 0.0 {
        return 0.0;
    }
    let w = (u * 0.21).sin() * 0.5 + (u * 0.083 + 1.3).sin() * 0.35 + (u * 0.47 + 0.7).sin() * 0.15;
    w * PILE_UNEVENNESS_PX
}

/// Hermite smoothstep of `x` between `e0` and `e1`.
#[inline]
pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Tinsel about `thick` pixels wide along each of `paths`.
#[cfg(target_os = "macos")]
pub fn tinsel_sprite(
    width: i32,
    height: i32,
    thick: f32,
    paths: &[Vec<(f32, f32)>],
    (greens, glints): ([Rgb; 3], [Rgb; 3]),
) -> Vec<Bgra> {
    let mut buf = vec![Bgra { b: 0, g: 0, r: 0, a: 0 }; (width * height) as usize];
    let mut rng = fastrand::Rng::with_seed(24);
    for pair in paths.iter().flat_map(|p| p.windows(2)) {
        let (from, to) = (pair[0], pair[1]);
        let steps = (to.0 - from.0).hypot(to.1 - from.1).ceil().max(1.0) as i32;
        for i in 0..steps {
            let t = i as f32 / steps as f32;
            let (x, y) = (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
            // Needles in every direction.
            for _ in 0..3 {
                let palette = if rng.f32() < 0.16 { glints } else { greens };
                let color = palette[rng.usize(..3)];
                let (sin, cos) = (rng.f32() * std::f32::consts::TAU).sin_cos();
                let length = thick * (0.3 + rng.f32() * 0.35);
                for d in 0..=(length * 1.5) as i32 {
                    let d = d as f32 / 1.5;
                    let (px, py) = ((x + cos * d) as i32, (y + sin * d) as i32);
                    blend(&mut buf, width, height, &[], px, py, color, 0.95 - 0.5 * d / length);
                }
            }
        }
    }
    buf
}

/// Size of [`elf_sprite`].
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub const ELF_SIZE: (i32, i32) = (24, 26);

/// A pixel-art elf with a broom, facing right: standing (0) or walking (1, 2).
#[cfg(target_os = "macos")]
pub fn elf_sprite(step: usize) -> Vec<Bgra> {
    const BODY: [&str; 21] = [
        "....KKK........",
        "...KYYYK.......",
        "...KYYYKK......",
        "....KKGGGK.....",
        "....KGGGGGK....",
        "...KGGGGGGGK...",
        "...KGGGGGGGGK..",
        "..KRRRRRRRRRRK.",
        "..KRRRRRRRRRRK.",
        "..KSSSSSSSSSSK.",
        "KKKSSSSKSSKSSK.",
        "KSSSSSSKSSKSSK.",
        ".KKSPPSSSSPSSK.",
        "...KSSSSKKSSK..",
        "....KKSSSSKK...",
        "...KGGGGGGGK...",
        "..KGGGGGGGGGSK.",
        "..KGRGGGGGGGSK.",
        "..KBBBBYBBBK...",
        "..KGGGGGGGGK...",
        "...KGGGGGGK....",
    ];
    const LEGS: [[&str; 5]; 3] = [
        ["...KRWKKRWK....", "...KWRK.KWRK...", "...KRWK.KRWK...", "..KGGGK.KGGGK..", "..KKKKK.KKKKK.."],
        ["...KRWKKRWK....", "..KWRK..KWRK...", ".KRWK....KRWK..", "KGGGK....KGGGK.", "KKKKK....KKKKK."],
        ["....KRWRWK.....", "....KWRWRK.....", "....KRWRWK.....", "....KGGGGGK....", "....KKKKKKK...."],
    ];
    // The broom is nearer to the feet in every other step.
    let swing = if step == 1 { 1 } else { 0 };
    let (w, h) = ELF_SIZE;
    paint(w, h, |x, y| {
        let (x, y) = (x as i32, y as usize);
        let row = BODY.get(y).unwrap_or_else(|| &LEGS[step][y - BODY.len()]);
        let body = row.as_bytes().get(x as usize).copied().unwrap_or(b'.');
        let handle = 13 + (y as i32 - 12) / 2 + swing * (y as i32 - 12) / 8;
        let bristles = (y as i32 - 20) / 2;
        let broom = match y {
            12..=20 if x == handle => b'B',
            21.. if (x - handle).abs() <= bristles => b'T',
            _ => b'.',
        };
        let rgb = match if body == b'.' { broom } else { body } {
            b'K' => Rgb(34.0, 32.0, 44.0),
            b'G' => Rgb(38.0, 146.0, 78.0),
            b'R' => Rgb(214.0, 48.0, 49.0),
            b'W' => Rgb(255.0, 255.0, 255.0),
            b'S' => Rgb(255.0, 214.0, 172.0),
            b'P' => Rgb(246.0, 150.0, 140.0),
            b'Y' => Rgb(255.0, 204.0, 64.0),
            b'B' => Rgb(126.0, 78.0, 44.0),
            b'T' => Rgb(226.0, 184.0, 92.0),
            _ => return None,
        };
        Some((rgb, 1.0))
    })
}

/// A glass bauble with a golden cap, with lines on it like a written note.
#[cfg(target_os = "macos")]
pub fn bauble_sprite(width: i32, height: i32, (r, g, b): (u8, u8, u8)) -> Vec<Bgra> {
    let color = Rgb(r as f32, g as f32, b as f32);
    let radius = width as f32 / 2.0 - 1.0;
    let (cx, cy) = (width as f32 / 2.0, height as f32 - radius - 1.0);
    let cap = cy - radius;
    paint(width, height, |x, y| {
        let (u, v) = ((x - cx) / radius, (y - cy) / radius);
        let d = u.hypot(v);
        if d > 1.0 {
            let edge = ((1.0 - d) * radius + 1.0).clamp(0.0, 1.0);
            let golden = y > cap - radius * 0.3 && y < cap + radius * 0.2 && u.abs() < 0.3;
            return match golden {
                true => Some((Rgb(222.0, 178.0, 82.0), 1.0)),
                false => (edge > 0.0).then(|| (color.lerp(Rgb(0.0, 0.0, 0.0), 0.35), edge)),
            };
        }
        let line = |at: f32, from: f32, to: f32| (v - at).abs() < 0.07 && u > from && u < to;
        if line(-0.02, -0.5, 0.5) || line(0.28, -0.5, 0.2) {
            return Some((Rgb(255.0, 255.0, 255.0), 0.95));
        }
        let shade = smoothstep(0.35, 1.1, (u - 0.25).hypot(v - 0.3) * -1.0 + 1.35);
        let shine = 1.0 - smoothstep(0.1, 0.32, (u + 0.42).hypot(v + 0.48));
        let dark = color.lerp(Rgb(0.0, 0.0, 0.0), 0.32 * d * d * (1.0 - shade * 0.4));
        Some((dark.lerp(Rgb(255.0, 255.0, 255.0), 0.75 * shine), 1.0))
    })
}

/// Size of [`house_sprite`].
#[cfg(target_os = "macos")]
pub const HOUSE_SIZE: (i32, i32) = (40, 44);

/// A pixel-art gingerbread house with light in `lit` of its three windows, and
/// smoke from the chimney or not. Its colors are those of the roof, the walls,
/// the gable and the ground.
#[cfg(target_os = "macos")]
pub fn house_sprite(lit: usize, smoke: bool, [roof, walls, gable, ground]: [Rgb; 4]) -> Vec<Bgra> {
    let (w, h) = HOUSE_SIZE;
    let outline = Rgb(66.0, 34.0, 22.0);
    let icing = Rgb(255.0, 255.0, 255.0);
    let light = |on: bool| if on { Rgb(255.0, 214.0, 92.0) } else { Rgb(58.0, 44.0, 48.0) };
    let candy = [Rgb(226.0, 58.0, 58.0), Rgb(76.0, 176.0, 84.0), Rgb(250.0, 190.0, 60.0)];
    paint(w, h, |x, y| {
        let (x, y) = (x as i32, y as i32);
        // From the middle, the same on both sides.
        let m = if x < 20 { 19 - x } else { x - 20 };
        let slope = y - 11 - m * 5 / 6;
        let pane = |left: i32, top: i32, on: bool| {
            let (u, v) = (x - left, y - top);
            ((0..6).contains(&u) && (0..6).contains(&v)).then(|| match (u, v) {
                (0 | 5, _) | (_, 0 | 5) => icing,
                _ => light(on),
            })
        };
        let puff = |cx: i32, cy: i32, r: i32| (x - cx).pow(2) + (y - cy).pow(2) <= r * r;
        if smoke && (puff(31, 6, 2) || puff(34, 2, 2)) {
            return Some((Rgb(222.0, 228.0, 238.0), 0.9));
        }
        let rgb = if y >= 42 {
            // On the snow.
            (m < 19).then_some(ground)
        } else if (0..3).contains(&slope) && m < 19 {
            Some(roof)
        } else if slope >= 3 && y < 27 && m < 16 {
            if m * m + (y - 21).pow(2) <= 4 {
                Some(light(lit > 2))
            } else if m * m + (y - 21).pow(2) <= 9 {
                Some(icing)
            } else {
                Some(gable)
            }
        } else if (28..33).contains(&x) && (9..22).contains(&y) {
            Some(if y < 11 { roof } else { outline })
        } else if y >= 27 && m < 16 {
            if m == 15 {
                Some(outline)
            } else if y == 27 {
                // Candy along the eaves.
                Some(if m % 3 == 0 { candy[(m / 3) as usize % 3] } else { icing })
            } else if m < 4 && y >= 32 {
                Some(match (m, y) {
                    (3, _) | (_, 32) => icing,
                    (2, 37) => candy[2],
                    _ => Rgb(112.0, 52.0, 30.0),
                })
            } else {
                pane(6, 31, lit > 0)
                    .or_else(|| pane(28, 31, lit > 1))
                    .or(Some(walls))
            }
        } else {
            None
        };
        rgb.map(|rgb| (rgb, 1.0))
    })
}

/// A snowman's arms: a branch on each side with three twigs for fingers. The
/// ball they are stuck in is in the middle and a quarter as wide as the image.
#[cfg(target_os = "macos")]
pub fn snowman_arms_sprite(size: i32) -> Vec<Bgra> {
    let (c, r) = (size as f32 / 2.0, size as f32 / 8.0);
    // From, to and half the thickness at both ends, in ball radii, for the right.
    const WOOD: [((f32, f32), (f32, f32), f32, f32); 6] = [
        ((0.8, 0.0), (1.75, -0.42), 0.12, 0.09),
        ((1.75, -0.42), (2.5, -1.0), 0.09, 0.07),
        ((2.5, -1.0), (2.62, -1.72), 0.065, 0.035),
        ((2.5, -1.0), (3.08, -1.5), 0.065, 0.035),
        ((2.5, -1.0), (3.2, -0.98), 0.065, 0.035),
        // A twig further down.
        ((1.6, -0.36), (1.72, -0.86), 0.05, 0.03),
    ];
    paint(size, size, |x, y| {
        let (u, v) = (((x - c) / r).abs(), (y - c) / r);
        let mut best = (0.0, 0.0);
        for ((x0, y0), (x1, y1), from, to) in WOOD {
            let (dx, dy) = (x1 - x0, y1 - y0);
            let t = (((u - x0) * dx + (v - y0) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
            let (px, py) = (u - x0 - dx * t, v - y0 - dy * t);
            let half = from + (to - from) * t;
            let cover = ((half - px.hypot(py)) * r + 0.5).clamp(0.0, 1.0);
            if cover > best.0 {
                best = (cover, py / half);
            }
        }
        // Lit from above.
        let light = 1.0 - 0.4 * best.1;
        (best.0 > 0.0).then_some((Rgb(112.0 * light, 72.0 * light, 42.0 * light), best.0))
    })
}

/// What makes the top ball of a snowman a head: eyes, a carrot, a smile and a
/// scarf. The ball is in the middle and a third as wide as the image.
#[cfg(target_os = "macos")]
pub fn snowman_face_sprite(size: i32) -> Vec<Bgra> {
    let (c, r) = (size as f32 / 2.0, size as f32 / 6.0);
    // Opacity `inside` pixels from an edge.
    let soft = move |inside: f32| (inside * r + 0.5).clamp(0.0, 1.0);
    paint(size, size, |x, y| {
        let (u, v) = ((x - c) / r, (y - c) / r);
        let dot = |du: f32, dv: f32, size: f32| soft(size - (u - du).hypot(v - dv));
        let eyes = dot(-0.34, -0.28, 0.13).max(dot(0.34, -0.28, 0.13));
        let smile = [(-0.4, 0.38), (-0.21, 0.5), (0.0, 0.54), (0.21, 0.5), (0.4, 0.38)]
            .iter()
            .fold(0.0, |a: f32, &(du, dv)| a.max(dot(du, dv, 0.07)));
        let along = (u / 0.95).clamp(0.0, 1.0);
        let carrot = soft(0.15 * (1.0 - along) - (v - 0.06 - 0.12 * along).abs())
            * if (0.0..0.95).contains(&u) { 1.0 } else { 0.0 };
        let sag = 0.88 + 0.16 * (1.0 - u * u);
        let around = soft(0.17 - (v - sag).abs()) * soft(0.92 - u.abs());
        let tail = soft(0.15 - (u + 0.5).abs()) * soft(0.32 - (v - 1.3).abs());
        let coal = Rgb(38.0, 38.0, 46.0);
        if carrot > 0.0 {
            Some((Rgb(244.0, 130.0, 40.0), carrot))
        } else if eyes.max(smile) > 0.0 {
            Some((coal, eyes.max(smile)))
        } else if around.max(tail) > 0.0 {
            let stripe = ((u - v) * 3.2).rem_euclid(2.0) < 0.6;
            let red = Rgb(206.0, 40.0, 52.0);
            let color = if stripe { Rgb(250.0, 240.0, 236.0) } else { red };
            Some((color, around.max(tail)))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Config, SnowField};

    #[test]
    fn frame_draws_snow_and_next_begin_clears_it() {
        let (w, h) = (320, 200);
        let mut field = SnowField::new_seeded(w as f32, h as f32, Config::default(), 7);
        for _ in 0..120 {
            field.step(1.0 / 60.0);
        }
        // A new buffer may hold garbage: the first frame must clear all of it.
        let dirt = Bgra { b: 9, g: 9, r: 9, a: 9 };
        let mut buf = vec![dirt; (w * h) as usize];
        let mut painter = Painter::new(w, h);
        painter.begin_frame(&mut buf);
        assert!(buf.iter().all(|p| p.a == 0));
        painter.draw(&mut buf, field.window_rects(), field.renderables());
        assert!(buf.iter().any(|p| p.a > 200));
        // Premultiplied: no channel may exceed alpha.
        assert!(buf.iter().all(|p| p.b.max(p.g).max(p.r) <= p.a));
        painter.begin_frame(&mut buf);
        assert!(buf.iter().all(|p| p.a == 0));
    }

    /// macOS's "show desktop" slides windows, and their snow, off the top.
    #[test]
    fn snow_on_a_window_moved_above_the_display_is_skipped() {
        let (w, h) = (320, 200);
        let mut field = SnowField::new_seeded(w as f32, h as f32, Config::default(), 7);
        let mut buf = vec![Bgra { b: 0, g: 0, r: 0, a: 0 }; (w * h) as usize];
        let mut painter = Painter::new(w, h);
        for top in [100, -971] {
            field.set_windows(&[crate::sim::Window {
                id: 1,
                rect: Rect::new(10, top, 300, top + 1000),
            }]);
            for _ in 0..600 {
                field.step(1.0 / 60.0);
                painter.begin_frame(&mut buf);
                painter.draw(&mut buf, field.window_rects(), field.renderables());
            }
        }
    }

    #[test]
    fn window_snow_hugs_the_corners() {
        let (w, h) = (320, 200);
        let mut field = SnowField::new_seeded(w as f32, h as f32, Config::default(), 7);
        let rect = Rect::new(40, 100, 280, 190);
        field.set_windows(&[crate::sim::Window { id: 1, rect }]);
        for _ in 0..1200 {
            field.step(1.0 / 60.0);
        }
        let mut buf = vec![Bgra { b: 0, g: 0, r: 0, a: 0 }; (w * h) as usize];
        Painter::new(w, h).draw(&mut buf, field.window_rects(), field.renderables());
        // Lowest snowy row of each column, against the window's outline there.
        let snow_bottom = |x: i32| {
            (0..rect.bottom - 20)
                .rev()
                .find(|y| buf[(y * w + x) as usize].a > 128)
        };
        for x in rect.left + 6..rect.right - 6 {
            let inset = (x - rect.left).min(rect.right - 1 - x) as f32 + 0.5;
            let outline = rect.top as f32 + corner_drop(CORNER_RADIUS, inset);
            let bottom = snow_bottom(x).expect("snow along the whole top") as f32 + 1.0;
            assert!(bottom >= outline - 0.5, "gap at column {x}");
            let lowest = rect.top as f32 + corner_drop(LARGE_CORNER_RADIUS, inset);
            assert!(bottom <= lowest + 1.0, "snow too low at column {x}");
        }
    }
}
