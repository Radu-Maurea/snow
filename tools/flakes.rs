//! Grows the pictures of real snow crystals in `assets/flakes.png`.
//!
//! Plates and stars are grown on a hexagonal lattice the way water vapour
//! freezes to a crystal (C. Reiter, "A local cellular model for snow crystal
//! growth", 2005), with the humidity changing on the way as it does in a cloud.
//! Columns, needles, capped columns, rosettes, triangles and rime are drawn.
//!
//!     rustc -O tools/flakes.rs -o /tmp/flakes && /tmp/flakes /tmp/flakes.pgm
//!     sips -s format png /tmp/flakes.pgm --out assets/flakes.png
//!
//! draws 16 x 10 crystals of 48 pixels, brighter where they are more opaque. A
//! number after the file name is another size.

use std::f32::consts::PI;

const COLS: usize = 16;
const ROWS: usize = 10;
/// Cells from the middle of the lattice to its edge.
const R: usize = 110;
const N: usize = 2 * R + 1;

struct Rng(u64);
impl Rng {
    fn f(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
    fn within(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
}

/// Opacity from 0 to 1 at a place from -1 to 1 each way.
type Crystal = Box<dyn Fn(f32, f32) -> f32>;

/// `stages`: (humidity, vapour added per step, until what part of full size).
fn grow(stages: &[(f32, f32, f32)], seeds: &[(i32, i32)]) -> Crystal {
    let id = |q: i32, r: i32| (r + R as i32) as usize * N + (q + R as i32) as usize;
    let near = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, -1), (-1, 1)];
    let far = |q: i32, r: i32| q.abs().max(r.abs()).max((q + r).abs());
    let mut s = vec![stages[0].0; N * N];
    for &(q, r) in seeds {
        s[id(q, r)] = 1.0;
    }
    let edge = R as i32 - 2;
    let full = R as f32 * 0.86;
    let mut size = 1;
    let mut stage = 0;
    let (mut u, mut wet) = (vec![0.0f32; N * N], vec![false; N * N]);
    for _ in 0..12000 {
        while stage + 1 < stages.len() && size as f32 >= stages[stage].2 * full {
            stage += 1;
        }
        let (humidity, added, _) = stages[stage];
        // Only what is near the crystal matters.
        let reach = (size + 26).min(edge);
        for r in -reach..=reach {
            for q in (-reach).max(-reach - r)..=reach.min(reach - r) {
                let i = id(q, r);
                wet[i] = s[i] >= 1.0 || near.iter().any(|&(a, b)| s[id(q + a, r + b)] >= 1.0);
                u[i] = if wet[i] { 0.0 } else { s[i] };
            }
        }
        let mut grown = size;
        for r in -reach..=reach {
            for q in (-reach).max(-reach - r)..=reach.min(reach - r) {
                let i = id(q, r);
                if far(q, r) == reach {
                    s[i] = humidity;
                    u[i] = humidity;
                    continue;
                }
                let around: f32 = near.iter().map(|&(a, b)| u[id(q + a, r + b)]).sum();
                let kept = if wet[i] { s[i] + added } else { 0.0 };
                s[i] = kept + u[i] + 0.5 * (around / 6.0 - u[i]);
                if s[i] >= 1.0 {
                    grown = grown.max(far(q, r));
                }
            }
        }
        size = grown;
        if size as f32 >= full {
            break;
        }
    }
    // Thick ice is bright, and so is the rim.
    let mut thick: Vec<f32> = s.iter().copied().filter(|&v| v >= 1.0).collect();
    thick.sort_by(f32::total_cmp);
    let (thin, thick) = (thick[thick.len() / 20], thick[thick.len() * 9 / 10]);
    let mut ice = vec![0.0f32; N * N];
    for r in -edge..=edge {
        for q in (-edge).max(-edge - r)..=edge.min(edge - r) {
            let i = id(q, r);
            if s[i] >= 1.0 {
                let rim = near.iter().any(|&(a, b)| s[id(q + a, r + b)] < 1.0);
                let depth = ((s[i] - thin) / (thick - thin).max(0.01)).clamp(0.0, 1.0);
                ice[i] = if rim { 1.0 } else { 0.3 + 0.7 * depth * depth };
            }
        }
    }
    let scale = size as f32 + 2.0;
    Box::new(move |x, y| {
        // To the lattice, and between its cells.
        let r = y * scale * 2.0 / 3.0f32.sqrt();
        let q = x * scale - r / 2.0;
        let (q0, r0) = (q.floor(), r.floor());
        let (a, b) = (q - q0, r - r0);
        let at = |q: f32, r: f32| {
            let (q, r) = (q as i32 + R as i32, r as i32 + R as i32);
            let inside = (0..N as i32).contains(&q) && (0..N as i32).contains(&r);
            if inside {
                ice[r as usize * N + q as usize]
            } else {
                0.0
            }
        };
        if a + b < 1.0 {
            at(q0, r0) * (1.0 - a - b) + at(q0 + 1.0, r0) * a + at(q0, r0 + 1.0) * b
        } else {
            at(q0 + 1.0, r0 + 1.0) * (a + b - 1.0)
                + at(q0 + 1.0, r0) * (1.0 - b)
                + at(q0, r0 + 1.0) * (1.0 - a)
        }
    })
}

/// Solid inside, with a brighter rim, `d` being the depth below the surface.
fn glass(d: f32) -> f32 {
    if d < 0.0 {
        0.0
    } else if d < 0.045 {
        1.0
    } else {
        0.42
    }
}

/// A prism seen from its side: half its length and width, its hollow ends, and
/// the half width and thickness of plates at its ends.
fn column(long: f32, wide: f32, hollow: f32, cap: f32, thick: f32, middle: bool) -> Crystal {
    Box::new(move |x, y| {
        let (ax, ay) = (x.abs(), y.abs());
        let mut a = glass((long - ay).min(wide - ax));
        if a > 0.0 {
            // The edges between its sides.
            if (ax - wide * 0.5).abs() < 0.018 {
                a = a.max(0.8);
            }
            let cone = wide * 0.8 * (1.0 - (long - ay) / (hollow * long).max(0.001));
            if hollow > 0.0 && ax < cone {
                a = if cone - ax < 0.03 { 0.9 } else { 0.18 };
            }
        }
        if cap > 0.0 {
            a = a.max(glass((thick - (ay - long).abs()).min(cap - ax)) * 0.95);
            if middle {
                a = a.max(glass((thick * 0.8 - ay).min(cap * 0.7 - ax)) * 0.95);
            }
        }
        a
    })
}

/// Drawn on one half of one arm: `(along the arm, away from it)`, twelve times.
fn sixfold(half_arm: impl Fn(f32, f32) -> f32 + 'static) -> Crystal {
    Box::new(move |x, y| {
        let sector = PI / 3.0;
        let a = (y.atan2(x) + sector / 2.0).rem_euclid(sector) - sector / 2.0;
        let d = x.hypot(y);
        half_arm(d * a.cos(), (d * a.sin()).abs())
    })
}

/// Depth inside a hexagon of `size` around `at` on the arm, a corner outwards.
fn hexagon(u: f32, v: f32, at: f32, size: f32) -> f32 {
    let u = (u - at).abs();
    0.866 * size - v.max(0.866 * u + 0.5 * v)
}

fn line(d: f32, half: f32) -> f32 {
    if d < half {
        1.0
    } else {
        0.0
    }
}

/// Arms with side branches, around a small plate.
fn star(rng: &mut Rng) -> Crystal {
    let plate = if rng.f() < 0.7 {
        rng.within(0.1, 0.34)
    } else {
        0.0
    };
    let ring = rng.within(0.4, 0.75);
    let width = rng.within(0.02, 0.05);
    let count = 1 + (rng.f() * 6.0) as usize;
    let (first, longest) = (rng.within(0.25, 0.5), rng.within(0.14, 0.42));
    let peak = rng.f();
    let broad = if rng.f() < 0.3 {
        rng.within(0.035, 0.06)
    } else {
        rng.within(0.014, 0.026)
    };
    let twigs: Vec<(f32, f32)> = (0..count)
        .map(|i| {
            let t = (i as f32 + 0.5) / count as f32;
            let at = first + (0.9 - first) * t;
            let long = longest * (1.0 - 0.8 * (t - peak).abs()) * rng.within(0.75, 1.15);
            // Neighbours meet halfway between the arms.
            (at, long.min(at * 0.55).min((1.0 - at) * 1.3))
        })
        .collect();
    let small = rng.f() < 0.4;
    let tip = if rng.f() < 0.35 {
        rng.within(0.09, 0.2)
    } else {
        0.0
    };
    sixfold(move |u, v| {
        let mut a = 0.0f32;
        if plate > 0.0 {
            a = glass(hexagon(u, v, 0.0, plate));
            a = a.max(line(hexagon(u, v, 0.0, plate * ring).abs(), 0.012) * 0.8);
        }
        if tip > 0.0 {
            a = a.max(glass(hexagon(u, v, 0.97 - tip, tip)));
        }
        if u < 0.97 {
            a = a.max(line(v, width * (1.15 - 0.6 * u)));
        }
        for &(at, long) in &twigs {
            let (px, py) = (u - at, v);
            let (t, off) = (px * 0.5 + py * 0.866, px * 0.866 - py * 0.5);
            if t > 0.0 && t < long {
                a = a.max(line(off.abs(), broad * (1.2 - 0.7 * t / long)));
            }
            if small && long > 0.15 {
                // Twigs on the twigs, along the arm.
                let (t2, off2) = (px - long * 0.25, py - long * 0.5);
                a = a.max(if t2 > 0.0 && t2 < long * 0.6 {
                    line(off2.abs(), 0.013)
                } else {
                    0.0
                });
            }
        }
        a
    })
}

/// Six broad arms with a ridge along each.
fn sectors(rng: &mut Rng) -> Crystal {
    let size = rng.within(0.3, 0.52);
    let at = 0.97 - size;
    let core = rng.within(0.2, 0.6);
    let (inner, ridges) = (rng.within(0.45, 0.8), rng.f());
    let neck = rng.within(0.05, 0.16);
    sixfold(move |u, v| {
        let arm = hexagon(u, v, at, size).max(if u < at { neck - v } else { -1.0 });
        let mut a = glass(arm.max(hexagon(u, v, 0.0, core)));
        if a > 0.0 {
            a = a.max(line(v, 0.016) * 0.95);
            a = a.max(line(hexagon(u, v, 0.0, core * 0.7).abs(), 0.012) * 0.8);
            if ridges < 0.6 {
                a = a.max(line(hexagon(u, v, at, size * inner).abs(), 0.012) * 0.8);
            }
            if ridges > 0.35 && u > at {
                a = a.max(line((v - (u - at) * 0.577).abs(), 0.011) * 0.75);
            }
        }
        a
    })
}

/// A hexagonal plate with rings, ribs and hollows inside.
fn plate(rng: &mut Rng) -> Crystal {
    let rings: Vec<f32> = (0..1 + (rng.f() * 4.0) as usize)
        .map(|_| rng.within(0.15, 0.85))
        .collect();
    let (from, to) = (rng.within(0.0, 0.4), rng.within(0.55, 0.97));
    let (ribs, middle) = (rng.f() < 0.75, rng.f() < 0.4);
    let (dent, notch) = (rng.within(0.3, 0.8), rng.f() < 0.5);
    let dark = rng.within(0.2, 0.7);
    sixfold(move |u, v| {
        let d = hexagon(u, v, 0.0, 0.97);
        let mut a = glass(d);
        if a == 0.0 {
            return 0.0;
        }
        if hexagon(u, v, 0.0, dark) > 0.0 && d > 0.045 {
            a = 0.62;
        }
        for &ring in &rings {
            a = a.max(line(hexagon(u, v, 0.0, ring).abs(), 0.013) * 0.9);
        }
        if ribs && u > from && u < to {
            a = a.max(line(v, 0.02));
        }
        // Between the arms.
        let (m, w) = (0.866 * u + 0.5 * v, (0.5 * u - 0.866 * v).abs());
        if middle && m < 0.78 && m > from {
            a = a.max(line(w, 0.012) * 0.8);
        }
        if notch && (m - dent * 0.84).abs() + w * 1.6 < 0.09 {
            a = 0.12;
        }
        a
    })
}

fn turned(c: Crystal, by: f32) -> Crystal {
    let (sin, cos) = by.sin_cos();
    Box::new(move |x, y| c(x * cos + y * sin, y * cos - x * sin))
}

fn both(a: Crystal, b: Crystal) -> Crystal {
    Box::new(move |x, y| a(x, y).max(b(x, y)))
}

/// Columns out of one point, as seen in cirrus clouds.
fn rosette(rng: &mut Rng) -> Crystal {
    let count = 4 + (rng.f() * 4.0) as usize;
    let start = rng.f() * PI;
    let arms: Vec<(f32, f32, f32)> = (0..count)
        .map(|i| {
            let angle = start + (i as f32 + rng.within(-0.18, 0.18)) * 2.0 * PI / count as f32;
            (angle, rng.within(0.7, 0.97), rng.within(0.09, 0.15))
        })
        .collect();
    Box::new(move |x, y| {
        let mut a = 0.0f32;
        for &(angle, long, wide) in &arms {
            let (sin, cos) = angle.sin_cos();
            let (u, v) = (x * cos + y * sin, (y * cos - x * sin).abs());
            // Pointed where they meet.
            let w = wide * (u / 0.3).clamp(0.0, 1.0);
            a = a.max(glass((long - u).min(u).min(w - v)));
        }
        a
    })
}

/// A triangle with cut corners, and lines or a smaller one inside.
fn triangle(rng: &mut Rng) -> Crystal {
    let cut = rng.within(0.5, 0.78);
    let inner = rng.within(0.35, 0.7);
    let ribs = rng.f() < 0.5;
    Box::new(move |x, y| {
        let side = |k: f32, of: f32| {
            let a = k * PI / 3.0 + PI / 2.0;
            of - (x * a.cos() + y * a.sin())
        };
        let d = |s: f32| {
            let long = side(0.0, 0.56 * s)
                .min(side(2.0, 0.56 * s))
                .min(side(4.0, 0.56 * s));
            let short = side(1.0, 1.12 * cut * s).min(side(3.0, 1.12 * cut * s));
            long.min(short).min(side(5.0, 1.12 * cut * s))
        };
        let mut a = glass(d(1.0));
        if d(inner).abs() < 0.02 {
            a = a.max(0.85);
        }
        if ribs && a > 0.0 {
            for k in 0..3 {
                let t = k as f32 * 2.0 * PI / 3.0 + PI / 6.0;
                if (x * t.sin() - y * t.cos()).abs() < 0.015 {
                    a = a.max(0.8);
                }
            }
        }
        a
    })
}

/// Covered in frozen droplets; with much of it, no crystal is left to see.
fn rimed(c: Crystal, much: f32, rng: &mut Rng) -> Crystal {
    let drops: Vec<(f32, f32, f32)> = (0..(much * 900.0) as usize)
        .map(|_| {
            let (a, d) = (rng.f() * 2.0 * PI, rng.f().sqrt() * 0.95);
            (d * a.cos(), d * a.sin(), rng.within(0.02, 0.05))
        })
        .filter(|&(x, y, _)| c(x, y) > 0.0)
        .collect();
    Box::new(move |x, y| {
        let mut a = c(x, y) * 0.8;
        for &(cx, cy, r) in &drops {
            let d = (x - cx).hypot(y - cy);
            if d < r {
                a = a.max(1.0 - 0.45 * d / r);
            }
        }
        a
    })
}

fn graupel(rng: &mut Rng) -> Crystal {
    let bumps: Vec<(f32, f32)> = (2..9)
        .map(|_| (rng.within(0.0, 0.05), rng.f() * 6.3))
        .collect();
    let stretch = rng.within(0.75, 1.0);
    let lump: Crystal = Box::new(move |x, y| {
        let (x, a) = (x / stretch, y.atan2(x));
        let edge: f32 = bumps
            .iter()
            .enumerate()
            .map(|(i, b)| b.0 * ((i + 2) as f32 * a + b.1).sin())
            .sum();
        if x.hypot(y) < 0.8 + edge {
            0.75
        } else {
            0.0
        }
    });
    rimed(lump, 0.9, rng)
}

fn crystal(i: usize) -> Crystal {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ (i as u64 + 1).wrapping_mul(0xD134_2543_DE82_EF95));
    for _ in 0..8 {
        rng.f();
    }
    let rng = &mut rng;
    let one = [(0, 0)];
    match i {
        // Fernlike dendrites: much humidity all the way.
        0..=19 => grow(
            &[(
                0.3 + 0.012 * i as f32,
                0.0001 * (1 + i * 7 % 20) as f32,
                1.0,
            )],
            &one,
        ),
        // Dendrites that start as a plate.
        20..=31 => {
            let start = (
                rng.within(0.75, 0.95),
                rng.within(0.0, 0.001),
                rng.within(0.08, 0.2),
            );
            grow(
                &[
                    start,
                    (rng.within(0.3, 0.45), rng.within(0.0001, 0.001), 1.0),
                ],
                &one,
            )
        }
        // Stellar crystals.
        32..=75 => star(rng),
        76..=91 => sectors(rng),
        92..=109 => plate(rng),
        // Lacy plates, out of ever changing clouds.
        110..=119 => grow(
            &[
                (
                    rng.within(0.35, 0.5),
                    rng.within(0.0005, 0.003),
                    rng.within(0.3, 0.6),
                ),
                (rng.within(0.75, 0.95), rng.within(0.001, 0.008), 1.0),
            ],
            &one,
        ),
        // Two stars grown together.
        120..=127 => {
            let (a, b) = (star(rng), star(rng));
            both(a, turned(b, PI / 6.0))
        }
        128..=131 => column(
            rng.within(0.6, 0.85),
            rng.within(0.24, 0.4),
            0.0,
            0.0,
            0.0,
            false,
        ),
        132..=135 => column(
            rng.within(0.75, 0.92),
            rng.within(0.22, 0.34),
            rng.within(0.5, 0.85),
            0.0,
            0.0,
            false,
        ),
        136..=138 => column(0.98, rng.within(0.05, 0.08), 0.0, 0.0, 0.0, false),
        139 => both(
            turned(column(0.98, 0.05, 0.0, 0.0, 0.0, false), 0.5),
            turned(column(0.9, 0.05, 0.0, 0.0, 0.0, false), -0.6),
        ),
        140..=145 => column(
            rng.within(0.4, 0.72),
            rng.within(0.12, 0.24),
            if rng.f() < 0.4 { 0.6 } else { 0.0 },
            rng.within(0.5, 0.68),
            rng.within(0.045, 0.07),
            i % 3 == 2,
        ),
        146..=149 => rosette(rng),
        150..=153 => triangle(rng),
        154..=156 => {
            let star = star(rng);
            rimed(star, 0.8, rng)
        }
        _ => graupel(rng),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let out = args.next().expect("where to write");
    let cell: usize = args.next().map_or(48, |c| c.parse().expect("a number"));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get() / 2)
        .max(1);
    let mut tiles: Vec<(usize, Vec<u8>)> = std::thread::scope(|scope| {
        let work = || {
            let mut done = Vec::new();
            loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= COLS * ROWS {
                    return done;
                }
                let c = crystal(i);
                const SUB: usize = 6;
                let half = cell as f32 / 2.0;
                let mut tile = Vec::with_capacity(cell * cell);
                for y in 0..cell {
                    for x in 0..cell {
                        let mut sum = 0.0;
                        for k in 0..SUB * SUB {
                            let at = |p: usize, k: usize| {
                                (p as f32 + (k as f32 + 0.5) / SUB as f32 - half) / (half - 1.0)
                            };
                            sum += c(at(x, k % SUB), at(y, k / SUB));
                        }
                        tile.push((sum / (SUB * SUB) as f32 * 255.0).round() as u8);
                    }
                }
                done.push((i, tile));
            }
        };
        let handles: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect()
    });
    tiles.sort();
    let mut all = vec![0u8; COLS * ROWS * cell * cell];
    for (i, tile) in &tiles {
        for y in 0..cell {
            let to = (i / COLS * cell + y) * COLS * cell + i % COLS * cell;
            all[to..to + cell].copy_from_slice(&tile[y * cell..][..cell]);
        }
    }
    let mut file = format!("P5\n{} {}\n255\n", COLS * cell, ROWS * cell).into_bytes();
    file.append(&mut all);
    std::fs::write(out, file).unwrap();
}
