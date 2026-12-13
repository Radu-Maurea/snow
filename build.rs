//! Build script: embed the snowflake icon into `snow.exe`.
//!
//! `embed-resource` compiles `assets/app.rc` (which references the committed
//! `assets/icon.ico`) and links the resulting resource into the binary, so the
//! application icon is shown by Explorer, the taskbar, and Alt-Tab. The system
//! tray loads the same embedded resource at runtime via `ICON_RESOURCE_ID`
//! (see `src/tray.rs`), keeping the exe icon and the tray icon identical.
//!
//! The `.rc` path is relative to this manifest directory, and the `ICON` path
//! inside the `.rc` is relative to the `.rc` file, so `icon.ico` resolves to
//! `assets/icon.ico`. On the cross `x86_64-pc-windows-gnu` target the resource
//! is compiled with `llvm-windres`; on non-Windows targets the call is a no-op.
//!
//! This script also compiles the Slint settings UI (`ui/settings.slint`) into
//! the binary via `slint-build`. The generated Rust is included at compile
//! time with `slint::include_modules!()` (see `src/main.rs`), so the settings
//! screen ships inside the one native binary with no extra runtime dependency.
fn main() {
    // Bind the result: `compile` is `#[must_use]`. A failure here only means
    // the embedded icon is missing; the build still proceeds (the tray has a
    // documented LoadImageW fallback), so we do not abort the build on it.
    let _ = embed_resource::compile("assets/app.rc", embed_resource::NONE);

    // Compile the Slint settings UI. Unlike the icon, a broken .slint is a
    // genuine build error (the generated types would be missing), so abort.
    slint_build::compile("ui/settings.slint").expect("slint settings UI must compile");
}
