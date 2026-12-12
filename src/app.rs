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
//! Window-rect re-enumeration (the obstacle scan feeding snow accumulation on
//! window tops) is throttled to [`RESCAN_INTERVAL`] rather than running per
//! frame, and the cached rects are reused between scans.
//!
//! On `WM_DISPLAYCHANGE` / `WM_DPICHANGED` the overlay set is rebuilt from a
//! fresh monitor enumeration. The tray's **Quit** tears everything down
//! cleanly: overlays destroyed, icon removed, loop exited.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetMessageW,
    MsgWaitForMultipleObjects, PeekMessageW, PostQuitMessage, RegisterClassW, TranslateMessage,
    HMENU, HWND_MESSAGE, MSG, PM_REMOVE, QS_ALLINPUT, WINDOW_EX_STYLE, WM_APP, WM_COMMAND,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_QUIT, WNDCLASSW, WS_OVERLAPPED,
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

/// How often the top-level window rectangles are re-enumerated for collision.
/// A few times per second keeps accumulation responsive to moved/closed windows
/// without scanning every frame.
const RESCAN_INTERVAL: Duration = Duration::from_millis(300);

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

/// Minimum shift (Manhattan distance of a window's top-left corner, in
/// virtual-desktop pixels) between two rescans for the move to count as a drag
/// worth dispersing snow over. Comfortably above sub-pixel jitter and the
/// one-or-two-pixel nudges a window can report while idle, so the gentle
/// dispersal only fires on a real move.
const MOVE_DISPERSE_THRESHOLD: i32 = 8;

/// A private message the overlay windows have no reason to send; posted to the
/// tray owner only as a wake-up. (Reserved for future use.)
#[allow(dead_code)]
const WM_APP_WAKE: u32 = WM_APP + 2;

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
    let mut last_frame = Instant::now();
    let mut next_frame = Instant::now();
    let mut last_scan = Instant::now() - RESCAN_INTERVAL; // force a scan on frame 1.
    // Cached obstacle rects in virtual-desktop pixels, reused between scans.
    let mut cached_rects: Vec<crate::geom::Rect> = Vec::new();
    // Rects whose window moved on the most recent rescan (virtual-desktop
    // pixels). Consumed once by the next frame's dispersal pass, then cleared.
    let mut moved_rects: Vec<crate::geom::Rect> = Vec::new();

    loop {
        if control(|c| c.quit) {
            break;
        }

        let running = control(|c| c.running);

        if !running {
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
            wait_for_message_or_timeout(wait);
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
            cached_rects.clear();
            moved_rects.clear();
        }

        // Re-running check: the tray may have paused us while pumping.
        if !control(|c| c.running) {
            continue;
        }

        let frame_now = Instant::now();
        let dt = (frame_now - last_frame).as_secs_f32().min(0.1);
        last_frame = frame_now;

        // Throttled obstacle rescan (a few times per second), reusing the cache
        // in between. On each scan, compare the fresh rects against the
        // previous scan's cache to spot windows that were dragged, so the next
        // frame can lightly disperse the snow resting on them (point 5).
        if frame_now - last_scan >= RESCAN_INTERVAL {
            let fresh = windows_scan::enumerate_window_rects(overlays);
            moved_rects =
                crate::geom::moved_rects(&cached_rects, &fresh, MOVE_DISPERSE_THRESHOLD);
            cached_rects = fresh;
            last_scan = frame_now;
        }

        // Current cursor position in virtual-desktop pixels.
        let cursor = current_cursor();

        // Advance + render each monitor's field. A monitor whose foreground
        // window is maximized is paused individually (point 4): its field is
        // not stepped and its overlay presents nothing, while other monitors
        // keep animating.
        for &hwnd in overlays.iter() {
            unsafe {
                overlay::with_state(hwnd, |state| {
                    let paused = windows_scan::monitor_has_maximized_window(&state.monitor);
                    advance_and_render(state, &cached_rects, &moved_rects, cursor, dt, paused);
                });
            }
        }

        // The move-dispersal impulse is one-shot per scan; clear it so it is
        // applied exactly once and not re-sprayed every frame until the next
        // rescan.
        moved_rects.clear();

        next_frame = frame_now + FRAME_BUDGET;
    }
}

/// Simulate one step for a single overlay and present it.
///
/// `cached_rects` and `moved_rects` are both in virtual-desktop pixels and are
/// mapped into this monitor's local space here. `moved_rects` lists the windows
/// that shifted on the most recent rescan; each is dispersed once with a gentle
/// strength so settled snow drifts loose when a window is dragged (point 5).
///
/// When `paused` is true the monitor's foreground window is maximized over it
/// (point 4): the field is neither stepped nor dispersed and the overlay
/// presents nothing, so that one display goes idle while the others keep
/// snowing. The monitor resumes on the first frame `paused` is false again.
fn advance_and_render(
    state: &mut overlay::WindowState,
    cached_rects: &[crate::geom::Rect],
    moved_rects: &[crate::geom::Rect],
    cursor: Option<POINT>,
    dt: f32,
    paused: bool,
) {
    // Per-monitor pause: a maximized window covers this display, so skip all
    // simulation and presentation work for it. Returning early (rather than
    // presenting a blank frame) leaves the last composited image in place while
    // costing nothing, and the loop re-queries the maximized state next frame
    // so resume latency is a single frame.
    if paused {
        return;
    }

    let monitor = state.monitor;

    // Map the cached virtual-desktop rects into this monitor's local space and
    // feed them as obstacles (snow piles on window tops).
    let local = windows_scan::rects_for_monitor(cached_rects, &monitor);
    state.field.set_obstacles(local);

    // Lightly disperse snow around any window that moved since the last scan,
    // mapping each moved rect into this monitor's local space first.
    if !moved_rects.is_empty() {
        let strength = state.field.dispersal_strength();
        for region in windows_scan::rects_for_monitor(moved_rects, &monitor) {
            state.field.disperse_region(region, strength);
        }
    }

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

/// Sleep until either a window message arrives or `timeout` elapses, whichever
/// comes first. This is the core idle mechanism while snowing: the thread is
/// parked by the OS for the whole wait instead of spinning.
fn wait_for_message_or_timeout(timeout: Duration) {
    let ms = timeout.as_millis().min(u32::MAX as u128) as u32;
    unsafe {
        // Returns when input is available or the timeout expires; we then pump
        // whatever arrived via PeekMessage in `pump_messages`.
        let _ = MsgWaitForMultipleObjects(None, false, ms, QS_ALLINPUT);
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
/// (toggle / quit), display changes, and destruction.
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
            // A display or DPI change on the owner: the overlays also receive
            // these, but forwarding here ensures the loop wakes even if no
            // overlay currently exists.
            WM_DISPLAYCHANGE | WM_DPICHANGED => LRESULT(0),
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}
