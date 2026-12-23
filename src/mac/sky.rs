//! The falling snow, in a window behind all app windows.
//!
//! What costs is not drawing flakes but making the window server composite the
//! screen again: measured, that grows with the number of times per second,
//! little with the area that changes and hardly with how it is drawn. So the
//! snowfall is a few ready-made sheets of flakes that only get moved, at a
//! modest frame rate, and not at all while windows cover the sky.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSPanel, NSWindow, NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;

use super::prefs::Feature;
use super::sleigh::{Santa, Sleigh};
use crate::geom::{Rect, Vec2};
use crate::raster::{self, Bgra};
use crate::sim;

/// Behind every app window, in front of the desktop icons and widgets.
const SKY_LEVEL: isize = -1;

/// Layers of flakes for `density` flakes, from small and slow to large and
/// fast. Each is one more full-screen picture for the graphics chip to blend,
/// so light snowfall, the choice for slow machines, gets by with two.
fn sheet_count(density: usize) -> usize {
    match density {
        0 => 0,
        1..=150 => 2,
        151..=300 => 3,
        301..=600 => 4,
        _ => 5,
    }
}

/// Size of the image each sheet repeats, in points.
const TILE: (i32, i32) = (896, 560);

/// Size of a loose flake's image, in points.
const FLAKE_SIZE: i32 = 16;

/// A transparent, borderless, click-through window on every Space. A
/// non-activating panel, so that a click never takes focus from the user's app.
pub fn overlay_window(mtm: MainThreadMarker, level: isize) -> Retained<NSWindow> {
    let window = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        NSRect::ZERO,
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    // SAFETY: the `Retained` owns the window, so closing must not release it.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setHidesOnDeactivate(false);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(false);
    window.setIgnoresMouseEvents(true);
    window.setCanHide(false);
    window.setLevel(level);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle,
    );
    if let Some(view) = window.contentView() {
        view.setWantsLayer(true);
    }
    Retained::into_super(window)
}

/// One sheet of flakes: a small image tiled over the sky, all falling together.
struct Sheet {
    /// Shows `layer` down to where its first flakes have fallen.
    clip: Retained<CALayer>,
    layer: Retained<CALayer>,
    /// Points per second.
    speed: f64,
    /// Offsets this sheet's sway and start from the others'.
    phase: f64,
}

/// The window behind all others that snow falls through.
pub struct Sky {
    pub window: Retained<NSWindow>,
    /// Holds everything below; shrunk to the part of the sky that shows.
    view: Retained<CALayer>,
    sheets: Vec<Sheet>,
    /// One layer per loose flake, reused.
    loose: Vec<Retained<CALayer>>,
    flake: CFRetained<CGImage>,
    /// Size, density and speed `sheets` were made for.
    made_for: (NSSize, usize, f32),
    sleigh: Sleigh,
    /// How visible the snowfall is, 0 to 1.
    snowfall: f32,
    /// The `time` at which snow began to fall from the top.
    begun: f64,
    /// Seconds of snowfall shown so far.
    time: f64,
}

impl Sky {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let window = overlay_window(mtm, SKY_LEVEL);
        let view = CALayer::new();
        view.setMasksToBounds(true);
        if let Some(root) = window.contentView().and_then(|v| v.layer()) {
            root.addSublayer(&view);
        }
        Self {
            window,
            view,
            sheets: Vec::new(),
            loose: Vec::new(),
            flake: image(
                FLAKE_SIZE,
                FLAKE_SIZE,
                &raster::flake_sheet(FLAKE_SIZE, FLAKE_SIZE, 1, 2.0),
            ),
            made_for: (NSSize::ZERO, 0, 0.0),
            sleigh: Sleigh::new(),
            snowfall: 0.0,
            begun: 0.0,
            time: 0.0,
        }
    }

    /// Cover `frame` (in AppKit coordinates) with the snowfall of `cfg`, if
    /// snow is to fall at all.
    pub fn place(&mut self, frame: NSRect, cfg: &sim::Config) {
        self.window.setFrame_display(frame, false);
        let density = if Feature::FallingSnow.enabled() {
            cfg.density
        } else {
            0
        };
        let sheets = sheet_count(density);
        if self.made_for == (frame.size, density, cfg.fall_speed) {
            return;
        }
        self.made_for = (frame.size, density, cfg.fall_speed);
        for old in self.sheets.drain(..) {
            old.clip.removeFromSuperlayer();
        }
        self.begun = self.time;
        let (w, h) = (frame.size.width, frame.size.height);
        let (tile_w, tile_h) = (TILE.0 as f64, TILE.1 as f64);
        let per_sheet = density as f64 / sheets.max(1) as f64;
        let count = (per_sheet * tile_w * tile_h / (w * h).max(1.0)).round() as usize;
        for i in 0..sheets {
            // Radius 1.2 to 3.2; larger flakes are nearer and fall faster.
            let radius = 1.2 + 2.0 * i as f64 / (sheets - 1) as f64;
            let picture = image(
                TILE.0,
                TILE.1,
                &raster::flake_sheet(TILE.0, TILE.1, count, radius as f32),
            );
            let layer = CALayer::new();
            // One tile more than fits each way, to scroll by up to a tile.
            for col in 0..=(w / tile_w).ceil() as i32 {
                for row in 0..=(h / tile_h).ceil() as i32 {
                    let tile = image_layer(&picture);
                    tile.setFrame(NSRect::new(
                        NSPoint::new(col as f64 * tile_w, row as f64 * tile_h),
                        NSSize::new(tile_w, tile_h),
                    ));
                    layer.addSublayer(&tile);
                }
            }
            let clip = CALayer::new();
            clip.setMasksToBounds(true);
            clip.addSublayer(&layer);
            self.view.addSublayer(&clip);
            self.sheets.push(Sheet {
                clip,
                layer,
                speed: cfg.fall_speed as f64 * (0.75 + radius / 4.0),
                phase: i as f64 * 2.4,
            });
        }
    }

    /// Let snow show only inside `area`, in top-left points: the rest is behind
    /// windows, and what does not change costs the window server nothing.
    pub fn show_only(&self, area: Rect) {
        let height = self.made_for.0.height;
        let frame = NSRect::new(
            NSPoint::new(area.left as f64, height - area.bottom as f64),
            NSSize::new(area.width() as f64, area.height() as f64),
        );
        if self.view.frame() != frame {
            // Same origin inside as outside, so the content does not move.
            self.view.setBounds(frame);
            self.view.setFrame(frame);
        }
    }

    /// Whether nothing in the sky moves.
    pub fn still(&self) -> bool {
        (self.sheets.is_empty() || self.snowfall == 0.0)
            && self.loose.is_empty()
            && !self.sleigh.flying()
    }

    pub fn sleigh_flies(&self) -> bool {
        self.sleigh.flying()
    }

    /// Whether a snowball at `p` hits the sleigh; see [`Sleigh::hit`].
    pub fn hit_sleigh(&mut self, p: Vec2) -> bool {
        self.sleigh
            .hit(p, &self.view, self.made_for.0.height as f32)
    }

    /// Make the falling snow visible from 0 to 1. After none, it starts to fall
    /// from the top.
    pub fn set_snowfall(&mut self, snowfall: f32) {
        if self.snowfall == 0.0 && snowfall > 0.0 {
            self.begun = self.time;
        }
        self.snowfall = snowfall;
    }

    /// Move the sky on by `dt` seconds, and show `loose` flakes.
    pub fn advance(&mut self, dt: f32, wind: f32, santa: Santa, loose: impl Iterator<Item = Vec2>) {
        self.time += dt as f64;
        let snowfall = self.snowfall;
        let NSSize { width, height } = self.made_for.0;
        let (tile_w, tile_h) = (TILE.0 as f64, TILE.1 as f64);
        for sheet in &self.sheets {
            // Unchanged values cost nothing.
            sheet.clip.setHidden(snowfall == 0.0);
            if snowfall == 0.0 {
                continue;
            }
            sheet.clip.setOpacity(snowfall);
            // The edge falls with the flakes, so none is seen to appear.
            let front = ((self.time - self.begun) * sheet.speed).min(height);
            let shown = NSRect::new(NSPoint::new(0.0, height - front), NSSize::new(width, front));
            sheet.clip.setBounds(shown);
            sheet.clip.setFrame(shown);
            let fallen = self.time * sheet.speed + sheet.phase * 97.0;
            let sway = (self.time * 0.8 + sheet.phase).sin() * wind as f64 + sheet.phase * 131.0;
            sheet.layer.setPosition(NSPoint::new(
                sway.rem_euclid(tile_w) - tile_w,
                -fallen.rem_euclid(tile_h),
            ));
        }

        self.sleigh
            .advance(&self.view, (width as f32, height as f32), santa, dt);
        let mut used = 0;
        for pos in loose {
            if used == self.loose.len() {
                let layer = image_layer(&self.flake);
                let side = FLAKE_SIZE as f64;
                layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
                self.view.addSublayer(&layer);
                self.loose.push(layer);
            }
            self.loose[used].setPosition(NSPoint::new(pos.x as f64, height - pos.y as f64));
            used += 1;
        }
        for spare in self.loose.drain(used..) {
            spare.removeFromSuperlayer();
        }
    }
}

impl Drop for Sky {
    fn drop(&mut self) {
        self.window.close();
    }
}

/// A layer showing `image`.
pub fn image_layer(image: &CGImage) -> Retained<CALayer> {
    let layer = CALayer::new();
    let image: &AnyObject = image.as_ref();
    // SAFETY: a CGImage is the documented `contents` type.
    unsafe { layer.setContents(Some(image)) };
    layer
}

/// Wrap `width * height` premultiplied pixels in an image.
pub fn image(width: i32, height: i32, pixels: &[Bgra]) -> CFRetained<CGImage> {
    // SAFETY: `Bgra` is four plain bytes.
    let bytes = unsafe {
        std::slice::from_raw_parts(pixels.as_ptr().cast::<u8>(), std::mem::size_of_val(pixels))
    };
    let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(bytes)));
    let info = CGBitmapInfo(
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
    );
    // SAFETY: the size, stride and format describe `bytes`, which the provider
    // copied; a null decode array means the default.
    unsafe {
        CGImage::new(
            width as usize,
            height as usize,
            8,
            32,
            width as usize * 4,
            CGColorSpace::new_device_rgb().as_deref(),
            info,
            provider.as_deref(),
            std::ptr::null(),
            true,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
    .expect("valid sprite description")
}
