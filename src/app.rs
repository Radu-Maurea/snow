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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::System::SystemInformation::GetLocalTime;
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

use crate::config::{self, Extras, PauseScope, Settings};
use crate::geom::Vec2;
use crate::monitor::enumerate_monitors;
use crate::overlay;
use crate::scene::{Clock, Look};
use crate::season;
use crate::tray::{self, Tray, TrayCommand, TRAY_CALLBACK_MSG};
use crate::windows_scan;

/// Target frame rate while snow is animating. 60 FPS gives smooth motion; the
/// loop sleeps the remainder of each 16.6 ms slice, so the cost is bounded.
const TARGET_FPS: u32 = 60;

/// Per-frame budget derived from [`TARGET_FPS`]: snow, or moving windows. What
/// else there is may need less, see [`crate::scene::Scene::frame`].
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
    /// Which overlays to pause when a display is covered by a fullscreen app.
    /// Seeded from the persisted settings at startup and updated live when the
    /// user applies a new choice in the settings window.
    pause_scope: PauseScope,
    /// The settings the engine is currently running: seeded from the persisted
    /// config at startup and replaced whenever the settings window applies a
    /// change. The frame loop reads the display selection out of this when a
    /// display topology change (`WM_DISPLAYCHANGE`) forces an overlay rebuild,
    /// so the rebuild re-derives the selection against the fresh monitor
    /// enumeration instead of snowing on every display. Keeping it here (rather
    /// than only in the picker's snapshot) is what makes index-based selection
    /// robust to re-enumeration: the single source of truth is re-evaluated
    /// against the live monitor order on every rebuild. See `reconcile_overlays`
    /// and `rebuild_overlays`.
    settings: Settings,
    /// Sender the owner wndproc clones into the spawned settings thread; the
    /// thread sends the chosen [`Settings`] back here on Apply/OK and the main
    /// loop drains it with `try_recv`. `None` until `run` wires the channel.
    settings_tx: Option<Sender<Settings>>,
    /// Single-window guard: `true` while a settings window is open, so a second
    /// "Settings…" click is ignored. Shared with the spawned thread, which
    /// clears it when its event loop returns. An `Arc<AtomicBool>` (not a plain
    /// `bool`) because it is read/written from both the UI thread and the
    /// settings thread.
    settings_open: Arc<AtomicBool>,
}

thread_local! {
    static CONTROL: RefCell<AppControl> = RefCell::new(AppControl {
        running: true,
        quit: false,
        tray: None,
        pause_scope: PauseScope::ThatDisplay,
        settings: Settings::default(),
        settings_tx: None,
        settings_open: Arc::new(AtomicBool::new(false)),
    });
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

    // Load the persisted settings (or Default on first run: Medium / All /
    // ThatDisplay — today's visible behavior). These seed the overlays, the
    // per-field density and the pause scope below. Normalize the display
    // selection against the live monitor count so a stale/empty selection whose
    // indices are all gone collapses to All instead of leaving the app with no
    // overlays (the empty-selection guard, holding across restarts).
    let settings = {
        let loaded = config::load();
        let monitor_count = enumerate_monitors().len();
        loaded.normalized(monitor_count)
    };

    // The settings window runs on its own thread and sends the chosen Settings
    // back over this channel; the main loop drains the receiver each iteration.
    // See `settings_window` for why Slint runs off the Win32 thread.
    let (settings_tx, settings_rx) = std::sync::mpsc::channel::<Settings>();
    CONTROL.with(|c| {
        let mut c = c.borrow_mut();
        c.pause_scope = settings.pause_scope;
        c.settings = settings.clone();
        c.settings_tx = Some(settings_tx);
    });

    // One overlay (+ field + renderer) per SELECTED monitor, each field seeded
    // with the configured intensity (density).
    let mut overlays = create_overlays(&settings);

    // Tray icon owned by the hidden window; stored in the thread-local so the
    // owner wndproc can pop its menu.
    let tray = Tray::new(owner)?;
    CONTROL.with(|c| c.borrow_mut().tray = Some(tray));

    run_loop(&mut overlays, &settings_rx);

    // Clean shutdown: destroy overlays and drop the tray (removes its icon).
    for &hwnd in &overlays {
        overlay::destroy_overlay(hwnd);
    }
    CONTROL.with(|c| c.borrow_mut().tray = None);
    Ok(())
}

/// Create one overlay window per **selected** monitor, seeding each field with
/// the intensity from `settings`. Failures to create an individual overlay are
/// skipped so a single bad display does not abort the whole app.
///
/// Selection is by enumeration index (the order [`enumerate_monitors`]
/// returns), matching [`config::DisplaySelection`]: with the default
/// [`config::DisplaySelection::All`] every monitor gets an overlay, as today.
fn create_overlays(settings: &Settings) -> Vec<HWND> {
    let look = look(settings);
    let monitors = enumerate_monitors();
    settings
        .displays
        .selected_indices(monitors.len())
        .into_iter()
        .filter_map(|index| overlay::create_overlay(monitors[index]).ok())
        .inspect(|&hwnd| {
            // Seed the field's density/config from the chosen intensity. The
            // overlay creates its field at Config::default(); push the
            // configured one so startup honors the persisted intensity.
            unsafe {
                overlay::with_state(hwnd, |state| state.set_look(look));
            }
        })
        .collect()
}

/// Drain every [`Settings`] the settings thread has sent and apply the most
/// recent one live. Returns `true` if a rebuild of the overlay set happened
/// (the caller then forces a fresh window scan).
///
/// Live application has three parts, matching the three settings fields:
///
/// * **Intensity** — push what the settings show into every remaining
///   overlay's [`SnowField`] via [`overlay::with_state`] +
///   [`crate::sim::SnowField::set_config`]; the density change takes effect on
///   the next step.
/// * **Display selection** — reconcile the overlay set so only selected
///   monitors have an overlay: destroy overlays for now-unselected displays,
///   create them for newly-selected ones, leave the rest in place (preserving
///   their piles).
/// * **Pause scope** — store it in `CONTROL`; the frame loop's pause decision
///   reads it through [`config::overlays_hidden`].
fn apply_pending_settings(overlays: &mut Vec<HWND>, settings_rx: &Receiver<Settings>) -> bool {
    // Coalesce: if several arrived, only the newest matters.
    let mut latest = None;
    while let Ok(s) = settings_rx.try_recv() {
        latest = Some(s);
    }
    let Some(mut settings) = latest else {
        return false;
    };
    // The settings window does not know what was chosen in the menu since it
    // was opened, and has saved what it does know.
    let extras = control(|c| c.settings.extras.clone());
    if settings.extras != extras {
        settings.extras = extras;
        crate::settings_window::save_with_feedback(&settings);
    }

    // Store the new settings (pause scope + the full settings the frame loop
    // and any later display-change rebuild read back).
    CONTROL.with(|c| {
        let mut c = c.borrow_mut();
        c.pause_scope = settings.pause_scope;
        c.settings = settings.clone();
    });

    // Display selection: rebuild the overlay set for the new selection.
    let rebuilt = reconcile_overlays(overlays, &settings);

    // Intensity: push the new density into every (remaining) field.
    let look = look(&settings);
    for &hwnd in overlays.iter() {
        unsafe {
            overlay::with_state(hwnd, |state| state.set_look(look));
        }
    }

    rebuilt
}

/// Reconcile the live overlay set with `settings.displays`: keep overlays for
/// still-selected monitors, destroy those for deselected monitors, and create
/// overlays for newly-selected monitors. Returns `true` if any overlay was
/// created or destroyed.
///
/// Selection is by enumeration index. An overlay is matched to its monitor
/// index by comparing its stored `HMONITOR` against a fresh enumeration, so the
/// mapping stays correct even if the enumeration order is stable across the
/// session (the documented identity model).
fn reconcile_overlays(overlays: &mut Vec<HWND>, settings: &Settings) -> bool {
    let monitors = enumerate_monitors();
    let selected: Vec<bool> = (0..monitors.len())
        .map(|i| settings.displays.is_selected(i))
        .collect();

    // Which monitor handles currently have an overlay.
    let have: Vec<windows::Win32::Graphics::Gdi::HMONITOR> = overlays
        .iter()
        .filter_map(|&hwnd| unsafe { overlay::with_state(hwnd, |s| s.monitor.handle) })
        .collect();

    let mut changed = false;
    let look = look(settings);

    // Destroy overlays whose monitor is no longer selected (or vanished).
    overlays.retain(|&hwnd| {
        let keep = unsafe {
            overlay::with_state(hwnd, |state| {
                monitors
                    .iter()
                    .position(|m| m.handle == state.monitor.handle)
                    .is_some_and(|idx| selected[idx])
            })
        }
        .unwrap_or(false);
        if !keep {
            overlay::destroy_overlay(hwnd);
            changed = true;
        }
        keep
    });

    // Create overlays for newly-selected monitors that have none yet.
    for (idx, &monitor) in monitors.iter().enumerate() {
        if !selected[idx] || have.contains(&monitor.handle) {
            continue;
        }
        if let Ok(hwnd) = overlay::create_overlay(monitor) {
            unsafe {
                overlay::with_state(hwnd, |state| state.set_look(look));
            }
            overlays.push(hwnd);
            changed = true;
        }
    }

    changed
}

/// The efficient message/render loop.
///
/// * Paused -> block in [`GetMessage`] (idle, ~0% CPU).
/// * Snowing -> pace frames with [`MsgWaitForMultipleObjects`], sleeping until
///   either a message arrives or the next frame is due.
fn run_loop(overlays: &mut Vec<HWND>, settings_rx: &Receiver<Settings>) {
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

        // Drain any settings the settings-window thread sent since last frame
        // and apply them live. Non-blocking, so it never stalls the pacing.
        if apply_pending_settings(overlays, settings_rx) {
            last_scan = Instant::now() - RESCAN_INTERVAL;
            windows.clear();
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
        let before = windows.clone();
        if frame_now - last_scan >= RESCAN_INTERVAL {
            windows = windows_scan::enumerate_windows(overlays);
            last_scan = frame_now;
            // The date, the hour or the choices in the menu may have changed.
            let look = control(|c| look(&c.settings));
            for &hwnd in overlays.iter() {
                unsafe {
                    overlay::with_state(hwnd, |state| state.set_look(look));
                }
            }
        } else {
            windows_scan::refresh_windows(&mut windows);
        }
        let windows_move = windows != before;

        // Current cursor position in virtual-desktop pixels.
        let cursor = current_cursor();

        // Decide which overlays to pause this frame. First read each monitor's
        // "covered by a fullscreen app" flag, then fold in the pause scope:
        // under the default `ThatDisplay` only covered displays pause (today's
        // behavior); under `AllDisplays` every overlay pauses when ANY display
        // is covered. The pure decision lives in `config::overlays_hidden` and
        // is host-tested.
        let scope = control(|c| c.pause_scope);
        let covered: Vec<bool> = overlays
            .iter()
            .map(|&hwnd| {
                unsafe { overlay::with_state(hwnd, |state| state.monitor) }
                    .map(|monitor| windows_scan::monitor_is_covered(&monitor))
                    .unwrap_or(false)
            })
            .collect();
        let hidden = config::overlays_hidden(scope, &covered);

        // Advance + render each visible monitor's field; hide the paused ones.
        // A hidden overlay's field is not stepped, so it freezes exactly where
        // it was and resumes seamlessly. The overlay is shown again only after
        // a fresh frame has been presented, so it never flashes stale snow.
        let mut budget = None;
        for (&hwnd, &hide) in overlays.iter().zip(hidden.iter()) {
            if hide {
                overlay::set_visible(hwnd, false);
                continue;
            }
            let enough = unsafe {
                overlay::with_state(hwnd, |state| {
                    advance_and_render(state, &windows, cursor, dt);
                    // Falling snow and scattered bits need every frame.
                    match state.field.active_count() {
                        0 => state.scene.frame(),
                        _ => FRAME_BUDGET,
                    }
                })
            };
            budget = budget.into_iter().chain(enough).min();
            overlay::set_visible(hwnd, true);
        }

        let budget = budget.filter(|_| !windows_move);
        next_frame = frame_now + budget.unwrap_or(FRAME_BUDGET);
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
    state.scene.advance(dt);

    if let Some(renderer) = state.renderer.as_mut() {
        renderer.draw(&state.field, &state.scene, monitor.floor_y());
        let _ = renderer.end_frame(monitor.bounds.left, monitor.bounds.top);
    }
}

/// Reconcile the overlays with a fresh monitor enumeration after a
/// resolution / DPI / topology change, honoring the current display selection.
///
/// The display selection is index-based against the monitor enumeration order,
/// so a topology change (a display added/removed/reordered) is exactly when the
/// indices could map onto different monitors. This path therefore re-derives
/// everything from the persisted [`Settings`] in `CONTROL` against the FRESH
/// enumeration: it never assumes the order held since the settings window was
/// opened. That is what keeps index-based selection coherent across
/// re-enumeration — the single source of truth (the stored `Settings`) is
/// re-evaluated here.
///
/// When the monitor set still lines up with the existing overlays (same count,
/// same handles in order, and selection unchanged) each overlay is resized in
/// place via [`overlay::resize_overlay`], preserving accumulated snow across a
/// resolution or DPI change. Otherwise it falls back to [`reconcile_overlays`],
/// which creates overlays only for currently-selected monitors and destroys the
/// rest, preserving the piles of overlays that survive.
fn rebuild_overlays(overlays: &mut Vec<HWND>) {
    let settings = control(|c| c.settings.clone());
    let monitors = enumerate_monitors();

    if can_resize_in_place(overlays, &monitors, &settings) {
        for (&hwnd, &monitor) in overlays.iter().zip(monitors.iter()) {
            overlay::resize_overlay(hwnd, monitor);
        }
        return;
    }

    // Topology changed (or the count/selection no longer lines up): reconcile
    // against the fresh enumeration so only selected monitors keep an overlay.
    // reconcile_overlays destroys unselected/vanished overlays and creates
    // newly-selected ones, re-deriving the selection from the stored Settings.
    reconcile_overlays(overlays, &settings);
}

/// True when the overlays can be resized in place instead of rebuilt: every
/// existing overlay maps one-to-one, in order, to a monitor in the fresh
/// enumeration (same count and same `HMONITOR` handles) AND the current
/// selection still covers exactly those monitors. The selection check matters
/// because a resize-in-place would otherwise leave an overlay on a monitor the
/// user has since deselected (or miss a newly-selected one), so when selection
/// and the live monitor set do not agree we fall back to the reconcile path.
fn can_resize_in_place(
    overlays: &[HWND],
    monitors: &[crate::monitor::MonitorInfo],
    settings: &Settings,
) -> bool {
    if overlays.len() != monitors.len() || overlays.is_empty() {
        return false;
    }
    // Every monitor must be selected (so the one-to-one overlay set is exactly
    // the selection); if any is unselected, reconcile instead.
    if (0..monitors.len()).any(|i| !settings.displays.is_selected(i)) {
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

/// What `settings` show now.
fn look(settings: &Settings) -> Look {
    let now = unsafe { GetLocalTime() };
    Look::new(
        settings,
        &Clock {
            year: now.wYear.into(),
            month: now.wMonth.into(),
            day: now.wDay.into(),
            hour: now.wHour.into(),
            orthodox: orthodox_country(),
        },
    )
}

/// Whether the user lives where Easter follows the Orthodox calendar.
fn orthodox_country() -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    *KNOWN.get_or_init(|| {
        // LOCALE_NAME_MAX_LENGTH, with the zero at the end.
        let mut name = [0; 85];
        let length = unsafe { GetUserDefaultLocaleName(&mut name) }.max(1) as usize - 1;
        season::orthodox(&String::from_utf16_lossy(&name[..length]))
    })
}

/// Change what comes with the season, and keep it for the next start.
fn change_extras(change: impl FnOnce(&mut Extras)) {
    let settings = CONTROL.with(|c| {
        let settings = &mut c.borrow_mut().settings;
        change(&mut settings.extras);
        settings.clone()
    });
    // May show a message box, so nothing is borrowed any more.
    crate::settings_window::save_with_feedback(&settings);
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

/// Open the settings window on a dedicated thread, unless one is already open.
///
/// Called from the owner wndproc on the "Settings…" tray command, i.e. on the
/// main UI thread. It snapshots the data the window needs (the current monitor
/// enumeration and the persisted [`Settings`]), clones the `Settings` sender,
/// sets the single-window guard, and spawns ONE `std::thread` that runs the
/// Slint event loop in [`crate::settings_window::run`]. Only `Send` data
/// crosses the boundary — [`MonitorInfo`] is `Copy`/`Send`, `Settings` is
/// `Send`, and the `Sender`/`Arc` are `Send`; no Slint object or `HWND` does.
/// The spawned thread clears the guard when its event loop returns.
fn open_settings_window() {
    // Grab the guard + a Sender. If a window is already open, do nothing.
    let (guard, tx) = CONTROL.with(|c| {
        let c = c.borrow();
        (c.settings_open.clone(), c.settings_tx.clone())
    });
    let Some(tx) = tx else { return };
    // Atomically claim the "open" slot; bail if another window holds it.
    if guard
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    // Snapshot the inputs on this thread. MonitorInfo holds a non-Send
    // HMONITOR, so copy just the pixel bounds (Send) into PreviewMonitor; the
    // picker only needs each monitor's relative position/size.
    let monitors: Vec<crate::settings_window::PreviewMonitor> = enumerate_monitors()
        .iter()
        .map(|m| {
            crate::settings_window::PreviewMonitor::from_bounds(
                m.bounds.left,
                m.bounds.top,
                m.bounds.right,
                m.bounds.bottom,
            )
        })
        .collect();
    // Seed the picker from what the engine is actually running (the stored,
    // already-normalized settings), not a fresh re-read of disk. This keeps the
    // picker, the live state, and the settings thread's "last applied" baseline
    // in agreement, so opening settings and clicking Apply with no edits is a
    // true no-op. Normalize again against this snapshot's monitor count for
    // safety.
    let current = control(|c| c.settings.clone()).normalized(monitors.len());

    std::thread::spawn(move || {
        // Runs Slint's own event loop; it does not touch CONTROL or any HWND.
        // Errors (window creation / loop start) are non-fatal to the app.
        let _ = crate::settings_window::run(monitors, current, tx);
        // Event loop returned (OK / Cancel / window closed): free the slot so
        // the next "Settings…" click can open a fresh window.
        guard.store(false, Ordering::SeqCst);
    });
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
                    let (running, extras) =
                        control(|c| (c.running, c.settings.extras.clone()));
                    CONTROL.with(|c| {
                        if let Some(t) = c.borrow().tray.as_ref() {
                            t.show_menu(running, &extras);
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
                    TrayCommand::Settings => {
                        open_settings_window();
                    }
                    TrayCommand::Quit => {
                        CONTROL.with(|c| c.borrow_mut().quit = true);
                        PostQuitMessage(0);
                    }
                    TrayCommand::Season(i) => {
                        change_extras(|e| e.season = season::CHOICES[i].2.into());
                    }
                    TrayCommand::Lights => change_extras(|e| e.lights = !e.lights),
                    TrayCommand::Visitors => change_extras(|e| e.visitors = !e.visitors),
                    TrayCommand::Rain => change_extras(|e| e.rain = !e.rain),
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
