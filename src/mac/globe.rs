//! A window shaken like a snow globe: glass appears around it, and snow whirls
//! in there and settles. Costs nothing until a window is shaken.

use objc2::rc::Retained;
use objc2_core_graphics::CGColor;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;

use super::sky::{flake_pictures, image_layer};
use crate::geom::Rect;
use crate::sim::{Window, DOCK};

/// How often a window has to turn back within how many seconds, after moving
/// at least how many points. Dragging a window to a place takes fewer turns.
const TURNS: usize = 4;
const WITHIN: f32 = 1.3;
const STROKE: i32 = 30;

/// Seconds from the shake until the snow settles, and until all is gone.
const SETTLES: f32 = 3.0;
const GONE: f32 = 3.8;

/// Room between the window and the glass, in points.
const ROOM: i32 = 26;

const FLAKES: usize = 140;

/// Feels whether the window being dragged is shaken.
#[derive(Default)]
struct Hand {
    /// Where the windows were last.
    windows: Vec<Window>,
    held: Option<u64>,
    /// Furthest to the left or right since the last turn.
    furthest: i32,
    /// 1 to the right, -1 to the left, 0 not known yet.
    direction: i32,
    /// Seconds since each of the last turns.
    turns: Vec<f32>,
}

impl Hand {
    /// Returns the window, if this move made it a shake.
    fn feel(&mut self, windows: &[Window], pressed: bool, dt: f32) -> Option<u64> {
        if !pressed {
            self.held = None;
            // So that a move before the next press does not count.
            self.windows.clear();
            return None;
        }
        self.turns.iter_mut().for_each(|age| *age += dt);
        self.turns.retain(|&age| age < WITHIN);
        let was = |w: &Window| self.windows.iter().find(|old| old.id == w.id);
        let moved = windows.iter().find(|w| {
            let same_size = |old: &&Window| {
                (old.rect.width(), old.rect.height()) == (w.rect.width(), w.rect.height())
            };
            w.id != DOCK
                && was(w)
                    .filter(same_size)
                    .is_some_and(|old| old.rect != w.rect)
        });
        let mut shaken = None;
        if let Some(w) = moved {
            let x = w.rect.left;
            if self.held != Some(w.id) {
                self.held = Some(w.id);
                self.furthest = x;
                self.direction = 0;
                self.turns.clear();
            }
            let way = x - self.furthest;
            if way * self.direction > 0 {
                self.furthest = x;
            } else if way.abs() >= STROKE {
                if self.direction != 0 {
                    self.turns.push(0.0);
                }
                self.direction = way.signum();
                self.furthest = x;
            }
            if self.turns.len() >= TURNS {
                self.turns.clear();
                shaken = Some(w.id);
            }
        }
        self.windows = windows.to_vec();
        shaken
    }
}

struct Flake {
    layer: Retained<CALayer>,
    /// Where on its orbit it starts, and how fast it goes around.
    angle: f32,
    speed: f32,
    /// How far out it is, 0 to 1.
    reach: f32,
}

impl Flake {
    /// Where it is at `time`: from the middle, -1 to 1 each way, up is positive.
    fn place(&self, time: f32) -> (f32, f32) {
        // The whirl slows down.
        let angle = self.angle + self.speed * (1.0 - (-time / 1.1).exp());
        let (x, y) = (angle.cos() * self.reach, angle.sin() * self.reach);
        let t = ((time - 1.2 - 0.5 * self.reach) / (SETTLES - 1.7)).clamp(0.0, 1.0);
        let settled = t * t * (3.0 - 2.0 * t);
        // In a heap, higher in the middle, where the glass is round.
        let heap = -0.95 + 0.14 * (1.0 - self.reach) * (self.speed - 5.0) / 6.0;
        (x * (1.0 - 0.3 * settled), y + (heap - y) * settled)
    }
}

struct Globe {
    window: u64,
    time: f32,
    whole: Retained<CALayer>,
    glass: Retained<CALayer>,
    shine: Retained<CALayer>,
    foot: Retained<CALayer>,
    flakes: Vec<Flake>,
}

impl Globe {
    fn new(root: &CALayer, window: u64) -> Self {
        let whole = CALayer::new();
        let foot = CALayer::new();
        foot.setBackgroundColor(Some(&CGColor::new_generic_rgb(0.45, 0.26, 0.14, 1.0)));
        foot.setCornerRadius(8.0);
        let glass = CALayer::new();
        // Tinted, or white snow would not show on a white window.
        glass.setBackgroundColor(Some(&CGColor::new_generic_rgb(0.2, 0.42, 0.75, 0.38)));
        glass.setBorderColor(Some(&CGColor::new_generic_rgb(0.86, 0.94, 1.0, 0.9)));
        glass.setBorderWidth(3.0);
        glass.setMasksToBounds(true);
        whole.addSublayer(&glass);
        let pictures = flake_pictures();
        let flakes = (0..FLAKES)
            .map(|i| {
                let layer = image_layer(&pictures[i % pictures.len()]);
                let side = 16.0 + 14.0 * fastrand::f64();
                layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
                glass.addSublayer(&layer);
                Flake {
                    layer,
                    angle: fastrand::f32() * std::f32::consts::TAU,
                    speed: 5.0 + 6.0 * fastrand::f32(),
                    // Evenly over the area.
                    reach: 0.95 * fastrand::f32().sqrt(),
                }
            })
            .collect();
        let shine = CALayer::new();
        shine.setBackgroundColor(Some(&CGColor::new_generic_gray(1.0, 0.55)));
        shine.setCornerRadius(4.0);
        glass.addSublayer(&shine);
        whole.addSublayer(&foot);
        root.addSublayer(&whole);
        Self {
            window,
            time: 0.0,
            whole,
            glass,
            shine,
            foot,
            flakes,
        }
    }

    /// Show it around `window`, on a layer `height` points tall.
    fn show(&self, window: Rect, height: f32) {
        let (w, h) = (window.width() + 2 * ROOM, window.height() + 2 * ROOM);
        let bottom = height as f64 - (window.bottom + ROOM) as f64;
        let (w, h) = (w as f64, h as f64);
        let rect = |x, y, w, h| NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
        self.whole
            .setFrame(rect((window.left - ROOM) as f64, bottom, w, h));
        self.glass.setFrame(rect(0.0, 0.0, w, h));
        self.glass.setCornerRadius(w.min(h) * 0.36);
        self.foot.setFrame(rect(w * 0.25, -20.0, w * 0.5, 34.0));
        self.shine.setFrame(rect(w * 0.2, h - 20.0, w * 0.22, 8.0));
        for flake in &self.flakes {
            let (x, y) = flake.place(self.time);
            let at = |v: f32, size: f64| (v as f64 + 1.0) / 2.0 * size;
            flake.layer.setPosition(NSPoint::new(at(x, w), at(y, h)));
        }
        let comes = self.time / 0.25;
        let goes = (GONE - self.time) / (GONE - SETTLES);
        self.whole.setOpacity(comes.min(goes).clamp(0.0, 1.0));
    }
}

impl Drop for Globe {
    fn drop(&mut self) {
        self.whole.removeFromSuperlayer();
    }
}

/// The globes on one display: one at a time.
#[derive(Default)]
pub struct Globes {
    hand: Hand,
    globe: Option<Globe>,
}

impl Globes {
    /// Whether snow whirls.
    pub fn active(&self) -> bool {
        self.globe.is_some()
    }

    /// Move on by `dt` seconds, drawn into `root`, which is `height` points
    /// tall. `windows` are local.
    pub fn advance(
        &mut self,
        root: &CALayer,
        height: f32,
        windows: &[Window],
        pressed: bool,
        dt: f32,
    ) {
        if let Some(id) = self.hand.feel(windows, pressed, dt) {
            match &mut self.globe {
                // Keep the snow whirling.
                Some(globe) if globe.window == id => globe.time = globe.time.min(0.3),
                globe => *globe = Some(Globe::new(root, id)),
            }
        }
        let Some(globe) = &mut self.globe else {
            return;
        };
        globe.time += dt;
        match windows.iter().find(|w| w.id == globe.window) {
            Some(w) if globe.time < GONE => globe.show(w.rect, height),
            _ => self.globe = None,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether dragging a window along `xs`, one each 16 ms, shakes it.
    fn shakes(xs: impl Iterator<Item = i32>) -> bool {
        let mut hand = Hand::default();
        let at = |x| Window {
            id: 7,
            rect: Rect::new(x, 100, x + 400, 400),
        };
        xs.fold(false, |shaken, x| {
            hand.feel(&[at(x)], true, 0.016) == Some(7) || shaken
        })
    }

    #[test]
    fn only_quick_turns_are_a_shake() {
        let wave = |ticks: f32, width: f32| {
            (0..120).map(move |i| (500.0 + width * (i as f32 / ticks * 6.28).sin()) as i32)
        };
        assert!(shakes(wave(20.0, 80.0)), "three times a second");
        assert!(!shakes(wave(100.0, 80.0)), "slowly to and fro");
        assert!(!shakes(wave(20.0, 8.0)), "a trembling hand");
        assert!(!shakes((0..120).map(|i| i * 10)), "to another place");
    }

    #[test]
    fn resizing_and_letting_go_do_not_count() {
        let mut hand = Hand::default();
        for i in 0..200 {
            let edge = if i / 6 % 2 == 0 { 0 } else { 90 };
            let window = |left, right| Window {
                id: 7,
                rect: Rect::new(left, 100, right, 400),
            };
            assert_eq!(hand.feel(&[window(edge, 500)], true, 0.016), None);
        }
        let mut hand = Hand::default();
        for i in 0..200 {
            let x = if i / 6 % 2 == 0 { 0 } else { 90 };
            let window = Window {
                id: 7,
                rect: Rect::new(x, 100, x + 400, 400),
            };
            assert_eq!(hand.feel(&[window], i % 6 > 2 && i % 6 < 5, 0.016), None);
        }
    }

    #[test]
    fn snow_stays_in_the_glass_and_settles() {
        for i in 0..40 {
            let flake = Flake {
                layer: CALayer::new(),
                angle: i as f32,
                speed: 9.0,
                reach: i as f32 / 42.0,
            };
            for t in 0..40 {
                let (x, y) = flake.place(t as f32 * 0.1);
                assert!(x.abs() <= 1.0 && y.abs() <= 1.0);
            }
            assert!(flake.place(SETTLES + 0.1).1 < -0.8);
        }
    }
}
