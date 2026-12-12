//! Shared identifier for the embedded application icon.
//!
//! The snowflake artwork ships as a multi-resolution `assets/icon.ico` that
//! `build.rs` embeds into `snow.exe` through `embed-resource` and the resource
//! script `assets/app.rc`. That script declares the icon under this numeric
//! id (`1 ICON "icon.ico"`), so Explorer, the taskbar, and Alt-Tab pick it up
//! as the application icon (the lowest resource id wins).
//!
//! The system tray loads the *same* embedded resource via [`ICON_RESOURCE_ID`]
//! (see `src/tray.rs`), so the exe icon and the tray icon are literally one
//! resource. Keeping the id in a single place is what guarantees they stay in
//! sync: change it here and in `assets/app.rc` together, nowhere else.

/// Resource id of the embedded snowflake icon.
///
/// Must match the id in `assets/app.rc`. Used by `tray.rs` with `LoadIconW` on
/// the module instance (`MAKEINTRESOURCE` form) so the tray shows the embedded
/// exe icon rather than a stock Win32 icon.
pub(crate) const ICON_RESOURCE_ID: u16 = 1;
