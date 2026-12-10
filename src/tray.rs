//! System tray icon with a toggle/quit menu (Win32).
//!
//! Adds a notification-area icon with [`Shell_NotifyIconW`] (`NIM_ADD`) owned
//! by a hidden window that receives the tray callback message
//! ([`TRAY_CALLBACK_MSG`]). On a click the owner shows a popup menu built with
//! [`CreatePopupMenu`] offering **Toggle snow** (checkable) and **Quit**;
//! [`handle_command`] maps the resulting `WM_COMMAND` ids onto the shared
//! running/paused flag and quit. The icon is removed with `NIM_DELETE` on
//! shutdown (also done by [`Tray`]'s [`Drop`]).
//!
//! # Efficiency
//!
//! The tray is entirely event-driven: it only does work when the user clicks
//! it. The owner window is a normal hidden window (no timer, no painting), so
//! it costs nothing while idle. All `unsafe` Win32 calls are localized here.
//
// Consumed by the app wiring in a later feature; unused until then.
#![allow(dead_code)]

use windows::core::Result;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, LoadIconW, SetForegroundWindow,
    TrackPopupMenu, HMENU, IDI_APPLICATION, MF_BYCOMMAND, MF_CHECKED, MF_STRING, MF_UNCHECKED,
    TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
};

/// The `WM_APP`-based message the tray icon posts to its owner window on mouse
/// interaction. The owner's window procedure watches for this id.
pub const TRAY_CALLBACK_MSG: u32 =
    windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

/// Tray icon id (unique within this app's single icon).
const TRAY_ICON_ID: u32 = 1;

/// `WM_COMMAND` id for the "Toggle snow" menu item.
pub const CMD_TOGGLE: u32 = 100;
/// `WM_COMMAND` id for the "Quit" menu item.
pub const CMD_QUIT: u32 = 101;

/// Owns the notification-area icon for its lifetime and removes it on drop.
pub struct Tray {
    /// The hidden owner window that receives [`TRAY_CALLBACK_MSG`].
    owner: HWND,
}

impl Tray {
    /// Add a tray icon owned by `owner` (a hidden window whose wndproc handles
    /// [`TRAY_CALLBACK_MSG`] and `WM_COMMAND`).
    pub fn new(owner: HWND) -> Result<Self> {
        unsafe {
            let hicon = LoadIconW(None, IDI_APPLICATION)?;
            let mut data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: owner,
                uID: TRAY_ICON_ID,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: TRAY_CALLBACK_MSG,
                hIcon: hicon,
                ..Default::default()
            };
            write_tip(&mut data.szTip, "snow - click to toggle or quit");
            Shell_NotifyIconW(NIM_ADD, &data).ok()?;
            Ok(Self { owner })
        }
    }

    /// Show the popup menu at the current cursor position. Call this from the
    /// owner's wndproc when it receives [`TRAY_CALLBACK_MSG`] with a click.
    ///
    /// `running` controls the check mark on the "Toggle snow" item. The chosen
    /// command id is delivered to the owner as a normal `WM_COMMAND`, handled by
    /// [`handle_command`].
    pub fn show_menu(&self, running: bool) {
        unsafe {
            let menu = match CreatePopupMenu() {
                Ok(m) => m,
                Err(_) => return,
            };
            let toggle_flags =
                MF_STRING | if running { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(
                menu,
                toggle_flags,
                CMD_TOGGLE as usize,
                windows::core::w!("Toggle snow"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                CMD_QUIT as usize,
                windows::core::w!("Quit"),
            );

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // Per the docs, the owner must be foreground for the menu to
            // dismiss correctly when the user clicks elsewhere.
            let _ = SetForegroundWindow(self.owner);
            let _ = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.owner,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }

    /// Remove the tray icon. Idempotent-friendly; also called by [`Drop`].
    pub fn remove(&self) {
        unsafe {
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.owner,
                uID: TRAY_ICON_ID,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.remove();
    }
}

/// Toggle a menu item's check state helper (used if the app keeps the menu
/// around). Checks or unchecks [`CMD_TOGGLE`] on `menu` based on `running`.
pub fn set_toggle_checked(menu: HMENU, running: bool) {
    unsafe {
        let flag = if running { MF_CHECKED } else { MF_UNCHECKED };
        let _ = windows::Win32::UI::WindowsAndMessaging::CheckMenuItem(
            menu,
            CMD_TOGGLE,
            (MF_BYCOMMAND | flag).0,
        );
    }
}

/// Outcome of a tray `WM_COMMAND`, returned to the app's wndproc so it can act
/// on the shared running flag / quit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    /// Flip the running/paused flag.
    Toggle,
    /// Quit the app (the caller should `PostQuitMessage`).
    Quit,
    /// Not a tray command id.
    Ignored,
}

/// Map a `WM_COMMAND` `wparam` low word onto a [`TrayCommand`].
pub fn handle_command(wparam: WPARAM) -> TrayCommand {
    match (wparam.0 & 0xFFFF) as u32 {
        CMD_TOGGLE => TrayCommand::Toggle,
        CMD_QUIT => TrayCommand::Quit,
        _ => TrayCommand::Ignored,
    }
}

/// Whether a tray callback `lparam` represents a click that should open the
/// menu (left or right button up). The tray posts the triggering mouse message
/// in the low word of `lparam`.
pub fn is_menu_click(lparam: LPARAM) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{WM_LBUTTONUP, WM_RBUTTONUP};
    let msg = (lparam.0 & 0xFFFF) as u32;
    msg == WM_LBUTTONUP || msg == WM_RBUTTONUP
}

/// Copy a short ASCII tip string into a fixed UTF-16 `szTip` buffer, leaving it
/// NUL-terminated.
fn write_tip(buf: &mut [u16], tip: &str) {
    let mut i = 0;
    for c in tip.encode_utf16() {
        if i + 1 >= buf.len() {
            break;
        }
        buf[i] = c;
        i += 1;
    }
    buf[i] = 0;
}
