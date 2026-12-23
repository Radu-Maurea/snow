//! Lights wound around a folder, or a ribbon with a bow and small lights.

use super::art;
use super::season::{Drift, Season};
use crate::raster::{blend, Bgra, Rgb};

pub const SIDE: i32 = 512;
const N: usize = (SIDE * SIDE) as usize;
const CLEAR: Bgra = Bgra {
    b: 0,
    g: 0,
    r: 0,
    a: 0,
};
type P = (f32, f32);

/// How large the folder is drawn, to leave room around it.
pub const SCALE: f32 = 0.95;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Design {
    Lights,
    Gift,
}

/// Every how many lights one is off at a time while they blink.
pub const PHASES: usize = 3;

fn at(x: f32, y: f32) -> P {
    (256.0 + (x - 256.0) * SCALE, 262.0 + (y - 256.0) * SCALE)
}

/// Halves of a coil around the folder: (points, is it in front).
fn coil(
    top: f32,
    pitch: f32,
    slant: f32,
    depth: f32,
    turns: usize,
    over: f32,
) -> Vec<(Vec<P>, bool)> {
    let (left, right) = (at(22.0, 0.0).0 - over, at(490.0, 0.0).0 + over);
    let (mid, half) = ((left + right) / 2.0, (right - left) / 2.0);
    let mut out = Vec::new();
    for h in 0..turns * 2 - 1 {
        let front = h % 2 == 0;
        let pts = (0..=80)
            .map(|i| {
                let a = (h as f32 + i as f32 / 80.0) * std::f32::consts::PI;
                let (sin, cos) = a.sin_cos();
                let u = -cos.signum() * cos.abs().powf(0.62);
                // Straight at the back, where only its turns at the sides show.
                let sag = if front { depth * sin } else { 0.0 };
                let y = top + pitch * a / std::f32::consts::TAU + slant * u + sag;
                (mid + half * u, y)
            })
            .collect();
        out.push((pts, front));
    }
    out
}

fn over(dst: &mut [Bgra], src: &[Bgra]) {
    for (d, s) in dst.iter_mut().zip(src) {
        let k = 255 - s.a as u32;
        let m = |d: u8, s: u8| (s as u32 + d as u32 * k / 255).min(255) as u8;
        *d = Bgra {
            b: m(d.b, s.b),
            g: m(d.g, s.g),
            r: m(d.r, s.r),
            a: m(d.a, s.a),
        };
    }
}

/// A band along `path`: `color(across from -1 to 1, along in pixels)`.
fn stroke(buf: &mut [Bgra], path: &[P], half: f32, color: impl Fn(f32, f32) -> Rgb) {
    // Only the part of the image around the path.
    let r = half + 1.5;
    let range = |of: fn(&P) -> f32| {
        let low = path.iter().map(of).fold(f32::MAX, f32::min) - r;
        let high = path.iter().map(of).fold(f32::MIN, f32::max) + r;
        (
            (low as i32).clamp(0, SIDE),
            (high as i32 + 1).clamp(0, SIDE),
        )
    };
    let ((left, right), (top, bottom)) = (range(|p| p.0), range(|p| p.1));
    let width = right - left;
    let mut near = vec![(f32::MAX, 0.0f32, 0.0f32); (width * (bottom - top)) as usize];
    let mut along = 0.0;
    for w in path.windows(2) {
        let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
        let len = dx.hypot(dy).max(0.001);
        let (x0, x1) = (w[0].0.min(w[1].0) - r, w[0].0.max(w[1].0) + r);
        let (y0, y1) = (w[0].1.min(w[1].1) - r, w[0].1.max(w[1].1) + r);
        for y in (y0 as i32).max(0)..(y1 as i32 + 1).min(SIDE) {
            for x in (x0 as i32).max(0)..(x1 as i32 + 1).min(SIDE) {
                let (px, py) = (x as f32 + 0.5 - w[0].0, y as f32 + 0.5 - w[0].1);
                let t = ((px * dx + py * dy) / (len * len)).clamp(0.0, 1.0);
                let d = (px - dx * t).hypot(py - dy * t);
                let n = &mut near[((y - top) * width + x - left) as usize];
                if d < n.0 {
                    *n = (d, d * (dx * py - dy * px).signum(), along + t * len);
                }
            }
        }
        along += len;
    }
    for (i, &(d, side, s)) in near.iter().enumerate() {
        let a = (half + 0.5 - d).clamp(0.0, 1.0);
        if a > 0.0 {
            let (x, y) = (left + i as i32 % width, top + i as i32 / width);
            blend(
                buf,
                SIDE,
                SIDE,
                &[],
                x,
                y,
                color((side / half).clamp(-1.0, 1.0), s),
                a,
            );
        }
    }
}

/// Two twisted strands.
fn twisted(a: Rgb, b: Rgb) -> impl Fn(f32, f32) -> Rgb {
    move |u, s| {
        let c = if (s * 0.16 + u * 0.35).rem_euclid(1.0) < 0.5 {
            a
        } else {
            b
        };
        let l = 1.15 - 0.55 * u.abs();
        Rgb(
            (c.0 * l).min(255.0),
            (c.1 * l).min(255.0),
            (c.2 * l).min(255.0),
        )
    }
}

fn dots(path: &[P], step: f32) -> Vec<(P, f32)> {
    let mut until = step / 2.0;
    let mut out = Vec::new();
    for w in path.windows(2) {
        let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
        let len = dx.hypot(dy);
        while until <= len {
            let t = until / len;
            out.push(((w[0].0 + dx * t, w[0].1 + dy * t), dy.atan2(dx)));
            until += step;
        }
        until -= len;
    }
    out
}

fn glow(buf: &mut [Bgra], c: P, r: f32, col: Rgb, strength: f32) {
    for y in (c.1 - r) as i32..=(c.1 + r) as i32 {
        for x in (c.0 - r) as i32..=(c.0 + r) as i32 {
            let d = (x as f32 + 0.5 - c.0).hypot(y as f32 + 0.5 - c.1) / r;
            if d < 1.0 {
                blend(
                    buf,
                    SIDE,
                    SIDE,
                    &[],
                    x,
                    y,
                    col,
                    strength * (1.0 - d) * (1.0 - d),
                );
            }
        }
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    Rgb(
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t,
        a.2 + (b.2 - a.2) * t,
    )
}
const WHITE: Rgb = Rgb(255.0, 255.0, 255.0);

/// A glossy drop-shaped bulb hanging from `c` in direction `dir`.
fn drop_bulb(buf: &mut [Bgra], c: P, dir: f32, size: f32, col: Rgb, lit: bool) {
    let (sin, cos) = dir.sin_cos();
    let col = if lit {
        col
    } else {
        mix(col, Rgb(20.0, 20.0, 26.0), 0.62)
    };
    if lit {
        glow(
            buf,
            (c.0 + cos * size * 1.1, c.1 + sin * size * 1.1),
            size * 2.1,
            col,
            0.6,
        );
    }
    let r = (size * 2.6) as i32;
    for y in c.1 as i32 - r..=c.1 as i32 + r {
        for x in c.0 as i32 - r..=c.0 as i32 + r {
            let (px, py) = (x as f32 + 0.5 - c.0, y as f32 + 0.5 - c.1);
            let (l, u) = ((px * cos + py * sin) / size, (-px * sin + py * cos) / size);
            // The cap, then the glass: widest near the cap, pointed at the end.
            if (-0.15..0.5).contains(&l) {
                let a = ((0.36 - u.abs()) * size + 0.5).clamp(0.0, 1.0);
                if a > 0.0 {
                    let ring = if (l * 9.0).rem_euclid(2.0) < 1.0 {
                        1.0
                    } else {
                        0.75
                    };
                    let shade = ring * (1.1 - 0.9 * u.abs());
                    blend(
                        buf,
                        SIDE,
                        SIDE,
                        &[],
                        x,
                        y,
                        Rgb(214.0 * shade, 168.0 * shade, 74.0 * shade),
                        a,
                    );
                }
            }
            let t = (l - 0.42) / 1.85;
            if (0.0..1.0).contains(&t) {
                let w =
                    0.62 * (t * std::f32::consts::PI).sin().max(0.0).powf(0.55) * (1.0 - 0.45 * t);
                let a = ((w - u.abs()) * size + 0.5).clamp(0.0, 1.0);
                if a > 0.0 {
                    let edge = (u.abs() / w.max(0.01)).powi(3);
                    let mut k = mix(col, Rgb(col.0 * 0.6, col.1 * 0.6, col.2 * 0.6), edge * 0.8);
                    if lit {
                        k = mix(
                            k,
                            WHITE,
                            0.45 * (1.0 - ((t - 0.4).abs() * 1.8 + u.abs() * 1.6)).max(0.0),
                        );
                    }
                    let shine = 1.0 - (((u + 0.2) / 0.12).powi(2) + ((t - 0.3) / 0.16).powi(2));
                    k = mix(k, WHITE, shine.clamp(0.0, 0.85));
                    blend(buf, SIDE, SIDE, &[], x, y, k, a);
                }
            }
        }
    }
}

fn ball(buf: &mut [Bgra], c: P, r: f32, col: Rgb, lit: bool, halo: f32) {
    let col = if lit {
        col
    } else {
        mix(col, Rgb(24.0, 24.0, 30.0), 0.62)
    };
    if lit {
        glow(buf, c, r * halo, col, 0.75);
    }
    for y in (c.1 - r) as i32 - 1..=(c.1 + r) as i32 + 1 {
        for x in (c.0 - r) as i32 - 1..=(c.0 + r) as i32 + 1 {
            let (u, v) = ((x as f32 + 0.5 - c.0) / r, (y as f32 + 0.5 - c.1) / r);
            let d = u.hypot(v);
            let a = ((1.0 - d) * r + 0.5).clamp(0.0, 1.0);
            if a > 0.0 {
                let hot = (1.0 - (u + 0.25).hypot(v + 0.28) * 1.15).max(0.0);
                let k = mix(col, WHITE, if lit { 0.25 + 0.75 * hot } else { 0.5 * hot });
                blend(buf, SIDE, SIDE, &[], x, y, k, a);
            }
        }
    }
}

/// A picture `side` pixels wide with its middle at `c`, darker unless `lit`.
fn stamp(buf: &mut [Bgra], c: P, picture: &[Bgra], side: i32, lit: bool) {
    let (left, top) = (c.0 as i32 - side / 2, c.1 as i32 - side / 2);
    for (i, p) in picture.iter().enumerate() {
        let (x, y) = (left + i as i32 % side, top + i as i32 / side);
        // Its glow goes out, too.
        if p.a == 0 || !lit && p.a < 110 {
            continue;
        }
        let a = p.a as f32 / 255.0;
        let rgb = Rgb(p.r as f32 / a, p.g as f32 / a, p.b as f32 / a);
        let rgb = if lit {
            rgb
        } else {
            mix(rgb, Rgb(24.0, 22.0, 30.0), 0.5)
        };
        blend(buf, SIDE, SIDE, &[], x, y, rgb, a);
    }
}

const COLORS: [Rgb; 4] = [
    Rgb(255.0, 46.0, 52.0),
    Rgb(255.0, 190.0, 30.0),
    Rgb(38.0, 206.0, 92.0),
    Rgb(48.0, 134.0, 255.0),
];

/// `folder`, `SIDE` pixels wide and high, wrapped in `design` the way it is done in
/// `season`. Of the lights, those of the phase `off` are dark.
pub fn wrap(design: Design, season: Season, folder: &[Bgra], off: Option<usize>) -> Vec<Bgra> {
    let ([strand, twist], [band, hem]) = art::wrapping(season);
    let mut back = vec![CLEAR; N];
    let mut front = vec![CLEAR; N];
    let down = std::f32::consts::FRAC_PI_2;
    let lit = |i: usize| off != Some(i % PHASES);
    let mut shadow_half = 5.0;
    let paths: Vec<(Vec<P>, bool)>;
    let mut i = 0;
    match design {
        Design::Lights => {
            const CHARM: i32 = 104;
            let charms: Vec<_> = match season {
                Season::Winter => vec![],
                _ => (0..4)
                    .map(|i| match season {
                        // Leaves between the pumpkins.
                        Season::Autumn if i % 2 == 1 => art::drifter(Drift::Leaves, 84, i * 3),
                        _ => art::charm(season, CHARM, i),
                    })
                    .collect(),
            };
            paths = coil(176.0, 85.0, 5.0, 27.0, 3, 5.0);
            for (p, f) in &paths {
                let buf = if *f { &mut front } else { &mut back };
                stroke(buf, p, 4.0, twisted(strand, twist));
                // None at the back: they would stick out above the folder.
                let len: f32 = p
                    .windows(2)
                    .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
                    .sum();
                for (c, _) in dots(p, len / 7.0).into_iter().filter(|_| *f) {
                    let tilt = if i % 2 == 0 { 0.22 } else { -0.22 };
                    let dir = down + tilt;
                    match charms.get(i % 4) {
                        Some(charm) => {
                            let side = (charm.len() as f32).sqrt() as i32;
                            stamp(buf, (c.0, c.1 + 16.0), charm, side, lit(i));
                        }
                        None => drop_bulb(buf, c, dir, 22.0, COLORS[i % 4], lit(i)),
                    }
                    i += 1;
                }
            }
        }
        Design::Gift => {
            let (l, r) = (at(22.0, 0.0).0 - 5.0, at(490.0, 0.0).0 + 5.0);
            let (t, b) = (at(0.0, 100.0).1 - 5.0, at(0.0, 445.0).1 + 5.0);
            let (x, y) = (at(330.0, 0.0).0, at(0.0, 285.0).1);
            paths = vec![
                (vec![(l - 30.0, y), (r + 30.0, y)], true),
                (vec![(x, t - 30.0), (x, b + 30.0)], true),
            ];
            shadow_half = 21.0;
            let ribbon = |u: f32, _: f32| {
                if u.abs() > 0.74 && u.abs() < 0.9 {
                    hem
                } else {
                    let l = 1.08 - 0.3 * u.abs();
                    mix(Rgb(0.0, 0.0, 0.0), band, l)
                }
            };
            for (p, _) in &paths {
                stroke(&mut front, p, 20.0, ribbon);
            }
            // Folded over the edges.
            for (i, p) in front.iter_mut().enumerate() {
                let (px, py) = ((i as i32 % SIDE) as f32, (i as i32 / SIDE) as f32);
                let inside = (px - l).min(r - px).min(py - t).min(b - py);
                let k = if inside < 0.0 { 0.0 } else { 1.0 };
                let dark = k * (0.55 + 0.45 * (inside / 11.0).clamp(0.0, 1.0));
                *p = Bgra {
                    b: (p.b as f32 * dark) as u8,
                    g: (p.g as f32 * dark) as u8,
                    r: (p.r as f32 * dark) as u8,
                    a: (p.a as f32 * k) as u8,
                };
            }
            for (p, _) in &paths {
                for (c, _) in dots(p, 36.0) {
                    let inside = (c.0 - l).min(r - c.0).min(c.1 - t).min(b - c.1);
                    if (c.0 - x).hypot(c.1 - y) > 50.0 && inside > 14.0 {
                        ball(&mut front, c, 7.5, Rgb(255.0, 214.0, 120.0), lit(i), 2.8);
                    }
                    i += 1;
                }
            }
            for s in [-1.0f32, 1.0] {
                let tail: Vec<P> = (0..=20)
                    .map(|k| {
                        let k = k as f32 / 20.0;
                        (x + s * k * 58.0, y + k * 84.0 - (k * 3.1).sin() * 14.0)
                    })
                    .collect();
                stroke(&mut front, &tail, 13.0, ribbon);
            }
            for s in [-1.0f32, 1.0] {
                let lp: Vec<P> = (0..=60)
                    .map(|k| {
                        let a = k as f32 / 60.0 * std::f32::consts::TAU;
                        (
                            x + s * (44.0 - 44.0 * a.cos()),
                            y - 30.0 * (1.0 - a.cos()) / 2.0 - 25.0 * a.sin(),
                        )
                    })
                    .collect();
                stroke(&mut front, &lp, 15.0, ribbon);
            }
            ball(&mut front, (x, y), 17.0, band, true, 1.0);
        }
    }
    // The string's shadow, on the folder only.
    let mut dark = vec![CLEAR; N];
    for (p, _) in paths.iter().filter(|p| p.1) {
        let p: Vec<P> = p.iter().map(|&(x, y)| (x + 2.0, y + 7.0)).collect();
        stroke(&mut dark, &p, shadow_half + 2.0, |_, _| Rgb(0.0, 0.0, 0.0));
    }
    let mut middle = folder.to_vec();
    for (m, d) in middle.iter_mut().zip(&dark) {
        let k = 1.0 - 0.28 * d.a as f32 / 255.0;
        m.r = (m.r as f32 * k) as u8;
        m.g = (m.g as f32 * k) as u8;
        m.b = (m.b as f32 * k) as u8;
    }
    over(&mut back, &middle);
    over(&mut back, &front);
    back
}

/// Color a plain folder like the Finder does for a tag of the color `number`.
pub fn tint(folder: &mut [Bgra], number: u8) {
    let tag = match number {
        1 => Rgb(142.0, 142.0, 147.0),
        2 => Rgb(52.0, 199.0, 89.0),
        3 => Rgb(203.0, 48.0, 224.0),
        4 => Rgb(0.0, 136.0, 255.0),
        5 => Rgb(255.0, 204.0, 0.0),
        6 => Rgb(255.0, 56.0, 60.0),
        _ => Rgb(255.0, 141.0, 40.0),
    };
    let lightness = |p: Bgra| {
        (p.r as f32 * 0.3 + p.g as f32 * 0.59 + p.b as f32 * 0.11) / (p.a as f32).max(1.0)
    };
    // The middle of its front, a little darker than the color itself.
    let full = lightness(folder[N / 2 + SIDE as usize * 20 + SIDE as usize / 2]) * 1.07;
    for p in folder.iter_mut().filter(|p| p.a > 0) {
        let light = lightness(*p) / full.max(0.01);
        // The shadow around it stays black.
        let c = if light > 1.0 {
            mix(tag, WHITE, ((light - 1.0) * 2.2).min(1.0))
        } else {
            mix(Rgb(0.0, 0.0, 0.0), tag, light)
        };
        let a = p.a as f32 / 255.0;
        (p.r, p.g, p.b) = ((c.0 * a) as u8, (c.1 * a) as u8, (c.2 * a) as u8);
    }
}
