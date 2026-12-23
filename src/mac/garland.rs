//! Tinsel with lights, and the one that hangs over the open Control Center.

use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_app_kit::NSWindow;
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;

use super::art;
use super::season::{self, Season};
use super::sky::{image, image_layer, overlay_window};
use super::{show, to_cocoa, without_animation};
use crate::geom::{spaced, swag, Rect};
use crate::raster;
use crate::raster::BULB_COLORS;

/// What hangs on strings and garlands in this season: bulbs, or eggs, shells and
/// the like. Each picture is `side` pixels wide.
pub fn charms(side: i32) -> [CFRetained<CGImage>; 4] {
    std::array::from_fn(|i| {
        let pixels = match season::current() {
            Season::Winter => raster::bulb_sprite(side, BULB_COLORS[i]),
            season => art::charm(season, side, i),
        };
        image(side, side, &pixels)
    })
}

/// An open panel of the system.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    /// In global top-left points.
    pub rect: Rect,
    pub level: isize,
}

/// Widest part of a panel to decorate, from the right: some are a wide, mostly
/// empty window.
const MAX_WIDTH: i32 = 360;

/// How far the garland's window reaches over the panel's edges.
const MARGIN: i32 = 14;

const BULB: f32 = 30.0;

/// The garland on a [`Panel`].
pub struct PanelGarland {
    window: Retained<NSWindow>,
    panel: Panel,
    bulbs: Vec<Retained<CALayer>>,
    phase: usize,
}

impl PanelGarland {
    pub fn new(mtm: MainThreadMarker, panel: Panel, primary_height: f64) -> Self {
        let window = overlay_window(mtm, panel.level + 1);
        let r = panel.rect;
        let left = r.left.max(r.right - MAX_WIDTH);
        let frame = Rect::new(
            left - MARGIN,
            r.top - MARGIN,
            r.right + MARGIN,
            r.bottom + MARGIN,
        );
        window.setFrame_display(to_cocoa(frame, primary_height), false);
        let (w, h) = (frame.width(), frame.height());
        let mut bulbs = Vec::new();
        if let Some(root) = window.contentView().and_then(|v| v.layer()) {
            let (right, m) = ((w - MARGIN) as f32, MARGIN as f32);
            let middle = w as f32 / 2.0;
            let side = (h as f32 * 0.45).min(260.0);
            let paths = [
                swag((m, m), (middle, m), 26.0),
                swag((middle, m), (right, m), 26.0),
                vec![(m, m), (m - 3.0, m + side)],
                vec![(right, m), (right + 3.0, m + side)],
            ];
            let scaled: Vec<Vec<(f32, f32)>> = paths
                .iter()
                .map(|p| p.iter().map(|&(x, y)| (x * 2.0, y * 2.0)).collect())
                .collect();
            let tinsel =
                raster::tinsel_sprite(w * 2, h * 2, 15.0, &scaled, art::tinsel(season::current()));
            let tinsel = image_layer(&image(w * 2, h * 2, &tinsel));
            tinsel.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(w as f64, h as f64)));
            without_animation(|| root.addSublayer(&tinsel));
            let pictures = charms(BULB as i32 * 2);
            for (x, y) in paths.iter().flat_map(|p| spaced(p, 26.0)) {
                let bulb = image_layer(&pictures[bulbs.len() % pictures.len()]);
                bulb.setBounds(NSRect::new(
                    NSPoint::ZERO,
                    NSSize::new(BULB as f64, BULB as f64),
                ));
                // The socket is a little above the middle of the picture.
                bulb.setPosition(NSPoint::new(x as f64, h as f64 - y as f64 - 7.0));
                without_animation(|| root.addSublayer(&bulb));
                bulbs.push(bulb);
            }
        }
        show(&window, true);
        Self {
            window,
            panel,
            bulbs,
            phase: 0,
        }
    }

    pub fn panel(&self) -> Panel {
        self.panel
    }

    pub fn twinkle(&mut self) {
        self.phase += 1;
        without_animation(|| {
            for (i, bulb) in self.bulbs.iter().enumerate() {
                let lit = (i + self.phase) % 3 != 0;
                bulb.setOpacity(if lit { 1.0 } else { 0.4 });
            }
        });
    }
}

impl Drop for PanelGarland {
    fn drop(&mut self) {
        self.window.close();
    }
}
