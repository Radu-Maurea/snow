//! Multi-monitor enumeration (Win32).
//!
//! Enumerates every display attached to the virtual desktop with
//! [`EnumDisplayMonitors`], reading each monitor's pixel bounds and work area
//! with [`GetMonitorInfoW`] and its effective DPI with [`GetDpiForMonitor`].
//! The result ([`enumerate_monitors`]) is the basis for creating exactly one
//! overlay window per display, which is why this is a first-class, non
//! primary-only enumeration.
//!
//! # Coordinates and DPI
//!
//! Under `PER_MONITOR_AWARE_V2` (set once at startup in `main`) the `bounds`
//! and `work_area` rectangles are reported in **physical pixels** in
//! virtual-desktop space. The overlay sizes each window to `bounds`; the
//! simulation then works in monitor-local pixels by subtracting the monitor
//! origin (see [`crate::windows_scan`]).
//!
//! # Efficiency
//!
//! Enumeration is cheap and only performed at startup and on
//! `WM_DISPLAYCHANGE` / `WM_DPICHANGED`, never per frame. All `unsafe` Win32
//! calls are localized here behind the safe [`enumerate_monitors`] wrapper.
//
// The sole non-test consumer of this module is the app wiring added in a later
// feature, so until then its public API reads as unused on a plain build.
#![allow(dead_code)]

use windows::Win32::Foundation::{BOOL, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

/// Information about a single display, gathered once per enumeration.
#[derive(Clone, Copy, Debug)]
pub struct MonitorInfo {
    /// Opaque OS handle to the monitor.
    pub handle: HMONITOR,
    /// Full monitor rectangle in virtual-desktop physical pixels. The overlay
    /// window for this monitor is sized to exactly this rectangle.
    pub bounds: RECT,
    /// Work area (monitor minus taskbar/appbars) in the same coordinate space.
    pub work_area: RECT,
    /// Effective DPI (horizontal; Windows reports square DPI for `EFFECTIVE`).
    /// `96` is the 100% baseline.
    pub dpi: u32,
}

impl MonitorInfo {
    /// Monitor width in physical pixels.
    pub fn width(&self) -> i32 {
        self.bounds.right - self.bounds.left
    }

    /// Monitor height in physical pixels.
    pub fn height(&self) -> i32 {
        self.bounds.bottom - self.bounds.top
    }

    /// DPI scale factor relative to the 96-DPI baseline (e.g. `1.5` at 150%).
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }
}

/// Collector threaded through the `EnumDisplayMonitors` callback via `LPARAM`.
struct Collector {
    monitors: Vec<MonitorInfo>,
}

/// Callback invoked once per monitor by [`EnumDisplayMonitors`]. Reads the
/// monitor info and DPI and pushes a [`MonitorInfo`] into the collector carried
/// in `lparam`.
///
/// # Safety
///
/// `lparam` must point to a live [`Collector`], which is guaranteed because the
/// only caller ([`enumerate_monitors`]) passes a stack `Collector` that
/// outlives the synchronous `EnumDisplayMonitors` call.
unsafe extern "system" fn monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let collector = &mut *(lparam.0 as *mut Collector);

    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };

    if GetMonitorInfoW(hmonitor, &mut mi).as_bool() {
        // Fall back to the 96-DPI baseline if the DPI query fails.
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        collector.monitors.push(MonitorInfo {
            handle: hmonitor,
            bounds: mi.rcMonitor,
            work_area: mi.rcWork,
            dpi: dpi_x,
        });
    }

    // Keep enumerating.
    TRUE
}

/// Enumerate every attached display. Returns one [`MonitorInfo`] per monitor on
/// the virtual desktop (not just the primary).
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut collector = Collector {
        monitors: Vec::new(),
    };
    unsafe {
        // Passing `None` for both the HDC and the clip rect enumerates all
        // monitors on the virtual desktop.
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(monitor_proc),
            LPARAM(&mut collector as *mut Collector as isize),
        );
    }
    collector.monitors
}
