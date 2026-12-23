//! Per-pixel-alpha snow renderer (Win32).
//!
//! # Approach: premultiplied-alpha `UpdateLayeredWindow`
//!
//! A layered window with per-pixel alpha is the simplest correct way to show
//! true transparency with soft, anti-aliased flakes while staying
//! click-through. This renderer owns a top-down 32-bit BGRA DIB section and,
//! each frame, clears last frame's drawing back to transparent, rasterizes the simulation's
//! items into it (see [`crate::raster`]) with **premultiplied** alpha, and blits the
//! whole buffer to the overlay window with [`UpdateLayeredWindow`] (passing
//! `ULW_ALPHA` and an `AC_SRC_ALPHA` blend). The compositor then alpha-blends
//! the window over the desktop; nothing we draw steals input because the window
//! carries `WS_EX_TRANSPARENT`.
//!
//! This GDI path was chosen over the heavier Direct3D11 + DXGI +
//! DirectComposition + Direct2D stack as a deliberate tradeoff: for a sparse
//! field of small white flakes it is far less code and has no device/adapter
//! lifetime to babysit, while still giving genuine per-pixel transparency. The
//! renderer keeps a `draw` / `end_frame` shape so a future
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
use crate::raster::{Bgra, Ground, Painter};
use crate::scene::Scene;
use crate::sim::{Renderable, SnowField};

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
    /// Draws into `pixels`; replaced whenever the surface is.
    painter: Painter,
    /// What the piles are made of.
    ground: Ground,
    /// Kept to be filled again in each frame: the falling flakes and the piles.
    flakes: Vec<Renderable>,
    piles: Vec<Renderable>,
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
            painter: Painter::new(width, height),
            ground: Ground::Snow,
            flakes: Vec::new(),
            piles: Vec::new(),
        })
    }

    /// Allocate a fresh top-down 32-bit BGRA DIB section selected into a memory
    /// DC. Returns the memory DC, the bitmap, the previously selected object,
    /// and a pointer to the pixel buffer.
    fn create_surface(width: i32, height: i32) -> Result<(HDC, HBITMAP, HGDIOBJ, *mut Bgra)> {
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
        self.painter = Painter::of(self.ground, width, height);
        Ok(())
    }

    /// Pixel count in the current buffer.
    fn pixel_count(&self) -> usize {
        (self.width.max(1) as usize) * (self.height.max(1) as usize)
    }

    /// Pile up `ground` from now on.
    pub fn set_ground(&mut self, ground: Ground) {
        if ground != self.ground {
            self.ground = ground;
            // Starts with clearing everything.
            self.painter = Painter::of(ground, self.width, self.height);
        }
    }

    /// Clear last frame's drawing, then rasterize `field` and `scene` into the
    /// DIB, the scene ending at the taskbar at `floor`. Does nothing if the
    /// surface is unavailable.
    pub fn draw(&mut self, field: &SnowField, scene: &Scene, floor: i32) {
        if self.pixels.is_null() {
            return;
        }
        // SAFETY: `pixels` points at a DIB of exactly `pixel_count` BGRA
        // entries and lives as long as `bitmap`; checked non-null above.
        let buf = unsafe { std::slice::from_raw_parts_mut(self.pixels, self.pixel_count()) };
        let painter = &mut self.painter;
        self.flakes.clear();
        self.piles.clear();
        for item in field.renderables() {
            match item {
                Renderable::Flake { .. } => self.flakes.push(item),
                Renderable::Pile { .. } => self.piles.push(item),
            }
        }
        let taskbar = Rect::new(0, floor, self.width, self.height);
        let in_front = || field.window_rects().chain([taskbar]);

        painter.begin_frame(buf);
        painter.hide_behind(in_front());
        scene.draw_behind(painter, buf);
        painter.draw(buf, field.window_rects(), self.piles.drain(..));
        painter.hide_behind(in_front());
        self.flakes.retain(|f| !scene.draw_bit(painter, buf, f));
        painter.draw(buf, field.window_rects(), self.flakes.drain(..));
        painter.hide_behind(in_front());
        scene.draw_in_front(painter, buf);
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
    /// The caller's next tick re-runs `draw` + `end_frame`,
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
                self.painter = Painter::of(self.ground, w, h);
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
