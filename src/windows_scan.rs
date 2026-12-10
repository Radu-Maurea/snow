//! Top-level window enumeration for snow collision (Win32).
//!
//! [`enumerate_window_rects`] walks every top-level window with
//! [`EnumWindows`] and keeps only the ones a user would actually see snow pile
//! on: visible, non-minimized, non-cloaked, real application windows. For each
//! kept window it uses the DWM extended frame bounds
//! ([`DWMWA_EXTENDED_FRAME_BOUNDS`]) for an accurate visible rectangle, falling
//! back to [`GetWindowRect`] if DWM has no answer. The overlay's own windows
//! are excluded by passing their `HWND`s to [`enumerate_window_rects`].
//!
//! The returned rectangles are in **virtual-desktop physical pixels**.
//! [`rects_for_monitor`] maps and clips them into a monitor's local coordinate
//! space (subtracting the monitor origin and clipping to its bounds) so the
//! platform-independent simulation receives monitor-local obstacle rectangles.
//!
//! # Efficiency
//!
//! Enumeration allocates a small `Vec` and performs a handful of cheap Win32
//! queries per window. The overlay layer calls it only a few times per second
//! (not per frame), so moving/closing windows are picked up promptly without
//! burning CPU. All `unsafe` calls are localized here.
//
// Consumed by the app wiring in a later feature; unused until then.
#![allow(dead_code)]

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    IsIconic, IsWindowVisible, IsZoomed, GWL_EXSTYLE, SW_SHOWMAXIMIZED, WINDOWPLACEMENT,
    WS_EX_TOOLWINDOW,
};

use crate::geom::Rect;
use crate::monitor::MonitorInfo;

/// Convert a Win32 [`RECT`] to a platform-independent [`geom::Rect`].
fn rect_from_win(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

/// State carried through the `EnumWindows` callback: the overlay windows to
/// skip and the rectangles gathered so far.
struct ScanState {
    skip: Vec<HWND>,
    rects: Vec<Rect>,
}

/// Read a window's visible rectangle, preferring the DWM extended frame bounds
/// (which exclude the invisible drop-shadow border) and falling back to
/// [`GetWindowRect`].
///
/// # Safety
///
/// `hwnd` must be a valid top-level window handle (guaranteed by the
/// `EnumWindows` callback contract).
unsafe fn visible_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS,
        &mut rect as *mut RECT as *mut _,
        std::mem::size_of::<RECT>() as u32,
    );
    if hr.is_ok() {
        return Some(rect);
    }
    // Fallback: classic window rect including the invisible border.
    if GetWindowRect(hwnd, &mut rect).is_ok() {
        return Some(rect);
    }
    None
}

/// Whether DWM considers the window cloaked (hidden by the shell, e.g. a UWP
/// app on another virtual desktop). Cloaked windows are visible to
/// `IsWindowVisible` yet not shown, so they must be filtered out.
///
/// # Safety
///
/// `hwnd` must be a valid window handle.
unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut _,
        std::mem::size_of::<u32>() as u32,
    );
    hr.is_ok() && cloaked != 0
}

/// `EnumWindows` callback: apply all visibility filters and record the visible
/// rectangle of each surviving window.
///
/// # Safety
///
/// `lparam` must point to a live [`ScanState`]; guaranteed by the single caller
/// [`enumerate_window_rects`], whose stack value outlives the synchronous
/// `EnumWindows` call.
unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let state = &mut *(lparam.0 as *mut ScanState);

    // Skip our own overlay windows.
    if state.skip.contains(&hwnd) {
        return TRUE;
    }

    // Must be visible and not minimized.
    if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
        return TRUE;
    }

    // Skip tool windows (floating palettes, shells that opt out of the taskbar).
    let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if ex_style & WS_EX_TOOLWINDOW.0 != 0 {
        return TRUE;
    }

    // Skip DWM-cloaked windows (off-desktop UWP apps, etc.).
    if is_cloaked(hwnd) {
        return TRUE;
    }

    if let Some(rect) = visible_rect(hwnd) {
        // Ignore degenerate/zero-area windows.
        if rect.right > rect.left && rect.bottom > rect.top {
            state.rects.push(rect_from_win(rect));
        }
    }

    TRUE
}

/// Enumerate the visible rectangles of all top-level application windows in
/// virtual-desktop physical pixels, skipping the overlay's own windows in
/// `skip`.
pub fn enumerate_window_rects(skip: &[HWND]) -> Vec<Rect> {
    let mut state = ScanState {
        skip: skip.to_vec(),
        rects: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut state as *mut ScanState as isize),
        );
    }
    state.rects
}

/// Map and clip virtual-desktop `rects` into `monitor`'s local coordinate space.
///
/// Each rectangle is translated by subtracting the monitor origin and clipped
/// to the monitor's `[0, width) x [0, height)` extent. Rectangles that do not
/// intersect the monitor are dropped, so the simulation only ever sees
/// obstacles relevant to its own display.
pub fn rects_for_monitor(rects: &[Rect], monitor: &MonitorInfo) -> Vec<Rect> {
    let ox = monitor.bounds.left;
    let oy = monitor.bounds.top;
    let w = monitor.width();
    let h = monitor.height();

    let mut out = Vec::with_capacity(rects.len());
    for r in rects {
        // Translate into monitor-local space.
        let left = r.left - ox;
        let top = r.top - oy;
        let right = r.right - ox;
        let bottom = r.bottom - oy;

        // Clip to the monitor extent.
        let cl = left.max(0);
        let ct = top.max(0);
        let cr = right.min(w);
        let cb = bottom.min(h);

        // Keep only rectangles with positive area after clipping.
        if cr > cl && cb > ct {
            out.push(Rect::new(cl, ct, cr, cb));
        }
    }
    out
}

/// Report whether `monitor` currently has a **maximized** foreground window
/// covering it, which is the app's cue to pause snow on that one monitor.
///
/// The check is deliberately scoped to a single monitor and kept to a couple of
/// cheap Win32 queries so it can run per frame:
///
/// 1. [`GetForegroundWindow`] gives the active top window. If there is none the
///    monitor is not covered.
/// 2. [`MonitorFromWindow`] with [`MONITOR_DEFAULTTONEAREST`] resolves which
///    display that window sits on; it must equal `monitor.handle`, otherwise
///    the foreground window belongs to a different monitor and this one keeps
///    snowing.
/// 3. The window counts as maximized when either [`IsZoomed`] is true or
///    [`GetWindowPlacement`] reports `showCmd == SW_SHOWMAXIMIZED`. Checking
///    both is robust across windows that report one but not the other.
///
/// Because the decision rides on the current foreground window, un-maximizing
/// or focusing a non-maximized window flips the result on the very next frame,
/// so a paused monitor resumes promptly without any extra bookkeeping.
///
/// # Safety
///
/// All `unsafe` Win32 calls are localized here behind this safe wrapper. The
/// handles are obtained from Win32 itself within the call, so no invalid handle
/// is ever dereferenced.
pub fn monitor_has_maximized_window(monitor: &MonitorInfo) -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return false;
        }

        // The foreground window must be on *this* monitor.
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon != monitor.handle {
            return false;
        }

        // Maximized if the OS zoom flag is set...
        if IsZoomed(hwnd).as_bool() {
            return true;
        }

        // ...or the placement explicitly reports a maximized show command.
        let mut placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if GetWindowPlacement(hwnd, &mut placement).is_ok() {
            return placement.showCmd == SW_SHOWMAXIMIZED.0 as u32;
        }

        false
    }
}
