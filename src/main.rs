//! snow - an efficient Windows 11 desktop snow overlay.
//!
//! One transparent, click-through, always-on-top layered window per monitor.
//! Snow falls from the top of each display, gathers on the tops of open
//! windows, and scatters when the cursor moves through it. A system tray icon
//! toggles the effect and quits.
//!
//! The Win32-calling modules are `cfg(windows)` gated; the physics and
//! geometry modules are platform-independent and unit-tested on any host.
// Build as a GUI (windowed) app on Windows so no console window flashes up and
// the process has no attached console. Keyed to the Windows target, not to
// `debug_assertions`: the overlay is a windowed app in every Windows build
// (debug or release), and the attribute is a no-op on non-Windows hosts.
#![cfg_attr(windows, windows_subsystem = "windows")]

// Platform-independent modules (compile on every target).
mod geom;
mod sim;

// Win32-backed modules (type-checked via cross `cargo check`, only built on Windows).
#[cfg(windows)]
mod app;
#[cfg(windows)]
mod monitor;
#[cfg(windows)]
mod overlay;
#[cfg(windows)]
mod render;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod windows_scan;

#[cfg(windows)]
fn main() {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    unsafe {
        // Declare per-monitor-v2 DPI awareness BEFORE creating any window so
        // monitor bounds and overlay sizes are reported in true physical
        // pixels and WM_DPICHANGED is delivered on moves between displays.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        // Initialize COM for the process (harmless for the GDI renderer, and
        // required if a Direct2D/DirectComposition backend is swapped in).
        // Ignore RPC_E_CHANGED_MODE / S_FALSE: already-initialized is fine.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    if let Err(e) = app::run() {
        // Under `windows_subsystem = "windows"` there is no attached console,
        // so `eprintln!` would vanish and the app would just disappear on a
        // setup failure. Show the error in a message box so first-run problems
        // (class registration, owner window, tray) are diagnosable on the
        // target machine.
        let text = HSTRING::from(format!("snow: fatal error\n\n{e}"));
        let caption = HSTRING::from("snow");
        unsafe {
            MessageBoxW(HWND::default(), &text, &caption, MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    // The overlay only runs on Windows. On other hosts this binary exists
    // purely so the platform-independent logic can be compiled and tested.
}
