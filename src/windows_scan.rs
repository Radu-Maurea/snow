//! Top-level window enumeration (Win32).
//!
//! [`enumerate_windows`] walks every top-level window with [`EnumWindows`] and
//! keeps only real application windows: visible, non-minimized, non-cloaked,
//! not tool windows and not the desktop. For each it uses the DWM extended
//! frame bounds ([`DWMWA_EXTENDED_FRAME_BOUNDS`]) for an accurate visible
//! rectangle, falling back to [`GetWindowRect`]. The overlay's own windows are
//! excluded by passing their `HWND`s in. [`refresh_windows`] cheaply re-reads
//! the rectangles of already-known windows between full scans.
//!
//! Rectangles are in **virtual-desktop physical pixels**, in z-order (frontmost
//! first). [`windows_for_monitor`] maps them into a monitor's local coordinate
//! space for the platform-independent simulation.
//!
//! # Efficiency
//!
//! Enumeration allocates a small `Vec` and performs a handful of cheap Win32
//! queries per window. The app runs it a few times per second and, in between,
//! [`refresh_windows`] re-reads only the known windows each frame, so a dragged
//! window is tracked smoothly without a full scan per frame. All `unsafe` calls
//! are localized here.

use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    IsIconic, IsWindowVisible, IsZoomed, GWL_EXSTYLE, SW_SHOWMAXIMIZED, WINDOWPLACEMENT,
    WS_EX_TOOLWINDOW,
};

use crate::geom::Rect;
use crate::monitor::MonitorInfo;
use crate::sim::Window;

/// Convert a Win32 [`RECT`] to a platform-independent [`geom::Rect`].
fn rect_from_win(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

/// State carried through the `EnumWindows` callback: the overlay windows to
/// skip and the rectangles gathered so far.
struct ScanState {
    skip: Vec<HWND>,
    windows: Vec<(HWND, Rect)>,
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
/// [`enumerate_windows`], whose stack value outlives the synchronous
/// `EnumWindows` call.
/// Whether `hwnd` is one of the shell's desktop windows (`Progman`, which hosts
/// the icons, or a `WorkerW` behind it). Both cover the full monitor.
unsafe fn is_desktop_window(hwnd: HWND) -> bool {
    let mut buf = [0u16; 16];
    let len = GetClassNameW(hwnd, &mut buf);
    if len <= 0 {
        return false;
    }
    let class = String::from_utf16_lossy(&buf[..len as usize]);
    class == "Progman" || class == "WorkerW"
}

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

    // Skip the desktop itself: its windows span the whole monitor, so treating
    // them as a surface would put a "window top" at the top of the screen.
    if is_desktop_window(hwnd) {
        return TRUE;
    }

    if let Some(rect) = visible_rect(hwnd) {
        // Ignore degenerate/zero-area windows.
        if rect.right > rect.left && rect.bottom > rect.top {
            state.windows.push((hwnd, rect_from_win(rect)));
        }
    }

    TRUE
}

/// Enumerate all visible top-level application windows with their rectangles
/// in virtual-desktop physical pixels, skipping the overlay's own windows in
/// `skip`. The list is in z-order, frontmost first (the order `EnumWindows`
/// reports).
pub fn enumerate_windows(skip: &[HWND]) -> Vec<(HWND, Rect)> {
    let mut state = ScanState {
        skip: skip.to_vec(),
        windows: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut state as *mut ScanState as isize),
        );
    }
    state.windows
}

/// Re-read the rectangle of every window in `windows`, dropping any that have
/// since been closed, hidden, minimized or cloaked. Much cheaper than a full
/// [`enumerate_windows`], so it runs every frame and keeps snow in step with a
/// window being dragged. It does not discover new windows or z-order changes;
/// the periodic full scan does.
pub fn refresh_windows(windows: &mut Vec<(HWND, Rect)>) {
    windows.retain_mut(|(hwnd, rect)| unsafe {
        if !IsWindowVisible(*hwnd).as_bool() || IsIconic(*hwnd).as_bool() || is_cloaked(*hwnd) {
            return false;
        }
        match visible_rect(*hwnd) {
            Some(r) if r.right > r.left && r.bottom > r.top => {
                *rect = rect_from_win(r);
                true
            }
            _ => false,
        }
    });
}

/// The windows that overlap `monitor`, translated into its local coordinate
/// space, in the same front-to-back order. Rectangles are not clipped to the
/// monitor, so a window dragged partly off-screen keeps its real size (and its
/// snow).
pub fn windows_for_monitor(windows: &[(HWND, Rect)], monitor: &MonitorInfo) -> Vec<Window> {
    let (ox, oy) = (monitor.bounds.left, monitor.bounds.top);
    let (w, h) = (monitor.width(), monitor.height());
    windows
        .iter()
        .map(|(hwnd, r)| Window {
            id: hwnd.0 as usize as u64,
            rect: Rect::new(r.left - ox, r.top - oy, r.right - ox, r.bottom - oy),
        })
        .filter(|win| {
            let r = win.rect;
            r.right > 0 && r.left < w && r.bottom > 0 && r.top < h
        })
        .collect()
}

/// Report whether `monitor` currently has a **maximized or fullscreen**
/// foreground window covering it, which is the app's cue to pause snow on that
/// one monitor.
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
/// 3. The window counts when [`IsZoomed`] is true, when [`GetWindowPlacement`]
///    reports `showCmd == SW_SHOWMAXIMIZED`, or when its rectangle covers the
///    whole monitor. The last case catches borderless fullscreen games and
///    video players, which are not "maximized" as far as Windows is concerned.
///    The desktop's own full-monitor windows are excluded, so clicking the
///    desktop does not pause the snow.
///
/// Because the decision rides on the current foreground window, restoring or
/// focusing a smaller window flips the result on the very next frame,
/// so a paused monitor resumes promptly without any extra bookkeeping.
///
/// # Safety
///
/// All `unsafe` Win32 calls are localized here behind this safe wrapper. The
/// handles are obtained from Win32 itself within the call, so no invalid handle
/// is ever dereferenced.
pub fn monitor_is_covered(monitor: &MonitorInfo) -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() || is_desktop_window(hwnd) {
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
        if GetWindowPlacement(hwnd, &mut placement).is_ok()
            && placement.showCmd == SW_SHOWMAXIMIZED.0 as u32
        {
            return true;
        }

        // ...or it is a borderless window filling the whole monitor.
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok() {
            let b = monitor.bounds;
            return rect.left <= b.left
                && rect.top <= b.top
                && rect.right >= b.right
                && rect.bottom >= b.bottom;
        }

        false
    }
}
