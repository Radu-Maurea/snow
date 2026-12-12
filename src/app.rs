//! Application wiring: the timing/idle loop tying the subsystems together.
//!
//! [`run`] is the real entry point (called from `main` after DPI awareness is
//! set). It enumerates every monitor, creates one layered overlay window plus a
//! [`SnowField`] and [`Renderer`] per monitor (all owned by the overlay's
//! `WindowState`), adds a tray icon, and then runs an efficient message/render
//! loop.
//!
//! # Efficiency model
//!
//! The loop never busy-waits:
//!
//! * **While snowing** it paces frames at [`TARGET_FPS`] by blocking in
//!   [`MsgWaitForMultipleObjects`] with a timeout equal to the time remaining
//!   until the next frame deadline. The process sleeps between frames and wakes
//!   either when a message arrives or when the frame is due, so steady-state
//!   CPU is just the per-frame simulate + rasterize cost.
//! * **While paused** (tray toggle off) nothing animates, so the loop blocks in
//!   [`GetMessage`] with no timeout and the process goes fully idle (~0% CPU)
//!   until the user interacts with the tray.
//!
//! The full top-level window scan runs every [`RESCAN_INTERVAL`]. Between
//! scans the known windows' rectangles are re-read every frame, which is cheap
//! and keeps the snow in step with a window being dragged.
//!
//! On `WM_DISPLAYCHANGE` / `WM_DPICHANGED` the overlay set is rebuilt from a
//! fresh monitor enumeration. The tray's **Quit** tears everything down
//! cleanly: overlays destroyed, icon removed, loop exited.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE,
    TIMER_ALL_ACCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetMessageW,
    MsgWaitForMultipleObjects, PeekMessageW, PostQuitMessage, RegisterClassW, TranslateMessage,
    HMENU, HWND_MESSAGE, MSG, PM_REMOVE, QS_ALLINPUT, WINDOW_EX_STYLE, WM_COMMAND,
    WM_DESTROY, WM_QUIT, WNDCLASSW, WS_OVERLAPPED,
};

use crate::geom::Vec2;
use crate::monitor::enumerate_monitors;
use crate::overlay;
use crate::tray::{self, Tray, TrayCommand, TRAY_CALLBACK_MSG};
use crate::windows_scan;

/// Target frame rate while snow is animating. 60 FPS gives smooth motion; the
/// loop sleeps the remainder of each 16.6 ms slice, so the cost is bounded.
const TARGET_FPS: u32 = 60;

/// Per-frame budget derived from [`TARGET_FPS`].
const FRAME_BUDGET: Duration = Duration::from_nanos(1_000_000_000 / TARGET_FPS as u64);

/// How often all top-level windows are re-enumerated, picking up newly opened
/// windows and z-order changes. Positions of known windows are refreshed every
/// frame regardless.
const RESCAN_INTERVAL: Duration = Duration::from_millis(200);

/// Cursor influence radius in pixels: snow within this distance of the pointer
/// is scattered. Kept small so the pointer only disturbs snow it is actually
/// near (you have to be close to a pile to disperse it), rather than flinging
/// snow loose merely from passing near the bar it sits on.
const CURSOR_RADIUS: f32 = 35.0;

/// Outward push strength applied to scattered snow (pixels/second at center).
/// Gentle on purpose: the cursor should nudge nearby snow into a soft local
/// disperse, not launch it across the screen. Paired with the gravity in
/// `sim::step`, which now arcs any upward-pushed flake back down instead of
/// letting it rise forever.
const CURSOR_STRENGTH: f32 = 75.0;

/// Shared control state reachable from the tray owner's window procedure.
///
/// The app is single-threaded (one UI thread owns every window and the message
/// loop), so a thread-local `RefCell` is a simpler and cheaper substitute for
/// an atomic/shared pointer while remaining sound.
struct AppControl {
    /// Whether snow is currently animating. Toggled by the tray.
    running: bool,
    /// Set by the tray **Quit** command; the loop checks it and exits.
    quit: bool,
    /// The live tray handle, needed to show the popup menu on a tray click.
    tray: Option<Tray>,
}

thread_local! {
    static CONTROL: RefCell<AppControl> = const { RefCell::new(AppControl {
        running: true,
        quit: false,
        tray: None,
    }) };
}

/// Class name for the hidden tray owner / message window.
const OWNER_CLASS: windows::core::PCWSTR = windows::core::w!("SnowAppOwnerWindow");

/// Run the overlay application. Returns when the user quits or on a fatal
/// Win32 error during setup.
pub fn run() -> Result<()> {
    overlay::register_class()?;
    register_owner_class()?;

    // Hidden message-only owner window: hosts the tray icon and receives the
    // tray callback plus menu `WM_COMMAND`s. It never draws and has no timer.
    let owner = create_owner_window()?;

    // One overlay (+ field + renderer) per monitor.
    let mut overlays = create_overlays();

    // Tray icon owned by the hidden window; stored in the thread-local so the
    // owner wndproc can pop its menu.
    let tray = Tray::new(owner)?;
    CONTROL.with(|c| c.borrow_mut().tray = Some(tray));

    run_loop(&mut overlays);

    // Clean shutdown: destroy overlays and drop the tray (removes its icon).
    for &hwnd in &overlays {
        overlay::destroy_overlay(hwnd);
    }
    CONTROL.with(|c| c.borrow_mut().tray = None);
    Ok(())
}

/// Create one overlay window per enumerated monitor. Failures to create an
/// individual overlay are skipped so a single bad display does not abort the
/// whole app.
fn create_overlays() -> Vec<HWND> {
    enumerate_monitors()
        .into_iter()
        .filter_map(|m| overlay::create_overlay(m).ok())
        .collect()
}

/// The efficient message/render loop.
///
/// * Paused -> block in [`GetMessage`] (idle, ~0% CPU).
/// * Snowing -> pace frames with [`MsgWaitForMultipleObjects`], sleeping until
///   either a message arrives or the next frame is due.
fn run_loop(overlays: &mut Vec<HWND>) {
    let timer = FrameTimer::new();
    let mut last_frame = Instant::now();
    let mut next_frame = Instant::now();
    let mut last_scan = Instant::now() - RESCAN_INTERVAL; // force a scan on frame 1.
    // Known top-level windows (virtual-desktop pixels), frontmost first.
    let mut windows: Vec<(HWND, crate::geom::Rect)> = Vec::new();

    loop {
        if control(|c| c.quit) {
            break;
        }

        let running = control(|c| c.running);

        if !running {
            // Hide every overlay: a layered window keeps showing its last frame,
            // so without this the snow would freeze on screen. Idempotent, so
            // overlays recreated by a display change while paused get hidden on
            // the next pass.
            for &hwnd in overlays.iter() {
                overlay::set_visible(hwnd, false);
            }
            // Fully idle: block until a message (tray interaction / display
            // change) wakes us. No rendering happens while paused.
            if !block_on_message() {
                break; // WM_QUIT
            }
            // After waking we may need to rebuild overlays or resume; loop.
            if drain_and_check_rebuild(overlays) {
                rebuild_overlays(overlays);
            }
            // Reset timing so resume does not jump with a huge dt.
            last_frame = Instant::now();
            next_frame = Instant::now();
            continue;
        }

        // --- Snowing: pace to the next frame deadline, sleeping meanwhile. ---
        let now = Instant::now();
        if now < next_frame {
            let wait = next_frame - now;
            // Wake on any input/message OR when the frame is due.
            timer.wait_for_message_or_timeout(wait);
        }

        // Pump all pending messages without blocking.
        if !pump_messages() {
            break; // WM_QUIT
        }
        if control(|c| c.quit) {
            break;
        }

        // Rebuild overlays if a display/DPI change was flagged by any overlay.
        if drain_and_check_rebuild(overlays) {
            rebuild_overlays(overlays);
            last_scan = Instant::now() - RESCAN_INTERVAL;
            windows.clear();
        }

        // Re-running check: the tray may have paused us while pumping.
        if !control(|c| c.running) {
            continue;
        }

        let frame_now = Instant::now();
        let dt = (frame_now - last_frame).as_secs_f32().min(0.1);
        last_frame = frame_now;

        // Full window scan a few times per second; otherwise just re-read the
        // known windows' positions so dragged windows are tracked every frame.
        if frame_now - last_scan >= RESCAN_INTERVAL {
            windows = windows_scan::enumerate_windows(overlays);
            last_scan = frame_now;
        } else {
            windows_scan::refresh_windows(&mut windows);
        }

        // Current cursor position in virtual-desktop pixels.
        let cursor = current_cursor();

        // Advance + render each monitor's field. A monitor whose foreground
        // window is maximized or fullscreen is paused individually: its field
        // is not stepped and its overlay is hidden, while other monitors keep
        // animating. The overlay is shown again only after a fresh frame has
        // been presented, so it never flashes stale snow.
        for &hwnd in overlays.iter() {
            let monitor = unsafe { overlay::with_state(hwnd, |state| state.monitor) };
            let Some(monitor) = monitor else { continue };
            if windows_scan::monitor_is_covered(&monitor) {
                overlay::set_visible(hwnd, false);
                continue;
            }
            unsafe {
                overlay::with_state(hwnd, |state| {
                    advance_and_render(state, &windows, cursor, dt);
                });
            }
            overlay::set_visible(hwnd, true);
        }

        next_frame = frame_now + FRAME_BUDGET;
    }
}

/// Simulate one step for a single overlay and present it.
///
/// `windows` is in virtual-desktop pixels, frontmost first, and is mapped into
/// this monitor's local space here.
fn advance_and_render(
    state: &mut overlay::WindowState,
    windows: &[(HWND, crate::geom::Rect)],
    cursor: Option<POINT>,
    dt: f32,
) {
    let monitor = state.monitor;

    // Hand the field this monitor's windows. Each window's snow follows it;
    // a resized, closed or minimized window shakes its snow off.
    state
        .field
        .set_windows(&windows_scan::windows_for_monitor(windows, &monitor));

    // Convert the cursor into monitor-local coords and scatter nearby snow.
    if let Some(pt) = cursor {
        let lx = (pt.x - monitor.bounds.left) as f32;
        let ly = (pt.y - monitor.bounds.top) as f32;
        if lx >= 0.0 && ly >= 0.0 && lx <= monitor.width() as f32 && ly <= monitor.height() as f32 {
            state
                .field
                .apply_cursor(Vec2::new(lx, ly), CURSOR_RADIUS, CURSOR_STRENGTH);
        }
    }

    state.field.step(dt);

    if let Some(renderer) = state.renderer.as_mut() {
        renderer.begin_frame();
        renderer.draw(&state.field);
        let _ = renderer.end_frame(monitor.bounds.left, monitor.bounds.top);
    }
}

/// Reconcile the overlays with a fresh monitor enumeration after a
/// resolution / DPI / topology change.
///
/// When the monitor set still lines up with the existing overlays (same count,
/// same monitor handles in order) each overlay is resized in place via
/// [`overlay::resize_overlay`], which rescales its [`SnowField`] and renderer
/// surface so accumulated snow is preserved across a resolution or DPI change.
/// Only when the topology actually changed (a display added/removed, or handles
/// reordered) does it fall back to a full teardown and recreate.
fn rebuild_overlays(overlays: &mut Vec<HWND>) {
    let monitors = enumerate_monitors();

    if can_resize_in_place(overlays, &monitors) {
        for (&hwnd, &monitor) in overlays.iter().zip(monitors.iter()) {
            overlay::resize_overlay(hwnd, monitor);
        }
        return;
    }

    // Topology changed: tear everything down and recreate from scratch.
    for &hwnd in overlays.iter() {
        overlay::destroy_overlay(hwnd);
    }
    overlays.clear();
    *overlays = monitors
        .into_iter()
        .filter_map(|m| overlay::create_overlay(m).ok())
        .collect();
}

/// True when every existing overlay maps one-to-one, in order, to a monitor in
/// the fresh enumeration (same count and same `HMONITOR` handles). In that case
/// the overlays can be resized in place instead of rebuilt, preserving piles.
fn can_resize_in_place(overlays: &[HWND], monitors: &[crate::monitor::MonitorInfo]) -> bool {
    if overlays.len() != monitors.len() || overlays.is_empty() {
        return false;
    }
    overlays.iter().zip(monitors.iter()).all(|(&hwnd, monitor)| {
        unsafe {
            overlay::with_state(hwnd, |state| state.monitor.handle == monitor.handle)
        }
        .unwrap_or(false)
    })
}

/// Check every overlay's `needs_rescan` flag (set by its wndproc on
/// `WM_DISPLAYCHANGE` / `WM_DPICHANGED`), clearing it. Returns true if any
/// overlay asked for a rebuild.
fn drain_and_check_rebuild(overlays: &[HWND]) -> bool {
    let mut rebuild = false;
    for &hwnd in overlays {
        unsafe {
            overlay::with_state(hwnd, |state| {
                if state.needs_rescan {
                    state.needs_rescan = false;
                    rebuild = true;
                }
            });
        }
    }
    rebuild
}

/// Read the current cursor position in virtual-desktop pixels.
fn current_cursor() -> Option<POINT> {
    let mut pt = POINT::default();
    unsafe {
        if GetCursorPos(&mut pt).is_ok() {
            Some(pt)
        } else {
            None
        }
    }
}

/// Access the thread-local control block.
fn control<R>(f: impl FnOnce(&AppControl) -> R) -> R {
    CONTROL.with(|c| f(&c.borrow()))
}

/// Block in `GetMessage` until a message arrives and dispatch it. Returns
/// `false` if `WM_QUIT` was received.
fn block_on_message() -> bool {
    let mut msg = MSG::default();
    unsafe {
        let r = GetMessageW(&mut msg, None, 0, 0);
        if r.0 <= 0 {
            // 0 = WM_QUIT, -1 = error; either way stop.
            return false;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    true
}

/// Frame pacing timer.
///
/// A plain wait timeout is rounded up to the system timer tick (15.6 ms by
/// default), so asking for the 16.7 ms left in a 60 FPS frame often sleeps
/// 31 ms and the animation stutters between 60 and 30 FPS. A high-resolution
/// waitable timer wakes on time without raising the system-wide timer
/// resolution. On Windows versions without one, it falls back to the timeout.
struct FrameTimer(Option<HANDLE>);

impl FrameTimer {
    fn new() -> Self {
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        };
        Self(timer.ok())
    }

    /// Sleep until either a window message arrives or `timeout` elapses,
    /// whichever comes first. The thread is parked by the OS for the whole
    /// wait instead of spinning; messages are then pumped by `pump_messages`.
    fn wait_for_message_or_timeout(&self, timeout: Duration) {
        unsafe {
            if let Some(timer) = self.0 {
                // Negative due time = relative, in 100 ns units.
                let due = -((timeout.as_nanos() / 100).min(i64::MAX as u128) as i64);
                if SetWaitableTimer(timer, &due, 0, None, None, false).is_ok() {
                    let _ = MsgWaitForMultipleObjects(Some(&[timer]), false, INFINITE, QS_ALLINPUT);
                    return;
                }
            }
            let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
            let _ = MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
        }
    }
}

impl Drop for FrameTimer {
    fn drop(&mut self) {
        if let Some(timer) = self.0 {
            unsafe {
                let _ = CloseHandle(timer);
            }
        }
    }
}

/// Drain and dispatch every pending message without blocking. Returns `false`
/// if `WM_QUIT` was seen.
fn pump_messages() -> bool {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return false;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    true
}

/// Register the hidden owner window class.
fn register_owner_class() -> Result<()> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(owner_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: OWNER_CLASS,
            ..Default::default()
        };
        let _ = RegisterClassW(&class);
    }
    Ok(())
}

/// Create the hidden message-only owner window that hosts the tray icon.
fn create_owner_window() -> Result<HWND> {
    unsafe {
        let hinstance = GetModuleHandleW(None)?;
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            OWNER_CLASS,
            windows::core::w!("snow"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            // Message-only window: never visible, only receives messages.
            HWND_MESSAGE,
            HMENU::default(),
            hinstance,
            None,
        )?;
        Ok(hwnd)
    }
}

/// Window procedure for the hidden tray owner window.
///
/// Handles the tray callback (open the popup menu), the menu `WM_COMMAND`s
/// (toggle / quit), and destruction.
extern "system" fn owner_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            TRAY_CALLBACK_MSG => {
                if tray::is_menu_click(lparam) {
                    let running = control(|c| c.running);
                    CONTROL.with(|c| {
                        if let Some(t) = c.borrow().tray.as_ref() {
                            t.show_menu(running);
                        }
                    });
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                match tray::handle_command(wparam) {
                    TrayCommand::Toggle => {
                        CONTROL.with(|c| {
                            let mut c = c.borrow_mut();
                            c.running = !c.running;
                        });
                    }
                    TrayCommand::Quit => {
                        CONTROL.with(|c| c.borrow_mut().quit = true);
                        PostQuitMessage(0);
                    }
                    TrayCommand::Ignored => {}
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
