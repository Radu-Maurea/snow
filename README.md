# snow

An efficient desktop snow overlay for Windows 11 and macOS, written in Rust.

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
- **Seasons.** *Season* in the tray menu follows the date, or stays on the one you
  choose: snow in winter; cherry petals in spring, with painted eggs in the piles
  around Easter; dandelions, butterflies, bubbles and at night fireflies in summer;
  leaves in autumn. Petals, leaves and sand pile up like snow. In summer and autumn
  the sun hangs in the corner, and the moon from 20:00 to 6:00.
- **String of lights** along the top of the screen, twinkling, with blossoms, eggs,
  shells or pumpkins in the other seasons.
- **Santa and other visitors** cross the sky behind your windows every 50 seconds: a
  stork in spring, a gull or an owl in summer, geese or a witch in autumn.
- **Rain in autumn**, off at first. These three have a switch each in the tray menu.
- **System tray toggle, settings and quit.** A notification-area icon also offers
  *Toggle snow* (pause/resume), *Settings…*, and *Quit*.
- **Cozy settings window.** *Settings…* opens a log-cabin-themed window (built
  with [Slint](https://slint.dev), compiled into the one native binary) where
  you pick the **snow intensity** (Low / Medium / High / Max), choose **which
  displays** snow on via a Windows-style numbered picker laid out from the real
  monitor bounds (one, several, or all), and set **what pauses when an app goes
  fullscreen** (only that display, or all displays). Choices are saved to
  `%APPDATA%\snow\config.toml` and applied live while the snow keeps animating.
- **One DPI-aware overlay per monitor.** Every attached display gets its own
  layered window sized to its exact bounds. The process declares
  `PER_MONITOR_AWARE_V2` DPI awareness so sizes are in true physical pixels and
  mixed-DPI setups render correctly.

## macOS

Needs a stable Rust toolchain and the Xcode command line tools. From the crate
root:

```
cargo run --release
```

A snowflake appears in the menu bar, with the settings and a switch for each of
these, in submenus for falling snow, settled snow, Santa and the elf, screenshots
and notes, and decorations:

- **Eco** (on at first): snow falls for 15 seconds every 2 minutes, with Santa,
  and whenever the desktop is uncovered. Settled snow stays. On battery it falls
  as on Low, in Low Power Mode not at all, and nothing moves after 3 minutes without
  input. With or without Eco nothing moves while the display is off or the screen is
  locked.
- **Amount of falling snow**: Low, Medium, High or Ultra, the same setting as in
  the settings window.
- **Smooth snowfall** (on at first): snow moves 30 times a second. How often it
  moves is what costs, so on an old Mac switch this off: then it is 10 times on
  Low, 15 on Medium, 20 on High and 30 on Ultra. Eco does the same on battery.
- **True Nature** (off at first): leaves, petals and butterflies of more kinds, and
  flakes with the shapes of 160 crystals of
  the kinds found in nature, from fernlike stars to plates, needles and capped
  columns. `tools/flakes.rs` grew and drew them.
- **Falling snow**, **Snow on windows** and **Snow at the bottom of the screen**,
  each on its own. Without falling snow the app costs next to nothing.
- **Snowballs**: hold Option (⌥) and drag through settled snow to roll a ball,
  let go to throw it.
- **Snowmen**: let a large snowball go gently and it stays where it lands. Two
  more on top make a snowman with arms of branches, on the ground, the Dock or a window. It stands until
  a snowball hits it, its window closes or the elf comes by.
- **Snow from one window piles up on another**: snow slides off a window pushed
  towards another and gathers there. Switched off, each window has only its own.
- **Snow on the Dock**, in the same way as on windows.
- **Elf**: he waits in the bottom left corner. Click him to have the windows, the
  Dock, the bottom of the screen or everything swept. No new snow settles there
  for a minute.
- **Gingerbread house for the elf**: its three windows go dark one by one as the
  battery empties, and the chimney smokes while the Mac is plugged in. Click it to
  send the elf out.
- **Notes on baubles**: *New note…* in the menu hangs one at the top of the screen.
  Point at it to read, edit or finish it. Notes stay after a restart.
- **Gust of wind**: hold Control (⌃) and swing the mouse left or right, and all
  that has settled blows away. Finished snowmen and the like stand.
- **Tinsel on Control Center** while it is open.
- **Bulbs for tags on the desktop** (off at first) covers the Finder's tag dots
  with bulbs. macOS asks whether Snow may control the Finder, which is the only one
  that knows where the icons are.
- **✨ Decorate it!** and **🎁 Gift wrap it!** in the Finder's context menu of a
  folder, under *Services*, wrap its icon in lights or in a ribbon, in the color of
  its tag. Choose the same again to take it off.
- **Blinking lights on folders on the desktop**: once a folder there is wrapped,
  macOS asks for the same access to the Finder. In Finder windows the lights stay on.
  This and the bulbs for tags work only while the desktop is not sorted (*View > Sort
  By > None*), as the Finder does not tell where sorted icons are.
- **Santa's sleigh** crosses the sky every 50 seconds, or 2 minutes in Eco mode, behind
  the windows. It
  drops presents when a snowball hits it.
- **Screenshot lights**: a string of lights at the right edge comes down for
  every new screenshot, with the last five hung on it, and while the pointer is
  on its peeking bulb. Click a picture to open it, drag it into another app, or
  take it off with the X; the file stays. A screenshot taken to the clipboard
  has a gold frame and a CLIPBOARD tag, and lights a CLIPBOARD sign until something else is copied.
- **Screenshots go straight to the lights** turns off the system's own floating
  thumbnail while the app runs, and turns it back on when you quit. After a
  crash, start and quit the app once to get it back.

### Seasons

*Season* in the menu follows the date, or stays on the one you choose. Everything
above works in all of them:

| | Falls or flies | Settles | Crosses the sky | Sweeps | Three balls make |
|---|---|---|---|---|---|
| Winter, Dec to Feb | snow | snow | Santa | elf | a snowman |
| Spring, Mar to May | cherry petals | petals | stork | bunny | a cherry tree |
| Easter, from Palm Sunday to Easter Monday | cherry petals | petals and painted eggs | stork | bunny | a basket of eggs |
| Summer, Jun to Aug | dandelions, butterflies, bubbles, fireflies | sand | gull, at night an owl | crab | a sand castle |
| Autumn, Sep to Nov | leaves, rain | leaves | geese, at night a witch | hedgehog | a scarecrow |
| Halloween, Oct 24 to Nov 1 | leaves, rain | leaves | witch | hedgehog | a jack-o'-lantern |

- What falls in summer and autumn has a switch each, so they can be combined. Rain
  is off at first.
- Balls of petals, leaves or sand fall apart into **dunes** where they are let go
  gently.
- **The sun** in the top left corner in summer and autumn: click it to turn it into
  the moon, which brings out what comes at night. By itself it is night from 20:00
  to 6:00.
- Easter is on the Orthodox date in countries such as Romania and Greece, and on the
  Western date elsewhere. The months are those of the northern hemisphere.

`tools/mac-app.sh` builds `target/Snow.app` for both Intel and Apple Silicon.

Settings are saved to `~/Library/Application Support/snow/config.toml`, the
switches in the `snow-overlay` preferences domain. The snow needs no privacy
permission. The lights read the folder screenshots are saved in, and the
clipboard after a screenshot; macOS may ask about either.

The macOS front end is `src/mac.rs`; the simulation, the rasterizer
(`src/raster.rs`) and the settings window are shared with Windows. What
differs: snow lands on the Dock and on the bottom edge of the screen, and the
overlay draws one pixel per point, scaled up on Retina displays. Falling snow
is not simulated flake by flake but a few ready-made pictures that get moved, a
few times a second and not at all while windows cover the sky: the window
server's work grows with how often anything moves.

Windows has the seasons, the lights, the visitors and the rain, drawn by
`src/scene.rs` into the same buffer as the snow. The rest of the list above
(snowballs, the elf, notes, screenshots, folders, Eco and so on) is on macOS only.

The rest of this document describes the Windows version.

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

Snow starts immediately on the selected displays (every display on first run).
Click the tray icon to open the menu: *Toggle snow* pauses or resumes the
effect, *Settings…* opens the settings window, *Quit* removes the icon and
exits. Settings are read from `%APPDATA%\snow\config.toml` at startup (sensible
defaults on first run: medium intensity, all displays, pause only the covered
display) and persist across runs.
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

## Settings window and live apply

The settings screen is a [Slint](https://slint.dev) window described in
`ui/settings.slint` and compiled into the binary at build time by `slint-build`
(see `build.rs`); its generated Rust is pulled in with
`slint::include_modules!()`. There is **no extra runtime dependency**: the UI
ships inside the one native `snow.exe`. All theme values (wood/firelight colors,
spacing, radii, fonts) live in a single `global Theme` block at the top of the
`.slint` file so the look can be iterated without touching layout. The intended
look is a cozy log cabin with a fireplace and snow falling outside a window,
with the controls integrated into the decor; that direction was described by the
user rather than bundled as image assets, so the window is built entirely from
Slint primitives and gradients (no reference pictures ship with the repo).

**Threading, and why.** The app's main thread runs a single-threaded Win32
message loop that paces itself by parking in `MsgWaitForMultipleObjects` (while
snowing) or `GetMessage` (while idle), and its `thread_local` control block is
not `Send`. Slint needs its own event loop too, and on Windows a Slint window
must be driven on the thread that runs that loop. Running both loops on one
thread would mean either freezing the snow while the window is open or
interleaving two event pumps and fighting the existing frame pacing. So when you
choose *Settings…*, the owner window spawns **one** dedicated `std::thread`
(`src/settings_window.rs`) that creates the window and runs Slint's event loop
there. The main frame loop never blocks on it, so the snow keeps animating while
the settings window is open and its pacing is untouched. Communication is
one-way and `Send`-only: the settings thread sends the chosen `Settings` back
over an `std::sync::mpsc` channel, and the main loop drains it with a
non-blocking `try_recv()` once per frame. This split is also what the type
system wants, because Slint's objects are not `Send`; keeping every Slint value
and every `HWND` on its own thread means only the plain, serializable `Settings`
and the monitor pixel bounds cross the boundary. A single-window guard
(`Arc<AtomicBool>`) makes a second *Settings…* click while one is open a no-op;
the thread clears it when the window closes.

**Live apply.** When a new `Settings` arrives, the main loop applies it without
a restart: it pushes the intensity's density into every overlay's `SnowField`
(`SnowField::set_config`), reconciles the overlay set so only selected displays
have an overlay (destroying/creating as needed, preserving untouched displays'
piles), and updates the pause scope. The pause decision itself is the pure,
host-tested `config::overlays_hidden(scope, &covered)`: under the default
*only that display* it hides just the covered overlays (today's behavior), and
under *all displays* it hides every overlay whenever any one display is covered.

## Settings and configuration

Your choices from the settings window are persisted to a small TOML file and
read back at startup, so the overlay comes up the way you left it.

**Location.** The file is `%APPDATA%\snow\config.toml` on Windows. The path is
resolved with the [`directories`](https://crates.io/crates/directories) crate
(`ProjectDirs::from("", "", "snow")`, whose `config_dir()` is the Roaming
AppData `snow` folder); the parent directory is created on the first save. The
logic lives in `src/config.rs`.

**First-run defaults.** With no file present (or an unreadable / corrupt one),
`snow` falls back to sensible defaults: **medium** intensity, **all** displays,
and pause **only the covered display**. Each field is written with
`#[serde(default)]`, so an older or partial config still loads and any missing
field takes its default rather than failing.

**Save failures are surfaced, not swallowed.** If writing `config.toml` fails
(read-only profile, a permissions problem), the settings window shows a warning
message box explaining that the choices apply for this session but will not be
remembered after you quit. The box uses the same `MessageBoxW` mechanism as the
fatal-startup-error box, but with a warning icon and non-fatal wording, so a
save failure is never silently lost. The in-memory live apply still happens.

**Apply is a no-op when nothing changed.** OK/Apply compare the chosen settings
against what is already applied and do nothing when they match: no file rewrite,
no channel send, so no overlay reconcile or window rescan. Clicking Apply
repeatedly, or OK with no edits, costs nothing.

**Schema and example.** Three fields, serialized by `serde` + `toml` exactly as
shown (this is the default config, which is what a fresh install writes):

```toml
# How heavy the snowfall is: "low" | "medium" | "high" | "max"
intensity = "medium"
# Which displays snow on: the string "all", or a table selecting indices
displays = "all"
# What pauses when a display is covered by a fullscreen/maximized app:
# "that-display" (only the covered display) | "all-displays" (every display)
pause_scope = "that-display"
```

To snow on only specific displays, replace the `displays = "all"` line with a
`[displays]` table listing the zero-based monitor indices (in enumeration
order). For example, snow on the first and third monitors only, at high
intensity, pausing everything on fullscreen:

```toml
intensity = "high"
pause_scope = "all-displays"

[displays]
some = [0, 2]
```

The field spellings are fixed by the serializer: `intensity` is lowercase,
`pause_scope` is kebab-case (`"that-display"` / `"all-displays"`), and the
`displays` table key is snake_case (`some`). Display selection is stored by
index/order rather than by handle, because the Win32 `HMONITOR` values are not
stable across sessions; out-of-range or duplicate indices in a hand-edited file
are filtered and de-duplicated at load so a stale selection can never produce an
invalid overlay.

**Never zero displays.** Deselecting every display in the picker, or a
hand-edited `some = []`, or a selection whose indices are all gone, does **not**
leave the app with no overlays and no snow. An empty selection is treated as
*all displays*: `DisplaySelection::from_selected_indices` collapses both "all
selected" and "none selected" to `All`, `config::load` rewrites an empty
`some = []` to `all`, and startup normalizes the loaded selection against the
live monitor count (`Settings::normalized`) so an all-out-of-range selection
falls back to `All` too. This guard is pure logic and host-tested.

**Changing displays while settings is open.** Selection is by enumeration
index, so a display being added, removed, or reordered *while the settings
window is open* could in principle map the indices you clicked onto different
monitors. The engine keeps the applied `Settings` as the single source of truth
and re-derives the overlay set from it against a **fresh** monitor enumeration
on every `WM_DISPLAYCHANGE` rebuild (`reconcile_overlays`), so the selection is
always re-evaluated against the current monitor order rather than a stale
snapshot. The practical limitation remains that the numbers in an *already open*
picker refer to the enumeration at the moment it opened; reopen the window after
changing your display arrangement to see the current numbering.

**Intensity → density.** Intensity maps to a target active flake count per
monitor; every other simulation parameter (fall speed, wind, pile caps, growth,
shake) keeps its tuned default.

| Intensity | Flakes per monitor |
| --------- | ------------------ |
| Low       | 120                |
| Medium    | 300                |
| High      | 600                |
| Max       | 1000               |

Medium (300) equals the overlay's previous fixed default density, so an
existing install behaves identically until you raise or lower the intensity.

## Verification status

This project was developed and checked on a **Linux** build host, which cannot
run or link a Windows binary. Be precise about what that means:

**Verified on the Linux host:**

- `cargo check --target x86_64-pc-windows-gnu` type-checks **all** Windows code
  (monitor enumeration, window scanning, the layered-window renderer, the
  overlay windows, the tray, the settings window + its thread wiring, and the
  app loop) against the real `windows`-crate Win32 API surface. It completes
  with **0 errors and 0 warnings**. This check runs `build.rs`, which compiles
  and embeds the icon resource (`assets/app.rc` -> `assets/icon.ico`) with
  `llvm-windres` **and** compiles `ui/settings.slint` with `slint-build`, so
  both the resource compile and the Slint UI compile are exercised here even
  though neither's on-screen appearance is.
- `cargo clippy --target x86_64-pc-windows-gnu` is clean (no warnings).
- `cargo test` runs the platform-independent logic on the host: the geometry /
  collision math (`geom`), the snow physics/accumulation/cursor-push simulation
  (`sim`, including `SnowField::set_config`), and the persisted settings model
  (`config`: TOML round-trip and defaults, intensity → density mapping,
  display-selection logic including the empty-selection guard and
  normalization, and the pause-scope decision). All **56** unit tests pass.

**Requires a Windows 11 machine (NOT run or observed here):**

- Actual rendering of the snow, true per-pixel transparency, and click-through
  behavior.
- The system tray icon, its menu, and the toggle/settings/quit commands at
  runtime.
- The settings window: its cozy log-cabin **appearance**, that *Settings…*
  opens it, that the intensity selector, the numbered display picker, and the
  pause-scope choice work, and that OK/Apply persist to
  `%APPDATA%\snow\config.toml` and apply live (selected-only overlays,
  intensity-driven density, pause scope) while the snow keeps animating. None
  of this runtime or visual behavior could be executed or observed on the Linux
  host; it must be confirmed on Windows 11.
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
