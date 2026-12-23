//! Notes on baubles that hang from the top of the screen.
//!
//! Only their lower ends peek out below the menu bar. Under the pointer they
//! come down and the one pointed at opens. Nothing is drawn otherwise.

use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSEvent, NSMenu, NSMenuItem, NSTextField,
    NSView, NSWindow,
};
use objc2_core_graphics::CGColor;
use objc2_foundation::{ns_string, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{kCATruncationEnd, CALayer, CATextLayer};

use super::prefs::{self, Feature};
use super::season::{self, Season};
use super::sky::{image, image_layer, overlay_window};
use super::{art, show, to_cocoa, with_app, without_animation, OVERLAY_LEVEL};
use crate::geom::Rect;
use crate::raster::BULB_COLORS;
use crate::raster::{self, Rgb};

/// Most notes at once; more would not fit an old, small display.
const MAX: usize = 8;

/// How long they stay down after the pointer leaves.
const LINGER: Duration = Duration::from_millis(500);

// Layout, in points from the top right corner of the row.
/// Room at the right for the string of lights.
const RIGHT: i32 = 214;
const STEP: i32 = 40;
/// Size of a bauble, with its cap.
const BAUBLE: (i32, i32) = (32, 38);
/// How much of them peeks out, and how far down they come.
const PEEK: i32 = 15;
const DROP: i32 = 16;
const CARD: (i32, i32) = (236, 128);
const CARD_TOP: i32 = DROP + BAUBLE.1 + 6;
const BUTTONS: i32 = 34;

/// Which bauble hangs for what, and is saved like this: the color, then the text.
#[derive(Clone, Debug, PartialEq)]
struct Note {
    color: usize,
    text: String,
}

impl Note {
    fn parse(saved: &str) -> Option<Self> {
        let (color, text) = saved.split_once('\t')?;
        let color = color.parse::<usize>().ok()? % BULB_COLORS.len();
        let text = text.to_string();
        Some(Self { color, text })
    }

    fn save(&self) -> String {
        format!("{}\t{}", self.color, self.text)
    }
}

pub struct Notes {
    window: Retained<NSWindow>,
    view: Retained<NotesView>,
    /// The first hangs furthest to the right.
    notes: Vec<Note>,
    /// The one that is open; then all are down.
    open: Option<usize>,
    stay_until: Instant,
    /// Where the window is, in global points; empty before it is first shown.
    frame: Rect,
}

impl Notes {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let window = overlay_window(mtm, OVERLAY_LEVEL);
        window.setIgnoresMouseEvents(false);
        let view = NotesView::new(mtm);
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        let notes = prefs::notes();
        let notes = notes.iter().filter_map(|n| Note::parse(n));
        Self {
            window,
            view,
            notes: notes.collect(),
            open: None,
            stay_until: Instant::now(),
            frame: Rect::new(0, 0, 0, 0),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
    }

    pub fn lowered(&self) -> bool {
        self.open.is_some()
    }

    /// Follow the pointer at `cursor` and hang at the top of `area`, both in
    /// global top-left points.
    pub fn advance(&mut self, now: Instant, cursor: (f32, f32), area: Rect, height: f64) {
        let right = area.right - RIGHT;
        let (x, y) = ((right as f32 - cursor.0) as i32, cursor.1 as i32 - area.top);
        let mut open = self.open;
        if self.frame.contains(cursor.0, cursor.1) {
            self.stay_until = now + LINGER;
            // The way down to the card may lead past other baubles.
            if y < CARD_TOP - 6 || open.is_none() {
                open = bauble_at(x, self.notes.len()).or(open);
            }
        } else if now >= self.stay_until {
            open = None;
        }
        let frame = window_frame(area, self.notes.len(), open.is_some());
        if (open, frame) != (self.open, self.frame) {
            (self.open, self.frame) = (open, frame);
            self.window.setFrame_display(to_cocoa(frame, height), false);
            self.draw();
            show(&self.window, !self.notes.is_empty());
        }
    }

    pub fn draw(&self) {
        let Some(root) = self.view.layer() else {
            return;
        };
        let (w, h) = (self.frame.width(), self.frame.height());
        let rect = |r: Rect| {
            NSRect::new(
                NSPoint::new((w - r.right) as f64, (h - r.bottom) as f64),
                NSSize::new(r.width() as f64, r.height() as f64),
            )
        };
        let gray = |v, a| CGColor::new_generic_gray(v, a);
        without_animation(|| {
            // SAFETY: the layers are ours and only get removed.
            unsafe { root.setSublayers(None) };
            for (i, note) in self.notes.iter().enumerate() {
                let r = bauble_rect(i, self.open.is_some());
                let thread = CALayer::new();
                thread.setBackgroundColor(Some(&CGColor::new_generic_rgb(0.85, 0.72, 0.42, 1.0)));
                let middle = (r.left + r.right) / 2;
                thread.setFrame(rect(Rect::new(middle, 0, middle + 1, r.top.max(0) + 2)));
                root.addSublayer(&thread);
                let (bw, bh) = (BAUBLE.0 * 2, BAUBLE.1 * 2);
                let (red, green, blue) = BULB_COLORS[note.color];
                let (picture, r) = match season::current() {
                    Season::Winter => {
                        let sprite = raster::bauble_sprite(bw, bh, BULB_COLORS[note.color]);
                        (image(bw, bh, &sprite), r)
                    }
                    season => {
                        // Half of a charm is the glow around it.
                        let side = BAUBLE.0 * 2;
                        let color = Rgb(red as f32, green as f32, blue as f32);
                        let sprite = art::charm_in(season, side * 2, color, false);
                        let (left, top) = (middle - side / 2, r.bottom - BAUBLE.0 * 3 / 2);
                        let r = Rect::new(left, top, left + side, top + side);
                        (image(side * 2, side * 2, &sprite), r)
                    }
                };
                let bauble = image_layer(&picture);
                bauble.setFrame(rect(r));
                root.addSublayer(&bauble);
            }
            let Some(note) = self.open.and_then(|i| self.notes.get(i)) else {
                return;
            };
            let r = card_rect(self.open.unwrap_or(0), w);
            let card = CALayer::new();
            let (red, green, blue) = BULB_COLORS[note.color];
            // Pale, so that dark text reads well on each color.
            let pale = |c: u8| 0.72 + 0.28 * c as f64 / 255.0;
            let paper = CGColor::new_generic_rgb(pale(red), pale(green), pale(blue), 1.0);
            card.setBackgroundColor(Some(&paper));
            card.setCornerRadius(10.0);
            card.setBorderWidth(1.0);
            card.setBorderColor(Some(&gray(0.0, 0.18)));
            card.setFrame(rect(r));
            root.addSublayer(&card);
            let ink = gray(0.1, 1.0);
            let write = |text: &str, r: Rect| {
                let layer = CATextLayer::new();
                // SAFETY: a string is a documented value, and the mode is a
                // constant exported by QuartzCore.
                unsafe {
                    layer.setString(Some(&NSString::from_str(text)));
                    layer.setTruncationMode(kCATruncationEnd);
                }
                layer.setWrapped(true);
                layer.setFontSize(13.0);
                layer.setForegroundColor(Some(&ink));
                layer.setContentsScale(2.0);
                layer.setFrame(rect(r));
                root.addSublayer(&layer);
            };
            let inside = Rect::new(r.left + 12, r.top + 10, r.right - 12, r.bottom - BUTTONS);
            write(&note.text, inside);
            let line = r.bottom - BUTTONS + 9;
            // Right to left, like all of the row.
            write(
                "✓ Done",
                Rect::new(r.right - 90, line, r.right - 12, r.bottom - 6),
            );
            write(
                "✎ Edit",
                Rect::new(r.left + 12, line, r.left + 62, r.bottom - 6),
            );
        });
    }

    /// What a click at a point of the view, whose origin is at the bottom left,
    /// is to do.
    fn hit(&self, p: NSPoint) -> Option<Hit> {
        let (w, h) = (self.frame.width(), self.frame.height());
        hit(
            self.notes.len(),
            self.open,
            w,
            (w - p.x as i32, h - p.y as i32),
        )
    }

    fn change(&mut self, change: impl FnOnce(&mut Vec<Note>)) {
        change(&mut self.notes);
        let saved: Vec<String> = self.notes.iter().map(Note::save).collect();
        prefs::set_notes(&saved);
        // Drawn again by the next `advance`.
        self.open = None;
        self.frame = Rect::new(0, 0, 0, 0);
        show(&self.window, false);
    }
}

impl Drop for Notes {
    fn drop(&mut self) {
        self.window.close();
    }
}

#[derive(Debug, PartialEq)]
enum Hit {
    Done(usize),
    Edit(usize),
}

/// The bauble that hangs `x` points from the right.
fn bauble_at(x: i32, count: usize) -> Option<usize> {
    let i = usize::try_from(x.div_euclid(STEP)).ok()?;
    (i < count).then_some(i)
}

// Rectangles below count from the right and from the top.

fn bauble_rect(i: usize, lowered: bool) -> Rect {
    let near = i as i32 * STEP + (STEP - BAUBLE.0) / 2;
    let top = if lowered { DROP } else { PEEK - BAUBLE.1 };
    Rect::new(near, top, near + BAUBLE.0, top + BAUBLE.1)
}

/// Below bauble `i`, but inside a row `width` wide.
fn card_rect(i: usize, width: i32) -> Rect {
    let middle = i as i32 * STEP + STEP / 2;
    let near = (middle - CARD.0 / 2).min(width - CARD.0).max(0);
    Rect::new(near, CARD_TOP, near + CARD.0, CARD_TOP + CARD.1)
}

fn hit(count: usize, open: Option<usize>, width: i32, (x, y): (i32, i32)) -> Option<Hit> {
    if y < CARD_TOP {
        return bauble_at(x, count).map(Hit::Edit);
    }
    let i = open?;
    let card = card_rect(i, width);
    if !card.contains(x as f32, y as f32) {
        return None;
    }
    let done = y >= card.bottom - BUTTONS && x >= (card.left + card.right) / 2;
    Some(if done { Hit::Done(i) } else { Hit::Edit(i) })
}

fn window_frame(area: Rect, count: usize, lowered: bool) -> Rect {
    let row = count as i32 * STEP;
    let (w, h) = if lowered {
        (row.max(CARD.0), CARD_TOP + CARD.1)
    } else {
        (row, PEEK)
    };
    let right = area.right - RIGHT;
    Rect::new(right - w, area.top, right, area.top + h)
}

/// Let the user write a new note, or change note `index`.
pub fn edit(mtm: MainThreadMarker, index: Option<usize>) {
    // Not inside `with_app`: the app goes on while the dialog is open.
    let (mut old, mut full) = (None, false);
    with_app(|app| {
        let notes = app.notes.as_ref().map(|n| &n.notes);
        full = index.is_none() && notes.is_some_and(|n| n.len() >= MAX);
        old = notes.zip(index).and_then(|(n, i)| n.get(i).cloned());
    });
    if full {
        let alert = NSAlert::new(mtm);
        alert.setMessageText(ns_string!("There is no room for another note"));
        alert.setInformativeText(ns_string!("Mark one as done first."));
        alert.runModal();
        return;
    }
    let Some(text) = ask(mtm, old.as_ref().map_or("", |n| &n.text)) else {
        return;
    };
    let text = text.trim().to_string();
    if text.is_empty() {
        return;
    }
    if !Feature::Notes.enabled() {
        Feature::Notes.set_enabled(true);
        with_app(|app| app.apply_features());
    }
    with_app(|app| {
        let Some(notes) = &mut app.notes else { return };
        notes.change(
            |all| match all.iter_mut().find(|n| Some(&**n) == old.as_ref()) {
                Some(note) => note.text = text,
                None => {
                    let color = all.first().map_or(0, |n| (n.color + 1) % BULB_COLORS.len());
                    all.insert(0, Note { color, text });
                }
            },
        );
        // There may have been nothing to do until now.
        app.apply_features();
    });
}

/// Ask for a text, starting with `text`.
fn ask(mtm: MainThreadMarker, text: &str) -> Option<String> {
    let app = NSApplication::sharedApplication(mtm);
    // Its replacement, `activate`, needs macOS 14.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
    // Copying and pasting work through the menu bar's Edit menu.
    let main = app.mainMenu().unwrap_or_else(|| NSMenu::new(mtm));
    let edit = edit_menu(mtm);
    main.addItem(&edit);
    app.setMainMenu(Some(&main));

    let alert = NSAlert::new(mtm);
    alert.setMessageText(ns_string!("Note"));
    alert.setInformativeText(ns_string!("It hangs on a bauble at the top of the screen."));
    alert.addButtonWithTitle(ns_string!("Save"));
    alert.addButtonWithTitle(ns_string!("Cancel"));
    let field = NSTextField::textFieldWithString(&NSString::from_str(text), mtm);
    field.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(280.0, 84.0)));
    if let Some(cell) = field.cell() {
        cell.setWraps(true);
        cell.setScrollable(false);
    }
    alert.setAccessoryView(Some(&field));
    alert.window().setInitialFirstResponder(Some(&field));
    let save = alert.runModal() == NSAlertFirstButtonReturn;

    main.removeItem(&edit);
    app.deactivate();
    save.then(|| field.stringValue().to_string())
}

fn edit_menu(mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), ns_string!("Edit"));
    for (title, action, key) in [
        ("Undo", sel!(undo:), "z"),
        ("Cut", sel!(cut:), "x"),
        ("Copy", sel!(copy:), "c"),
        ("Paste", sel!(paste:), "v"),
        ("Select All", sel!(selectAll:), "a"),
    ] {
        // SAFETY: the text field implements these actions.
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            )
        };
        menu.addItem(&item);
    }
    let item = NSMenuItem::new(mtm);
    item.setSubmenu(Some(&menu));
    item
}

define_class!(
    /// Takes the clicks on the notes.
    // SAFETY: NSView has no subclassing requirements and there is no `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ()]
    struct NotesView;

    unsafe impl NSObjectProtocol for NotesView {}

    impl NotesView {
        // This app is never the active one.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let mut clicked = None;
            with_app(|app| {
                let Some(notes) = &mut app.notes else { return };
                clicked = notes.hit(event.locationInWindow());
                if let Some(Hit::Done(i)) = clicked {
                    notes.change(|all| {
                        all.remove(i);
                    });
                }
            });
            if let Some(Hit::Edit(i)) = clicked {
                edit(self.mtm(), Some(i));
            }
        }
    }
);

impl NotesView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's `initWithFrame:` returns the object.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_read_as_they_were_saved() {
        for text in ["Call the bank", "two\nlines\tand a tab", "ășț 🎄"] {
            let note = Note {
                color: 3,
                text: text.to_string(),
            };
            assert_eq!(Note::parse(&note.save()), Some(note));
        }
        assert_eq!(Note::parse("no color"), None);
        assert_eq!(Note::parse("999\tx").map(|n| n.color < 4), Some(true));
    }

    #[test]
    fn clicks_find_the_buttons_of_the_open_note() {
        for count in 1..=MAX {
            let width = window_frame(Rect::new(0, 25, 1440, 900), count, true).width();
            for i in 0..count {
                let card = card_rect(i, width);
                assert!(card.left >= 0 && card.right <= width);
                let at = |x, y| hit(count, Some(i), width, (x, y));
                assert_eq!(at(card.right - 20, card.bottom - 10), Some(Hit::Done(i)));
                assert_eq!(at(card.left + 20, card.bottom - 10), Some(Hit::Edit(i)));
                assert_eq!(at(card.right - 20, card.top + 10), Some(Hit::Edit(i)));
                let r = bauble_rect(i, true);
                assert_eq!(at((r.left + r.right) / 2, r.top + 5), Some(Hit::Edit(i)));
            }
            assert_eq!(hit(count, None, width, (20, CARD_TOP + 20)), None);
        }
    }

    #[test]
    fn only_their_ends_peek_out_and_all_fit_an_old_small_display() {
        let area = Rect::new(0, 25, 1024, 700);
        let up = window_frame(area, MAX, false);
        assert_eq!(up.height(), PEEK);
        assert!(up.left > 0 && window_frame(area, MAX, true).left > 0);
        assert_eq!(bauble_rect(2, false).bottom, PEEK);
    }
}
