//! Per-pixel-alpha snow renderer (Win32).
//!
//! # Approach: premultiplied-alpha `UpdateLayeredWindow`
//!
//! A layered window with per-pixel alpha is the simplest correct way to show
//! true transparency with soft, anti-aliased flakes while staying
//! click-through. This renderer owns a top-down 32-bit BGRA DIB section and,
//! each frame, clears it fully transparent, rasterizes the simulation's
//! [`Renderable`] items into it with **premultiplied** alpha, and blits the
//! whole buffer to the overlay window with [`UpdateLayeredWindow`] (passing
//! `ULW_ALPHA` and an `AC_SRC_ALPHA` blend). The compositor then alpha-blends
//! the window over the desktop; nothing we draw steals input because the window
//! carries `WS_EX_TRANSPARENT`.
//!
//! This GDI path was chosen over the heavier Direct3D11 + DXGI +
//! DirectComposition + Direct2D stack as a deliberate tradeoff: for a sparse
//! field of small white flakes it is far less code and has no device/adapter
//! lifetime to babysit, while still giving genuine per-pixel transparency. The
//! renderer keeps a `begin_frame` / `draw` / `end_frame` shape so a future
//! Direct2D backend could drop in behind the same interface.
//!
//! # Efficiency
//!
//! The DIB is allocated once per size and reused every frame; only the dirty
//! clear + a bounded number of flake/pile spans are touched per frame. On
//! resize the old DIB is released and a new one created. The software
//! rasterizer is intentionally simple (a soft radial falloff per flake) so CPU
//! stays low for a few hundred flakes. All `unsafe` GDI calls are localized in
//! this module behind the [`Renderer`] methods, which recreate their resources
//! on failure (the analogue of device-lost recovery for this backend).
//
// Consumed by the overlay/app wiring in a later feature; unused until then.
#![allow(dead_code)]

use windows::core::Result;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::sim::{Renderable, SnowField};

/// One premultiplied BGRA pixel in the DIB (little-endian byte order: blue,
/// green, red, alpha).
#[derive(Clone, Copy)]
#[repr(C)]
struct Bgra {
    b: u8,
    g: u8,
    r: u8,
    a: u8,
}

/// GPU-compositor-backed layered-window renderer for one overlay window.
///
/// Owns a reusable off-screen DIB and the GDI objects needed to blit it. Drop
/// releases every GDI resource.
pub struct Renderer {
    hwnd: HWND,
    width: i32,
    height: i32,
    /// Memory DC holding the DIB section selected into it.
    mem_dc: HDC,
    /// The DIB section bitmap.
    bitmap: HBITMAP,
    /// Previously selected bitmap, restored before deleting `mem_dc`.
    old_bitmap: HGDIOBJ,
    /// Direct pointer to the DIB pixels (top-down BGRA). Valid for
    /// `width * height` entries while `bitmap` lives.
    pixels: *mut Bgra,
}

impl Renderer {
    /// Create a renderer and its backing DIB for an overlay window of
    /// `width` x `height` physical pixels.
    pub fn new(hwnd: HWND, width: i32, height: i32) -> Result<Self> {
        let (mem_dc, bitmap, old_bitmap, pixels) = Self::create_surface(width, height)?;
        Ok(Self {
            hwnd,
            width,
            height,
            mem_dc,
            bitmap,
            old_bitmap,
            pixels,
        })
    }

    /// Allocate a fresh top-down 32-bit BGRA DIB section selected into a memory
    /// DC. Returns the memory DC, the bitmap, the previously selected object,
    /// and a pointer to the pixel buffer.
    fn create_surface(
        width: i32,
        height: i32,
    ) -> Result<(HDC, HBITMAP, HGDIOBJ, *mut Bgra)> {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            // A null HWND requests the screen DC.
            let screen_dc = GetDC(HWND::default());
            let mem_dc = CreateCompatibleDC(screen_dc);
            // Done with the screen DC immediately; the memory DC is independent.
            ReleaseDC(HWND::default(), screen_dc);

            // Negative height => top-down DIB so row 0 is the top of the image.
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;

            let old_bitmap = SelectObject(mem_dc, bitmap);
            Ok((mem_dc, bitmap, old_bitmap, bits as *mut Bgra))
        }
    }

    /// Release the current DIB/DC resources. Used by [`Drop`] and [`resize`].
    fn destroy_surface(&mut self) {
        unsafe {
            // Restore the original bitmap before deleting the DC.
            SelectObject(self.mem_dc, self.old_bitmap);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.mem_dc);
        }
        self.pixels = std::ptr::null_mut();
    }

    /// Recreate the backing surface at a new size (resolution/DPI change). On
    /// success the old surface is released; on failure the renderer keeps its
    /// existing surface so it can keep drawing.
    pub fn resize(&mut self, width: i32, height: i32) -> Result<()> {
        if width == self.width && height == self.height {
            return Ok(());
        }
        let (mem_dc, bitmap, old_bitmap, pixels) = Self::create_surface(width, height)?;
        self.destroy_surface();
        self.mem_dc = mem_dc;
        self.bitmap = bitmap;
        self.old_bitmap = old_bitmap;
        self.pixels = pixels;
        self.width = width;
        self.height = height;
        Ok(())
    }

    /// Pixel count in the current buffer.
    fn pixel_count(&self) -> usize {
        (self.width.max(1) as usize) * (self.height.max(1) as usize)
    }

    /// Mutable view of the DIB pixels. Empty if the surface is unavailable.
    fn buffer(&mut self) -> &mut [Bgra] {
        if self.pixels.is_null() {
            return &mut [];
        }
        // SAFETY: `pixels` points at a DIB of exactly `pixel_count` BGRA
        // entries and lives as long as `bitmap`.
        unsafe { std::slice::from_raw_parts_mut(self.pixels, self.pixel_count()) }
    }

    /// Clear the whole buffer to fully transparent black. Start of a frame.
    pub fn begin_frame(&mut self) {
        for px in self.buffer() {
            *px = Bgra {
                b: 0,
                g: 0,
                r: 0,
                a: 0,
            };
        }
    }

    /// Rasterize every renderable item in `field` into the buffer.
    ///
    /// The mutable pixel slice and the buffer dimensions are resolved once here
    /// and handed to the per-primitive rasterizers, so the inner blend loop
    /// never re-derives the slice or re-null-checks the surface per pixel.
    pub fn draw(&mut self, field: &SnowField) {
        let (width, height) = (self.width, self.height);
        if self.pixels.is_null() || width <= 0 || height <= 0 {
            return;
        }
        // SAFETY: `pixels` points at a DIB of exactly `width * height` BGRA
        // entries and lives as long as `bitmap`; checked non-null above.
        let buf = unsafe {
            std::slice::from_raw_parts_mut(self.pixels, (width as usize) * (height as usize))
        };
        for item in field.renderables() {
            match item {
                Renderable::Flake { pos, radius } => {
                    draw_flake(buf, width, height, pos.x, pos.y, radius);
                }
                Renderable::Pile {
                    left,
                    right,
                    top_y,
                    base_y,
                    left_top_y,
                    right_top_y,
                } => {
                    draw_pile(
                        buf,
                        width,
                        height,
                        left,
                        right,
                        top_y,
                        base_y,
                        left_top_y,
                        right_top_y,
                    );
                }
            }
        }
    }

    /// Present the buffer to the layered window via [`UpdateLayeredWindow`].
    ///
    /// Positions the window at `(origin_x, origin_y)` in virtual-desktop
    /// coordinates (the monitor origin).
    ///
    /// On a blit failure (transient device/DC loss) the backing surface is
    /// rebuilt so the next frame has a valid DIB again, and the original error
    /// is returned. The rebuilt surface is freshly allocated and NOT presented
    /// here: blitting it would push one fully transparent frame to the screen.
    /// The caller's next tick re-runs `begin_frame` + `draw` + `end_frame`,
    /// which re-rasterizes the current state into the new surface and presents
    /// it, so the only visible effect of device loss is a single dropped frame
    /// rather than a blank flash.
    pub fn end_frame(&mut self, origin_x: i32, origin_y: i32) -> Result<()> {
        if let Err(e) = self.present(origin_x, origin_y) {
            // Rebuild the surface at the same size for the next frame, but do
            // not present the empty buffer.
            let (w, h) = (self.width, self.height);
            if let Ok((mem_dc, bitmap, old_bitmap, pixels)) = Self::create_surface(w, h) {
                self.destroy_surface();
                self.mem_dc = mem_dc;
                self.bitmap = bitmap;
                self.old_bitmap = old_bitmap;
                self.pixels = pixels;
            }
            return Err(e);
        }
        Ok(())
    }

    /// Single `UpdateLayeredWindow` blit of the current buffer.
    fn present(&self, origin_x: i32, origin_y: i32) -> Result<()> {
        let size = SIZE {
            cx: self.width,
            cy: self.height,
        };
        let src = POINT { x: 0, y: 0 };
        let dst = POINT {
            x: origin_x,
            y: origin_y,
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                // No destination DC: we supply the source surface and the
                // compositor blends it over the desktop.
                HDC::default(),
                Some(&dst),
                Some(&size),
                self.mem_dc,
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        if !self.pixels.is_null() || !self.mem_dc.is_invalid() {
            self.destroy_surface();
        }
    }
}

/// Blend a single premultiplied white sample into `buf` at `(x, y)` with
/// coverage `alpha` in `0..=1`, using source-over compositing so overlapping
/// flakes build up smoothly.
///
/// `buf` must be the current frame's pixel slice of exactly `width * height`
/// entries (laid out row-major, top-down). Bounds are checked against
/// `width`/`height`; the slice is never re-derived per call.
#[inline]
fn blend_white(buf: &mut [Bgra], width: i32, height: i32, x: i32, y: i32, alpha: f32) {
    if x < 0 || y < 0 || x >= width || y >= height {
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
    // White premultiplied source: color == alpha channel == a*255.
    let sa = (a * 255.0) as u32;
    let dst = buf[idx];
    // out = src + dst * (1 - src_a)   (premultiplied source-over)
    let inv = 255 - sa;
    let blend = |d: u8| -> u8 { (sa + (d as u32) * inv / 255).min(255) as u8 };
    buf[idx] = Bgra {
        b: blend(dst.b),
        g: blend(dst.g),
        r: blend(dst.r),
        a: blend(dst.a),
    };
}

/// Draw a soft white flake into `buf`: a filled circle with a radial alpha
/// falloff so edges are anti-aliased rather than hard.
fn draw_flake(buf: &mut [Bgra], width: i32, height: i32, cx: f32, cy: f32, radius: f32) {
    let r = radius.max(0.5);
    let min_x = (cx - r).floor() as i32;
    let max_x = (cx + r).ceil() as i32;
    let min_y = (cy - r).floor() as i32;
    let max_y = (cy + r).ceil() as i32;
    let r2 = r * r;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d2 = dx * dx + dy * dy;
            if d2 <= r2 {
                // Soft falloff: opaque core fading to zero at the rim.
                let a = 1.0 - (d2 / r2).sqrt();
                blend_white(buf, width, height, x, y, a * 0.9);
            }
        }
    }
}

/// Peak amplitude, in pixels, of the gentle per-column surface unevenness added
/// to a pile crest. Deliberately sub-pixel-ish (about one pixel) so the dusting
/// still reads as a smooth, thin surface rather than a noisy snowbank. Set to
/// `0.0` to render a perfectly smooth crest.
const PILE_UNEVENNESS_PX: f32 = 1.0;

/// Near-opaque white used for the solid body of a pile.
const PILE_BODY_ALPHA: f32 = 0.9;

/// Draw a settled pile span into `buf` as a near-opaque white surface whose top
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
    left: f32,
    right: f32,
    top_y: f32,
    base_y: f32,
    left_top_y: f32,
    right_top_y: f32,
) {
    let x0 = left.floor() as i32;
    let x1 = right.ceil() as i32;
    if x1 <= x0 {
        return;
    }
    // Bucket centre and the two neighbour centres (one bucket width away).
    let bucket_w = right - left;
    if bucket_w <= 0.0 {
        return;
    }
    let center = (left + right) * 0.5;

    for x in x0..x1 {
        let px = x as f32 + 0.5;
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

        // Gentle deterministic unevenness: a smooth sub-pixel wobble keyed off
        // the absolute column so it is stable frame to frame and seam-free.
        let surface = surface + pile_wobble(px);

        // Keep the crest on-screen and never below the base.
        let surface = surface.clamp(0.0, base_y);
        if surface >= base_y {
            continue;
        }

        // Anti-aliased top: the row the sub-pixel surface falls inside gets
        // coverage equal to the fraction of that pixel below the surface line.
        let top_row = surface.floor() as i32;
        let coverage = 1.0 - (surface - surface.floor());
        blend_white(buf, width, height, x, top_row, coverage * PILE_BODY_ALPHA);

        // Solid near-opaque body from the next row down to the base.
        let y_start = top_row + 1;
        let y_end = base_y.ceil() as i32;
        for y in y_start..y_end {
            blend_white(buf, width, height, x, y, PILE_BODY_ALPHA);
        }
    }
}

/// Linear interpolation between `a` and `b` by fraction `t`.
#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Small deterministic surface wobble for column `px`, in pixels, peaking at
/// [`PILE_UNEVENNESS_PX`]. Sum of two incommensurate sines so the crest is
/// gently irregular without an obvious repeat, and continuous across seams
/// (it depends only on the absolute column, not the bucket).
#[inline]
fn pile_wobble(px: f32) -> f32 {
    if PILE_UNEVENNESS_PX == 0.0 {
        return 0.0;
    }
    let w = (px * 0.17).sin() * 0.6 + (px * 0.07 + 1.3).sin() * 0.4;
    w * PILE_UNEVENNESS_PX
}
