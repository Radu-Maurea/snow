//! The pictures of the seasons other than winter, all drawn here: small pixel
//! art for whoever flies by or sweeps, smooth shapes for what drifts.

// Windows shows only some of them so far.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use crate::raster::{blend, paint, smoothstep, Bgra, Rgb};
use crate::season::{Drift, Flyer, Season};

const WHITE: Rgb = Rgb(252.0, 252.0, 250.0);
const BLACK: Rgb = Rgb(34.0, 32.0, 44.0);
const WOOD: Rgb = Rgb(126.0, 78.0, 44.0);
const STRAW: Rgb = Rgb(226.0, 184.0, 92.0);
const GREEN: Rgb = Rgb(74.0, 150.0, 70.0);

/// The rusty colors of leaves.
const RUST: [Rgb; 5] = [
    Rgb(178.0, 72.0, 28.0),
    Rgb(222.0, 120.0, 36.0),
    Rgb(232.0, 172.0, 50.0),
    Rgb(168.0, 40.0, 34.0),
    Rgb(134.0, 84.0, 46.0),
];

enum Shape<'a> {
    /// Center and half its size.
    Oval(f32, f32, f32, f32),
    Poly(&'a [(f32, f32)]),
    /// From, to and half its thickness.
    Line(f32, f32, f32, f32, f32),
}
use Shape::{Line, Oval, Poly};

impl Shape<'_> {
    fn contains(&self, x: f32, y: f32) -> bool {
        match *self {
            Oval(cx, cy, rx, ry) => ((x - cx) / rx).hypot((y - cy) / ry) <= 1.0,
            Line(x0, y0, x1, y1, half) => {
                let (dx, dy) = (x1 - x0, y1 - y0);
                let t = ((x - x0) * dx + (y - y0) * dy) / (dx * dx + dy * dy);
                let t = t.clamp(0.0, 1.0);
                (x - x0 - dx * t).hypot(y - y0 - dy * t) <= half
            }
            Poly(points) => {
                let mut inside = false;
                let mut last = points[points.len() - 1];
                for &(px, py) in points {
                    if (py > y) != (last.1 > y) && x < (last.0 - px) * (y - py) / (last.1 - py) + px
                    {
                        inside = !inside;
                    }
                    last = (px, py);
                }
                inside
            }
        }
    }
}

/// Pixel art: the last shape is in front, and all have a dark outline together.
fn pixels(w: i32, h: i32, shapes: &[(Shape, Rgb)]) -> Vec<Bgra> {
    let at = |x: f32, y: f32| {
        shapes
            .iter()
            .rev()
            .find(|s| s.0.contains(x, y))
            .map(|s| s.1)
    };
    paint(w, h, |x, y| {
        let rgb = at(x, y).or_else(|| {
            let beside = [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)];
            let edge = beside.iter().any(|(dx, dy)| at(x + dx, y + dy).is_some());
            edge.then_some(BLACK)
        });
        rgb.map(|rgb| (rgb, 1.0))
    })
}

/// Frames side by side in who flies by: wings down, level and up.
pub const FRAMES: i32 = 3;

/// Size of each, in pixels.
pub const FLYER: (i32, i32) = (56, 40);

/// `who` flies by, facing right.
pub fn flyer(who: Flyer) -> Vec<Bgra> {
    let (w, h) = FLYER;
    let frames: Vec<Vec<Bgra>> = (0..FRAMES)
        .map(|frame| {
            // How far up the tips of the wings are.
            let up = [-9.0, 3.0, 14.0][frame as usize];
            match who {
                Flyer::Santa | Flyer::Stork => stork(up),
                Flyer::Gull => gull(up),
                Flyer::Owl => owl(up),
                Flyer::Geese => geese(up),
                Flyer::Witch => witch(frame as f32),
            }
        })
        .collect();
    let row = |y: usize| {
        let line = y * w as usize..(y + 1) * w as usize;
        frames
            .iter()
            .flat_map(move |f| f[line.clone()].iter().copied())
    };
    (0..h as usize).flat_map(row).collect()
}

fn owl(up: f32) -> Vec<Bgra> {
    let (w, h) = FLYER;
    let brown = Rgb(138.0, 98.0, 66.0);
    let dark = Rgb(100.0, 68.0, 48.0);
    let light = Rgb(222.0, 194.0, 152.0);
    let y = 20.0 - up;
    let wing = |x: f32| {
        [
            (x + 6.0, 21.0),
            (x - 6.0, 21.0),
            (x - 12.0, y + 2.0),
            (x - 9.0, y),
            (x - 3.0, y),
        ]
    };
    pixels(
        w,
        h,
        &[
            (Poly(&wing(32.0)), dark),
            (
                Poly(&[(17.0, 20.0), (9.0, 19.0), (9.0, 25.0), (17.0, 25.0)]),
                dark,
            ),
            (Oval(24.0, 22.5, 9.5, 5.0), brown),
            (Oval(25.0, 24.5, 7.0, 2.4), light),
            (Poly(&[(32.0, 18.0), (32.5, 12.0), (36.0, 16.0)]), brown),
            (Poly(&[(38.0, 16.0), (41.5, 12.0), (42.0, 18.0)]), brown),
            (Oval(37.0, 20.0, 5.8, 5.4), brown),
            (Oval(35.0, 19.5, 2.4, 2.4), Rgb(252.0, 214.0, 92.0)),
            (Oval(40.0, 19.5, 2.4, 2.4), Rgb(252.0, 214.0, 92.0)),
            (Oval(35.4, 19.5, 1.0, 1.2), BLACK),
            (Oval(40.4, 19.5, 1.0, 1.2), BLACK),
            (
                Poly(&[(36.6, 21.0), (39.0, 21.0), (37.8, 24.0)]),
                Rgb(240.0, 156.0, 50.0),
            ),
            (Poly(&wing(27.0)), brown),
        ],
    )
}

fn stork(up: f32) -> Vec<Bgra> {
    let red = Rgb(224.0, 84.0, 48.0);
    let (w, h) = FLYER;
    let wing = |x: f32| {
        [
            (x + 6.0, 22.0),
            (x - 6.0, 22.0),
            (x - 9.0, 21.0 - up),
            (x - 3.0, 20.0 - up),
        ]
    };
    let tip = |x: f32| {
        let y = 21.0 - up;
        let to = (22.0 - y) * 0.4;
        [
            (x - 9.0, y),
            (x - 3.0, y - 1.0),
            (x, y + to),
            (x - 8.0, y + to),
        ]
    };
    pixels(
        w,
        h,
        &[
            (Line(18.0, 24.0, 3.0, 27.0, 0.8), red),
            (Poly(&wing(29.0)), Rgb(214.0, 218.0, 226.0)),
            (Poly(&tip(29.0)), BLACK),
            (Oval(25.0, 23.5, 10.0, 4.5), WHITE),
            (Line(33.0, 22.0, 41.0, 16.0, 1.7), WHITE),
            (Oval(42.0, 15.0, 3.0, 2.6), WHITE),
            (Poly(&[(44.0, 13.6), (54.0, 17.0), (44.0, 17.0)]), red),
            (Oval(43.0, 14.4, 0.7, 0.7), BLACK),
            (Poly(&wing(25.0)), WHITE),
            (Poly(&tip(25.0)), BLACK),
        ],
    )
}

fn gull(up: f32) -> Vec<Bgra> {
    let (w, h) = FLYER;
    let gray = Rgb(164.0, 178.0, 196.0);
    let wing = |x: f32| {
        [
            (x + 5.0, 21.0),
            (x - 6.0, 21.0),
            (x - 13.0, 21.0 - up),
            (x - 9.0, 19.5 - up),
        ]
    };
    let tip = |x: f32| {
        let y = 21.0 - up;
        let to = (21.0 - y) * 0.3;
        [
            (x - 13.5, y),
            (x - 9.0, y - 1.5),
            (x - 5.0, y + to),
            (x - 11.0, y + to),
        ]
    };
    pixels(
        w,
        h,
        &[
            (Poly(&wing(34.0)), Rgb(140.0, 154.0, 174.0)),
            (Poly(&[(17.0, 22.0), (10.0, 20.0), (10.0, 25.0)]), WHITE),
            (Oval(26.0, 22.5, 10.0, 4.2), WHITE),
            (Oval(37.0, 20.5, 4.0, 3.6), WHITE),
            (
                Poly(&[(40.0, 20.0), (47.0, 21.5), (40.0, 23.0)]),
                Rgb(246.0, 176.0, 50.0),
            ),
            (Oval(38.4, 19.6, 0.8, 0.8), BLACK),
            (Poly(&wing(29.0)), gray),
            (Poly(&tip(29.0)), BLACK),
        ],
    )
}

fn geese(up: f32) -> Vec<Bgra> {
    let (w, h) = FLYER;
    let brown = Rgb(128.0, 104.0, 84.0);
    let light = Rgb(196.0, 176.0, 150.0);
    let beak = Rgb(240.0, 150.0, 50.0);
    let up = up * 0.42;
    let flock = [
        (44.0, 20.0),
        (29.0, 13.0),
        (29.0, 27.0),
        (14.0, 8.0),
        (14.0, 34.0),
    ];
    let wings = flock.map(|(x, y)| {
        [
            (x + 1.0, y),
            (x - 5.0, y),
            (x - 6.0, y - up),
            (x - 3.0, y - up - 0.5),
        ]
    });
    let mut shapes = Vec::new();
    for (&(x, y), wing) in flock.iter().zip(&wings) {
        shapes.push((Oval(x - 3.0, y + 0.5, 5.0, 2.0), light));
        shapes.push((Line(x + 1.0, y, x + 6.0, y - 1.0, 0.9), BLACK));
        shapes.push((Line(x + 7.0, y - 1.0, x + 8.0, y - 1.0, 0.6), beak));
        shapes.push((Poly(wing), brown));
    }
    pixels(w, h, &shapes)
}

fn witch(frame: f32) -> Vec<Bgra> {
    let (w, h) = FLYER;
    let dress = Rgb(104.0, 62.0, 152.0);
    let skin = Rgb(152.0, 200.0, 104.0);
    // The cloak flaps.
    let f = frame * 2.0;
    pixels(
        w,
        h,
        &[
            (Line(12.0, 31.0, 53.0, 27.0, 0.9), WOOD),
            (
                Poly(&[(14.0, 28.0), (14.0, 33.0), (2.0, 37.0), (1.0, 28.0)]),
                STRAW,
            ),
            (
                Poly(&[
                    (29.0, 16.0),
                    (31.0, 25.0),
                    (11.0, 25.0 - f),
                    (13.0, 20.0 - f),
                ]),
                Rgb(66.0, 40.0, 104.0),
            ),
            (
                Poly(&[(27.0, 16.0), (34.0, 16.0), (39.0, 28.0), (23.0, 30.0)]),
                dress,
            ),
            (Line(33.0, 19.0, 41.0, 26.5, 1.5), dress),
            (Oval(42.0, 26.5, 1.6, 1.6), skin),
            (Line(33.0, 29.0, 37.0, 35.0, 1.3), BLACK),
            (Oval(25.5, 14.0, 3.6, 4.6), Rgb(226.0, 116.0, 40.0)),
            (Oval(31.0, 12.5, 4.6, 4.4), skin),
            (Poly(&[(35.0, 11.5), (39.0, 13.5), (35.0, 14.5)]), skin),
            (Oval(33.0, 11.5, 0.8, 0.8), BLACK),
            (
                Poly(&[(23.0, 10.0), (39.0, 8.0), (39.0, 10.0), (23.0, 12.0)]),
                BLACK,
            ),
            (Poly(&[(26.0, 10.5), (35.0, 9.0), (25.0, 1.5)]), BLACK),
            (Line(27.0, 9.0, 34.5, 7.9, 0.8), Rgb(246.0, 160.0, 40.0)),
        ],
    )
}

/// Whoever sweeps, with a broom, facing right: standing (0) or walking (1, 2).
/// As large as the elf.
pub fn sweeper(season: Season, step: usize) -> Vec<Bgra> {
    let (w, h) = crate::raster::ELF_SIZE;
    let pink = Rgb(246.0, 158.0, 168.0);
    // Feet in turns, and the broom to and fro.
    let (left, right) = [(0.0, 0.0), (-1.5, 1.5), (1.0, -1.0)][step];
    let to = 20.0 + if step == 1 { 1.0 } else { 0.0 };
    let bristles = [
        (to - 1.0, 20.0),
        (to + 1.0, 20.0),
        (to + 2.5, 25.0),
        (to - 3.5, 25.0),
    ];
    let broom = [
        (Line(14.5, 12.0, to, 21.0, 0.6), WOOD),
        (Poly(&bristles), STRAW),
    ];
    let mut shapes: Vec<(Shape, Rgb)> = Vec::new();
    match season {
        Season::Winter | Season::Spring | Season::Easter => {
            let fur = Rgb(244.0, 238.0, 230.0);
            let vest = Rgb(92.0, 152.0, 214.0);
            shapes.extend([
                (Oval(3.6, 19.0, 2.0, 2.0), WHITE),
                (Oval(7.5, 4.8, 1.7, 4.0), fur),
                (Oval(11.8, 4.8, 1.7, 4.0), fur),
                (Oval(7.5, 5.2, 0.7, 2.6), pink),
                (Oval(11.8, 5.2, 0.7, 2.6), pink),
                (Oval(6.6 + left, 23.8, 2.6, 1.3), fur),
                (Oval(11.0 + right, 23.8, 2.6, 1.3), fur),
                (Oval(8.8, 18.6, 4.6, 4.4), vest),
                (Oval(9.8, 11.4, 5.0, 3.9), fur),
                (Oval(9.2, 11.0, 0.7, 0.9), BLACK),
                (Oval(12.8, 11.0, 0.7, 0.9), BLACK),
                (Oval(11.5, 12.8, 0.8, 0.6), pink),
                (Oval(13.0, 17.0, 1.6, 1.3), fur),
            ]);
        }
        Season::Summer => {
            let red = Rgb(226.0, 74.0, 52.0);
            let dark = Rgb(180.0, 48.0, 40.0);
            shapes.extend([
                (Line(4.5, 19.0, 1.8 + left * 0.6, 24.0, 0.6), dark),
                (Line(7.5, 20.0, 6.0 - left * 0.6, 24.5, 0.6), dark),
                (Line(11.0, 20.0, 12.0 + right * 0.6, 24.5, 0.6), dark),
                (Line(14.0, 19.0, 15.5 - right * 0.6, 24.0, 0.6), dark),
                (Line(7.0, 14.0, 6.5, 9.0, 0.6), red),
                (Line(11.5, 14.0, 12.0, 9.0, 0.6), red),
                (Oval(6.5, 8.4, 1.6, 1.6), WHITE),
                (Oval(12.0, 8.4, 1.6, 1.6), WHITE),
                (Oval(7.0, 8.4, 0.7, 0.8), BLACK),
                (Oval(12.5, 8.4, 0.7, 0.8), BLACK),
                (Line(3.5, 16.0, 1.8, 12.5, 0.9), red),
                (Oval(2.2, 11.0, 1.7, 2.0), red),
                (Oval(9.2, 17.0, 6.8, 4.4), red),
                (Oval(6.0, 15.4, 1.0, 0.8), Rgb(246.0, 134.0, 104.0)),
                (Line(7.6, 18.6, 11.4, 18.6, 0.5), dark),
                (Oval(15.0, 13.0, 1.9, 1.8), red),
            ]);
        }
        Season::Autumn | Season::Halloween => {
            let spines = Rgb(116.0, 82.0, 58.0);
            let face = Rgb(232.0, 200.0, 160.0);
            const BACK: [(f32, f32); 13] = [
                (12.0, 6.0),
                (9.0, 7.0),
                (7.5, 4.8),
                (6.0, 8.2),
                (3.2, 7.4),
                (3.6, 11.0),
                (1.2, 12.2),
                (3.0, 15.0),
                (1.2, 17.8),
                (3.4, 19.6),
                (3.4, 23.0),
                (12.0, 22.5),
                (14.0, 10.0),
            ];
            shapes.extend([
                (Oval(6.8 + left, 23.8, 2.2, 1.2), face),
                (Oval(11.0 + right, 23.8, 2.2, 1.2), face),
                (Poly(&BACK), spines),
                (Oval(10.4, 18.2, 3.4, 4.2), face),
                (Oval(11.4, 11.4, 4.0, 3.6), face),
                (Poly(&[(14.0, 10.4), (18.0, 12.6), (14.0, 14.0)]), face),
                (Oval(17.6, 12.4, 0.9, 0.9), BLACK),
                (Oval(12.6, 10.8, 0.7, 0.9), BLACK),
                (Oval(9.0, 8.6, 1.3, 1.3), face),
                (Oval(6.0, 13.0, 0.6, 1.4), Rgb(168.0, 128.0, 92.0)),
                (Oval(5.0, 17.4, 0.6, 1.4), Rgb(168.0, 128.0, 92.0)),
                (Oval(13.4, 16.8, 1.4, 1.2), face),
            ]);
        }
    }
    shapes.splice(0..0, broom);
    pixels(w, h, &shapes)
}

/// The sun with a friendly face, or the moon among a few stars at `night`.
pub fn sun(size: i32, night: bool) -> Vec<Bgra> {
    let c = size as f32 / 2.0;
    let soft = move |inside: f32| (inside * c + 0.5).clamp(0.0, 1.0);
    paint(size, size, move |x, y| {
        let (u, v) = ((x - c) / c, (y - c) / c);
        let d = u.hypot(v);
        if night {
            let star = [
                (0.62, -0.6, 0.13),
                (0.78, 0.12, 0.09),
                (0.3, -0.12, 0.08),
                (-0.7, -0.72, 0.09),
            ]
            .map(|(sx, sy, r)| {
                let (dx, dy) = ((u - sx).abs() / r, (v - sy).abs() / r);
                // Four thin points.
                1.0 - (dx.sqrt() + dy.sqrt())
            });
            if star.iter().any(|&s| s > 0.0) {
                return Some((Rgb(255.0, 246.0, 200.0), 1.0));
            }
            let crescent = (0.62 - (u + 0.12).hypot(v)).min((u - 0.2).hypot(v + 0.12) - 0.5);
            let rgb =
                Rgb(255.0, 238.0, 176.0).lerp(Rgb(222.0, 190.0, 120.0), smoothstep(0.0, 0.7, d));
            if crescent > 0.0 {
                let eye = (u + 0.5).hypot(v + 0.06) < 0.045;
                let rgb = if eye { BLACK } else { rgb };
                return Some((rgb, soft(crescent)));
            }
            let glow = 1.0 - smoothstep(0.4, 1.0, d);
            return (glow > 0.0).then_some((Rgb(196.0, 210.0, 255.0), 0.22 * glow));
        }
        let a = v.atan2(u);
        let ray = 0.72 + 0.18 * (a * 12.0).cos();
        if d < 0.56 {
            let eye = ((u.abs() - 0.19) / 0.05).hypot((v + 0.1) / 0.075) < 1.0;
            let smile = (u.hypot(v + 0.02) - 0.3).abs() < 0.028 && v > 0.12;
            let cheek = 1.0 - smoothstep(0.05, 0.12, (u.abs() - 0.33).hypot(v - 0.08));
            let rgb =
                Rgb(255.0, 226.0, 96.0).lerp(Rgb(252.0, 176.0, 44.0), smoothstep(0.1, 0.6, d));
            let rgb = rgb.lerp(Rgb(244.0, 116.0, 70.0), 0.55 * cheek);
            let rgb = if eye || smile {
                Rgb(120.0, 66.0, 24.0)
            } else {
                rgb
            };
            return Some((rgb, 1.0));
        }
        if d < ray && d > 0.6 {
            return Some((Rgb(255.0, 192.0, 56.0), soft((ray - d).min(d - 0.6))));
        }
        let glow = 1.0 - smoothstep(0.5, 1.0, d);
        (glow > 0.0).then_some((Rgb(255.0, 214.0, 110.0), 0.4 * glow))
    })
}

/// The colors of tinsel, and of what glitters in it.
pub fn tinsel(season: Season) -> ([Rgb; 3], [Rgb; 3]) {
    let greens = [
        Rgb(24.0, 92.0, 50.0),
        Rgb(38.0, 128.0, 66.0),
        Rgb(72.0, 168.0, 88.0),
    ];
    match season {
        Season::Winter => (
            greens,
            [
                Rgb(255.0, 206.0, 84.0),
                Rgb(222.0, 58.0, 60.0),
                Rgb(240.0, 246.0, 250.0),
            ],
        ),
        Season::Spring | Season::Easter => (
            [
                Rgb(96.0, 168.0, 80.0),
                Rgb(130.0, 196.0, 100.0),
                Rgb(70.0, 140.0, 66.0),
            ],
            [Rgb(255.0, 190.0, 212.0), Rgb(250.0, 160.0, 192.0), WHITE],
        ),
        Season::Summer => (
            [
                Rgb(60.0, 160.0, 190.0),
                Rgb(98.0, 196.0, 212.0),
                Rgb(40.0, 126.0, 164.0),
            ],
            [WHITE, Rgb(244.0, 220.0, 160.0), Rgb(255.0, 158.0, 132.0)],
        ),
        Season::Autumn => ([RUST[0], RUST[1], RUST[4]], [RUST[2], RUST[3], GREEN]),
        Season::Halloween => (
            [
                Rgb(64.0, 42.0, 96.0),
                Rgb(96.0, 62.0, 142.0),
                Rgb(40.0, 34.0, 56.0),
            ],
            [
                Rgb(246.0, 140.0, 36.0),
                Rgb(250.0, 190.0, 60.0),
                Rgb(130.0, 196.0, 80.0),
            ],
        ),
    }
}

/// A transparent image with `count` drops of rain that tiles.
pub fn rain(width: i32, height: i32, count: usize, length: f32) -> Vec<Bgra> {
    const CLEAR: Bgra = Bgra {
        b: 0,
        g: 0,
        r: 0,
        a: 0,
    };
    let mut buf = vec![CLEAR; (width * height) as usize];
    for _ in 0..count {
        let x = 4.0 + fastrand::f32() * (width as f32 - 12.0);
        let top = fastrand::f32() * (height as f32 - length);
        for i in 0..length as i32 {
            let t = i as f32 / length;
            // Leaning a little, and brighter at its lower end.
            let (px, py) = (x - t * 2.0, top as i32 + i);
            let part = px.fract();
            for (dx, cover) in [(0, 1.0 - part), (1, part)] {
                let rgb = Rgb(176.0, 204.0, 236.0);
                blend(
                    &mut buf,
                    width,
                    height,
                    &[],
                    px as i32 + dx,
                    py,
                    rgb,
                    0.7 * t * cover,
                );
            }
        }
    }
    buf
}

/// Santa waves a few times, holds the arm up, and starts over.
pub fn arm_frame(time: f32) -> usize {
    const SWING: [usize; 4] = [2, 1, 0, 1];
    let t = time % 2.6;
    if t < 1.92 {
        SWING[(t / 0.12) as usize % SWING.len()]
    } else {
        2
    }
}

/// Wings beat down, up and down again, or a cloak flaps.
pub fn wing_frame(time: f32) -> usize {
    [0, 1, 2, 1][(time * 7.0) as usize % 4]
}

/// Size of what [`built`] draws.
pub const BUILT: (i32, i32) = (44, 40);

/// What three balls turn into, or nothing: a snowman is made of the balls.
pub fn built(season: Season) -> Option<Vec<Bgra>> {
    match season {
        Season::Winter => None,
        Season::Spring => Some(cherry_tree()),
        Season::Easter => Some(basket()),
        Season::Summer => Some(castle()),
        Season::Autumn => Some(scarecrow()),
        Season::Halloween => Some(lantern()),
    }
}

fn cherry_tree() -> Vec<Bgra> {
    let bark = Rgb(120.0, 78.0, 64.0);
    let (deep, mid, light) = (Rgb(236.0, 128.0, 168.0), PINKS[2], PINKS[1]);
    let mut shapes = vec![
        (
            Poly(&[
                (16.0, 39.0),
                (20.0, 33.0),
                (20.0, 20.0),
                (25.0, 20.0),
                (25.0, 33.0),
                (29.0, 39.0),
            ]),
            bark,
        ),
        (Line(22.0, 26.0, 11.0, 18.0, 1.2), bark),
        (Line(23.0, 25.0, 34.0, 17.0, 1.2), bark),
        (Oval(10.0, 16.0, 8.0, 6.5), deep),
        (Oval(34.0, 16.0, 8.0, 6.5), deep),
        (Oval(22.0, 12.0, 12.0, 9.5), deep),
        (Oval(10.0, 14.5, 6.8, 5.0), mid),
        (Oval(33.5, 14.5, 6.8, 5.0), mid),
        (Oval(21.5, 10.0, 10.0, 7.4), mid),
        (Oval(8.5, 13.0, 3.4, 2.2), light),
        (Oval(32.0, 12.5, 3.4, 2.4), light),
        (Oval(18.5, 7.0, 5.4, 3.2), light),
    ];
    for (x, y) in [
        (6.5, 18.5),
        (13.5, 17.5),
        (16.5, 13.5),
        (22.5, 15.5),
        (27.5, 9.5),
        (31.5, 18.5),
        (37.5, 16.5),
        (24.5, 5.5),
    ] {
        shapes.push((Oval(x, y, 0.8, 0.8), WHITE));
    }
    pixels(BUILT.0, BUILT.1, &shapes)
}

fn basket() -> Vec<Bgra> {
    let (wicker, dark) = (Rgb(206.0, 154.0, 92.0), Rgb(162.0, 112.0, 60.0));
    let handle: Vec<_> = (0..=12)
        .map(|i| (i as f32 / 12.0 * std::f32::consts::PI).sin_cos())
        .map(|(sin, cos)| (22.0 - 17.0 * cos, 24.0 - 20.0 * sin))
        .collect();
    let mut shapes: Vec<(Shape, Rgb)> = Vec::new();
    for w in handle.windows(2) {
        shapes.push((Line(w[0].0, w[0].1, w[1].0, w[1].1, 1.2), dark));
    }
    let eggs = [
        (11.0, 20.0, Rgb(232.0, 72.0, 84.0)),
        (33.0, 20.0, Rgb(96.0, 150.0, 236.0)),
        (18.0, 17.5, Rgb(250.0, 202.0, 70.0)),
        (26.5, 18.0, Rgb(92.0, 184.0, 120.0)),
    ];
    for (x, y, color) in eggs {
        shapes.push((Oval(x, y, 4.4, 5.8), color));
        shapes.push((Line(x - 3.0, y - 1.0, x + 3.0, y - 1.0, 0.7), WHITE));
        shapes.push((Oval(x - 1.4, y - 3.6, 0.8, 0.8), WHITE));
    }
    let body = [(3.0, 23.0), (41.0, 23.0), (36.0, 39.0), (8.0, 39.0)];
    shapes.push((Poly(&body), wicker));
    // Woven.
    for row in 0..4 {
        for col in 0..9 {
            let (x, y) = (
                7.0 + col as f32 * 4.0 + (row % 2) as f32 * 2.0,
                27.0 + row as f32 * 3.0,
            );
            if (8.0 + row as f32 * 0.6..36.0 - row as f32 * 0.6).contains(&x) {
                shapes.push((Line(x - 0.8, y, x + 0.8, y, 0.6), dark));
            }
        }
    }
    shapes.push((Line(3.0, 24.0, 41.0, 24.0, 1.4), dark));
    shapes.push((
        Poly(&[(22.0, 27.0), (14.0, 23.0), (14.0, 32.0)]),
        Rgb(238.0, 120.0, 166.0),
    ));
    shapes.push((
        Poly(&[(22.0, 27.0), (30.0, 23.0), (30.0, 32.0)]),
        Rgb(238.0, 120.0, 166.0),
    ));
    shapes.push((Oval(22.0, 27.3, 2.0, 2.0), PINKS[1]));
    pixels(BUILT.0, BUILT.1, &shapes)
}

fn scarecrow() -> Vec<Bgra> {
    let sack = Rgb(228.0, 196.0, 138.0);
    let shirt = Rgb(184.0, 60.0, 48.0);
    let check = Rgb(128.0, 36.0, 36.0);
    let hat = Rgb(150.0, 102.0, 54.0);
    let mut shapes = vec![
        (Line(22.0, 20.0, 22.0, 39.0, 1.2), WOOD),
        (Line(4.0, 20.0, 40.0, 20.0, 1.0), WOOD),
        // Straw out of the sleeves and below.
        (
            Poly(&[
                (8.0, 17.0),
                (8.0, 23.0),
                (1.5, 25.0),
                (3.0, 20.0),
                (1.5, 16.0),
            ]),
            STRAW,
        ),
        (
            Poly(&[
                (36.0, 17.0),
                (36.0, 23.0),
                (42.5, 25.0),
                (41.0, 20.0),
                (42.5, 16.0),
            ]),
            STRAW,
        ),
        (
            Poly(&[
                (16.0, 31.0),
                (28.0, 31.0),
                (30.0, 37.0),
                (26.0, 35.0),
                (22.0, 38.0),
                (18.0, 35.0),
                (14.0, 37.0),
            ]),
            STRAW,
        ),
        (
            Poly(&[
                (8.0, 17.0),
                (36.0, 17.0),
                (36.0, 23.0),
                (28.5, 23.0),
                (29.0, 33.0),
                (15.0, 33.0),
                (15.5, 23.0),
                (8.0, 23.0),
            ]),
            shirt,
        ),
        (Line(12.0, 17.5, 12.0, 22.5, 0.5), check),
        (Line(32.0, 17.5, 32.0, 22.5, 0.5), check),
        (Line(18.5, 18.0, 18.5, 32.0, 0.5), check),
        (Line(25.5, 18.0, 25.5, 32.0, 0.5), check),
        (Line(15.5, 26.5, 28.5, 26.5, 0.5), check),
        (
            Poly(&[(20.0, 28.0), (24.0, 28.0), (24.0, 31.5), (20.0, 31.5)]),
            Rgb(236.0, 178.0, 60.0),
        ),
        (Oval(22.0, 12.0, 6.0, 5.6), sack),
        (Oval(19.6, 11.5, 0.9, 1.0), BLACK),
        (Oval(24.4, 11.5, 0.9, 1.0), BLACK),
        (Line(19.5, 14.6, 24.5, 14.6, 0.5), BLACK),
        (Poly(&[(21.2, 12.4), (22.8, 12.4), (22.0, 14.0)]), RUST[1]),
        (Oval(22.0, 8.0, 10.0, 1.7), hat),
        (
            Poly(&[(16.5, 8.0), (18.5, 2.0), (25.0, 2.6), (27.5, 8.0)]),
            hat,
        ),
        (Line(17.0, 6.8, 27.0, 6.8, 0.7), shirt),
    ];
    // A crow that is not scared.
    shapes.extend([
        (Oval(35.0, 14.0, 3.0, 2.2), Rgb(62.0, 62.0, 84.0)),
        (Oval(37.6, 12.0, 1.8, 1.7), Rgb(62.0, 62.0, 84.0)),
        (Line(39.4, 12.2, 40.6, 12.6, 0.6), Rgb(246.0, 176.0, 50.0)),
        (Oval(38.0, 11.6, 0.5, 0.5), WHITE),
    ]);
    pixels(BUILT.0, BUILT.1, &shapes)
}

fn lantern() -> Vec<Bgra> {
    let (skin, rib, light) = (RUST[1], Rgb(192.0, 88.0, 26.0), Rgb(255.0, 226.0, 104.0));
    let leaf = Rgb(98.0, 156.0, 70.0);
    pixels(
        BUILT.0,
        BUILT.1,
        &[
            (
                Poly(&[(20.0, 9.0), (19.0, 2.0), (24.0, 1.5), (24.5, 9.0)]),
                GREEN,
            ),
            (Oval(9.5, 24.0, 8.0, 13.5), skin),
            (Oval(34.5, 24.0, 8.0, 13.5), skin),
            (Oval(15.0, 23.5, 8.5, 15.0), rib),
            (Oval(29.0, 23.5, 8.5, 15.0), rib),
            (Oval(16.0, 23.5, 8.0, 14.8), skin),
            (Oval(28.0, 23.5, 8.0, 14.8), skin),
            (Oval(22.0, 23.5, 6.6, 15.2), Rgb(236.0, 138.0, 48.0)),
            (Oval(28.5, 7.5, 4.0, 2.0), leaf),
            (Poly(&[(9.0, 22.0), (14.0, 14.0), (18.5, 22.0)]), light),
            (Poly(&[(25.5, 22.0), (30.0, 14.0), (35.0, 22.0)]), light),
            (Poly(&[(20.0, 26.0), (22.0, 22.5), (24.0, 26.0)]), light),
            (
                Poly(&[
                    (7.0, 26.0),
                    (13.0, 28.5),
                    (15.0, 31.0),
                    (17.0, 29.3),
                    (27.0, 29.3),
                    (29.0, 31.0),
                    (31.0, 28.5),
                    (37.0, 26.0),
                    (33.0, 33.0),
                    (26.5, 35.8),
                    (25.0, 33.6),
                    (19.0, 33.6),
                    (17.5, 35.8),
                    (11.0, 33.0),
                ]),
                light,
            ),
        ],
    )
}

fn castle() -> Vec<Bgra> {
    let sand = Rgb(232.0, 200.0, 142.0);
    let shade = Rgb(204.0, 166.0, 108.0);
    let tower = |x: f32, top: f32, half: f32| {
        let (l, r, t) = (x - half, x + half, top);
        // With battlements.
        let step = half * 2.0 / 5.0;
        [
            (l, 39.0),
            (l, t),
            (l + step, t),
            (l + step, t + 2.0),
            (l + step * 2.0, t + 2.0),
            (l + step * 2.0, t),
            (l + step * 3.0, t),
            (l + step * 3.0, t + 2.0),
            (l + step * 4.0, t + 2.0),
            (l + step * 4.0, t),
            (r, t),
            (r, 39.0),
        ]
    };
    let (w, h) = BUILT;
    pixels(
        w,
        h,
        &[
            (Line(22.0, 13.0, 22.0, 2.0, 0.6), WOOD),
            (
                Poly(&[(22.6, 1.5), (31.0, 4.5), (22.6, 7.5)]),
                Rgb(226.0, 64.0, 60.0),
            ),
            (Poly(&tower(22.0, 12.0, 7.5)), sand),
            (Poly(&tower(9.0, 20.0, 6.0)), sand),
            (Poly(&tower(35.0, 20.0, 6.0)), sand),
            (
                Poly(&[(3.0, 39.0), (6.0, 30.0), (38.0, 30.0), (41.0, 39.0)]),
                sand,
            ),
            (Line(4.0, 30.5, 40.0, 30.5, 0.6), shade),
            (Oval(22.0, 34.5, 3.0, 3.5), Rgb(120.0, 82.0, 52.0)),
            (
                Poly(&[(19.0, 34.0), (25.0, 34.0), (25.0, 39.0), (19.0, 39.0)]),
                Rgb(120.0, 82.0, 52.0),
            ),
            (Oval(22.0, 20.0, 1.3, 2.0), shade),
            (Oval(9.0, 26.0, 1.2, 1.8), shade),
            (Oval(35.0, 26.0, 1.2, 1.8), shade),
        ],
    )
}

/// The two strands of the string around a folder, then the ribbon and its edges.
pub fn wrapping(season: Season) -> ([Rgb; 2], [Rgb; 2]) {
    let gold = Rgb(250.0, 208.0, 92.0);
    match season {
        Season::Winter => (
            [Rgb(26.0, 96.0, 52.0), Rgb(14.0, 62.0, 34.0)],
            [Rgb(206.0, 26.0, 44.0), gold],
        ),
        Season::Spring => (
            [Rgb(120.0, 172.0, 84.0), Rgb(86.0, 134.0, 60.0)],
            [Rgb(238.0, 120.0, 166.0), WHITE],
        ),
        Season::Easter => (
            [Rgb(120.0, 172.0, 84.0), Rgb(86.0, 134.0, 60.0)],
            [Rgb(120.0, 96.0, 200.0), Rgb(255.0, 226.0, 110.0)],
        ),
        Season::Summer => (
            [Rgb(222.0, 194.0, 142.0), Rgb(178.0, 146.0, 96.0)],
            [Rgb(28.0, 160.0, 184.0), Rgb(250.0, 240.0, 214.0)],
        ),
        Season::Autumn => (
            [Rgb(140.0, 92.0, 54.0), Rgb(98.0, 62.0, 38.0)],
            [Rgb(196.0, 92.0, 30.0), gold],
        ),
        Season::Halloween => (
            [Rgb(94.0, 60.0, 138.0), Rgb(48.0, 34.0, 72.0)],
            [Rgb(74.0, 44.0, 118.0), RUST[1]],
        ),
    }
}

/// How the house of whoever sweeps is painted: roof, walls, gable and what is
/// under it.
pub fn house_colors(season: Season) -> [Rgb; 4] {
    match season {
        Season::Winter => [
            Rgb(255.0, 255.0, 255.0),
            Rgb(190.0, 114.0, 58.0),
            Rgb(150.0, 84.0, 44.0),
            Rgb(255.0, 255.0, 255.0),
        ],
        Season::Spring | Season::Easter => [
            Rgb(244.0, 154.0, 184.0),
            Rgb(250.0, 238.0, 206.0),
            Rgb(214.0, 232.0, 190.0),
            GREEN,
        ],
        Season::Summer => [
            STRAW,
            Rgb(96.0, 178.0, 204.0),
            Rgb(150.0, 208.0, 222.0),
            Rgb(236.0, 206.0, 148.0),
        ],
        Season::Autumn => [
            Rgb(178.0, 72.0, 28.0),
            Rgb(206.0, 158.0, 98.0),
            Rgb(160.0, 108.0, 62.0),
            RUST[1],
        ],
        Season::Halloween => [
            Rgb(92.0, 58.0, 138.0),
            RUST[1],
            Rgb(196.0, 92.0, 30.0),
            Rgb(70.0, 58.0, 76.0),
        ],
    }
}

/// What hangs on the strings instead of bulbs, the `i`th, with a faint glow. Also
/// lost by whoever flies by when hit.
pub fn charm(season: Season, size: i32, i: usize) -> Vec<Bgra> {
    let i = i % 4;
    let color = match season {
        Season::Winter => WHITE,
        Season::Spring => [
            Rgb(255.0, 176.0, 204.0),
            Rgb(255.0, 214.0, 226.0),
            Rgb(246.0, 136.0, 178.0),
            Rgb(250.0, 244.0, 248.0),
        ][i],
        Season::Easter => [
            Rgb(232.0, 72.0, 84.0),
            Rgb(250.0, 202.0, 70.0),
            Rgb(92.0, 184.0, 120.0),
            Rgb(96.0, 150.0, 236.0),
        ][i],
        Season::Summer => [
            Rgb(255.0, 158.0, 132.0),
            Rgb(252.0, 220.0, 160.0),
            Rgb(126.0, 206.0, 210.0),
            Rgb(244.0, 178.0, 208.0),
        ][i],
        Season::Autumn | Season::Halloween => {
            [Rgb(240.0, 128.0, 32.0), Rgb(224.0, 104.0, 28.0)][i % 2]
        }
    };
    charm_in(season, size, color, false)
}

/// A charm of this color, which hides a round dot behind it if `solid`.
pub fn charm_in(season: Season, size: i32, color: Rgb, solid: bool) -> Vec<Bgra> {
    let c = size as f32 / 2.0;
    let soft = move |inside: f32| (inside * c + 0.5).clamp(0.0, 1.0);
    paint(size, size, move |x, y| {
        let (u, v) = ((x - c) / c, (y - c) / c);
        let shape = match season {
            Season::Spring => blossom(u / 0.56, v / 0.56, color),
            Season::Easter | Season::Winter => egg(u / 0.38, v / 0.5, color),
            Season::Summer => shell(u / 0.5, v / 0.48, color),
            Season::Autumn => pumpkin(u / 0.52, v / 0.44, color, false),
            Season::Halloween => pumpkin(u / 0.52, v / 0.44, color, true),
        };
        if let Some((rgb, inside)) = shape {
            return Some((rgb, soft(inside * 0.45)));
        }
        if solid && (u / 0.32).hypot(v / 0.36) < 1.0 {
            return Some((color.lerp(BLACK, 0.2), 1.0));
        }
        let glow = 1.0 - smoothstep(0.35, 1.0, u.hypot(v));
        (glow > 0.0).then_some((color, 0.35 * glow * glow))
    })
}

// Each takes a place from the middle, about -1 to 1, and gives the color there
// and how far inside it is.

fn blossom(u: f32, v: f32, color: Rgb) -> Option<(Rgb, f32)> {
    let d = u.hypot(v);
    let petal = (v.atan2(u) * 2.5 + 0.9).cos().abs();
    // Round petals with a notch at their ends.
    let edge = 0.42 + 0.58 * petal.powf(0.6) - 0.1 * smoothstep(0.95, 1.0, petal);
    let rgb = match d {
        d if d < 0.2 => Rgb(250.0, 206.0, 84.0),
        d => color.lerp(
            Rgb(226.0, 84.0, 136.0),
            0.55 * (1.0 - smoothstep(0.2, 0.7, d)),
        ),
    };
    (d < edge).then_some((rgb, edge - d))
}

fn egg(u: f32, v: f32, color: Rgb) -> Option<(Rgb, f32)> {
    // Narrower at the top.
    let d = (u * (1.0 - 0.22 * v)).hypot(v);
    let zigzag = ((u * 3.2).rem_euclid(1.0) - 0.5).abs() * 0.34;
    let band = (v + zigzag - 0.08).abs() < 0.13;
    let dots = (v.abs() - 0.56).abs() < 0.1 && ((u * 2.6).rem_euclid(1.0) - 0.5).abs() < 0.24;
    let rgb = if band || dots { WHITE } else { color };
    let shine = 1.0 - smoothstep(0.1, 0.4, (u + 0.36).hypot(v + 0.45));
    let rgb = rgb.lerp(BLACK, 0.22 * d * d).lerp(WHITE, 0.6 * shine);
    (d < 1.0).then_some((rgb, 1.0 - d))
}

fn shell(u: f32, v: f32, color: Rgb) -> Option<(Rgb, f32)> {
    // A fan from its hinge at the bottom.
    let (x, y) = (u, 0.85 - v);
    let (d, a) = (x.hypot(y), x.atan2(y));
    let ridge = (a * 11.0).cos();
    let edge = 1.62 + 0.07 * ridge;
    let fan = (edge - d).min(d * (1.0 - a.abs()));
    let hinge = 0.3 - (u / 1.5).hypot(v - 0.84);
    let rgb = color
        .lerp(BLACK, 0.22 * (0.5 - 0.5 * ridge))
        .lerp(WHITE, 0.4 * (d - 1.0).max(0.0));
    let inside = fan.max(hinge);
    (inside > 0.0).then_some((rgb, inside))
}

fn pumpkin(u: f32, v: f32, color: Rgb, face: bool) -> Option<(Rgb, f32)> {
    let stem = u > -0.14 && u < 0.14 + v * -0.08 && (-1.35..-0.8).contains(&v);
    let d = u.hypot(v * 1.08);
    if d >= 1.0 {
        return stem.then_some((GREEN, 0.3));
    }
    let ribs = [0.0, 0.42, 0.8].map(|r| ((u / (1.0 - v * v).max(0.05).sqrt()).abs() - r).abs());
    let rib = ribs.iter().fold(1.0f32, |a, &b| a.min(b));
    let mut rgb = color.lerp(
        BLACK,
        0.3 * (1.0 - smoothstep(0.0, 0.14, rib)) + 0.2 * d * d,
    );
    if face {
        let eye = (u.abs() - 0.36).abs() < 0.17 * smoothstep(-0.5, -0.12, v) && v < -0.1;
        let teeth = ((u * 3.4).rem_euclid(1.0) - 0.5).abs() * 0.24;
        let curve = 0.26 - 0.3 * u * u;
        let mouth = u.abs() < 0.64 && v > curve + teeth && v < curve + 0.32;
        if eye || mouth {
            rgb = Rgb(255.0, 232.0, 120.0);
        }
    }
    Some((rgb, 1.0 - d))
}

/// Which pictures there are of what drifts, more of them if `rich`, and how large
/// they are in points.
pub fn variety(drift: Drift, rich: bool) -> (std::ops::Range<usize>, i32) {
    let (few, all, size) = match drift {
        Drift::Petals => (4, 16, 14),
        Drift::Leaves => (10, 60, 26),
        Drift::Dandelions => (2, 2, 22),
        Drift::Fireflies => (1, 1, 20),
        Drift::Butterflies => (4, 12, 26),
        Drift::Bubbles => (3, 3, 34),
    };
    (0..if rich { all } else { few }, size)
}

/// A grain of sand in the middle of a clear picture.
pub fn grain(size: i32) -> Vec<Bgra> {
    let c = size as f32 / 2.0;
    paint(size, size, |x, y| {
        let inside = 2.6 - (x - c).hypot(y - c);
        (inside > 0.0).then(|| (Rgb(236.0, 204.0, 146.0), inside.min(1.0)))
    })
}

/// The `i`th picture of what drifts, `size` pixels wide and high.
pub fn drifter(drift: Drift, size: i32, i: usize) -> Vec<Bgra> {
    let c = size as f32 / 2.0;
    let soft = move |inside: f32| (inside * c + 0.5).clamp(0.0, 1.0);
    paint(size, size, move |x, y| {
        let (u, v) = ((x - c) / c, (y - c) / c);
        let (rgb, inside) = match drift {
            Drift::Leaves => leaf(u, v, i)?,
            // Whole blossoms, too.
            Drift::Petals if i >= 12 => blossom(u / 0.94, v / 0.94, PINKS[i % 4])?,
            Drift::Petals => {
                let along = (v + 0.85) / 1.7;
                if !(0.0..1.0).contains(&along) {
                    return None;
                }
                // Pointed where it grew, with a notch at the other end.
                // Rounder ones of apple trees, narrow ones of magnolias.
                let half = [0.62, 0.8, 0.42][i / 4]
                    * (along.powf(0.7) * std::f32::consts::PI)
                        .sin()
                        .max(0.0)
                        .powf(0.7);
                let notch = v + 0.95 - 1.7 * (1.0 - 0.16 * (1.0 - (u.abs() * 5.0).min(1.0)));
                let rgb = PINKS[i % 4].lerp(Rgb(232.0, 104.0, 150.0), 0.5 * (1.0 - along).powi(2));
                (rgb, (half - u.abs()).min(-notch + 0.1))
            }
            Drift::Dandelions => {
                // A seed on its stalk below a crown of hairs.
                if (-0.1..0.72).contains(&v) && u.abs() < 0.05 {
                    return Some((Rgb(236.0, 232.0, 214.0), 0.85));
                }
                if (u / 0.09).hypot((v - 0.8) / 0.17) < 1.0 {
                    return Some((Rgb(136.0, 104.0, 66.0), 1.0));
                }
                let (dx, dy) = (u, v + 0.06);
                let (d, a) = (dx.hypot(dy), dx.atan2(-dy));
                let hairs = 11.0 + 2.0 * i as f32;
                let across =
                    ((a * hairs / 3.2 + 0.5).rem_euclid(1.0) - 0.5).abs() * 3.2 / hairs * d;
                let hair = a.abs() < 1.7 && d < 0.9 && across * c < 0.75;
                let fluff = 0.45 * (1.0 - smoothstep(0.0, 0.16, (d - 0.86).abs()));
                let fluff = if a.abs() < 1.75 { fluff } else { 0.0 };
                let alpha = if hair { 0.95 } else { fluff };
                return (alpha > 0.0).then_some((WHITE, alpha));
            }
            Drift::Fireflies => {
                let d = u.hypot(v);
                let glow = (1.0 - smoothstep(0.0, 1.0, d)).powi(2);
                let rgb = Rgb(196.0, 236.0, 60.0)
                    .lerp(Rgb(255.0, 255.0, 206.0), 1.0 - smoothstep(0.0, 0.25, d));
                return (glow > 0.0).then_some((rgb, glow));
            }
            Drift::Bubbles => {
                let d = u.hypot(v);
                if d >= 0.97 {
                    return None;
                }
                // Clear in the middle, all colors at the rim.
                let a = v.atan2(u) + i as f32 * 2.0;
                let hue = |shift: f32| 200.0 + 55.0 * (a * 2.0 + shift).sin();
                let rim = smoothstep(0.62, 0.97, d);
                let shine = 1.0 - smoothstep(0.08, 0.2, (u + 0.42).hypot(v + 0.46));
                let rgb = Rgb(hue(0.0), hue(2.1), hue(4.2)).lerp(WHITE, shine);
                let edge = soft(0.97 - d);
                return Some((rgb, edge * (0.1 + 0.75 * rim + 0.85 * shine).min(1.0)));
            }
            Drift::Butterflies => {
                if (u / 0.07).hypot((v - 0.05) / 0.5) < 1.0 {
                    return Some((BLACK, 1.0));
                }
                let m = u.abs();
                // Two wings on each side.
                let upper = 1.0 - ((m - 0.46) / 0.46).hypot((v + 0.32 + 0.25 * (m - 0.46)) / 0.42);
                let lower = 1.0 - ((m - 0.34) / 0.34).hypot((v - 0.4) / 0.38);
                let inside = upper.max(lower);
                let feeler =
                    v < -0.4 && ((m - 0.05) - (-0.4 - v) * 0.4).abs() * c < 0.7 && v > -0.85;
                if inside <= 0.0 {
                    return feeler.then_some((BLACK, 0.9));
                }
                let wing = [
                    Rgb(244.0, 150.0, 40.0),
                    Rgb(92.0, 156.0, 240.0),
                    Rgb(250.0, 216.0, 90.0),
                    Rgb(240.0, 130.0, 180.0),
                    // Peacock, cabbage white, brimstone, holly blue, painted
                    // lady, malachite, swallowtail and mourning cloak.
                    Rgb(186.0, 58.0, 40.0),
                    Rgb(248.0, 246.0, 232.0),
                    Rgb(226.0, 232.0, 98.0),
                    Rgb(160.0, 184.0, 240.0),
                    Rgb(232.0, 132.0, 84.0),
                    Rgb(116.0, 200.0, 128.0),
                    Rgb(248.0, 228.0, 150.0),
                    Rgb(110.0, 44.0, 52.0),
                ][i];
                let spot = (m - 0.6).hypot(v + 0.42) < 0.12 || (m - 0.4).hypot(v - 0.46) < 0.1;
                let rgb = match inside {
                    x if x < 0.2 => BLACK,
                    _ if spot => WHITE,
                    _ => wing,
                };
                (rgb, inside * 0.4)
            }
        };
        (inside > 0.0).then(|| (rgb, soft(inside)))
    })
}

const PINKS: [Rgb; 4] = [
    Rgb(255.0, 190.0, 212.0),
    Rgb(255.0, 214.0, 228.0),
    Rgb(250.0, 164.0, 194.0),
    Rgb(255.0, 232.0, 238.0),
];

/// Five kinds of leaves, each in two colors, then ten kinds in five colors.
fn leaf(u: f32, v: f32, i: usize) -> Option<(Rgb, f32)> {
    let (kind, color) = match i {
        0..10 => (i % 5, (i * 3 + i / 5) % RUST.len()),
        _ => (i % 10, i / 10 - 1),
    };
    let color = RUST[color];
    let dark = color.lerp(BLACK, 0.4);
    // The stalk.
    if v > 0.55 && v < 0.98 && (u - (v - 0.55) * 0.2).abs() < 0.045 {
        return Some((dark, 0.1));
    }
    let along = (0.62 - v) / 1.55;
    let m = u.abs();
    let inside = match kind {
        // Maple: five pointed lobes around the end of the stalk.
        0 => {
            let (d, a) = (u.hypot(v - 0.3), u.atan2(0.3 - v).abs());
            let lobe = |at: f32, length: f32, width: f32| {
                let off = (a - at).abs() / width;
                length * (1.0 - off).max(0.0).powf(0.75)
            };
            let teeth = 0.05 * (a * 17.0).sin();
            let edge = lobe(0.0, 1.22, 0.5)
                .max(lobe(0.95, 1.0, 0.5))
                .max(lobe(1.95, 0.66, 0.5));
            edge.max(0.34) + teeth - d
        }
        // Oak: round lobes along its sides.
        1 => {
            let width = 0.2 + 0.32 * (along * 3.0).sin().max(0.0);
            width * (1.0 + 0.32 * (along * 21.0).sin()) * (1.0 - along).max(0.0).powf(0.25) - m
        }
        // Beech: oval with small teeth.
        2 => 0.5 * (along * std::f32::consts::PI).sin() + 0.02 * (along * 60.0).sin() - m,
        // Birch: a triangle with teeth.
        3 => {
            let width = 0.6 * (along * 6.0).min(1.0) * (1.0 - along).max(0.0).powf(0.8);
            width + 0.04 * (along * 40.0).sin() - m
        }
        // Ginkgo: a fan with a cleft.
        5 => {
            let (d, a) = (u.hypot(v - 0.55), u.atan2(0.55 - v).abs());
            let edge = 1.12 + 0.03 * (a * 23.0).cos() - 0.4 * (1.0 - a * 9.0).max(0.0);
            (edge - d).min((1.05 - a) * d)
        }
        // Linden: a heart with a point.
        6 => {
            let width = 0.68 * (along * 9.0).min(1.0).sqrt() * (1.0 - along).max(0.0).powf(0.6);
            width + 0.02 * (along * 50.0).sin() - m
        }
        // Aspen: nearly round.
        7 => 0.62 - (u.hypot(v + 0.05) + 0.02 * (u.atan2(v) * 18.0).sin()),
        // Ash: pairs of small leaves along the stalk.
        8 => {
            let pair = ((v + 0.75) / 0.34).round().clamp(0.0, 3.0);
            let (x, y) = (m - 0.32, v + 0.75 - pair * 0.34 + (m - 0.32) * 0.5);
            let side = 0.12 * (1.0 - (x / 0.32).hypot(y / 0.13));
            let top = 0.12 * (1.0 - (u / 0.13).hypot((v + 0.7) / 0.26));
            side.max(top).max(0.03 - m)
        }
        // Horse chestnut: five leaves from one point.
        9 => {
            let (d, a) = (u.hypot(v - 0.45), u.atan2(0.45 - v));
            let finger = (a / 0.62).round().clamp(-2.0, 2.0);
            let length = 1.3 - 0.22 * finger.abs();
            let off = (a - finger * 0.62).sin().abs() * d;
            0.21 * ((d / length).powf(1.4).min(1.0) * std::f32::consts::PI).sin() - off
        }
        // Willow: long and narrow.
        _ => 0.24 * (along * std::f32::consts::PI).sin() - m,
    };
    // Those that are not drawn along their middle have no end there.
    let round = matches!(kind, 0 | 5 | 7 | 8 | 9);
    if inside <= 0.0 || (!round && !(0.0..1.0).contains(&along)) {
        return None;
    }
    let vein = m < 0.035
        || ((along * 7.0 - m * 3.0).rem_euclid(1.0) < 0.1 && !matches!(kind, 4 | 5 | 8 | 9));
    let lit = color.lerp(
        Rgb(255.0, 220.0, 130.0),
        0.25 * (1.0 - along).clamp(0.0, 1.0),
    );
    Some((if vein { lit.lerp(dark, 0.7) } else { lit }, inside))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEASONS: [Season; 5] = [
        Season::Spring,
        Season::Easter,
        Season::Summer,
        Season::Autumn,
        Season::Halloween,
    ];

    fn differ(a: &[Bgra], b: &[Bgra]) -> bool {
        a.iter()
            .zip(b)
            .any(|(a, b)| (a.r, a.g, a.b, a.a) != (b.r, b.g, b.b, b.a))
    }

    #[test]
    fn everyone_moves_and_fits_their_picture() {
        let flyers = [
            Flyer::Stork,
            Flyer::Gull,
            Flyer::Owl,
            Flyer::Geese,
            Flyer::Witch,
        ];
        for who in flyers {
            let strip = flyer(who);
            let (w, h) = (FLYER.0 as usize, FLYER.1 as usize);
            assert_eq!(strip.len(), w * h * FRAMES as usize);
            let frame = |f: usize| -> Vec<Bgra> {
                let rows = strip.chunks(w * FRAMES as usize);
                rows.flat_map(|r| r[f * w..][..w].iter().copied()).collect()
            };
            assert!(differ(&frame(0), &frame(1)) && differ(&frame(1), &frame(2)));
            // Nothing is cut off: the edges are clear or outline.
            for f in 0..3 {
                let frame = frame(f);
                let edge = |i: &usize| i % w == 0 || i % w == w - 1 || i / w == 0 || i / w == h - 1;
                let cut = (0..w * h).filter(edge).filter(|&i| frame[i].r > 60).count();
                assert_eq!(cut, 0, "{who:?} {f}");
            }
        }
        for season in SEASONS {
            assert!(built(season).is_some_and(|b| b.iter().any(|p| p.a > 0)));
            assert!(differ(&sweeper(season, 1), &sweeper(season, 2)));
        }
    }

    #[test]
    fn all_that_drifts_has_different_pictures() {
        use Drift::*;
        for drift in [Petals, Leaves, Dandelions, Fireflies, Butterflies, Bubbles] {
            let (range, size) = variety(drift, true);
            let count = range.len();
            let all: Vec<_> = range.map(|i| drifter(drift, size * 2, i)).collect();
            assert!(all.iter().all(|p| p.iter().any(|p| p.a > 100)));
            for i in 1..count {
                assert!(differ(&all[i - 1], &all[i]), "{drift:?} {i}");
            }
        }
    }
}
