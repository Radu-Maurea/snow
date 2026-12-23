//! Per-monitor layered overlay windows (Win32).
//!
//! Registers a window class once and creates exactly one overlay window per
//! monitor sized to that monitor's full bounds (see [`crate::monitor`]). Every
//! overlay carries the click-through, no-activate, always-on-top layered style
//! set required by the task:
//!
//! `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE |
//! WS_EX_TOPMOST`, with window style `WS_POPUP`.
//!
//! * `WS_EX_LAYERED` + per-pixel alpha (via [`crate::render`]) gives true
//!   transparency.
//! * `WS_EX_TRANSPARENT` makes the window click-through: mouse input falls
//!   through to the apps underneath, so they stay fully usable.
//! * `WS_EX_TOOLWINDOW` + `WS_EX_NOACTIVATE` keep the overlay out of the
//!   taskbar and the Alt-Tab list and stop it ever taking focus.
//! * `WS_EX_TOPMOST` keeps the snow above normal windows.
//!
//! Each window's per-window state ([`WindowState`]: its [`MonitorInfo`], its
//! [`SnowField`], and its [`Renderer`]) is stored via `SetWindowLongPtrW` under
//! `GWLP_USERDATA`, so the shared [`wndproc`] can recover it for any `HWND`.
//!
//! # Efficiency
//!
//! A single class is registered for all monitors. The window never activates or
//! repaints on its own (`WS_EX_NOACTIVATE`, no background brush); drawing is
//! driven externally by the app's frame tick so the overlay is idle whenever
//! the simulation is paused. On `WM_DISPLAYCHANGE` / `WM_DPICHANGED` the app is
//! asked to re-enumerate monitors and resize. All `unsafe` Win32 calls are
//! localized in this module.

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, LoadCursorW, RegisterClassW,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT,
    GWLP_USERDATA, HCURSOR, HICON, HMENU, HWND_TOPMOST, IDC_ARROW, SPI_SETWORKAREA, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOWNOACTIVATE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CREATE,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_NCDESTROY, WM_SETTINGCHANGE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::monitor::MonitorInfo;
use crate::render::Renderer;
use crate::scene::{Look, Scene};
use crate::sim::{Config, SnowField};

/// Class name for every overlay window (UTF-16, NUL-terminated).
const CLASS_NAME: PCWSTR = windows::core::w!("SnowOverlayWindow");

/// The exact extended style set the task requires for a click-through,
/// no-activate, always-on-top layered overlay.
pub const OVERLAY_EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    WS_EX_LAYERED.0
        | WS_EX_TRANSPARENT.0
        | WS_EX_TOOLWINDOW.0
        | WS_EX_NOACTIVATE.0
        | WS_EX_TOPMOST.0,
);

/// The window style for every overlay: a borderless popup.
pub const OVERLAY_STYLE: WINDOW_STYLE = WS_POPUP;

/// Per-window state owned by one overlay window and reachable from [`wndproc`]
/// through `GWLP_USERDATA`.
pub struct WindowState {
    /// The monitor this overlay covers.
    pub monitor: MonitorInfo,
    /// The snow simulation for this monitor (monitor-local pixels).
    pub field: SnowField,
    /// What else is in the sky.
    pub scene: Scene,
    /// The renderer bound to this window, created in `WM_CREATE`.
    pub renderer: Option<Renderer>,
    /// Set when the monitor layout changed and the app should re-enumerate.
    pub needs_rescan: bool,
    /// Whether the window is currently hidden (snow paused for this monitor).
    /// A layered window keeps showing its last frame until it is updated or
    /// hidden, so pausing must hide it or the snow freezes on screen.
    pub hidden: bool,
}

impl WindowState {
    /// Build the initial state for a monitor, sizing the field to the monitor's
    /// pixel bounds.
    fn new(monitor: MonitorInfo) -> Box<Self> {
        let mut field = SnowField::new(
            monitor.width() as f32,
            monitor.height() as f32,
            Config::default(),
        );
        field.set_floor(monitor.floor_y() as f32);
        Box::new(Self {
            monitor,
            field,
            scene: Scene::new(
                (monitor.width(), monitor.height()),
                monitor.scale,
                monitor.top_y(),
            ),
            renderer: None,
            needs_rescan: false,
            hidden: false,
        })
    }

    /// Show `look` from now on.
    pub fn set_look(&mut self, look: Look) {
        if self.scene.set_look(look) {
            self.field.set_config(look.sim_config());
            if let Some(renderer) = &mut self.renderer {
                renderer.set_ground(look.season.ground());
            }
        }
    }
}

/// Register the overlay window class. Idempotent-friendly: the caller should
/// invoke it once before creating windows. Returns an error only if class
/// registration fails for a reason other than "already registered".
pub fn register_class() -> Result<()> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let cursor: HCURSOR = LoadCursorW(None, IDC_ARROW)?;
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance.into(),
            hIcon: HICON::default(),
            hCursor: cursor,
            // No background brush: the layered window is fully owner-drawn with
            // per-pixel alpha, so painting a background would be wasted work.
            hbrBackground: HBRUSH::default(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // A zero atom means the class failed to register (e.g. already present
        // from a previous run in the same process); creation will surface any
        // real problem, so we do not hard-fail here.
        let _atom = RegisterClassW(&class);
        Ok(())
    }
}

/// Create one overlay window covering `monitor`'s full bounds, with the exact
/// click-through layered style set, positioned and sized to the monitor.
///
/// The returned `HWND` owns a heap [`WindowState`] via `GWLP_USERDATA`; call
/// [`destroy_overlay`] to tear it down (which frees that state).
pub fn create_overlay(monitor: MonitorInfo) -> Result<HWND> {
    let state = WindowState::new(monitor);
    // Hand ownership of the state to the window; reclaimed in WM_NCDESTROY.
    let state_ptr = Box::into_raw(state);

    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let hwnd = CreateWindowExW(
            OVERLAY_EX_STYLE,
            CLASS_NAME,
            windows::core::w!("snow"),
            OVERLAY_STYLE,
            // Real position/size are applied with SetWindowPos below.
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            HMENU::default(),
            hinstance,
            // Pass the state pointer through to WM_CREATE.
            Some(state_ptr as *const core::ffi::c_void),
        );

        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                // Creation failed: reclaim and drop the state we allocated.
                drop(Box::from_raw(state_ptr));
                return Err(e);
            }
        };

        // Size/position to the monitor bounds, always-on-top, never activating.
        position_to_monitor(hwnd, &monitor);
        Ok(hwnd)
    }
}

/// Resize an existing overlay in place to cover `monitor`, preserving the
/// accumulated snow. Used on a resolution/DPI change when the monitor topology
/// is otherwise unchanged, so piles are rescaled rather than dropped.
///
/// Repositions the window to the monitor bounds, rescales the [`SnowField`] via
/// [`SnowField::resize`] (which proportionally preserves piles), resizes the
/// [`Renderer`]'s backing surface, and updates the stored [`MonitorInfo`].
/// Returns `false` if the overlay has no attached state.
pub fn resize_overlay(hwnd: HWND, monitor: MonitorInfo) -> bool {
    let updated = unsafe {
        with_state(hwnd, |state| {
            state.monitor = monitor;
            state
                .field
                .resize(monitor.width() as f32, monitor.height() as f32);
            state.field.set_floor(monitor.floor_y() as f32);
            state.scene.resize(
                (monitor.width(), monitor.height()),
                monitor.scale,
                monitor.top_y(),
            );
            if let Some(renderer) = state.renderer.as_mut() {
                // Keep drawing with the old surface if the new one can't be
                // allocated; the next successful resize/frame recovers.
                let _ = renderer.resize(monitor.width(), monitor.height());
            }
            state.needs_rescan = false;
            // `position_to_monitor` below re-shows the window.
            state.hidden = false;
        })
        .is_some()
    };
    if updated {
        position_to_monitor(hwnd, &monitor);
    }
    updated
}

/// Move/resize `hwnd` to exactly cover `monitor`, topmost and without stealing
/// activation, and make it visible.
///
/// `SWP_SHOWWINDOW` is included so the overlay is actually shown: a layered
/// window that is never made visible accepts `UpdateLayeredWindow` but composites
/// nothing to the screen, so no snow appears. Because this runs from both
/// [`create_overlay`] and [`resize_overlay`], the window ends up visible on the
/// initial-create and resize-in-place paths alike. `SWP_NOACTIVATE` keeps the
/// overlay from stealing focus, and the click-through / no-activate extended
/// styles (`WS_EX_TRANSPARENT` / `WS_EX_NOACTIVATE`) are untouched, so showing
/// the window does not make it input-capturing or activatable.
pub fn position_to_monitor(hwnd: HWND, monitor: &MonitorInfo) {
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            monitor.bounds.left,
            monitor.bounds.top,
            monitor.width(),
            monitor.height(),
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// Show or hide an overlay. A no-op when it is already in the requested state.
///
/// `ShowWindow` sends messages to the overlay's window procedure synchronously,
/// so it is called here outside any [`with_state`] borrow.
pub fn set_visible(hwnd: HWND, visible: bool) {
    let changed = unsafe {
        with_state(hwnd, |state| {
            let changed = state.hidden == visible;
            state.hidden = !visible;
            changed
        })
    };
    if changed == Some(true) {
        unsafe {
            let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }
}

/// Destroy an overlay window. The heap [`WindowState`] is freed in
/// `WM_NCDESTROY`.
pub fn destroy_overlay(hwnd: HWND) {
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// Fetch the [`WindowState`] pointer stored under `GWLP_USERDATA`.
///
/// # Safety
///
/// The returned pointer, if non-null, points at the `Box`-allocated state that
/// lives until `WM_NCDESTROY`. Callers must not outlive the window.
unsafe fn state_ptr(hwnd: HWND) -> *mut WindowState {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState
}

/// Borrow the [`WindowState`] attached to `hwnd`, if any.
///
/// Returns `None` before `WM_CREATE` has run or after `WM_NCDESTROY` has freed
/// the state. The app's frame loop uses this to advance and render each
/// overlay's field.
///
/// # Safety
///
/// `hwnd` must be a live overlay window created by [`create_overlay`], and the
/// returned borrow must not outlive the current message-loop turn (no other
/// code mutates the state concurrently; the app is single-threaded).
pub unsafe fn with_state<R>(hwnd: HWND, f: impl FnOnce(&mut WindowState) -> R) -> Option<R> {
    state_ptr(hwnd).as_mut().map(f)
}

/// Shared window procedure for every overlay window.
///
/// * `WM_CREATE` stores the per-window state and creates the [`Renderer`].
/// * `WM_DISPLAYCHANGE` / `WM_DPICHANGED` flag a monitor re-enumeration so the
///   app can resize/reposition the overlay.
/// * `WM_NCDESTROY` reclaims and drops the heap state.
///
/// # Safety
///
/// Called by the OS with a valid `hwnd`. The `GWLP_USERDATA` slot holds a
/// pointer created in [`create_overlay`] / `WM_CREATE` and valid until
/// `WM_NCDESTROY`.
extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_CREATE => {
                // Recover the state pointer from CREATESTRUCTW.lpCreateParams
                // and stash it under GWLP_USERDATA.
                let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
                if !cs.is_null() {
                    let state_raw = (*cs).lpCreateParams as *mut WindowState;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_raw as isize);
                    if let Some(state) = state_raw.as_mut() {
                        // Create the renderer bound to this window.
                        if let Ok(r) =
                            Renderer::new(hwnd, state.monitor.width(), state.monitor.height())
                        {
                            state.renderer = Some(r);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                if let Some(state) = state_ptr(hwnd).as_mut() {
                    state.needs_rescan = true;
                }
                LRESULT(0)
            }
            // The taskbar moved, resized, or toggled auto-hide: re-read the
            // work area so snow keeps resting on the taskbar's top edge.
            WM_SETTINGCHANGE if wparam.0 == SPI_SETWORKAREA.0 as usize => {
                if let Some(state) = state_ptr(hwnd).as_mut() {
                    state.needs_rescan = true;
                }
                LRESULT(0)
            }
            WM_DESTROY => LRESULT(0),
            WM_NCDESTROY => {
                // Reclaim and drop the heap state; clear the slot first.
                let raw = state_ptr(hwnd);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !raw.is_null() {
                    drop(Box::from_raw(raw));
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
