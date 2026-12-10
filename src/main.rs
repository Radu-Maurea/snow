//! snow - an efficient Windows 11 desktop snow overlay.
//!
//! One transparent, click-through, always-on-top layered window per monitor.
//! Snow falls from the top of each display, gathers on the tops of open
//! windows, and scatters when the cursor moves through it. A system tray icon
//! toggles the effect and quits.
//!
//! The Win32-calling modules are `cfg(windows)` gated; the physics and
//! geometry modules are platform-independent and unit-tested on any host.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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
    // Real entry point is wired up in a later feature.
}

#[cfg(not(windows))]
fn main() {
    // The overlay only runs on Windows. On other hosts this binary exists
    // purely so the platform-independent logic can be compiled and tested.
}
