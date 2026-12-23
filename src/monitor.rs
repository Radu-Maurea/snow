//! Multi-monitor enumeration (Win32).
//!
//! Enumerates every display attached to the virtual desktop with
//! [`EnumDisplayMonitors`], reading each monitor's pixel bounds with
//! [`GetMonitorInfoW`].
//! The result ([`enumerate_monitors`]) is the basis for creating exactly one
//! overlay window per display, which is why this is a first-class, non
//! primary-only enumeration.
//!
//! # Coordinates and DPI
//!
//! Under `PER_MONITOR_AWARE_V2` (set once at startup in `main`) the `bounds`
//! rectangle is reported in **physical pixels** in
//! virtual-desktop space. The overlay sizes each window to `bounds`; the
//! simulation then works in monitor-local pixels by subtracting the monitor
//! origin (see [`crate::windows_scan`]).
//!
//! # Efficiency
//!
//! Enumeration is cheap and only performed at startup and on
//! `WM_DISPLAYCHANGE` / `WM_DPICHANGED`, never per frame. All `unsafe` Win32
//! calls are localized here behind the safe [`enumerate_monitors`] wrapper.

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
    /// Work area (monitor minus taskbar and other app bars) in the same
    /// coordinate space. Snow rests on its bottom edge, i.e. the top of a
    /// bottom taskbar.
    pub work_area: RECT,
    /// Pixels in a point, 1.0 at 96 DPI.
    pub scale: f32,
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

    /// The y, in monitor-local pixels, where snow comes to rest when no window
    /// is in the way: the bottom of the work area. That is the top of the
    /// taskbar when it sits at the bottom, and the monitor's bottom edge when
    /// the taskbar is elsewhere or auto-hidden.
    pub fn floor_y(&self) -> i32 {
        self.work_area.bottom - self.bounds.top
    }

    /// The top of the work area in the same pixels: 0 without a taskbar there.
    pub fn top_y(&self) -> i32 {
        self.work_area.top - self.bounds.top
    }
}

/// Collector threaded through the `EnumDisplayMonitors` callback via `LPARAM`.
struct Collector {
    monitors: Vec<MonitorInfo>,
}

fn scale(monitor: HMONITOR) -> f32 {
    let (mut x, mut y) = (96, 96);
    // Leaves them alone if it fails.
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    x as f32 / 96.0
}

/// Callback invoked once per monitor by [`EnumDisplayMonitors`]. Reads the
/// monitor info and pushes a [`MonitorInfo`] into the collector carried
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
        collector.monitors.push(MonitorInfo {
            handle: hmonitor,
            bounds: mi.rcMonitor,
            work_area: mi.rcWork,
            scale: scale(hmonitor),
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
