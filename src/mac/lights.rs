//! The string of lights at the right edge of the screen, on which screenshots
//! are hung.
//!
//! It is pulled up most of the time, with one bulb left peeking out. It comes
//! down for a new screenshot and while the pointer is on it. Screenshots taken
//! to the clipboard also light the CLIPBOARD sign, until something else is
//! copied.
//!
//! Finding screenshots costs one `stat` of their folder and one pasteboard
//! counter per [`Lights::poll`].

use std::cell::Cell;
use std::ffi::{c_char, c_int, c_void, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource,
    NSEvent, NSImage, NSPasteboard, NSView, NSWindow, NSWorkspace,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColor, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo,
};
use objc2_foundation::{NSArray, NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_quartz_core::{kCAGravityResizeAspectFill, CALayer};

use super::prefs;
use super::sky::{image, image_layer, overlay_window};
use super::{show, to_cocoa, with_app, without_animation, OVERLAY_LEVEL};
use crate::geom::Rect;
use crate::raster;

/// Most screenshots on the string; the oldest falls off.
const MAX_CARDS: usize = 5;

/// How long the string stays down after a screenshot, and after the pointer
/// leaves.
const STAY: Duration = Duration::from_secs(5);
const LINGER: Duration = Duration::from_millis(600);

/// Seconds to come down or go up.
const SLIDE_SECONDS: f32 = 0.45;

/// Time between twinkles. Not a system animation: that would make the window
/// server composite the screen at its full rate.
const TWINKLE: Duration = Duration::from_millis(600);

/// How long to keep looking after the screenshot folder changed: the file is
/// marked as a screenshot a moment after it appears.
const SETTLE: Duration = Duration::from_secs(2);

/// Only files this new count, so renaming an old screenshot does not.
const FRESH: Duration = Duration::from_secs(60);

// Layout, in points from the top left of the string's own area.
const WIDTH: i32 = 200;
/// What shows when pulled up.
const PEEK: (i32, i32) = (44, 32);
const SIGN: Rect = Rect::new(4, 6, 172, 36);
const CARD: (i32, i32) = (148, 92);
const CARD_LEFT: i32 = 16;
const CARD_GAP: i32 = 14;
const CLOSE_SIDE: i32 = 20;
const BULB_SIDE: i32 = 30;
const BULB_STEP: i32 = 34;
/// Length with nothing on it.
const SHORT: i32 = 200;

pub const BULB_COLORS: [(u8, u8, u8); 4] = [
    (255, 72, 66),
    (255, 196, 60),
    (70, 214, 110),
    (84, 156, 255),
];

struct Card {
    file: PathBuf,
    picture: CFRetained<CGImage>,
    /// Taken to the clipboard, not to a file.
    clipboard: bool,
}

pub struct Lights {
    window: Retained<NSWindow>,
    view: Retained<LightsView>,
    /// Everything on the string, rebuilt when that changes.
    content: Retained<CALayer>,
    bulbs: Vec<Retained<CALayer>>,
    cards: Vec<Card>,
    /// Whether the clipboard holds a screenshot.
    sign: bool,
    /// 0 pulled up, 1 all the way down.
    lowered: f32,
    stay_until: Instant,
    twinkled: Instant,
    twinkle_phase: usize,
    /// Where the window was last put.
    frame: Rect,
    /// Modification time of the screenshot folder when last listed.
    folder_time: Option<SystemTime>,
    look_until: Instant,
    /// Screenshots already hung, even if taken off since.
    seen: Vec<PathBuf>,
    clipboard_count: isize,
}

impl Lights {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let window = overlay_window(mtm, OVERLAY_LEVEL);
        window.setIgnoresMouseEvents(false);
        let view = LightsView::new(mtm);
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        let content = CALayer::new();
        if let Some(root) = view.layer() {
            root.addSublayer(&content);
        }
        let now = Instant::now();
        let mut lights = Self {
            window,
            view,
            content,
            bulbs: Vec::new(),
            cards: Vec::new(),
            sign: false,
            lowered: 0.0,
            stay_until: now,
            twinkled: now,
            twinkle_phase: 0,
            frame: Rect::new(0, 0, 0, 0),
            folder_time: modified(&screenshot_folder()),
            look_until: now,
            seen: Vec::new(),
            clipboard_count: NSPasteboard::generalPasteboard().changeCount(),
        };
        lights.rebuild();
        lights
    }

    /// Whether any more than the peeking bulb shows.
    pub fn lowered(&self) -> bool {
        self.lowered > 0.0
    }

    /// Whether the string is moving.
    pub fn busy(&self) -> bool {
        self.lowered != self.target(Instant::now())
    }

    fn target(&self, now: Instant) -> f32 {
        if now < self.stay_until {
            1.0
        } else {
            0.0
        }
    }

    /// Look for new screenshots, in the screenshot folder and on the clipboard.
    pub fn poll(&mut self, now: Instant) {
        let folder = screenshot_folder();
        let time = modified(&folder);
        if time != self.folder_time {
            self.folder_time = time;
            self.look_until = now + SETTLE;
        }
        if now < self.look_until {
            for file in fresh_screenshots(&folder) {
                if !self.seen.contains(&file) {
                    self.seen.push(file.clone());
                    self.hang(file, false, now);
                }
            }
        }

        let pasteboard = NSPasteboard::generalPasteboard();
        let count = pasteboard.changeCount();
        if count == self.clipboard_count {
            return;
        }
        self.clipboard_count = count;
        let types: Vec<String> = pasteboard
            .types()
            .map(|t| t.iter().map(|t| t.to_string()).collect())
            .unwrap_or_default();
        // shortcut: before macOS 10.14 the tool may be gone before we look, so
        // the sign can stay dark there; look sooner if that matters.
        let is_screenshot = is_bare_image(&types) && screenshot_tool_runs();
        if is_screenshot {
            if let Some(file) = save_clipboard_image(&pasteboard, count) {
                self.hang(file, true, now);
            }
            self.stay_until = now + STAY;
        }
        if is_screenshot != self.sign {
            self.sign = is_screenshot;
            self.rebuild();
        }
    }

    fn hang(&mut self, file: PathBuf, clipboard: bool, now: Instant) {
        // Screen recordings and the like have no picture to show.
        let Some(picture) = thumbnail(&file) else {
            return;
        };
        self.cards.insert(
            0,
            Card {
                file,
                picture,
                clipboard,
            },
        );
        self.cards.truncate(MAX_CARDS);
        self.stay_until = now + STAY;
        self.rebuild();
    }

    /// Move the string for the pointer at `cursor` and hang it in the top right
    /// corner of `area`, both in global top-left points.
    pub fn advance(
        &mut self,
        now: Instant,
        dt: f32,
        cursor: (f32, f32),
        area: Rect,
        primary_height: f64,
    ) {
        if self.frame.contains(cursor.0, cursor.1) {
            self.stay_until = self.stay_until.max(now + LINGER);
        }
        let step = dt / SLIDE_SECONDS;
        self.lowered = if self.target(now) > self.lowered {
            (self.lowered + step).min(1.0)
        } else {
            (self.lowered - step).max(self.target(now))
        };

        if now - self.twinkled >= TWINKLE && self.lowered > 0.0 {
            self.twinkled = now;
            self.twinkle_phase += 1;
            self.twinkle();
        }

        let frame = window_frame(area, length(self.cards.len(), self.sign), self.lowered);
        if frame != self.frame {
            self.frame = frame;
            self.window
                .setFrame_display(to_cocoa(frame, primary_height), false);
            self.place_content();
        }
        if !self.window.isVisible() {
            show(&self.window, true);
        }
    }

    /// The window shows the lower right end of the string.
    fn place_content(&self) {
        let x = (self.frame.width() - WIDTH) as f64;
        let height = length(self.cards.len(), self.sign) as f64;
        without_animation(|| {
            self.content.setFrame(NSRect::new(
                NSPoint::new(x, 0.0),
                NSSize::new(WIDTH as f64, height),
            ))
        });
    }

    fn twinkle(&self) {
        without_animation(|| {
            for (i, bulb) in self.bulbs.iter().enumerate() {
                // The last one shows when pulled up, and stays lit.
                let lit = i + 1 == self.bulbs.len() || (i + self.twinkle_phase) % 3 != 0;
                bulb.setOpacity(if lit { 1.0 } else { 0.35 });
            }
        });
    }

    /// Make the layers for what is on the string now.
    fn rebuild(&mut self) {
        let length = length(self.cards.len(), self.sign);
        let fresh = CALayer::new();
        let add = |layer: &CALayer, r: Rect| {
            layer.setFrame(NSRect::new(
                NSPoint::new(r.left as f64, (length - r.bottom) as f64),
                NSSize::new(r.width() as f64, r.height() as f64),
            ));
            fresh.addSublayer(layer);
        };

        let wire = raster::wire_sprite(WIDTH, length, wire_x);
        add(
            &image_layer(&image(WIDTH, length, &wire)),
            Rect::new(0, 0, WIDTH, length),
        );
        if self.sign {
            let (w, h) = (SIGN.width() * 2, SIGN.height() * 2);
            let sign = raster::sign_sprite(w, h, "CLIPBOARD", &BULB_COLORS);
            add(&image_layer(&image(w, h, &sign)), SIGN);
        }

        let bulbs = BULB_COLORS.map(|rgb| {
            let side = BULB_SIDE * 2;
            image(side, side, &raster::bulb_sprite(side, rgb))
        });
        self.bulbs.clear();
        let mut y = length - PEEK.1 / 2;
        while y > BULB_SIDE / 2 {
            let layer = image_layer(&bulbs[self.bulbs.len() % bulbs.len()]);
            let x = wire_x(y as f32) as i32;
            let half = BULB_SIDE / 2;
            add(&layer, Rect::new(x - half, y - half, x + half, y + half));
            self.bulbs.push(layer);
            y -= BULB_STEP;
        }
        // From the top down, so the peeking one is last.
        self.bulbs.reverse();

        let white = CGColor::new_generic_gray(1.0, 1.0);
        let gold = CGColor::new_generic_rgb(1.0, 0.77, 0.24, 1.0);
        let close = image(
            CLOSE_SIDE * 2,
            CLOSE_SIDE * 2,
            &raster::close_sprite(CLOSE_SIDE * 2),
        );
        for (i, card) in self.cards.iter().enumerate() {
            let layer = image_layer(&card.picture);
            // SAFETY: a constant exported by QuartzCore.
            layer.setContentsGravity(unsafe { kCAGravityResizeAspectFill });
            layer.setMasksToBounds(true);
            layer.setCornerRadius(5.0);
            layer.setBackgroundColor(Some(&white));
            layer.setBorderColor(Some(if card.clipboard { &gold } else { &white }));
            layer.setBorderWidth(3.0);
            let r = card_rect(i, self.sign);
            add(&layer, r);
            if card.clipboard {
                let tag = Rect::new(r.left + 14, r.bottom - 26, r.right - 14, r.bottom - 7);
                let (w, h) = (tag.width() * 2, tag.height() * 2);
                let sign = raster::sign_sprite(w, h, "CLIPBOARD", &BULB_COLORS[1..2]);
                add(&image_layer(&image(w, h, &sign)), tag);
            }
            add(&image_layer(&close), close_rect(i, self.sign));
        }

        without_animation(|| {
            self.content.removeFromSuperlayer();
            if let Some(root) = self.view.layer() {
                root.addSublayer(&fresh);
            }
        });
        self.content = fresh;
        self.place_content();
        self.twinkle();
    }

    /// What is at a point of the view, whose origin is at the bottom left.
    fn hit(&self, p: NSPoint) -> Option<Hit> {
        let x = p.x as f32 + (WIDTH - self.frame.width()) as f32;
        let y = length(self.cards.len(), self.sign) as f32 - p.y as f32;
        hit(self.cards.len(), self.sign, x, y)
    }

    /// Take a card off, or return the file to open, for a click at `p`.
    fn click(&mut self, p: NSPoint) -> Option<PathBuf> {
        match self.hit(p)? {
            Hit::Close(i) => {
                self.cards.remove(i);
                self.rebuild();
                None
            }
            Hit::Card(i) => Some(self.cards[i].file.clone()),
        }
    }
}

impl Drop for Lights {
    fn drop(&mut self) {
        self.window.close();
    }
}

#[derive(Debug, PartialEq)]
enum Hit {
    Card(usize),
    Close(usize),
}

fn hit(cards: usize, sign: bool, x: f32, y: f32) -> Option<Hit> {
    (0..cards).find_map(|i| {
        if close_rect(i, sign).contains(x, y) {
            Some(Hit::Close(i))
        } else {
            card_rect(i, sign).contains(x, y).then_some(Hit::Card(i))
        }
    })
}

fn card_rect(i: usize, sign: bool) -> Rect {
    let first = if sign {
        SIGN.bottom + CARD_GAP
    } else {
        CARD_GAP
    };
    let top = first + i as i32 * (CARD.1 + CARD_GAP);
    Rect::new(CARD_LEFT, top, CARD_LEFT + CARD.0, top + CARD.1)
}

/// On the card's top left corner, slightly over its edge.
fn close_rect(i: usize, sign: bool) -> Rect {
    let r = card_rect(i, sign);
    let (left, top) = (r.left - 7, r.top - 7);
    Rect::new(left, top, left + CLOSE_SIDE, top + CLOSE_SIDE)
}

/// Length of the whole string, with an end to peek out below the last card.
fn length(cards: usize, sign: bool) -> i32 {
    let last = match cards {
        0 => 0,
        n => card_rect(n - 1, sign).bottom,
    };
    (last + PEEK.1 + CARD_GAP).max(SHORT)
}

/// The wire's gentle waves down the right side.
fn wire_x(y: f32) -> f32 {
    (WIDTH - 20) as f32 + 4.0 * (y / 23.0).sin()
}

/// The window for a string `length` long in the top right corner of `area`.
fn window_frame(area: Rect, length: i32, lowered: f32) -> Rect {
    let eased = lowered * lowered * (3.0 - 2.0 * lowered);
    let height = PEEK.1 + ((length - PEEK.1) as f32 * eased).round() as i32;
    let width = if lowered > 0.0 { WIDTH } else { PEEK.0 };
    Rect::new(area.right - width, area.top, area.right, area.top + height)
}

/// Whether a pasteboard with these types holds a picture and nothing that says
/// where it was copied from.
fn is_bare_image(types: &[String]) -> bool {
    let has = |part: &str| types.iter().any(|t| t.to_lowercase().contains(part));
    (has("public.png") || has("public.tiff"))
        && !["url", "html", "text", "string", "rtf", "filename"]
            .iter()
            .any(|part| has(part))
}

fn screenshot_folder() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    match prefs::screenshot_folder() {
        Some(folder) => match folder.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(folder),
        },
        None => home.join("Desktop"),
    }
}

fn modified(folder: &Path) -> Option<SystemTime> {
    folder.metadata().ok()?.modified().ok()
}

/// Files in `folder` just created by the system's screenshot tool.
fn fresh_screenshots(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = folder.read_dir() else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| !e.file_name().as_bytes().starts_with(b"."))
        .filter(|e| {
            e.metadata()
                .and_then(|m| m.created())
                .is_ok_and(|t| t.elapsed().unwrap_or_default() < FRESH)
        })
        .map(|e| e.path())
        .filter(|p| is_marked_screenshot(p))
        .collect()
}

// From libSystem, which every program links.
extern "C" {
    fn getxattr(
        path: *const c_char,
        name: *const c_char,
        value: *mut c_void,
        size: usize,
        position: u32,
        options: c_int,
    ) -> isize;
    fn proc_listallpids(buffer: *mut c_void, size: c_int) -> c_int;
    fn proc_name(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
}

/// The mark Spotlight finds screenshots by.
fn is_marked_screenshot(file: &Path) -> bool {
    let Ok(path) = CString::new(file.as_os_str().as_bytes()) else {
        return false;
    };
    let name = c"com.apple.metadata:kMDItemIsScreenCapture";
    // SAFETY: valid strings; without a buffer only the size is returned.
    unsafe { getxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0, 0, 0) > 0 }
}

/// Whether the system's screenshot tool is running, as it is only while taking
/// one and briefly after.
fn screenshot_tool_runs() -> bool {
    let mut pids = vec![0 as c_int; 8192];
    // SAFETY: the size is that of the buffer.
    let count = unsafe {
        proc_listallpids(
            pids.as_mut_ptr().cast(),
            std::mem::size_of_val(pids.as_slice()) as c_int,
        )
    };
    pids.iter().take(count.max(0) as usize).any(|&pid| {
        let mut name = [0u8; 64];
        // SAFETY: as above.
        let len = unsafe { proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
        name[..len.clamp(0, 64) as usize].starts_with(b"screencapture")
    })
}

/// Write the clipboard's picture to a file, to open and drag like the others.
/// The system clears out its temporary folder by itself.
fn save_clipboard_image(pasteboard: &NSPasteboard, count: isize) -> Option<PathBuf> {
    let (data, extension) = [("public.png", "png"), ("public.tiff", "tiff")]
        .iter()
        .find_map(|(t, e)| Some((pasteboard.dataForType(&NSString::from_str(t))?, e)))?;
    let name = format!("Screenshot {}-{count}.{extension}", std::process::id());
    let file = std::env::temp_dir().join(name);
    std::fs::write(&file, data.to_vec()).ok()?;
    Some(file)
}

/// The picture in `file`, scaled to fill a card on a Retina display.
fn thumbnail(file: &Path) -> Option<CFRetained<CGImage>> {
    let path = NSString::from_str(file.to_str()?);
    let full = NSImage::initWithContentsOfFile(NSImage::alloc(), &path)?;
    // SAFETY: null means the image's own size, and there are no hints.
    let full =
        unsafe { full.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;
    let (w, h) = (
        CGImage::width(Some(&full)) as f64,
        CGImage::height(Some(&full)) as f64,
    );
    let scale = (CARD.0 as f64 * 2.0 / w)
        .max(CARD.1 as f64 * 2.0 / h)
        .min(1.0);
    // A very long strip would still be large; the card crops it anyway.
    let (w, h) = (
        (w * scale).clamp(1.0, 2000.0),
        (h * scale).clamp(1.0, 2000.0),
    );
    // SAFETY: no buffer is passed, so the context makes one of the right size.
    let context = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            w as usize,
            h as usize,
            8,
            0,
            CGColorSpace::new_device_rgb().as_deref(),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }?;
    let area = NSRect::new(NSPoint::ZERO, NSSize::new(w, h));
    CGContext::draw_image(Some(&context), area, Some(&full));
    CGBitmapContextCreateImage(Some(&context))
}

define_class!(
    /// Takes the clicks and drags on the string.
    // SAFETY: NSView has no subclassing requirements and there is no `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<NSPoint>>]
    struct LightsView;

    unsafe impl NSObjectProtocol for LightsView {}

    unsafe impl NSDraggingSource for LightsView {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operations(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }
    }

    impl LightsView {
        // This app is never the active one.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().set(Some(event.locationInWindow()));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let Some(from) = self.ivars().get() else {
                return;
            };
            let to = event.locationInWindow();
            if (to.x - from.x).hypot(to.y - from.y) >= 4.0 {
                self.ivars().set(None);
                self.drag_card(from, event);
            }
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            let Some(p) = self.ivars().take() else {
                return;
            };
            let mut file = None;
            with_app(|app| file = app.lights.as_mut().and_then(|l| l.click(p)));
            if let Some(url) = file.as_deref().and_then(file_url) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        }
    }
);

impl LightsView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Cell::new(None));
        // SAFETY: NSView's `initWithFrame:` returns the object.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }

    /// Start dragging the file of the card at `p`.
    fn drag_card(&self, p: NSPoint, event: &NSEvent) {
        let mut card = None;
        with_app(|app| {
            let Some(lights) = &app.lights else { return };
            if let Some(Hit::Card(i)) = lights.hit(p) {
                let c = &lights.cards[i];
                card = file_url(&c.file).map(|url| (url, c.picture.clone()));
            }
        });
        let Some((url, picture)) = card else { return };
        let size = NSSize::new(CARD.0 as f64, CARD.1 as f64);
        let picture = NSImage::initWithCGImage_size(NSImage::alloc(), &picture, size);
        let item = NSDraggingItem::initWithPasteboardWriter(
            NSDraggingItem::alloc(),
            ProtocolObject::from_ref(&*url),
        );
        let origin = NSPoint::new(p.x - size.width / 2.0, p.y - size.height / 2.0);
        // SAFETY: an NSImage is a documented `contents` type.
        unsafe { item.setDraggingFrame_contents(NSRect::new(origin, size), Some(&picture)) };
        self.beginDraggingSessionWithItems_event_source(
            &NSArray::from_retained_slice(&[item]),
            event,
            ProtocolObject::from_ref(self),
        );
    }
}

fn file_url(file: &Path) -> Option<Retained<NSURL>> {
    Some(NSURL::fileURLWithPath(&NSString::from_str(file.to_str()?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicks_find_the_card_and_its_close_button() {
        assert_eq!(hit(0, false, 60.0, 60.0), None);
        for sign in [false, true] {
            for i in 0..3 {
                let r = card_rect(i, sign);
                let (x, y) = (
                    (r.left + r.right) as f32 / 2.0,
                    (r.top + r.bottom) as f32 / 2.0,
                );
                assert_eq!(hit(3, sign, x, y), Some(Hit::Card(i)));
                assert_eq!(
                    hit(3, sign, r.left as f32 + 2.0, r.top as f32 + 2.0),
                    Some(Hit::Close(i))
                );
            }
        }
    }

    #[test]
    fn a_full_string_fits_an_old_small_display() {
        // 1366x768 minus the menu bar.
        assert!(length(MAX_CARDS, true) <= 768 - 24);
    }

    #[test]
    fn the_string_peeks_out_and_comes_down_from_the_corner() {
        let area = Rect::new(0, 25, 1440, 900);
        assert_eq!(window_frame(area, 400, 0.0), Rect::new(1396, 25, 1440, 57));
        assert_eq!(window_frame(area, 400, 1.0), Rect::new(1240, 25, 1440, 425));
    }

    #[test]
    fn only_pictures_without_an_origin_are_screenshots() {
        let types = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_bare_image(&types(&[
            "public.png",
            "Apple PNG pasteboard type"
        ])));
        assert!(is_bare_image(&types(&["public.tiff", "public.png"])));
        assert!(!is_bare_image(&types(&["public.utf8-plain-text"])));
        assert!(!is_bare_image(&types(&["public.html", "public.png"])));
        assert!(!is_bare_image(&types(&["public.file-url", "public.tiff"])));
        assert!(!is_bare_image(&[]));
    }

    #[test]
    fn only_new_marked_files_are_hung() {
        extern "C" {
            fn setxattr(
                path: *const c_char,
                name: *const c_char,
                value: *const c_void,
                size: usize,
                position: u32,
                options: c_int,
            ) -> c_int;
        }
        let folder = std::env::temp_dir().join(format!("snow-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (marked, plain) = (folder.join("shot.png"), folder.join("other.png"));
        std::fs::write(&marked, b"x").unwrap();
        std::fs::write(&plain, b"x").unwrap();
        let path = CString::new(marked.as_os_str().as_bytes()).unwrap();
        let name = c"com.apple.metadata:kMDItemIsScreenCapture";
        // SAFETY: valid strings and a one-byte value.
        let set = unsafe { setxattr(path.as_ptr(), name.as_ptr(), b"1".as_ptr().cast(), 1, 0, 0) };
        let found = fresh_screenshots(&folder);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(set, 0);
        assert_eq!(found, [marked]);
    }

    #[test]
    fn a_picture_file_becomes_a_small_card() {
        // A black 1200x800 bitmap.
        let mut bmp = b"BM".to_vec();
        let pixels = 1200 * 800 * 3u32;
        for n in [
            54 + pixels,
            0,
            54,
            40,
            1200,
            800,
            1 | 24 << 16,
            0,
            pixels,
            0,
            0,
            0,
            0,
        ] {
            bmp.extend(n.to_le_bytes());
        }
        bmp.resize(bmp.len() + pixels as usize, 0);
        let file = std::env::temp_dir().join(format!("snow-test-{}.bmp", std::process::id()));
        std::fs::write(&file, bmp).unwrap();
        let picture = thumbnail(&file);
        std::fs::remove_file(&file).unwrap();
        let picture = picture.expect("readable");
        assert_eq!(CGImage::width(Some(&picture)), CARD.0 as usize * 2);
        assert_eq!(CGImage::height(Some(&picture)), 197);
        assert!(thumbnail(Path::new("/nonexistent.png")).is_none());
    }
}
