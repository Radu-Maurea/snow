//! What drifts through the sky one by one: petals, leaves, dandelion seeds,
//! fireflies, butterflies and soap bubbles. A few dozen at most: each is a layer
//! that only gets moved and turned.

use objc2::rc::Retained;
use objc2_core_foundation::CGAffineTransform;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;

use super::art;
use super::sky::{image, image_layer};
use super::sleigh::in_layer;
pub use crate::drift::frame;
use crate::drift::{count, Drifter};
use crate::geom::Vec2;
use crate::season::Drift;

/// Turn and move the `layer` of `drifter` to where it is at `time`.
fn show(drifter: &Drifter, layer: &CALayer, time: f32, height: f32) {
    let pose = drifter.pose(time);
    let at = Vec2::new(drifter.pos.x + pose.sway.x, drifter.pos.y + pose.sway.y);
    layer.setPosition(in_layer(at, height));
    layer.setOpacity(pose.opacity);
    // Layers count angles the other way.
    let (sin, cos) = (-pose.angle as f64).sin_cos();
    let (w, s) = ((pose.width * drifter.size) as f64, drifter.size as f64);
    layer.setAffineTransform(CGAffineTransform {
        a: cos * w,
        b: sin * w,
        c: -sin * s,
        d: cos * s,
        tx: 0.0,
        ty: 0.0,
    });
}

/// All that drifts over one display.
#[derive(Default)]
pub struct Drifters {
    /// Holds them all; fades with the snowfall.
    whole: Option<Retained<CALayer>>,
    all: Vec<(Drifter, Retained<CALayer>)>,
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
                self.all.push((Drifter::new(drift, size, room), layer));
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
        for (drifter, layer) in &mut self.all {
            // The small ones farther away less.
            drifter.pos.x += gust * drifter.size * dt;
            drifter.advance(dt, room);
            show(drifter, layer, time, room.1);
        }
    }

    fn clear(&mut self) {
        self.all.clear();
        if let Some(whole) = self.whole.take() {
            whole.removeFromSuperlayer();
        }
    }
}
