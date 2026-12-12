# snow

An efficient Windows 11 desktop snow overlay written in Rust.

`snow` paints falling snow over your desktop. Flakes drift down from the top of
every display, pass behind your open windows, gather on the windows' top edges
and on the top of the taskbar, and scatter out of the way when you move the mouse through them. The
overlay is transparent, click-through, and always on top, so your apps stay
fully usable underneath. A system tray icon toggles the snow on and off or quits
the app.

It is built for low resource use: the process sleeps between frames while
snowing and goes fully idle (near 0% CPU) when paused.

## Features

- **Snow falls from the top** of each display and drifts with a gentle wind.
- **Snow falls behind your windows.** Falling flakes are hidden wherever a
  window covers them, so they disappear behind a window's top edge and come out
  below it, coming to rest on the top edge of the taskbar (or the bottom of the
  screen when the taskbar is elsewhere or auto-hidden).
- **Snow gathers on top of windows.** A thin layer builds up on the visible
  part of each window's top edge. Drag a window and its snow rides along;
  resize, minimize or close it and the snow shakes off.
- **Cursor scatters snow.** Moving the pointer deflects nearby falling flakes
  and knocks settled piles loose, so you can push the snow around.
- **System tray toggle and quit.** A notification-area icon offers *Toggle
  snow* (pause/resume) and *Quit*.
- **One DPI-aware overlay per monitor.** Every attached display gets its own
  layered window sized to its exact bounds. The process declares
  `PER_MONITOR_AWARE_V2` DPI awareness so sizes are in true physical pixels and
  mixed-DPI setups render correctly.

## Build (Windows)

Prerequisites: a stable Rust toolchain with the default
`x86_64-pc-windows-msvc` target (the default on Windows; nothing extra to add).

From the crate root:

```
cargo build --release
```

The optimized binary is written to:

```
target\release\snow.exe
```

## Run

Double-click `snow.exe`, or launch it from a terminal:

```
target\release\snow.exe
```

Snow starts immediately on every display. Click the tray icon to open the menu:
*Toggle snow* pauses or resumes the effect, *Quit* removes the icon and exits.
Every Windows build sets `windows_subsystem = "windows"` so no console window
appears (debug or release). Fatal startup errors are reported with a message
box rather than written to a console, which does not exist for a windowed app.

## Icon

`snow` ships with its own application icon: an original six-armed hexagonal
snowflake drawn in white and ice-blue on a transparent background. The artwork
is our own (hand-authored in `assets/icon.svg`), so there are no third-party
intellectual-property concerns. The same icon is used in two places and they
are literally one embedded resource: the `.exe` icon that Explorer, the
taskbar, and Alt-Tab show, and the system-tray icon.

### Regenerating the icon

The committed `assets/icon.ico` is a multi-resolution icon (16, 32, 48, and
256 px, each with transparency) rasterized from `assets/icon.svg`. It is a
checked-in artifact, not produced by the normal `cargo build`. A small
host-run generator in `tools/icongen` rebuilds it:

```
cd tools/icongen
cargo run
```

The generator rasterizes the SVG with the `resvg` + `ico` crates rather than a
system tool, because the build host has no SVG rasterizer installed (no
rsvg-convert, ImageMagick, or Inkscape). Those rasterizer dependencies live
only in `tools/icongen` and are deliberately kept out of the `snow` crate's
dependency graph, so they do not affect the overlay binary.

### How the icon is embedded

- `build.rs` calls `embed-resource` (a `[build-dependencies]` entry) to compile
  the resource script `assets/app.rc` and link it into `snow.exe`. On the cross
  `x86_64-pc-windows-gnu` target the resource is compiled with `llvm-windres`.
- `assets/app.rc` references the icon by a numeric id: `1 ICON "icon.ico"`. The
  lowest resource id becomes the application icon, so this is what Explorer, the
  taskbar, and Alt-Tab display.
- That id is kept in one place, `ICON_RESOURCE_ID` in `src/icon.rs`, which must
  match the id in `assets/app.rc`. `src/tray.rs` loads the *same* embedded
  resource at runtime with `LoadIconW` on the module instance
  (`GetModuleHandleW(None)`), so the tray icon and the exe icon are a single
  resource rather than two copies.
- A documented runtime fallback exists in `src/tray.rs`: if the embedded
  resource were ever unavailable, the tray could load `assets/icon.ico`
  directly via `LoadImageW(None, w!("assets/icon.ico"), IMAGE_ICON, 0, 0,
  LR_LOADFROMFILE | LR_DEFAULTSIZE)`. The embedded path is preferred because it
  keeps the exe and tray icon identical and does not depend on a file next to
  the binary.

## Efficiency design

Keeping steady-state CPU low was a primary goal, addressed on four fronts:

1. **GDI layered-window per-pixel alpha path.** Each overlay is a
   `WS_EX_LAYERED | WS_EX_TRANSPARENT` window. The renderer owns one reusable
   top-down 32-bit BGRA DIB section, clears it, rasterizes the flakes and piles
   with premultiplied alpha, and presents the whole buffer with a single
   `UpdateLayeredWindow` call (`ULW_ALPHA` + `AC_SRC_ALPHA`). The desktop
   compositor blends it over everything else. This was chosen over a heavier
   Direct3D11 + DXGI + DirectComposition + Direct2D stack as a deliberate
   tradeoff: for a sparse field of small white flakes it is far less code with
   no device/adapter lifetime to manage, while still giving genuine per-pixel
   transparency. The renderer keeps a `begin_frame` / `draw` / `end_frame`
   shape so a Direct2D backend could drop in behind the same interface later.
2. **Frame pacing with sleep, not spin.** While snowing, the loop targets 60
   FPS and blocks in `MsgWaitForMultipleObjects` with a timeout equal to the
   time remaining until the next frame deadline. The OS parks the thread for
   that whole interval, so the only work per second is a bounded number of
   simulate + rasterize passes. There is no busy-wait.
3. **Full idle when paused.** When the tray toggle turns snow off, nothing
   animates, so the loop blocks in `GetMessage` with no timeout. The process
   uses essentially 0% CPU until you interact with the tray again.
4. **Cheap window tracking.** All top-level windows are enumerated only a few
   times per second (every ~200 ms). Between scans, just the known windows'
   positions are re-read each frame, so snow follows a dragged window smoothly.
   Memory is bounded too: settled snow is tracked as a pile height per 8 px
   column (not per flake), so long-running memory and draw cost stay flat.
5. **Steady frame pacing.** Frames are timed with a high-resolution waitable
   timer, so the animation holds 60 FPS instead of stuttering down to 30 FPS
   on the default 15.6 ms Windows timer tick.

## Multi-monitor behavior

At startup `snow` enumerates every display on the virtual desktop and creates
one overlay window, one simulation, and one renderer per monitor, each sized to
that monitor's bounds. Window rectangles are enumerated once in virtual-desktop
coordinates per scan and then mapped and clipped into each monitor's local
space, so snow piles on the parts of windows that actually sit on that display.
The cursor position is converted into each monitor's local coordinates so
scattering works across displays. On `WM_DISPLAYCHANGE` or `WM_DPICHANGED`
(a resolution, DPI, or topology change) the overlay set is torn down and rebuilt
from a fresh enumeration.

## Verification status

This project was developed and checked on a **Linux** build host, which cannot
run or link a Windows binary. Be precise about what that means:

**Verified on the Linux host:**

- `cargo check --target x86_64-pc-windows-gnu` type-checks **all** Windows code
  (monitor enumeration, window scanning, the layered-window renderer, the
  overlay windows, the tray, and the app loop) against the real `windows`-crate
  Win32 API surface. It completes with **0 errors and 0 warnings**. This check
  also runs `build.rs`, which compiles and embeds the icon resource
  (`assets/app.rc` -> `assets/icon.ico`) with `llvm-windres`, so the resource
  compile is exercised here even though the icon's appearance is not.
- `cargo test` runs the platform-independent logic on the host: the geometry /
  collision math (`geom`) and the snow physics, accumulation, and cursor-push
  simulation (`sim`). All **48** unit tests pass.

**Requires a Windows 11 machine (NOT run or observed here):**

- Actual rendering of the snow, true per-pixel transparency, and click-through
  behavior.
- The system tray icon, its menu, and the toggle/quit commands at runtime.
- Multi-monitor and mixed-DPI runtime behavior (overlay placement, per-display
  scaling, display-change rebuilds).
- The snowflake icon's on-screen appearance: that the embedded resource shows
  correctly in Explorer, the taskbar, Alt-Tab, and the system tray. The
  resource compiles and embeds on the host, but how it looks must be confirmed
  on Windows.

A full `cargo build --target x86_64-pc-windows-gnu` cannot complete on this
host: it fails at the final link step because the mingw linker
(`x86_64-w64-mingw32-gcc`) is not installed. This is a pre-existing limitation
of the Linux build host, not something the icon work introduced, which is why
`cargo check` (not `cargo build`) is the Windows-target gate.

No runtime, visual, or GPU behavior was executed on this host. Those aspects
should be validated by building and running `snow.exe` on Windows 11.
