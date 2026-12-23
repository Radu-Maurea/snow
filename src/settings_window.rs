//! The Slint settings window, shared by the Windows and macOS front ends.
//!
//! This module owns every use of Slint in the app. It builds the display
//! picker model from the real monitor bounds, seeds the controls from the
//! persisted [`config::Settings`], wires the window's callbacks, and hands the
//! chosen settings back to the engine when the user clicks Apply or OK.
//!
//! On macOS AppKit and Slint already share the main thread's event loop, so
//! [`crate::mac`] just calls [`create`] and shows the window. The rest of this
//! page is about Windows.
//!
//! # Threading (why this runs on its own thread)
//!
//! The app's main thread runs a single-threaded Win32 message loop (see
//! [`crate::app`]) with a `thread_local` control block that is **not** `Send`.
//! Slint also needs an event loop, and on Windows a Slint window must be
//! created and driven on the thread that runs its event loop. The two loops can
//! not share one thread without one starving the other.
//!
//! DECISION: when the user picks "Settings…" the owner window spawns ONE
//! dedicated `std::thread` that calls [`run`] here. That thread creates the
//! `SettingsWindow`, runs Slint's own event loop (`component.run()`), and on
//! Apply/OK sends the chosen [`config::Settings`] back to the main loop over an
//! `std::sync::mpsc` channel. Only the plain, `Send` `Settings` crosses the
//! thread boundary — no Slint object and no `HWND` ever does. The main frame
//! loop drains the channel with a non-blocking `try_recv()` once per iteration
//! and applies the change live (rebuild overlays for the selection, push the
//! new density into each field, update the pause scope), so the snow keeps
//! animating while the window is open and the existing frame pacing is never
//! blocked.
//!
//! A single-window guard lives in [`crate::app`] (an `Arc<AtomicBool>`): the
//! owner only spawns a thread when no settings window is already open, and this
//! module clears the flag when [`run`] returns.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use crate::config::{DisplaySelection, Intensity, PauseScope, Settings};

/// A monitor's pixel bounds in virtual-desktop space, in enumeration order.
///
/// A plain `Send` snapshot of the geometry the picker needs. The real
/// [`crate::monitor::MonitorInfo`] carries a non-`Send` `HMONITOR`, so it can
/// not cross the thread boundary into the settings thread; the main thread
/// copies just these bounds (via [`PreviewMonitor::from_bounds`]) before
/// spawning it.
#[derive(Clone, Copy, Debug)]
pub struct PreviewMonitor {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PreviewMonitor {
    /// Build a preview monitor from left/top/right/bottom pixel bounds.
    pub fn from_bounds(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    fn width(&self) -> i32 {
        self.right - self.left
    }

    fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

// The generated Slint types (`SettingsWindow`, `DisplayRect`, the `Theme`
// global) come from `ui/settings.slint` via `slint::include_modules!()` in
// `main.rs`. They are brought into scope through the crate root.
use crate::{DisplayRect, SettingsWindow};

use slint::{ComponentHandle, Model, ModelRc, VecModel};

/// Persist `settings`, surfacing a write failure instead of swallowing it.
///
/// `config::save` can fail on a read-only profile or a permissions problem. The
/// live apply still happens in memory (the `Settings` is sent over the channel
/// regardless), but without this the user would get no hint that the choice
/// won't survive a restart. The app already uses `MessageBoxW` for fatal
/// startup errors; a non-fatal save failure gets a proportionate, non-modal-to-
/// the-engine warning box shown from this settings thread (its own event loop),
/// plus an `OutputDebugStringW` line for logs. A successful save is silent.
#[cfg(windows)]
pub fn save_with_feedback(settings: &Settings) {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK, MB_TOPMOST};

    let Err(err) = crate::config::save(settings) else {
        return;
    };

    // Matches main.rs's fatal-error box style (HSTRING + MessageBoxW), but with
    // a warning icon and non-fatal wording: the session keeps running.
    let text = HSTRING::from(format!(
        "snow could not save your settings to %APPDATA%\\snow\\config.toml.\n\n\
         Your choices are applied for this session but will not be remembered \
         after you quit.\n\nReason: {err}"
    ));
    let caption = HSTRING::from("snow: settings not saved");
    unsafe {
        MessageBoxW(
            HWND::default(),
            &text,
            &caption,
            MB_OK | MB_ICONWARNING | MB_TOPMOST,
        );
    }
}

/// Persist `settings`, surfacing a write failure instead of swallowing it. The
/// notice is shown by the system, outside this process's event loop.
#[cfg(target_os = "macos")]
pub fn save_with_feedback(settings: &Settings) {
    use objc2_core_foundation::{
        kCFUserNotificationCautionAlertLevel, CFString, CFUserNotification,
    };

    let Err(err) = crate::config::save(settings) else {
        return;
    };
    let title = CFString::from_static_str("snow: settings not saved");
    let text = CFString::from_str(&format!(
        "Your choices are applied for this session but will not be remembered \
         after you quit.\n\nReason: {err}"
    ));
    CFUserNotification::display_notice(
        0.0,
        kCFUserNotificationCautionAlertLevel,
        None,
        None,
        None,
        Some(&title),
        Some(&text),
        None,
    );
}

/// Map an [`Intensity`] to the `0..3` the `.slint` intensity selector uses.
fn intensity_to_index(i: Intensity) -> i32 {
    match i {
        Intensity::Low => 0,
        Intensity::Medium => 1,
        Intensity::High => 2,
        Intensity::Max => 3,
    }
}

/// Map the `.slint` intensity index back to an [`Intensity`]. Out-of-range
/// values fall back to the default (Medium).
fn index_to_intensity(i: i32) -> Intensity {
    match i {
        0 => Intensity::Low,
        1 => Intensity::Medium,
        2 => Intensity::High,
        3 => Intensity::Max,
        _ => Intensity::default(),
    }
}

/// Map a [`PauseScope`] to the `0/1` the `.slint` pause-scope selector uses.
fn scope_to_index(s: PauseScope) -> i32 {
    match s {
        PauseScope::ThatDisplay => 0,
        PauseScope::AllDisplays => 1,
    }
}

/// Map the `.slint` pause-scope index back to a [`PauseScope`].
fn index_to_scope(i: i32) -> PauseScope {
    match i {
        1 => PauseScope::AllDisplays,
        _ => PauseScope::ThatDisplay,
    }
}

/// Lay the real monitor bounds out into normalized `0..1` preview rectangles,
/// preserving each monitor's relative position and size (Windows
/// Display-settings style).
///
/// The virtual-desktop bounding box of all monitors is computed, then every
/// monitor's rectangle is expressed as a fraction of that box. The longer axis
/// is centered so the arrangement sits in the middle of the preview area
/// regardless of its aspect ratio. `selected` is taken from the current
/// selection.
fn build_display_rects(
    monitors: &[PreviewMonitor],
    selection: &DisplaySelection,
) -> Vec<DisplayRect> {
    if monitors.is_empty() {
        return Vec::new();
    }

    // Virtual-desktop bounding box across every monitor.
    let min_x = monitors.iter().map(|m| m.left).min().unwrap();
    let min_y = monitors.iter().map(|m| m.top).min().unwrap();
    let max_x = monitors.iter().map(|m| m.right).max().unwrap();
    let max_y = monitors.iter().map(|m| m.bottom).max().unwrap();

    let span_x = (max_x - min_x).max(1) as f32;
    let span_y = (max_y - min_y).max(1) as f32;
    // Fit the arrangement into a centered square-ish region so a very wide or
    // very tall desktop still reads well; scale by the larger span and center
    // the smaller axis.
    let span = span_x.max(span_y);
    let off_x = (span - span_x) / 2.0;
    let off_y = (span - span_y) / 2.0;

    monitors
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let x = (m.left - min_x) as f32 + off_x;
            let y = (m.top - min_y) as f32 + off_y;
            let w = m.width() as f32;
            let h = m.height() as f32;
            DisplayRect {
                x: x / span,
                y: y / span,
                w: w / span,
                h: h / span,
                index: index as i32,
                selected: selection.is_selected(index),
            }
        })
        .collect()
}

/// Build a [`DisplaySelection`] from the per-display `selected` flags in the
/// model via [`DisplaySelection::from_selected_indices`], which collapses both
/// "all selected" and "none selected" to [`DisplaySelection::All`]. Collapsing
/// the all-selected case keeps the common selection persisting as "all" (so a
/// monitor added in a later session is covered); collapsing the empty case is
/// the empty-selection guard — deselecting every display can never leave the
/// app with zero overlays and no snow.
fn selection_from_model(displays: &VecModel<DisplayRect>) -> DisplaySelection {
    let count = displays.row_count();
    let selected: Vec<usize> = (0..count)
        .filter_map(|i| displays.row_data(i))
        .filter(|d| d.selected)
        .map(|d| d.index as usize)
        .collect();
    DisplaySelection::from_selected_indices(selected, count)
}

/// Toggle the `selected` flag of the display whose `index` matches, writing the
/// updated row back into the model so the picker redraws.
fn toggle_in_model(displays: &VecModel<DisplayRect>, index: i32) {
    for i in 0..displays.row_count() {
        if let Some(mut d) = displays.row_data(i) {
            if d.index == index {
                d.selected = !d.selected;
                displays.set_row_data(i, d);
                break;
            }
        }
    }
}

/// Set every display's `selected` flag to `true`.
fn select_all_in_model(displays: &VecModel<DisplayRect>) {
    for i in 0..displays.row_count() {
        if let Some(mut d) = displays.row_data(i) {
            if !d.selected {
                d.selected = true;
                displays.set_row_data(i, d);
            }
        }
    }
}

/// Read the current settings out of the window + display model.
fn settings_from_window(
    window: &SettingsWindow,
    displays: &VecModel<DisplayRect>,
    last_applied: &RefCell<Settings>,
) -> Settings {
    Settings {
        intensity: index_to_intensity(window.get_intensity()),
        displays: selection_from_model(displays),
        pause_scope: index_to_scope(window.get_pause_scope()),
        extras: last_applied.borrow().extras.clone(),
    }
}

/// Persist and live-apply `settings`, but only if they differ from what was
/// last applied.
///
/// Apply/OK used to save and send unconditionally, so repeatedly clicking Apply
/// rewrote `config.toml` and forced an overlay reconcile + window rescan every
/// time even when nothing had changed. This compares against `last_applied`
/// (seeded with the settings the engine is already running) and does nothing
/// when they match, so a redundant Apply/OK is a true no-op: no file write, no
/// channel send, hence no reconcile/rescan on the engine side.
fn commit_settings(settings: Settings, last_applied: &RefCell<Settings>, tx: &Sender<Settings>) {
    if *last_applied.borrow() == settings {
        return;
    }
    save_with_feedback(&settings);
    // Send even if the save failed: the choice still applies live this session.
    let _ = tx.send(settings.clone());
    *last_applied.borrow_mut() = settings;
}

/// Create and seed the settings window and wire its callbacks. The caller shows
/// it.
///
/// `monitors` is the current enumeration (its order defines the display
/// indices), `current` seeds the controls, and `tx` carries the chosen
/// [`Settings`] back to the engine on Apply/OK.
///
/// Returns `Err` only if the Slint window can not be created.
pub fn create(
    monitors: Vec<PreviewMonitor>,
    current: Settings,
    tx: Sender<Settings>,
) -> Result<SettingsWindow, slint::PlatformError> {
    let window = SettingsWindow::new()?;

    // Seed the simple selectors.
    window.set_intensity(intensity_to_index(current.intensity));
    window.set_pause_scope(scope_to_index(current.pause_scope));

    // Build the display picker model from the real monitor bounds and share it
    // (Rc) with the callbacks so they can read/toggle selection.
    let rects = build_display_rects(&monitors, &current.displays);
    let displays = Rc::new(VecModel::from(rects));
    window.set_displays(ModelRc::from(displays.clone()));

    // The last settings we persisted + sent to the engine, so Apply/OK can be a
    // no-op when nothing changed (no file rewrite, no overlay reconcile/rescan).
    // Seeded with `current` because that is exactly what the engine is already
    // running, so an immediate Apply with no edits does nothing.
    let last_applied: Rc<RefCell<Settings>> = Rc::new(RefCell::new(current.clone()));

    // toggle_display: flip one monitor's selection in the model.
    {
        let displays = displays.clone();
        window.on_toggle_display(move |index| toggle_in_model(&displays, index));
    }

    // select_all_displays: select every monitor.
    {
        let displays = displays.clone();
        window.on_select_all_displays(move || select_all_in_model(&displays));
    }

    // apply: persist + hand back the settings, but keep the window open. A
    // no-op when nothing changed since the last apply (see commit_settings).
    {
        let weak = window.as_weak();
        let displays = displays.clone();
        let tx = tx.clone();
        let last_applied = last_applied.clone();
        window.on_apply(move || {
            if let Some(window) = weak.upgrade() {
                let settings = settings_from_window(&window, &displays, &last_applied);
                commit_settings(settings, &last_applied, &tx);
            }
        });
    }

    // ok: persist + hand back (if changed), then close the window (ends the
    // event loop).
    {
        let weak = window.as_weak();
        let displays = displays.clone();
        let tx = tx.clone();
        let last_applied = last_applied.clone();
        window.on_ok(move || {
            if let Some(window) = weak.upgrade() {
                let settings = settings_from_window(&window, &displays, &last_applied);
                commit_settings(settings, &last_applied, &tx);
                let _ = window.hide();
            }
        });
    }

    // cancel: discard and close without sending anything.
    {
        let weak = window.as_weak();
        window.on_cancel(move || {
            if let Some(window) = weak.upgrade() {
                let _ = window.hide();
            }
        });
    }

    Ok(window)
}

/// Create the window (see [`create`]) and block in Slint's event loop on the
/// current thread until the user closes it (OK or Cancel). Called from the
/// dedicated thread the owner window spawns; see the module docs for why Slint
/// runs off the main Win32 thread.
///
/// The caller logs/ignores an error and clears the single-window guard
/// regardless.
#[cfg(windows)]
pub fn run(
    monitors: Vec<PreviewMonitor>,
    current: Settings,
    tx: Sender<Settings>,
) -> Result<(), slint::PlatformError> {
    create(monitors, current, tx)?.run()
}
