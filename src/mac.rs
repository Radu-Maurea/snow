//! The macOS front end: overlays, window tracking, menu bar item, app loop.
//!
//! The counterpart of the Windows modules (`app`, `overlay`, `render`,
//! `windows_scan`, `monitor`, `tray`), driving the same simulation, rasterizer
//! and settings window. What differs from Windows:
//!
//! * **One thread, one loop.** AppKit and Slint must both run on the main
//!   thread, so Slint's event loop is the app's loop: a [`slint::Timer`] ticks
//!   the snow, and the settings window lives in the same loop.
//! * **Nothing is drawn per frame.** The snowfall is ready-made pictures that
//!   get moved, behind the app windows ([`sky`]). The overlay above the windows
//!   holds only settled snow and is redrawn only when that changes.
//! * **Few frames.** [`frame_intervals`] while snow falls, [`DRAG_INTERVAL`]
//!   only while a window is dragged, a few ticks per second while nothing moves,
//!   and none while everything is off. See also [`eco`].
//! * **The Dock is not the floor.** The overlay sits above app windows but below
//!   the Dock and menu bar. The Dock spans only part of the width, unlike the
//!   taskbar, so to the snow it is one more window, in front of a floor at the
//!   bottom edge of the screen.
//! * **Coordinates** are points with a top-left origin on the primary display,
//!   as `CGWindowList` reports them. AppKit's bottom-left ones are flipped by
//!   [`from_cocoa`].
//!
//! The snow needs no privacy permission: window bounds and the cursor position
//! are readable without Screen Recording or Accessibility access. The lights
//! ([`lights`]) read the screenshot folder; macOS may ask about that once.

mod art;
mod dock;
mod drift;
mod eco;
mod elf;
mod folders;
mod garland;
mod lights;
mod notes;
mod prefs;
mod season;
mod sky;
mod sleigh;
mod snowballs;
mod sun;
mod tags;
mod wraps;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, ClassType, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationWillTerminateNotification, NSButton,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSEventModifierFlags, NSFont, NSImage,
    NSMainMenuWindowLevel, NSMenu, NSMenuItem, NSPasteboard, NSRunningApplication, NSScreen,
    NSSquareStatusItemLength, NSStatusBar, NSStatusItem, NSView, NSWindow,
};
use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption};
use objc2_foundation::{
    ns_string, NSArray, NSDictionary, NSNotification, NSNotificationCenter, NSNumber, NSPoint,
    NSRect, NSSize, NSString, NSURL,
};
use objc2_io_surface::{
    IOSurface, IOSurfaceLockOptions, IOSurfacePropertyKey, IOSurfacePropertyKeyBytesPerElement,
    IOSurfacePropertyKeyBytesPerRow, IOSurfacePropertyKeyHeight, IOSurfacePropertyKeyPixelFormat,
    IOSurfacePropertyKeyWidth,
};
use objc2_quartz_core::{CALayer, CATransaction};
use slint::ComponentHandle;

use crate::config::{self, Intensity, Settings};
use crate::geom::{Rect, Vec2};
use crate::raster::{Bgra, Ground, Painter};
use crate::settings_window::{self, PreviewMonitor};
use crate::sim::{self, Renderable, SnowField, Window};
use crate::SettingsWindow;
use eco::{Power, Spells};
use elf::{Elf, House};
use garland::{Panel, PanelGarland};
use lights::Lights;
use notes::Notes;
use prefs::Feature;
use sky::Sky;
use sleigh::Santa;
use snowballs::{Mouse, Snowballs};
use sun::Sun;
use tags::Desktop;
use wraps::Design;

/// Time between ticks while a window may be being dragged: 60 per second, so
/// its snow keeps up.
const DRAG_INTERVAL: Duration = Duration::from_millis(16);

/// How much snow can fall. The same setting as in the settings window.
const AMOUNTS: [(Intensity, &str); 4] = [
    (Intensity::Low, "Low (for old Macs)"),
    (Intensity::Medium, "Medium"),
    (Intensity::High, "High"),
    (Intensity::Max, "Ultra"),
];

/// Time between frames of falling snow, and while the sleigh flies, which is
/// faster. Whole numbers of 60 Hz refreshes. The window server's work is
/// proportional to the rate, so without `smooth` less snow also moves less often.
fn frame_intervals(intensity: Intensity, smooth: bool) -> (Duration, Duration) {
    let (snow, sleigh) = match intensity {
        _ if smooth => (33, 33),
        Intensity::Low => (100, 50),
        Intensity::Medium => (66, 33),
        Intensity::High => (50, 33),
        Intensity::Max => (33, 33),
    };
    (Duration::from_millis(snow), Duration::from_millis(sleigh))
}

/// Time between ticks while only the mouse moves: to scatter snow, and to
/// notice a window being dragged.
const MOUSE_INTERVAL: Duration = Duration::from_millis(66);

/// How often windows and displays are re-read. While a mouse button is down
/// windows are re-read every tick, so snow follows a dragged window.
const RESCAN_INTERVAL: Duration = Duration::from_millis(200);

/// The same once the mouse has rested for [`LINGER`] and nothing moves.
const QUIET_INTERVAL: Duration = Duration::from_millis(500);
const LINGER: Duration = Duration::from_secs(5);

/// Time between twinkles of the garland on a panel.
const TWINKLE: Duration = Duration::from_millis(600);

/// How often to look whether the user is back, in Eco mode.
const AWAY_INTERVAL: Duration = Duration::from_secs(1);

/// How often Eco mode looks for a change to or from battery.
const POWER_CHECK_INTERVAL: Duration = Duration::from_secs(10);

/// Growing snow is redrawn this often; any other change at once.
const GROWTH_REDRAW_SECONDS: f32 = 0.45;

/// Buffers that are not on screen are given back after this long without use: each
/// is as large as the display.
const SPARE_SECONDS: f32 = 5.0;

/// Above app windows and floating panels, just below the Dock (20) and the menu
/// bar (24).
const OVERLAY_LEVEL: isize = NSMainMenuWindowLevel - 5;

/// Windows smaller than this on either side are helpers, not surfaces.
const MIN_WINDOW_SIDE: i32 = 40;

/// The circle that scatters snow: just larger than the arrow pointer, centered
/// on the arrow rather than on its tip.
const CURSOR_RADIUS: f32 = 13.0;
const CURSOR_CENTER: (f32, f32) = (4.0, 7.0);

/// Outward push on scattered snow, in points per second, as on Windows.
const CURSOR_STRENGTH: f32 = 75.0;

/// Most buffers per overlay: one on screen, one queued, one free to draw into.
/// Made as needed; settled snow usually gets by with two.
const MAX_SURFACES: usize = 3;

/// A display, in global top-left points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Monitor {
    /// `CGDirectDisplayID`: stable while the display stays connected.
    id: u32,
    bounds: Rect,
    /// `bounds` minus the menu bar and Dock: what a maximized window fills.
    work_area: Rect,
}

/// One pixel buffer shared with the window server, and the painter that
/// remembers what was last drawn into it.
struct Surface {
    io: Retained<IOSurface>,
    painter: Painter,
}

/// A clear picture shared with the window server, without a copy on each side.
/// Its width must be a multiple of 16.
fn shared_picture(width: i32, height: i32) -> Option<Retained<IOSurface>> {
    let number = |n: i32| NSNumber::new_i32(n);
    // SAFETY: the keys are constants exported by the IOSurface framework.
    let keys: [&IOSurfacePropertyKey; 5] = unsafe {
        [
            IOSurfacePropertyKeyWidth,
            IOSurfacePropertyKeyHeight,
            IOSurfacePropertyKeyBytesPerElement,
            IOSurfacePropertyKeyBytesPerRow,
            IOSurfacePropertyKeyPixelFormat,
        ]
    };
    let values = [
        number(width),
        number(height),
        number(4),
        number(width * 4),
        number(i32::from_be_bytes(*b"BGRA")),
    ];
    let values: Vec<&AnyObject> = values.iter().map(|v| v.as_ref()).collect();
    let properties = NSDictionary::from_slices(&keys, &values);
    let io = IOSurface::initWithProperties(IOSurface::alloc(), &properties)?;
    // `Painter` assumes rows without padding.
    if io.bytesPerRow() != width as isize * 4 {
        return None;
    }
    Some(io)
}

/// Change the pixels of a [`shared_picture`].
fn change_pixels(io: &IOSurface, change: impl FnOnce(&mut [Bgra])) {
    let len = (io.bytesPerRow() / 4 * io.height()) as usize;
    io.lockWithOptions_seed(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
    // SAFETY: the surface is locked and holds `len` 4-byte BGRA pixels.
    change(unsafe {
        std::slice::from_raw_parts_mut(io.baseAddress().as_ptr().cast::<Bgra>(), len)
    });
    io.unlockWithOptions_seed(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
}

/// A layer that shows a [`shared_picture`].
fn shared_layer(io: &IOSurface) -> Retained<CALayer> {
    let layer = CALayer::new();
    // SAFETY: an IOSurface is a documented `contents` type.
    unsafe { layer.setContents(Some(io)) };
    layer
}

/// Hand the memory that was freed back to the system, which otherwise takes it
/// only when it runs short. Drawing pictures leaves some megabytes.
fn return_memory() {
    // From libSystem, which every program links.
    extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a null zone means all of them, and 0 as much as possible.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}

impl Surface {
    fn new(width: i32, height: i32) -> Option<Self> {
        Some(Self {
            io: shared_picture(width, height)?,
            painter: Painter::of(season::ground().unwrap_or(Ground::Snow), width, height),
        })
    }

    fn draw(&mut self, windows: &[Rect], piles: &[Renderable]) {
        change_pixels(&self.io, |buf| {
            self.painter.begin_frame(buf);
            self.painter
                .draw(buf, windows.iter().copied(), piles.iter().copied());
        });
    }
}

/// The snow on one display: settled snow in a window above the app windows, and
/// the falling snow behind them.
struct Overlay {
    monitor: Monitor,
    window: Retained<NSWindow>,
    /// Shows the newest of `surfaces`.
    piles: Retained<CALayer>,
    /// Oldest first; the last one is on screen.
    surfaces: Vec<Surface>,
    /// What the surface on screen shows: windows and piles.
    drawn: Scene,
    since_drawn: f32,
    sky: Sky,
    /// Whether any of the sky shows between the windows.
    sky_shows: bool,
    field: SnowField,
    snowballs: Snowballs,
    elf: Option<Elf>,
    sun: Option<Sun>,
    /// Whether clicks on this display come to us instead of the windows below.
    captures_mouse: bool,
    visible: bool,
}

impl Overlay {
    fn new(mtm: MainThreadMarker, monitor: Monitor, primary_height: f64, cfg: sim::Config) -> Self {
        let window = sky::overlay_window(mtm, OVERLAY_LEVEL);
        let piles = CALayer::new();
        if let Some(root) = window.contentView().and_then(|v| v.layer()) {
            root.addSublayer(&piles);
        }
        let (w, h) = (monitor.bounds.width(), monitor.bounds.height());
        let mut overlay = Self {
            monitor,
            window,
            piles,
            surfaces: Vec::new(),
            drawn: Default::default(),
            since_drawn: 0.0,
            sky: Sky::new(mtm),
            sky_shows: true,
            field: SnowField::new(w as f32, h as f32, cfg),
            snowballs: Snowballs::default(),
            elf: None,
            sun: None,
            captures_mouse: false,
            visible: false,
        };
        overlay.place(monitor, primary_height, &cfg);
        overlay
    }

    /// Fit the windows, buffers and field to `monitor`, keeping settled snow.
    fn place(&mut self, monitor: Monitor, primary_height: f64, cfg: &sim::Config) {
        let (w, h) = (monitor.bounds.width(), monitor.bounds.height());
        let frame = to_cocoa(monitor.bounds, primary_height);
        self.monitor = monitor;
        self.window.setFrame_display(frame, false);
        self.sky.place(frame, cfg);
        self.field.resize(w as f32, h as f32);
        self.surfaces.clear();
        self.drawn = Default::default();
        self.piles.setFrame(NSRect::new(NSPoint::ZERO, frame.size));
        self.piles.setContentsRect(NSRect::new(
            NSPoint::ZERO,
            NSSize::new(w as f64 / padded_width(w) as f64, 1.0),
        ));
    }

    fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        show(&self.window, visible);
        show(&self.sky.window, visible && self.sky_shows);
        if let Some(elf) = &mut self.elf {
            elf.set_visible(visible);
        }
        if let Some(sun) = &self.sun {
            sun.set_visible(visible);
        }
    }

    /// Have the sun in the corner, or not.
    fn keep_sun(&mut self, mtm: MainThreadMarker, primary_height: f64) {
        let keep = season::has_sun() && Feature::Sun.enabled();
        if keep != self.sun.is_some() {
            self.sun = keep.then(|| Sun::new(mtm));
        }
        if let Some(sun) = &mut self.sun {
            sun.place(self.monitor.work_area, primary_height, season::night());
            sun.set_visible(self.visible);
        }
    }

    /// Have the elf in the corner, in a `house` or not, or no elf.
    fn keep_elf(
        &mut self,
        mtm: MainThreadMarker,
        keep: bool,
        house: Option<House>,
        primary_height: f64,
    ) {
        if keep != self.elf.is_some() {
            self.elf = keep.then(|| Elf::new(mtm, self.monitor.id));
        }
        if let Some(elf) = &mut self.elf {
            elf.place(self.monitor.bounds, primary_height, house);
            elf.set_visible(self.visible);
        }
    }

    /// Whether the elf is out sweeping.
    fn elf_works(&self) -> bool {
        self.elf.as_ref().is_some_and(Elf::working)
    }

    /// Fit the sky to the part of it that `windows` leave open.
    fn trim_sky(&mut self, windows: &[Window]) {
        let bounds = self.monitor.bounds;
        let local = windows_on(windows, bounds);
        let area = uncovered_area(bounds, &local);
        // Slivers beside the menu bar and Dock alone are not worth compositing
        // the screen for. Maximized windows can stop a little short of them.
        const SLIVER: i32 = 8;
        let work = self.monitor.work_area;
        let work = Rect::new(
            work.left - bounds.left + SLIVER,
            work.top - bounds.top + SLIVER,
            work.right - bounds.left - SLIVER,
            work.bottom - bounds.top - SLIVER,
        );
        let shows = !local.iter().any(|w| contains(w.rect, work)) && area.width() > 0;
        without_animation(|| self.sky.show_only(area));
        if shows != self.sky_shows {
            self.sky_shows = shows;
            show(&self.sky.window, self.visible && shows);
        }
    }

    /// Whether anything needs smooth motion right now.
    fn busy(&self) -> bool {
        self.visible && self.snowballs.busy()
    }

    /// Advance the snow by `dt` seconds and show what changed. `cursor_path`
    /// holds the points the cursor passed since the last tick.
    fn advance(&mut self, windows: &[Window], cursor_path: &[(f32, f32)], input: Input, dt: f32) {
        let b = self.monitor.bounds;
        let windows = windows_on(windows, b);
        self.field.set_windows(&windows);
        let path: Vec<Vec2> = cursor_path
            .iter()
            .filter(|p| b.contains(p.0, p.1))
            .map(|&(x, y)| Vec2::new(x - b.left as f32, y - b.top as f32))
            .collect();
        let mouse = Mouse {
            path: &path,
            pressed: input.pressed,
            option: input.option,
        };
        without_animation(|| {
            if let Some(root) = self.window.contentView().and_then(|v| v.layer()) {
                self.snowballs.advance(
                    &root,
                    b.height() as f32,
                    &mouse,
                    self.captures_mouse,
                    &windows,
                    &mut self.field,
                    |p| self.sky.hit_sleigh(p),
                    dt,
                );
                if let Some(elf) = &mut self.elf {
                    elf.advance(&root, b.height() as f32, &windows, &mut self.field, dt);
                    if let Some((on, left, right)) = elf.sweeps() {
                        self.snowballs.topple(&root, on, left, right);
                    }
                }
            }
        });
        let capture = self.snowballs.wants_mouse(&mouse, &self.field);
        if capture != self.captures_mouse {
            self.captures_mouse = capture;
            self.window.setIgnoresMouseEvents(!capture);
        }
        // Option means picking snow up, not pushing it away.
        if !input.option && !self.snowballs.busy() {
            for &p in &path {
                self.field.apply_cursor(p, CURSOR_RADIUS, CURSOR_STRENGTH);
            }
        }
        if input.gust != 0.0 && self.sky.blow(input.gust) {
            /// Leaves in the air at once: enough to look like all of them.
            const MOST: usize = 260;
            let places = self.field.blow(MOST);
            if let Some(root) = self.window.contentView().and_then(|v| v.layer()) {
                without_animation(|| self.snowballs.blow(&root, places, input.gust));
            }
        }
        self.field.step(dt);

        let mut loose = Vec::new();
        let mut piles = Vec::new();
        for item in self.field.renderables() {
            match item {
                Renderable::Flake { pos, .. } => loose.push(pos),
                Renderable::Pile { .. } => piles.push(item),
            }
        }
        let scattered = !loose.is_empty();
        let wind = self.field.config().wind;
        self.sky.set_snowfall(input.snowfall);
        if self.sky_shows {
            without_animation(|| self.sky.advance(dt, wind, input.santa, loose.into_iter()));
        }

        let scene: Scene = (self.field.window_rects().collect(), piles);
        self.since_drawn += dt;
        let only_grows = !scattered && only_grew(&self.drawn, &scene);
        if scene == self.drawn {
            // All has settled: only the last picture, which is on screen, is needed.
            if self.since_drawn > SPARE_SECONDS {
                self.surfaces.drain(..self.surfaces.len().saturating_sub(1));
            }
            return;
        }
        if only_grows && self.since_drawn < GROWTH_REDRAW_SECONDS {
            return;
        }
        // If the window server still holds every buffer, retry next tick.
        if let Some(mut surface) = self.free_surface() {
            surface.draw(&scene.0, &scene.1);
            // SAFETY: an IOSurface is a documented `contents` type.
            without_animation(|| unsafe { self.piles.setContents(Some(&surface.io)) });
            self.surfaces.push(surface);
            self.drawn = scene;
            self.since_drawn = 0.0;
        }
    }

    /// Take a buffer the window server is not showing, or make one.
    fn free_surface(&mut self) -> Option<Surface> {
        if let Some(free) = self.surfaces.iter().position(|s| !s.io.isInUse()) {
            return Some(self.surfaces.remove(free));
        }
        if self.surfaces.len() >= MAX_SURFACES {
            return None;
        }
        let b = self.monitor.bounds;
        Surface::new(padded_width(b.width()), b.height())
    }
}

/// The windows and the settled snow on them and on the floor.
type Scene = (Vec<Rect>, Vec<Renderable>);

/// Whether the only change from `old` to `new` is more settled snow, which is
/// too slow to be worth drawing at once.
fn only_grew(old: &Scene, new: &Scene) -> bool {
    let snow = |scene: &Scene| -> f32 {
        let height = |item: &Renderable| match item {
            Renderable::Pile { top_y, base_y, .. } => base_y - top_y,
            Renderable::Flake { .. } => 0.0,
        };
        scene.1.iter().map(height).sum()
    };
    old.0 == new.0 && snow(new) >= snow(old)
}

/// What the user does and wants, for one tick.
#[derive(Clone, Copy)]
struct Input {
    /// A mouse button is down.
    pressed: bool,
    /// Option is held to make snowballs.
    option: bool,
    /// Which way a gust of wind blows, 1 for right and 0 for none.
    gust: f32,
    santa: Santa,
    /// How visible the falling snow is, 0 to 1.
    snowfall: f32,
}

fn show(window: &NSWindow, visible: bool) {
    if visible {
        window.orderFrontRegardless();
    } else {
        window.orderOut(None);
    }
}

/// `width` padded to the row alignment IOSurface needs. The layer shows only the
/// first `width` columns.
//
// shortcut: one pixel per point, scaled up on Retina. It takes a quarter of the
// memory and drawing, and settled snow is soft anyway; draw at
// backingScaleFactor if it must be razor sharp.
fn padded_width(width: i32) -> i32 {
    (width + 15) / 16 * 16
}

/// Change layers at once instead of with Core Animation's default fade.
fn without_animation(change: impl FnOnce()) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    change();
    CATransaction::commit();
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.window.close();
    }
}

/// Everything the app owns. Lives on the main thread in [`APP`].
struct App {
    mtm: MainThreadMarker,
    settings: Settings,
    /// The settings window's Apply/OK sends here; `tick` drains it.
    settings_tx: Sender<Settings>,
    settings_rx: Receiver<Settings>,
    settings_window: Option<SettingsWindow>,
    monitors: Vec<Monitor>,
    overlays: Vec<Overlay>,
    /// All application windows, frontmost first, in global points.
    windows: Vec<Window>,
    /// The Dock, if snow is to lie on it.
    dock: Option<Window>,
    cursor: (f32, f32),
    timer: slint::Timer,
    last_tick: Instant,
    last_scan: Option<Instant>,
    toggle_item: Retained<NSButton>,
    /// The switches in the menu, in the order of [`Feature::all`].
    feature_items: Vec<Retained<NSButton>>,
    /// The choices of how much snow falls, in the order of [`AMOUNTS`].
    amount_items: Vec<Retained<NSButton>>,
    /// The seasons, in the order of [`season::CHOICES`].
    season_items: Vec<Retained<NSButton>>,
    snowing: bool,
    /// Eco mode is on.
    /// Whether the mouse can make wind.
    wind: bool,
    eco: bool,
    smooth: bool,
    spells: Spells,
    power: Power,
    /// Nobody can be looking, so nothing moves. Only in Eco mode.
    away: bool,
    last_moved: Instant,
    last_twinkle: Instant,
    /// When a window last moved with a mouse button down.
    last_dragged: Option<Instant>,
    last_power_check: Option<Instant>,
    /// For the windows of the elf's house.
    last_battery_check: Instant,
    /// What is allowed by the switches, combined with the mouse in `tick`.
    options: Input,
    /// Present while switched on.
    lights: Option<Lights>,
    /// Present while switched on.
    notes: Option<Notes>,
    desktop: Desktop,
    /// Present while the Control Center is open.
    garland: Option<PanelGarland>,
    /// Whether the last menu opened is the Control Center's own: Bluetooth, Wi-Fi
    /// and the like open the same kind of window.
    chose_control_center: bool,
    /// Kept alive: dropping it removes the menu bar icon.
    _status_item: Retained<NSStatusItem>,
    /// Kept alive: menu items do not retain their target.
    _menu_target: Retained<MenuTarget>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Run `f` on the app state. Does nothing before startup.
fn with_app(f: impl FnOnce(&mut App)) {
    APP.with(|app| {
        if let Some(app) = app.borrow_mut().as_mut() {
            f(app);
        }
    });
}

define_class!(
    /// Receives the menu bar item's actions.
    // SAFETY: NSObject has no subclassing requirements and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(toggleSnow:))]
        fn toggle_snow(&self, _sender: Option<&AnyObject>) {
            with_app(App::toggle);
        }

        #[unsafe(method(toggleFeature:))]
        fn toggle_feature(&self, sender: &NSButton) {
            if let Some(feature) = Feature::all().nth(sender.tag() as usize) {
                feature.set_enabled(!feature.enabled());
                with_app(App::apply_features);
            }
        }

        #[unsafe(method(setAmount:))]
        fn set_amount(&self, sender: &NSButton) {
            if let Some(&(intensity, _)) = AMOUNTS.get(sender.tag() as usize) {
                with_app(|app| app.set_amount(intensity));
            }
        }

        #[unsafe(method(setSeason:))]
        fn set_season(&self, sender: &NSButton) {
            season::choose(sender.tag() as usize);
            with_app(App::look_at_date);
        }

        /// The Finder's context menu, for the folders on `pasteboard`. Named in
        /// `Info.plist`, like the next one.
        #[unsafe(method(christmasIt:userData:error:))]
        fn christmas_it(
            &self,
            pasteboard: &NSPasteboard,
            _user_data: Option<&AnyObject>,
            _error: *mut *mut NSString,
        ) {
            wrap_folders(pasteboard, Design::Lights);
        }

        #[unsafe(method(giftWrapIt:userData:error:))]
        fn gift_wrap_it(
            &self,
            pasteboard: &NSPasteboard,
            _user_data: Option<&AnyObject>,
            _error: *mut *mut NSString,
        ) {
            wrap_folders(pasteboard, Design::Gift);
        }

        #[unsafe(method(newNote:))]
        fn new_note(&self, _sender: Option<&AnyObject>) {
            notes::edit(self.mtm(), None);
        }

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            open_settings_window();
        }

        /// The user logs out or shuts down: the event loop does not return.
        #[unsafe(method(willTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            clean_up();
        }

        #[unsafe(method(quitSnow:))]
        fn quit_snow(&self, _sender: Option<&AnyObject>) {
            let _ = slint::quit_event_loop();
        }
    }
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

fn wrap_folders(pasteboard: &NSPasteboard, design: Design) {
    let classes = NSArray::from_slice(&[NSURL::class()]);
    // SAFETY: NSURL can be read from a pasteboard.
    let urls = unsafe { pasteboard.readObjectsForClasses_options(&classes, None) };
    for url in urls.iter().flatten() {
        if let Some(path) = url.downcast::<NSURL>().ok().and_then(|u| u.path()) {
            folders::toggle(Path::new(&path.to_string()), design);
        }
    }
    with_app(|app| app.desktop.look_again());
}

/// Run the overlay until the user quits.
pub fn run() -> Result<(), slint::PlatformError> {
    let mtm = MainThreadMarker::new().expect("main() runs on the main thread");
    // Deferred so it runs inside the event loop, once AppKit has launched.
    slint::Timer::single_shot(Duration::ZERO, move || {
        // Menu bar app: no Dock icon.
        NSApplication::sharedApplication(mtm)
            .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        APP.with(|app| *app.borrow_mut() = Some(App::new(mtm)));
        folders::dress();
        with_app(App::start);
    });
    slint::run_event_loop_until_quit()?;
    // Close the overlays while AppKit is still alive.
    APP.with(|app| app.borrow_mut().take());
    clean_up();
    Ok(())
}

/// Leave the system as it was without the app.
fn clean_up() {
    prefs::hide_system_thumbnail(false);
    folders::undress();
}

impl App {
    fn new(mtm: MainThreadMarker) -> Self {
        let (settings_tx, settings_rx) = channel();
        let target = MenuTarget::new(mtm);
        // SAFETY: it implements the service named in `Info.plist`, and `App` keeps
        // it alive.
        unsafe { NSApplication::sharedApplication(mtm).setServicesProvider(Some(&target)) };
        // SAFETY: `target` implements it, and is no longer called once it is gone.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                &target,
                sel!(willTerminate:),
                Some(NSApplicationWillTerminateNotification),
                None,
            )
        };
        let menu = NSMenu::new(mtm);
        let item = |menu: &NSMenu, title: &str, action, key: &str| {
            // SAFETY: `MenuTarget` implements every action used below.
            let item = unsafe {
                let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(title),
                    Some(action),
                    &NSString::from_str(key),
                );
                item.setTarget(Some(&target));
                item
            };
            menu.addItem(&item);
            item
        };
        let check = |menu: &NSMenu, title: &str, action, tag| {
            let button = check_item(mtm, menu, title, &target, action);
            button.setTag(tag);
            button
        };
        let toggle_item = check(&menu, "Snow", sel!(toggleSnow:), 0);
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        // An item without an action of its own: a heading, or to open a submenu.
        let heading = |menu: &NSMenu, title: &str| {
            let item = NSMenuItem::new(mtm);
            item.setTitle(&NSString::from_str(title));
            menu.addItem(&item);
            item
        };
        let mut amount_items = Vec::new();
        let mut season_items = Vec::new();
        let mut feature_items = Vec::new();
        for (title, features) in Feature::GROUPS {
            let group = NSMenu::new(mtm);
            heading(&menu, title).setSubmenu(Some(&group));
            if title == prefs::SEASON {
                for (tag, (_, title, _)) in (0..).zip(season::CHOICES) {
                    season_items.push(check(&group, title, sel!(setSeason:), tag));
                }
                group.addItem(&NSMenuItem::separatorItem(mtm));
            }
            for feature in features {
                let tag = feature_items.len() as isize;
                let action = sel!(toggleFeature:);
                feature_items.push(check(&group, feature.title(), action, tag));
            }
            if title == prefs::FALLING_SNOW {
                group.addItem(&NSMenuItem::separatorItem(mtm));
                heading(&group, "How much falls");
                for (tag, (_, title)) in (0..).zip(AMOUNTS) {
                    amount_items.push(check(&group, title, sel!(setAmount:), tag));
                }
            }
        }
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        item(&menu, "📝 New note…", sel!(newNote:), "n");
        item(&menu, "⚙️ Settings…", sel!(openSettings:), ",");
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        item(&menu, "🚪 Quit", sel!(quitSnow:), "q");

        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        if let Some(button) = status_item.button(mtm) {
            // Symbols came with macOS 11.
            let symbol = sel!(imageWithSystemSymbolName:accessibilityDescription:);
            if NSImage::class().class_method(symbol).is_some() {
                let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                    ns_string!("snowflake"),
                    Some(ns_string!("snow")),
                );
                button.setImage(icon.as_deref());
            } else {
                button.setTitle(ns_string!("❄"));
            }
        }
        status_item.setMenu(Some(&menu));

        Self {
            mtm,
            settings: config::load(),
            settings_tx,
            settings_rx,
            settings_window: None,
            monitors: Vec::new(),
            overlays: Vec::new(),
            windows: Vec::new(),
            dock: None,
            cursor: (0.0, 0.0),
            timer: slint::Timer::default(),
            last_tick: Instant::now(),
            last_scan: None,
            toggle_item,
            feature_items,
            amount_items,
            season_items,
            snowing: true,
            wind: false,
            eco: false,
            smooth: true,
            spells: Spells::default(),
            power: Power::default(),
            away: false,
            last_moved: Instant::now(),
            last_twinkle: Instant::now(),
            last_dragged: None,
            last_power_check: None,
            last_battery_check: Instant::now(),
            options: Input {
                pressed: false,
                option: false,
                gust: 0.0,
                santa: Santa::Off,
                snowfall: 1.0,
            },
            lights: None,
            notes: None,
            desktop: Desktop::new(mtm),
            garland: None,
            chose_control_center: false,
            _status_item: status_item,
            _menu_target: target,
        }
    }

    fn start(&mut self) {
        season::update();
        // Force a scan, and do not simulate the time spent paused.
        self.last_scan = None;
        self.last_tick = Instant::now();
        self.apply_features();
    }

    fn toggle(&mut self) {
        self.snowing = !self.snowing;
        for overlay in &mut self.overlays {
            overlay.set_visible(false);
        }
        self.start();
    }

    /// Turn day into night, or back.
    fn toggle_night(&mut self) {
        season::toggle_night();
        self.apply_features();
    }

    fn show_choices(&self) {
        for (i, item) in self.season_items.iter().enumerate() {
            item.setState(match i == season::choice() {
                true => NSControlStateValueOn,
                false => NSControlStateValueOff,
            });
        }
    }

    /// Change to the season and the time of day that it is now.
    fn look_at_date(&mut self) {
        let before = (season::current(), season::night());
        season::update();
        if season::current() != before.0 {
            // Everything there is belongs to the old season.
            self.overlays.clear();
            self.garland = None;
            if let Some(lights) = &mut self.lights {
                lights.rebuild();
            }
            if let Some(notes) = &self.notes {
                notes.draw();
            }
            self.reconcile_overlays();
            self.apply_features();
            self.desktop.redo(primary_height(self.mtm));
        } else if season::night() != before.1 {
            self.apply_features();
        } else {
            self.show_choices();
        }
    }

    fn set_amount(&mut self, intensity: Intensity) {
        self.settings.intensity = intensity;
        settings_window::save_with_feedback(&self.settings);
        self.apply_features();
    }

    /// Match everything to the settings and the switches in the menu.
    fn apply_features(&mut self) {
        let state = |on| {
            if on {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            }
        };
        self.toggle_item.setState(state(self.snowing));
        for (item, feature) in self.feature_items.iter().zip(Feature::all()) {
            item.setState(state(feature.enabled()));
        }
        let lights = Feature::Lights.enabled();
        if lights != self.lights.is_some() {
            self.lights = lights.then(|| Lights::new(self.mtm));
        }
        let notes = Feature::Notes.enabled();
        if notes != self.notes.is_some() {
            self.notes = notes.then(|| Notes::new(self.mtm));
        }
        let notes = self.notes.as_ref().is_some_and(|n| !n.is_empty());
        let (tags, blink) = (
            Feature::TagBulbs.enabled(),
            Feature::BlinkingFolders.enabled(),
        );
        self.desktop.switch(tags, blink, primary_height(self.mtm));
        for (item, amount) in self.amount_items.iter().zip(AMOUNTS) {
            item.setState(state(self.settings.intensity == amount.0));
        }
        self.show_choices();
        self.eco = Feature::Eco.enabled();
        self.wind = Feature::Gust.enabled();
        self.smooth = Feature::SmoothSnow.enabled();
        // Show the result of a change at once.
        self.spells = Spells::default();
        let cfg = self.sim_config();
        let (elf, house) = (Feature::Elf.enabled(), self.house());
        let primary_height = primary_height(self.mtm);
        for overlay in &mut self.overlays {
            overlay.field.set_config(cfg);
            let frame = to_cocoa(overlay.monitor.bounds, primary_height);
            overlay.sky.place(frame, &cfg);
            overlay.keep_elf(self.mtm, elf, house, primary_height);
            overlay.keep_sun(self.mtm, primary_height);
        }
        prefs::hide_system_thumbnail(lights && Feature::DirectScreenshots.enabled());
        let low_power = self.eco && self.power == Power::LowPowerMode;
        self.options = Input {
            pressed: false,
            option: Feature::Snowballs.enabled(),
            gust: 0.0,
            santa: if !Feature::Sleigh.enabled() || low_power {
                Santa::Off
            } else if self.eco {
                Santa::Wait
            } else {
                Santa::Regular
            },
            snowfall: if low_power { 0.0 } else { 1.0 },
        };
        if !(self.snowing || lights || notes || tags || blink) {
            self.timer.stop();
        } else if !self.timer.running() {
            self.timer
                .start(slint::TimerMode::Repeated, RESCAN_INTERVAL, || {
                    with_app(App::tick)
                });
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        // Also after sleep, the snow goes on where it was.
        let dt = (now - self.last_tick).as_secs_f32().min(0.5);
        self.last_tick = now;

        if let Some(settings) = self.settings_rx.try_iter().last() {
            self.settings = settings;
            self.reconcile_overlays();
            self.apply_features();
        }

        // While the mouse rests, windows rarely change.
        let scan_interval = match now - self.last_moved < LINGER {
            true => RESCAN_INTERVAL,
            false => QUIET_INTERVAL,
        };
        let rescan = self.last_scan.is_none_or(|t| now - t >= scan_interval);
        if rescan {
            self.away = eco::nobody_watches(self.eco);
            if self.away {
                self.last_scan = Some(now);
                self.set_interval(AWAY_INTERVAL);
                return;
            }
            if self.eco
                && self
                    .last_power_check
                    .is_none_or(|t| now - t >= POWER_CHECK_INTERVAL)
            {
                self.last_power_check = Some(now);
                let power = eco::power();
                if power != self.power {
                    self.power = power;
                    self.apply_features();
                }
            }
        }
        let mouse_down = NSEvent::pressedMouseButtons() != 0;
        if rescan || self.desktop.is_urgent(mouse_down) {
            let height = primary_height(self.mtm);
            self.desktop.poll(now, mouse_down, height);
        }
        if rescan {
            self.last_scan = Some(now);
            if now - self.last_battery_check >= POWER_CHECK_INTERVAL {
                self.last_battery_check = now;
                self.look_at_date();
                return_memory();
                let (house, height) = (self.house(), primary_height(self.mtm));
                for overlay in self.overlays.iter_mut().filter(|_| house.is_some()) {
                    overlay.keep_elf(self.mtm, true, house, height);
                }
            }
            // Also catches displays added, removed, moved or resized.
            let monitors = enumerate_monitors(self.mtm);
            if monitors != self.monitors {
                self.monitors = monitors;
                self.reconcile_overlays();
            }
        }
        let pressed = self.snowing && NSEvent::pressedMouseButtons() != 0;
        if self.snowing && (rescan || pressed) {
            let (windows, panel) = enumerate_windows();
            self.decorate(panel);
            if pressed && windows != self.windows {
                self.last_dragged = Some(now);
            }
            self.windows = windows;
            if rescan {
                self.dock = self.find_dock();
            }
            for overlay in &mut self.overlays {
                overlay.trim_sky(&self.windows);
            }
        }

        let mouse = NSEvent::mouseLocation();
        if Feature::ControlCenter.enabled() {
            let y = primary_height(self.mtm) - mouse.y;
            self.watch_menu_bar(mouse.x as f32, y as f32, dt);
        }
        let cursor = (
            mouse.x as f32 + CURSOR_CENTER.0,
            (primary_height(self.mtm) - mouse.y) as f32 + CURSOR_CENTER.1,
        );
        let path = cursor_path(self.cursor, cursor);
        let old = self.cursor;
        let moved = cursor != self.cursor;
        self.cursor = cursor;
        if moved {
            self.last_moved = now;
        }
        let covered: Vec<bool> = self
            .overlays
            .iter()
            .map(|o| is_covered(&o.monitor, &self.windows))
            .collect();
        let hidden = config::overlays_hidden(self.settings.pause_scope, &covered);
        let Input {
            mut santa,
            mut snowfall,
            ..
        } = self.options;
        if self.eco {
            let shows = self.overlays.iter().any(|o| o.visible && o.sky_shows);
            if self.spells.advance(dt, shows) && santa == Santa::Wait {
                santa = Santa::Now;
            }
            snowfall *= self.spells.snowfall();
        }
        let input = Input {
            pressed,
            option: self.options.option
                && NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Option),
            gust: self.gust(old, cursor, dt),
            santa,
            snowfall,
        };
        let on_screen: Vec<Window> = self.dock.iter().chain(&self.windows).copied().collect();
        for (overlay, hide) in self.overlays.iter_mut().zip(hidden) {
            let hide = hide || !self.snowing;
            if !hide {
                overlay.advance(&on_screen, &path, input, dt);
            }
            overlay.set_visible(!hide);
        }

        if let (Some(lights), Some(primary)) = (&mut self.lights, self.monitors.first()) {
            if rescan {
                lights.poll(now);
            }
            let height = primary_height(self.mtm);
            lights.advance(now, dt, cursor, primary.work_area, height);
        }
        if let (Some(notes), Some(primary)) = (&mut self.notes, self.monitors.first()) {
            let height = primary_height(self.mtm);
            // The tip of the pointer, not its middle.
            let tip = (mouse.x as f32, (height - mouse.y) as f32);
            notes.advance(now, tip, primary.work_area, height);
        }
        let lights_busy = self.lights.as_ref().is_some_and(Lights::busy);

        let still = !self.overlays.iter().any(|o| {
            o.visible && (o.sky_shows && !o.sky.still() || o.snowballs.active() || o.elf_works())
        });
        let saving = self.eco && self.power != Power::Plugged;
        let (snow_interval, sleigh_interval) =
            frame_intervals(self.intensity(), self.smooth && !saving);
        // Most presses select or scroll: only a window that moves needs its snow
        // to keep up.
        let dragging = pressed && self.last_dragged.is_some_and(|t| now - t < RESCAN_INTERVAL);
        let interval = if dragging || lights_busy || self.overlays.iter().any(Overlay::busy) {
            DRAG_INTERVAL
        } else if still {
            let lights_down = self.lights.as_ref().is_some_and(Lights::lowered)
                || self.notes.as_ref().is_some_and(Notes::lowered);
            if self.snowing && (moved || pressed) || self.desktop.waits() {
                MOUSE_INTERVAL
            } else if now - self.last_moved < LINGER || lights_down {
                RESCAN_INTERVAL
            } else {
                QUIET_INTERVAL
            }
        } else if self
            .overlays
            .iter()
            .any(|o| o.visible && (o.sky_shows && o.sky.sleigh_flies() || o.elf_works()))
        {
            sleigh_interval
        } else {
            let frames = self.overlays.iter().map(|o| o.sky.frame());
            snow_interval.max(frames.min().unwrap_or_default())
        };
        self.set_interval(interval);
    }

    /// Remember which menu was opened, with the mouse at a global top-left point.
    fn watch_menu_bar(&mut self, x: f32, y: f32, dt: f32) {
        let monitor = self.monitors.iter().find(|m| m.bounds.contains(x, y));
        let Some(bounds) = monitor.map(|m| m.bounds) else {
            return;
        };
        // Asked last, as only this takes time, and about a little more than a
        // tick, not to miss a click between two.
        if y < (bounds.top + MAX_MENU_BAR_HEIGHT) as f32 && eco::since_click() <= dt as f64 + 0.02 {
            let icon = control_center_icon(menu_bar_items(bounds));
            self.chose_control_center = icon.is_some_and(|r| r.contains(x, y));
        }
    }

    /// Hang tinsel on the system's open `panel`, if any.
    fn decorate(&mut self, panel: Option<Panel>) {
        let panel = panel.filter(|_| Feature::ControlCenter.enabled() && self.chose_control_center);
        if panel != self.garland.as_ref().map(PanelGarland::panel) {
            // Closes the old one first.
            self.garland = None;
            let height = primary_height(self.mtm);
            self.garland = panel.map(|p| PanelGarland::new(self.mtm, p, height));
        } else if let Some(garland) = &mut self.garland {
            let now = Instant::now();
            if now - self.last_twinkle >= TWINKLE {
                self.last_twinkle = now;
                garland.twinkle();
            }
        }
    }

    /// The elf's house, if it is to have one.
    fn house(&self) -> Option<House> {
        (Feature::Elf.enabled() && Feature::House.enabled()).then(|| House::new(eco::battery()))
    }

    /// Send the elf on a display to work.
    fn send_elf(&mut self, display: u32, job: elf::Job) {
        for overlay in &mut self.overlays {
            if let (true, Some(elf)) = (overlay.monitor.id == display, &mut overlay.elf) {
                elf.send(job);
            }
        }
    }

    /// The Dock as a window, unless it is hidden or at the side.
    fn find_dock(&self) -> Option<Window> {
        if !Feature::SnowOnDock.enabled() {
            return None;
        }
        let rect = dock::bounds()?;
        let shown = |m: &Monitor| {
            intersects(m.bounds, rect)
                && m.work_area.bottom < m.bounds.bottom
                && rect.top >= m.work_area.bottom - 2
        };
        let id = sim::DOCK;
        self.monitors
            .iter()
            .any(shown)
            .then_some(Window { id, rect })
    }

    /// Which way the wind blows, if Control is held and the mouse swung sideways.
    fn gust(&self, from: (f32, f32), to: (f32, f32), dt: f32) -> f32 {
        /// Points per second.
        const SWING: f32 = 1200.0;
        let (x, y) = (to.0 - from.0, to.1 - from.1);
        let swung = x.abs() > SWING * dt.max(0.01) && x.abs() > 2.0 * y.abs();
        let held = || NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Control);
        match swung && self.wind && held() {
            true => x.signum(),
            false => 0.0,
        }
    }

    fn set_interval(&self, interval: Duration) {
        if self.timer.interval() != interval {
            self.timer.set_interval(interval);
        }
    }

    /// The chosen amount of snow, or less to save the battery.
    fn intensity(&self) -> Intensity {
        if self.eco && self.power != Power::Plugged {
            Intensity::Low
        } else {
            self.settings.intensity
        }
    }

    fn sim_config(&self) -> sim::Config {
        let settings = Settings {
            intensity: self.intensity(),
            ..self.settings.clone()
        };
        // With fewer frames, flakes that move as far as before in each of them.
        let pace = match settings.intensity {
            _ if self.smooth => 1.0,
            Intensity::Low => 0.5,
            Intensity::Medium => 0.75,
            Intensity::High | Intensity::Max => 1.0,
        };
        let settles = season::ground().is_some();
        sim::Config {
            simulate_snowfall: false,
            snow_on_windows: settles && Feature::SnowOnWindows.enabled(),
            snow_on_floor: settles && Feature::SnowAtBottom.enabled(),
            loose_snow_settles: Feature::SnowPilesUp.enabled(),
            resize_keeps_snow: true,
            fall_speed: sim::Config::default().fall_speed * pace,
            ..settings.to_sim_config()
        }
    }

    /// Give every selected display exactly one overlay, reusing existing ones
    /// so their snow survives.
    fn reconcile_overlays(&mut self) {
        let primary_height = primary_height(self.mtm);
        let cfg = self.sim_config();
        let (elf, house) = (Feature::Elf.enabled(), self.house());
        let displays = self.settings.displays.normalized(self.monitors.len());
        let mut previous = std::mem::take(&mut self.overlays);
        for index in displays.selected_indices(self.monitors.len()) {
            let monitor = self.monitors[index];
            let mut overlay = match previous.iter().position(|o| o.monitor.id == monitor.id) {
                Some(i) => {
                    let mut overlay = previous.swap_remove(i);
                    if overlay.monitor != monitor {
                        overlay.place(monitor, primary_height, &cfg);
                    }
                    overlay
                }
                None => Overlay::new(self.mtm, monitor, primary_height, cfg),
            };
            overlay.keep_elf(self.mtm, elf, house, primary_height);
            overlay.keep_sun(self.mtm, primary_height);
            self.overlays.push(overlay);
        }
    }
}

/// Add a checkbox to `menu`. Unlike an ordinary item, it leaves the menu open.
fn check_item(
    mtm: MainThreadMarker,
    menu: &NSMenu,
    title: &str,
    target: &MenuTarget,
    action: Sel,
) -> Retained<NSButton> {
    /// Where the titles of ordinary items start, and the room around them.
    const INDENT: f64 = 14.0;
    const HEIGHT: f64 = 24.0;
    // SAFETY: `MenuTarget` implements every action given here.
    let button = unsafe {
        NSButton::checkboxWithTitle_target_action(
            &NSString::from_str(title),
            Some(target),
            Some(action),
            mtm,
        )
    };
    button.setFont(Some(&NSFont::menuFontOfSize(0.0)));
    button.sizeToFit();
    let size = button.frame().size;
    button.setFrameOrigin(NSPoint::new(INDENT, (HEIGHT - size.height) / 2.0));
    let row = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(
            NSPoint::ZERO,
            NSSize::new(size.width + 2.0 * INDENT, HEIGHT),
        ),
    );
    row.addSubview(&button);
    let item = NSMenuItem::new(mtm);
    item.setView(Some(&row));
    menu.addItem(&item);
    button
}

/// Show the settings window, or bring it forward if it is already open.
fn open_settings_window() {
    with_app(|app| {
        // Its replacement, `activate`, needs macOS 14.
        #[allow(deprecated)]
        NSApplication::sharedApplication(app.mtm).activateIgnoringOtherApps(true);
        let open = app
            .settings_window
            .as_ref()
            .is_some_and(|w| w.window().is_visible());
        if !open {
            let monitors = enumerate_monitors(app.mtm);
            let current = app.settings.normalized(monitors.len());
            let preview = monitors
                .iter()
                .map(|m| {
                    let b = m.bounds;
                    PreviewMonitor::from_bounds(b.left, b.top, b.right, b.bottom)
                })
                .collect();
            app.settings_window =
                settings_window::create(preview, current, app.settings_tx.clone()).ok();
        }
        if let Some(window) = &app.settings_window {
            let _ = window.show();
        }
    });
}

/// Points from `from` (excluded) to `to` (included), at most a cursor radius
/// apart, so a fast swipe clears a continuous track. Capped for huge jumps.
fn cursor_path(from: (f32, f32), to: (f32, f32)) -> Vec<(f32, f32)> {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let steps = (dx.hypot(dy) / CURSOR_RADIUS).ceil().clamp(1.0, 32.0) as i32;
    (1..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            (from.0 + dx * t, from.1 + dy * t)
        })
        .collect()
}

/// Height of the primary display, which anchors both coordinate systems.
fn primary_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height)
}

/// AppKit rectangle (origin bottom-left, y up) to top-left points.
fn from_cocoa(r: NSRect, primary_height: f64) -> Rect {
    let top = primary_height - r.origin.y - r.size.height;
    Rect::new(
        r.origin.x.round() as i32,
        top.round() as i32,
        (r.origin.x + r.size.width).round() as i32,
        (top + r.size.height).round() as i32,
    )
}

/// Inverse of [`from_cocoa`].
fn to_cocoa(r: Rect, primary_height: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(r.left as f64, primary_height - r.bottom as f64),
        NSSize::new(r.width() as f64, r.height() as f64),
    )
}

/// Every connected display, primary first.
fn enumerate_monitors(mtm: MainThreadMarker) -> Vec<Monitor> {
    let primary_height = primary_height(mtm);
    NSScreen::screens(mtm)
        .iter()
        .filter_map(|screen| {
            let id = screen
                .deviceDescription()
                .objectForKey(ns_string!("NSScreenNumber"))?
                .downcast::<NSNumber>()
                .ok()?
                .unsignedIntValue();
            Some(Monitor {
                id,
                bounds: from_cocoa(screen.frame(), primary_height),
                work_area: from_cocoa(screen.visibleFrame(), primary_height),
            })
        })
        .collect()
}

/// Every normal application window on the current Space, frontmost first, and
/// the Control Center if it is open.
fn enumerate_windows() -> (Vec<Window>, Option<Panel>) {
    let mut windows = Vec::new();
    let mut panel = None;
    for (window, level, owner) in visible_windows() {
        if window.rect.width() < MIN_WINDOW_SIDE || window.rect.height() < MIN_WINDOW_SIDE {
            continue;
        }
        if level == 0 {
            windows.push(window);
        } else if panel.is_none()
            && level > 0
            && window.rect.height() >= MIN_PANEL_HEIGHT
            && is_control_center(owner)
        {
            panel = Some(Panel {
                rect: window.rect,
                level,
            });
        }
    }
    (windows, panel)
}

/// Every visible window with its level and process, frontmost first.
fn visible_windows() -> Vec<(Window, isize, i32)> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(options, 0) else {
        return Vec::new();
    };
    // SAFETY: documented to be an array of string-keyed dictionaries.
    let list = unsafe { list.cast_unchecked::<NSDictionary<NSString, AnyObject>>() };
    let list: &NSArray<NSDictionary<NSString, AnyObject>> = list.as_ref();
    list.iter().filter_map(|info| parse_window(&info)).collect()
}

/// The Control Center's items in the menu bar of the display with `bounds`.
fn menu_bar_items(bounds: Rect) -> Vec<Rect> {
    visible_windows()
        .into_iter()
        .filter(|&(w, level, owner)| {
            level > 0
                && w.rect.height() < MAX_MENU_BAR_HEIGHT
                && w.rect.top == bounds.top
                && contains(bounds, w.rect)
                && is_control_center(owner)
        })
        .map(|(w, ..)| w.rect)
        .collect()
}

/// The icon of the Control Center itself, which macOS keeps next to the clock,
/// the last of its `items`.
fn control_center_icon(mut items: Vec<Rect>) -> Option<Rect> {
    items.sort_by_key(|r| std::cmp::Reverse(r.left));
    items.get(1).copied()
}

/// Taller than any menu bar, also beside a notch.
const MAX_MENU_BAR_HEIGHT: i32 = 50;

/// The Control Center's other windows are its items in the menu bar.
const MIN_PANEL_HEIGHT: i32 = 150;

fn is_control_center(process: i32) -> bool {
    thread_local! {
        /// What was found out: asking took half of all the time this app used.
        static KNOWN: RefCell<HashMap<i32, bool>> = RefCell::default();
    }
    let ask = || {
        let id = ns_string!("com.apple.controlcenter");
        NSRunningApplication::runningApplicationsWithBundleIdentifier(id)
            .iter()
            // SAFETY: takes nothing and returns a `pid_t`.
            .any(|app| process == unsafe { msg_send![&app, processIdentifier] })
    };
    KNOWN.with_borrow_mut(|known| *known.entry(process).or_insert_with(ask))
}

/// A `CGWindowList` entry as a [`Window`], its level (0 for normal ones; menus,
/// the Dock and our overlays are higher) and its process. `None` if it is
/// invisible.
fn parse_window(info: &NSDictionary<NSString, AnyObject>) -> Option<(Window, isize, i32)> {
    let number = |dict: &NSDictionary<NSString, AnyObject>, key: &NSString| {
        Some(
            dict.objectForKey(key)?
                .downcast::<NSNumber>()
                .ok()?
                .as_f64(),
        )
    };
    if number(info, ns_string!("kCGWindowAlpha"))? <= 0.0 {
        return None;
    }
    let bounds = info
        .objectForKey(ns_string!("kCGWindowBounds"))?
        .downcast::<NSDictionary>()
        .ok()?;
    // SAFETY: documented to be a CGRect dictionary, whose keys are strings.
    let bounds = unsafe { bounds.cast_unchecked::<NSString, AnyObject>() };
    let (x, y) = (
        number(bounds, ns_string!("X"))?,
        number(bounds, ns_string!("Y"))?,
    );
    let (w, h) = (
        number(bounds, ns_string!("Width"))?,
        number(bounds, ns_string!("Height"))?,
    );
    let rect = Rect::new(
        x.round() as i32,
        y.round() as i32,
        (x + w).round() as i32,
        (y + h).round() as i32,
    );
    let window = Window {
        id: number(info, ns_string!("kCGWindowNumber"))? as u64,
        rect,
    };
    let level = number(info, ns_string!("kCGWindowLayer"))? as isize;
    let owner = number(info, ns_string!("kCGWindowOwnerPID"))? as i32;
    Some((window, level, owner))
}

/// Whether two rectangles share any area.
fn intersects(a: Rect, b: Rect) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

/// Whether `outer` covers all of `inner`.
fn contains(outer: Rect, inner: Rect) -> bool {
    outer.left <= inner.left
        && outer.top <= inner.top
        && outer.right >= inner.right
        && outer.bottom >= inner.bottom
}

/// The windows overlapping a display with `bounds`, in its local coordinates
/// and the same order.
fn windows_on(windows: &[Window], bounds: Rect) -> Vec<Window> {
    windows
        .iter()
        .filter(|w| intersects(w.rect, bounds))
        .map(|w| Window {
            id: w.id,
            rect: Rect::new(
                w.rect.left - bounds.left,
                w.rect.top - bounds.top,
                w.rect.right - bounds.left,
                w.rect.bottom - bounds.top,
            ),
        })
        .collect()
}

/// The smallest rectangle, in local coordinates, holding every part of a display
/// with `bounds` that no window covers. `windows` are local too. Empty if
/// nothing shows.
fn uncovered_area(bounds: Rect, windows: &[Window]) -> Rect {
    /// Fine enough to follow windows, coarse enough to cost nothing.
    const CELL: i32 = 32;
    let (w, h) = (bounds.width(), bounds.height());
    let mut area: Option<Rect> = None;
    for top in (0..h).step_by(CELL as usize) {
        for left in (0..w).step_by(CELL as usize) {
            let cell = Rect::new(left, top, (left + CELL).min(w), (top + CELL).min(h));
            let covered = windows.iter().any(|w| contains(w.rect, cell));
            if !covered {
                let a = area.unwrap_or(cell);
                area = Some(Rect::new(
                    a.left.min(cell.left),
                    a.top.min(cell.top),
                    a.right.max(cell.right),
                    a.bottom.max(cell.bottom),
                ));
            }
        }
    }
    area.unwrap_or(Rect::new(0, 0, 0, 0))
}

/// Whether the frontmost window on `monitor` is maximized or fullscreen, which
/// pauses its snow.
fn is_covered(monitor: &Monitor, windows: &[Window]) -> bool {
    let area = monitor.work_area;
    windows
        .iter()
        .find(|w| intersects(w.rect, monitor.bounds))
        .is_some_and(|w| contains(w.rect, area))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second display to the right of a 1000x800 primary, with a 25 pt menu
    /// bar and a 75 pt Dock.
    const SECOND: Monitor = Monitor {
        id: 2,
        bounds: Rect::new(1000, 0, 2000, 800),
        work_area: Rect::new(1000, 25, 2000, 725),
    };

    fn window(id: u64, left: i32, top: i32, right: i32, bottom: i32) -> Window {
        Window {
            id,
            rect: Rect::new(left, top, right, bottom),
        }
    }

    #[test]
    fn tinsel_is_for_the_control_center_icon_only() {
        let item = |left, width| Rect::new(left, 0, left + width, 30);
        let (bluetooth, wifi) = (item(1323, 32), item(1426, 38));
        let (icon, clock) = (item(1605, 42), item(1647, 145));
        let found = control_center_icon(vec![bluetooth, icon, clock, wifi]);
        assert_eq!(found, Some(icon));
        assert_eq!(control_center_icon(vec![clock]), None);
    }

    #[test]
    fn cocoa_rects_flip_and_round_trip() {
        // 100 pt up from the bottom of an 800 pt display, 50 pt tall.
        let cocoa = NSRect::new(NSPoint::new(10.0, 100.0), NSSize::new(200.0, 50.0));
        let rect = from_cocoa(cocoa, 800.0);
        assert_eq!(rect, Rect::new(10, 650, 210, 700));
        assert_eq!(to_cocoa(rect, 800.0), cocoa);
    }

    #[test]
    fn cursor_path_leaves_no_gaps() {
        assert_eq!(cursor_path((5.0, 5.0), (5.0, 5.0)), [(5.0, 5.0)]);
        let path = cursor_path((0.0, 0.0), (100.0, 0.0));
        assert_eq!(path.last(), Some(&(100.0, 0.0)));
        assert!(path[0].0 <= CURSOR_RADIUS);
        assert!(path.windows(2).all(|p| p[1].0 - p[0].0 <= CURSOR_RADIUS));
    }

    #[test]
    fn windows_are_filtered_and_made_local() {
        let all = [window(1, 0, 0, 500, 500), window(2, 900, 100, 1300, 400)];
        assert_eq!(
            windows_on(&all, SECOND.bounds),
            [window(2, -100, 100, 300, 400)]
        );
    }

    #[test]
    fn only_a_frontmost_maximized_window_covers() {
        let maximized = window(1, 1000, 25, 2000, 725);
        let small = window(2, 1200, 200, 1500, 400);
        let elsewhere = window(3, 0, 0, 500, 500);
        assert!(is_covered(&SECOND, &[elsewhere, maximized, small]));
        assert!(!is_covered(&SECOND, &[small, maximized]));
        assert!(!is_covered(&SECOND, &[elsewhere]));
    }

    #[test]
    fn only_the_uncovered_part_of_the_sky_shows() {
        let bounds = Rect::new(0, 0, 640, 320);
        assert_eq!(uncovered_area(bounds, &[]), bounds);
        // The left half is covered: snow shows on the right only.
        let left_half = window(1, 0, 0, 320, 320);
        assert_eq!(
            uncovered_area(bounds, &[left_half]),
            Rect::new(320, 0, 640, 320)
        );
        let right_half = window(2, 320, 0, 640, 320);
        assert_eq!(uncovered_area(bounds, &[left_half, right_half]).width(), 0);
    }

    #[test]
    fn only_growing_snow_waits_to_be_drawn() {
        let mut field = SnowField::new(
            800.0,
            600.0,
            sim::Config {
                simulate_snowfall: false,
                ..sim::Config::default()
            },
        );
        field.set_windows(&[window(1, 100, 200, 500, 400)]);
        let mut scene = |seconds: i32, left: i32| -> Scene {
            field.set_windows(&[window(1, left, 200, left + 400, 400)]);
            for _ in 0..seconds * 10 {
                field.step(0.1);
            }
            (
                field.window_rects().collect(),
                field.renderables().collect(),
            )
        };
        let before = scene(8, 100);
        let grown = scene(4, 100);
        assert!(only_grew(&before, &grown));
        // Snow taken away, or a window that moved, shows at once.
        assert!(!only_grew(&grown, &before));
        assert!(!only_grew(&grown, &scene(0, 90)));
    }
}
