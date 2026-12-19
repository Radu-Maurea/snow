//! Per-pixel-alpha snow renderer (Win32).
//!
//! # Approach: premultiplied-alpha `UpdateLayeredWindow`
//!
//! A layered window with per-pixel alpha is the simplest correct way to show
//! true transparency with soft, anti-aliased flakes while staying
//! click-through. This renderer owns a top-down 32-bit BGRA DIB section and,
//! each frame, clears last frame's drawing back to transparent, rasterizes the simulation's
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
//! The DIB is allocated once per size and reused every frame. Each frame records
//! the box every flake and pile touched, and the next frame clears only those
//! boxes instead of the whole screen-sized buffer. On
//! resize the old DIB is released and a new one created. The software
//! rasterizer is intentionally simple (a soft radial falloff per flake) so CPU
//! stays low for a few hundred flakes. All `unsafe` GDI calls are localized in
//! this module behind the [`Renderer`] methods, which recreate their resources
//! on failure (the analogue of device-lost recovery for this backend).

use windows::core::Result;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::geom::Rect;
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
    /// Boxes drawn into during the last frame; `begin_frame` clears only these.
    drawn: Vec<PixelBox>,
    /// Set when the surface is new, so the next `begin_frame` clears all of it.
    needs_full_clear: bool,
    /// The field's window rectangles for this frame, frontmost first.
    windows: Vec<Rect>,
    /// The windows in front of the item being drawn that overlap it. Reused
    /// between items to avoid allocating per flake.
    clip: Vec<Rect>,
}

/// A pixel box `[x0, x1) x [y0, y1)`, not yet clipped to the buffer.
#[derive(Clone, Copy)]
struct PixelBox {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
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
            drawn: Vec::new(),
            needs_full_clear: true,
            windows: Vec::new(),
            clip: Vec::new(),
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
        self.needs_full_clear = true;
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

    /// Clear last frame's drawing back to fully transparent. Start of a frame.
    ///
    /// Only the boxes recorded by the previous [`draw`](Self::draw) are
    /// cleared, which is a small fraction of the screen for sparse snow.
    pub fn begin_frame(&mut self) {
        const CLEAR: Bgra = Bgra {
            b: 0,
            g: 0,
            r: 0,
            a: 0,
        };
        let (width, height) = (self.width.max(1), self.height.max(1));
        let full = std::mem::take(&mut self.needs_full_clear);
        let drawn = std::mem::take(&mut self.drawn);
        let buf = self.buffer();
        if buf.is_empty() {
            return;
        }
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
        self.windows.clear();
        self.windows.extend(field.window_rects());
        let all = self.windows.len();
        for item in field.renderables() {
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
                } => {
                    let crest = top_y.min(left_top_y).min(right_top_y) - PILE_UNEVENNESS_PX - 1.0;
                    select_clip(
                        &mut self.clip,
                        &self.windows[..behind.min(all)],
                        (left, crest, right, base_y + 1.0),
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
                    ));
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
                self.needs_full_clear = true;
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

/// An unpremultiplied RGB colour.
#[derive(Clone, Copy)]
struct Rgb(f32, f32, f32);

impl Rgb {
    fn lerp(self, other: Rgb, t: f32) -> Rgb {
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
fn blend(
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
) -> Option<PixelBox> {
    let x0 = left.floor() as i32;
    let x1 = right.ceil() as i32;
    if x1 <= x0 {
        return None;
    }
    // Bucket centre and the two neighbour centres (one bucket width away).
    let bucket_w = right - left;
    if bucket_w <= 0.0 {
        return None;
    }
    let center = (left + right) * 0.5;
    let y_end = base_y.ceil() as i32;
    let mut min_row = y_end;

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

        // Soft lumps, keyed off the column within the surface so they are
        // stable frame to frame, seam-free and move with the window. A thin,
        // fresh dusting is smoother; lumps grow in as the pile fills out.
        let depth = (base_y - surface).max(0.0);
        let lumpiness = (depth / full_height.max(1.0)).min(1.0);
        let surface = surface + pile_wobble(px - anchor_x) * lumpiness;

        // Keep the crest on-screen and never below the base.
        let surface = surface.clamp(0.0, base_y);
        if surface >= base_y {
            continue;
        }

        // Anti-aliased top: the row the sub-pixel surface falls inside gets
        // coverage equal to the fraction of that pixel below the surface line.
        let top_row = surface.floor() as i32;
        min_row = min_row.min(top_row);
        let coverage = 1.0 - (surface - surface.floor());
        blend(buf, width, height, clip, x, top_row, SNOW_WHITE, coverage * PILE_BODY_ALPHA);

        // Solid body from the next row down to the base: bright along the
        // crest, shading to a soft icy blue toward the bottom.
        let body = (base_y - surface - PILE_HIGHLIGHT_PX).max(1.0);
        for y in top_row + 1..y_end {
            let t = ((y as f32 + 0.5 - surface - PILE_HIGHLIGHT_PX) / body).clamp(0.0, 1.0);
            let rgb = SNOW_WHITE.lerp(PILE_SHADE, t * t * 0.85);
            blend(buf, width, height, clip, x, y, rgb, PILE_BODY_ALPHA);
        }
    }
    (min_row < y_end).then_some(PixelBox {
        x0,
        y0: min_row,
        x1,
        y1: y_end,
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
fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
