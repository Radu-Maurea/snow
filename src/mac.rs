//! The macOS front end: overlays, window tracking, menu bar item, app loop.
//!
//! The counterpart of the Windows modules (`app`, `overlay`, `render`,
//! `windows_scan`, `monitor`, `tray`), driving the same simulation, rasterizer
//! and settings window. What differs from Windows:
//!
//! * **One thread, one loop.** AppKit and Slint must both run on the main
//!   thread, so Slint's event loop is the app's loop: a [`slint::Timer`] ticks
//!   the snow, and the settings window lives in the same loop. The timer is
//!   stopped while paused, so the app is then idle.
//! * **The Dock is not the floor.** The overlay sits above app windows but below
//!   the Dock and menu bar. Snow lands on the bottom edge of the screen, behind
//!   the Dock (which spans only part of the width, unlike the taskbar).
//! * **Coordinates** are points with a top-left origin on the primary display,
//!   as `CGWindowList` reports them. AppKit's bottom-left ones are flipped by
//!   [`from_cocoa`].
//!
//! None of this needs a privacy permission: window bounds and the cursor
//! position are readable without Screen Recording or Accessibility access.

use std::cell::RefCell;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{define_class, msg_send, sel, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSColor,
    NSControlStateValueOff, NSControlStateValueOn, NSEvent, NSImage, NSMainMenuWindowLevel, NSMenu,
    NSMenuItem, NSScreen, NSSquareStatusItemLength, NSStatusBar, NSStatusItem, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption};
use objc2_foundation::{
    ns_string, NSArray, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString,
};
use objc2_io_surface::{
    IOSurface, IOSurfaceLockOptions, IOSurfacePropertyKey, IOSurfacePropertyKeyBytesPerElement,
    IOSurfacePropertyKeyBytesPerRow, IOSurfacePropertyKeyHeight, IOSurfacePropertyKeyPixelFormat,
    IOSurfacePropertyKeyWidth,
};
use slint::ComponentHandle;

use crate::config::{self, Settings};
use crate::geom::{Rect, Vec2};
use crate::raster::{Bgra, Painter};
use crate::settings_window::{self, PreviewMonitor};
use crate::sim::{SnowField, Window};
use crate::SettingsWindow;

/// Time between frames, for about 60 per second.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// How often windows and displays are re-read. While a mouse button is down
/// windows are re-read every frame, so snow follows a dragged window.
const RESCAN_INTERVAL: Duration = Duration::from_millis(200);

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

/// Buffers per overlay: one on screen, one queued, one free to draw into.
const SURFACE_COUNT: usize = 3;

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

impl Surface {
    fn new(width: i32, height: i32) -> Option<Self> {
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
        Some(Self {
            io,
            painter: Painter::new(width, height),
        })
    }

    fn draw(&mut self, field: &SnowField) {
        let len = (self.io.bytesPerRow() / 4 * self.io.height()) as usize;
        self.io
            .lockWithOptions_seed(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
        // SAFETY: the surface is locked and holds `len` 4-byte BGRA pixels.
        let buf = unsafe {
            std::slice::from_raw_parts_mut(self.io.baseAddress().as_ptr().cast::<Bgra>(), len)
        };
        self.painter.begin_frame(buf);
        self.painter.draw(buf, field);
        self.io
            .unlockWithOptions_seed(IOSurfaceLockOptions::empty(), std::ptr::null_mut());
    }
}

/// The transparent, click-through window over one display, and its snow.
struct Overlay {
    monitor: Monitor,
    window: Retained<NSWindow>,
    /// Oldest first; the last one is on screen.
    surfaces: Vec<Surface>,
    field: SnowField,
    visible: bool,
}

impl Overlay {
    fn new(mtm: MainThreadMarker, monitor: Monitor, primary_height: f64, cfg: crate::sim::Config) -> Self {
        // SAFETY: a plain designated initializer; `setReleasedWhenClosed(false)`
        // leaves ownership with the `Retained`.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                NSRect::ZERO,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        window.setIgnoresMouseEvents(true);
        window.setCanHide(false);
        window.setLevel(OVERLAY_LEVEL);
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        if let Some(view) = window.contentView() {
            view.setWantsLayer(true);
        }
        let (w, h) = (monitor.bounds.width(), monitor.bounds.height());
        let mut overlay = Self {
            monitor,
            window,
            surfaces: Vec::new(),
            field: SnowField::new(w as f32, h as f32, cfg),
            visible: false,
        };
        overlay.place(monitor, primary_height);
        overlay
    }

    /// Fit the window, buffers and field to `monitor`, keeping settled snow.
    fn place(&mut self, monitor: Monitor, primary_height: f64) {
        let (w, h) = (monitor.bounds.width(), monitor.bounds.height());
        self.monitor = monitor;
        self.window
            .setFrame_display(to_cocoa(monitor.bounds, primary_height), false);
        self.field.resize(w as f32, h as f32);
        // shortcut: one pixel per point, scaled up on Retina. It costs a quarter
        // of the drawing and snow is soft anyway; draw at backingScaleFactor if
        // crystals must be razor sharp.
        //
        // Rows are padded to 16 pixels, the alignment IOSurface needs; the layer
        // shows only the first `w` columns.
        let padded = (w + 15) / 16 * 16;
        self.surfaces = (0..SURFACE_COUNT)
            .filter_map(|_| Surface::new(padded, h))
            .collect();
        if let Some(layer) = self.window.contentView().and_then(|v| v.layer()) {
            layer.setContentsRect(NSRect::new(
                NSPoint::ZERO,
                NSSize::new(w as f64 / padded as f64, 1.0),
            ));
        }
    }

    fn set_visible(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            self.window.orderFrontRegardless();
        } else {
            self.window.orderOut(None);
        }
    }

    /// Advance the snow by `dt` seconds and put the new frame on screen.
    /// `cursor_path` holds the points the cursor passed since the last frame.
    fn advance(&mut self, windows: &[Window], cursor_path: &[(f32, f32)], dt: f32) {
        let b = self.monitor.bounds;
        self.field.set_windows(&windows_on(windows, b));
        for &(x, y) in cursor_path.iter().filter(|p| b.contains(p.0, p.1)) {
            let local = Vec2::new(x - b.left as f32, y - b.top as f32);
            self.field
                .apply_cursor(local, CURSOR_RADIUS, CURSOR_STRENGTH);
        }
        self.field.step(dt);

        // Never draw into a buffer the window server is still showing; if all
        // are busy, skip presenting this frame.
        let Some(free) = self.surfaces.iter().position(|s| !s.io.isInUse()) else {
            return;
        };
        let mut surface = self.surfaces.remove(free);
        surface.draw(&self.field);
        if let Some(layer) = self.window.contentView().and_then(|v| v.layer()) {
            // SAFETY: an IOSurface is a documented `contents` type.
            unsafe { layer.setContents(Some(&surface.io)) };
        }
        self.surfaces.push(surface);
    }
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
    cursor: (f32, f32),
    timer: slint::Timer,
    last_frame: Instant,
    last_scan: Option<Instant>,
    toggle_item: Retained<NSMenuItem>,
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

        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: Option<&AnyObject>) {
            open_settings_window();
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

/// Run the overlay until the user quits.
pub fn run() -> Result<(), slint::PlatformError> {
    let mtm = MainThreadMarker::new().expect("main() runs on the main thread");
    // Deferred so it runs inside the event loop, once AppKit has launched.
    slint::Timer::single_shot(Duration::ZERO, move || {
        // Menu bar app: no Dock icon.
        NSApplication::sharedApplication(mtm)
            .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        APP.with(|app| *app.borrow_mut() = Some(App::new(mtm)));
        with_app(App::start);
    });
    slint::run_event_loop_until_quit()?;
    // Close the overlays while AppKit is still alive.
    APP.with(|app| app.borrow_mut().take());
    Ok(())
}

impl App {
    fn new(mtm: MainThreadMarker) -> Self {
        let (settings_tx, settings_rx) = channel();
        let target = MenuTarget::new(mtm);
        let menu = NSMenu::new(mtm);
        let item = |title: &str, action, key: &str| {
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
        let toggle_item = item("Toggle snow", sel!(toggleSnow:), "");
        item("Settings…", sel!(openSettings:), ",");
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        item("Quit", sel!(quitSnow:), "q");

        let status_item = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        if let Some(button) = status_item.button(mtm) {
            let icon = NSImage::imageWithSystemSymbolName_accessibilityDescription(
                ns_string!("snowflake"),
                Some(ns_string!("snow")),
            );
            button.setImage(icon.as_deref());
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
            cursor: (0.0, 0.0),
            timer: slint::Timer::default(),
            last_frame: Instant::now(),
            last_scan: None,
            toggle_item,
            _status_item: status_item,
            _menu_target: target,
        }
    }

    fn start(&mut self) {
        // Force a scan, and do not simulate the time spent paused.
        self.last_scan = None;
        self.last_frame = Instant::now();
        self.timer
            .start(slint::TimerMode::Repeated, FRAME_INTERVAL, || {
                with_app(App::tick)
            });
        self.toggle_item.setState(NSControlStateValueOn);
    }

    fn toggle(&mut self) {
        if !self.timer.running() {
            self.start();
            return;
        }
        self.timer.stop();
        self.toggle_item.setState(NSControlStateValueOff);
        for overlay in &mut self.overlays {
            overlay.set_visible(false);
        }
    }

    /// One frame.
    fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;

        if let Some(settings) = self.settings_rx.try_iter().last() {
            self.settings = settings;
            self.reconcile_overlays();
            let cfg = self.settings.to_sim_config();
            for overlay in &mut self.overlays {
                overlay.field.set_config(cfg);
            }
        }

        let rescan = self.last_scan.is_none_or(|t| now - t >= RESCAN_INTERVAL);
        if rescan {
            self.last_scan = Some(now);
            // Also catches displays added, removed, moved or resized.
            let monitors = enumerate_monitors(self.mtm);
            if monitors != self.monitors {
                self.monitors = monitors;
                self.reconcile_overlays();
            }
        }
        if rescan || NSEvent::pressedMouseButtons() != 0 {
            self.windows = enumerate_windows();
        }

        let mouse = NSEvent::mouseLocation();
        let cursor = (
            mouse.x as f32 + CURSOR_CENTER.0,
            (primary_height(self.mtm) - mouse.y) as f32 + CURSOR_CENTER.1,
        );
        let path = cursor_path(self.cursor, cursor);
        self.cursor = cursor;
        let covered: Vec<bool> = self
            .overlays
            .iter()
            .map(|o| is_covered(&o.monitor, &self.windows))
            .collect();
        let hidden = config::overlays_hidden(self.settings.pause_scope, &covered);
        for (overlay, hide) in self.overlays.iter_mut().zip(hidden) {
            if !hide {
                overlay.advance(&self.windows, &path, dt);
            }
            overlay.set_visible(!hide);
        }
    }

    /// Give every selected display exactly one overlay, reusing existing ones
    /// so their snow survives.
    fn reconcile_overlays(&mut self) {
        let primary_height = primary_height(self.mtm);
        let cfg = self.settings.to_sim_config();
        let displays = self.settings.displays.normalized(self.monitors.len());
        let mut previous = std::mem::take(&mut self.overlays);
        for index in displays.selected_indices(self.monitors.len()) {
            let monitor = self.monitors[index];
            let overlay = match previous.iter().position(|o| o.monitor.id == monitor.id) {
                Some(i) => {
                    let mut overlay = previous.swap_remove(i);
                    if overlay.monitor != monitor {
                        overlay.place(monitor, primary_height);
                    }
                    overlay
                }
                None => Overlay::new(self.mtm, monitor, primary_height, cfg),
            };
            self.overlays.push(overlay);
        }
    }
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

/// Every normal application window on the current Space, frontmost first.
fn enumerate_windows() -> Vec<Window> {
    let options = CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(list) = CGWindowListCopyWindowInfo(options, 0) else {
        return Vec::new();
    };
    // SAFETY: documented to be an array of string-keyed dictionaries.
    let list = unsafe { list.cast_unchecked::<NSDictionary<NSString, AnyObject>>() };
    let list: &NSArray<NSDictionary<NSString, AnyObject>> = list.as_ref();
    list.iter().filter_map(|info| parse_window(&info)).collect()
}

/// A `CGWindowList` entry as a [`Window`], or `None` if snow should ignore it:
/// not at the normal window level (menus, Dock, our overlays), invisible, or
/// tiny.
fn parse_window(info: &NSDictionary<NSString, AnyObject>) -> Option<Window> {
    let number = |dict: &NSDictionary<NSString, AnyObject>, key: &NSString| {
        Some(dict.objectForKey(key)?.downcast::<NSNumber>().ok()?.as_f64())
    };
    if number(info, ns_string!("kCGWindowLayer"))? != 0.0
        || number(info, ns_string!("kCGWindowAlpha"))? <= 0.0
    {
        return None;
    }
    let bounds = info
        .objectForKey(ns_string!("kCGWindowBounds"))?
        .downcast::<NSDictionary>()
        .ok()?;
    // SAFETY: documented to be a CGRect dictionary, whose keys are strings.
    let bounds = unsafe { bounds.cast_unchecked::<NSString, AnyObject>() };
    let (x, y) = (number(bounds, ns_string!("X"))?, number(bounds, ns_string!("Y"))?);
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
    (rect.width() >= MIN_WINDOW_SIDE && rect.height() >= MIN_WINDOW_SIDE).then_some(Window {
        id: number(info, ns_string!("kCGWindowNumber"))? as u64,
        rect,
    })
}

/// Whether two rectangles share any area.
fn intersects(a: Rect, b: Rect) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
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

/// Whether the frontmost window on `monitor` is maximized or fullscreen, which
/// pauses its snow.
fn is_covered(monitor: &Monitor, windows: &[Window]) -> bool {
    let area = monitor.work_area;
    windows
        .iter()
        .find(|w| intersects(w.rect, monitor.bounds))
        .is_some_and(|w| {
            let r = w.rect;
            r.left <= area.left && r.top <= area.top && r.right >= area.right && r.bottom >= area.bottom
        })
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
}
