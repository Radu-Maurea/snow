//! On the desktop: Christmas bulbs over the dots of the Finder's tags, and the
//! blinking of the lights on decorated folders.
//!
//! The Finder draws the dots, and icons cannot move, so both are laid over
//! them. Only the Finder knows where its icons are; asking it needs
//! the user's permission, and is done only when something may have moved.
//!
//! shortcut: only the primary display's desktop, as the Finder's windows do not
//! tell how far they are scrolled; needs Accessibility access to go further.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSFont, NSFontAttributeName, NSScreen, NSStringDrawing, NSWindow, NSWindowOcclusionState,
    NSWorkspace,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{
    NSArray, NSBundle, NSData, NSDictionary, NSLocale, NSPoint, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSRect, NSSize, NSString,
};
use objc2_quartz_core::CALayer;

use super::sky::{image, image_layer, overlay_window};
use super::{folders, prefs, show, without_animation};
use crate::raster;

/// Just above the desktop icons, below every window.
const LEVEL: isize = -20;

/// Not more often than this.
const MIN_GAP: Duration = Duration::from_secs(2);

/// How long the same lights stay off. Seldom enough to cost next to nothing.
const BLINK: Duration = Duration::from_millis(800);

/// A dot and how far apart overlapping ones are, in points.
const DOT: f32 = 9.5;
const DOT_STEP: f32 = 5.0;

/// The bulb's glass covers the dot; the rest is glow.
const BULB: i32 = 34;

/// The Finder shows this many dots at most.
const MAX_DOTS: usize = 3;

/// One line per icon: x, y and name.
const SCRIPT: &str = r#"
set out to ""
tell application "Finder"
    set names to name of every item of desktop
    set places to desktop position of every item of desktop
end tell
repeat with i from 1 to count of names
    set {x, y} to item i of places
    set out to out & (x as integer) & tab & (y as integer) & tab & (item i of names) & linefeed
end repeat
out"#;

#[derive(Debug, PartialEq)]
struct Icon {
    x: f32,
    y: f32,
    name: String,
}

/// A decorated folder on the desktop.
struct Folder {
    name: String,
    /// What its icon looks like.
    mark: String,
    /// Laid over the icon in turn, each with other lights off.
    dark: Vec<CFRetained<CGImage>>,
}

pub struct Desktop {
    window: Retained<NSWindow>,
    /// What is switched on.
    tags: bool,
    blink: bool,
    folders: Vec<Folder>,
    /// The layers over the folders, by their place in `folders`.
    lights: Vec<(Retained<CALayer>, usize)>,
    phase: usize,
    last_blink: Option<Instant>,
    last_look: Option<Instant>,
    /// The Finder's answer to the question in flight.
    answer: Option<Receiver<Option<Vec<Icon>>>>,
    asked: Option<Instant>,
    /// Something may have moved since.
    stale: bool,
    was_pressed: bool,
    folder_time: Option<SystemTime>,
    /// The Finder sorts the icons, so nobody knows where they are.
    sorted: bool,
}

impl Desktop {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let window = overlay_window(mtm, LEVEL);
        if let Some(screen) = NSScreen::screens(mtm).firstObject() {
            window.setFrame_display(screen.frame(), false);
        }
        Self {
            window,
            tags: false,
            blink: false,
            folders: Vec::new(),
            lights: Vec::new(),
            phase: 0,
            last_blink: None,
            last_look: None,
            answer: None,
            asked: None,
            stale: true,
            was_pressed: false,
            folder_time: None,
            sorted: false,
        }
    }

    /// Switch the bulbs for tags and the blinking of folders on or off.
    pub fn switch(&mut self, tags: bool, blink: bool) {
        if (tags, blink) != (self.tags, self.blink) {
            (self.tags, self.blink) = (tags, blink);
            self.look_again();
        }
    }

    /// Something on the desktop changed.
    pub fn look_again(&mut self) {
        self.stale = true;
        self.last_look = None;
    }

    /// Look for changes. Icons move and tags change by clicks in the Finder.
    pub fn poll(&mut self, now: Instant, pressed: bool, height: f64) {
        let clicked = self.was_pressed && !pressed;
        self.was_pressed = pressed;
        let time = desktop().metadata().and_then(|m| m.modified()).ok();
        if time != self.folder_time {
            self.folder_time = time;
            self.look_again();
        }
        let rested = self.last_look.is_none_or(|t| now - t >= MIN_GAP);
        if (clicked || rested) && (self.last_look.is_none() || finder_is_active()) {
            self.stale |= clicked;
            self.last_look = Some(now);
            self.stale |= self.find_folders();
        }

        if let Some(answer) = &self.answer {
            match answer.try_recv() {
                Ok(icons) => {
                    self.answer = None;
                    if let Some(icons) = icons {
                        self.draw(&icons, height);
                    }
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.answer = None,
            }
        }
        let waited = self.asked.is_none_or(|t| now - t >= MIN_GAP);
        if self.stale && waited {
            self.stale = false;
            let wanted = self.tags || self.blink && !self.folders.is_empty();
            if wanted && !self.sorted {
                self.asked = Some(now);
                self.answer = Some(ask_finder());
            } else {
                self.draw(&[], height);
            }
        }
        self.twinkle(now);
    }

    /// Bring the decorated folders up to date. Returns whether any changed.
    fn find_folders(&mut self) -> bool {
        let style = prefs::desktop_icons();
        let side = style.icon as i32 * 2;
        let mut old = std::mem::take(&mut self.folders);
        let count = old.len();
        let mut changed = style.sorted != self.sorted;
        self.sorted = style.sorted;
        for entry in std::fs::read_dir(desktop()).into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(mark) = folders::refresh(&path) else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let known = old
                .iter()
                .position(|f| f.name == name && f.mark == mark && f.dark.is_empty() != self.blink);
            self.folders.push(match known {
                Some(i) => old.swap_remove(i),
                None => {
                    changed = true;
                    let dark = self.blink.then(|| folders::dark_lights(&path, side));
                    let dark = dark.flatten().unwrap_or_default();
                    Folder { name, mark, dark }
                }
            });
        }
        changed || self.folders.len() != count
    }

    fn twinkle(&mut self, now: Instant) {
        let rested = self.last_blink.is_none_or(|t| now - t >= BLINK);
        let seen = || {
            self.window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible)
        };
        if self.lights.is_empty() || !rested || !seen() {
            return;
        }
        self.last_blink = Some(now);
        self.phase += 1;
        without_animation(|| {
            for (layer, folder) in &self.lights {
                let dark = &self.folders[*folder].dark;
                let picture: &AnyObject = dark[self.phase % dark.len()].as_ref();
                // SAFETY: a CGImage is the documented `contents` type.
                unsafe { layer.setContents(Some(picture)) };
            }
        });
    }

    fn draw(&mut self, icons: &[Icon], height: f64) {
        let Some(root) = self.window.contentView().and_then(|v| v.layer()) else {
            return;
        };
        let style = prefs::desktop_icons();
        self.lights.clear();
        without_animation(|| {
            // SAFETY: the layers are ours and only get removed.
            unsafe { root.setSublayers(None) };
            for icon in icons {
                let folder = self.folders.iter().position(|f| f.name == icon.name);
                if let Some(i) = folder.filter(|&i| self.blink && !self.folders[i].dark.is_empty())
                {
                    let layer = CALayer::new();
                    let side = style.icon as f64;
                    layer.setBounds(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
                    layer.setPosition(NSPoint::new(icon.x as f64, height - icon.y as f64));
                    root.addSublayer(&layer);
                    self.lights.push((layer, i));
                }
                if self.tags {
                    draw_tags(&root, icon, &style, height);
                }
            }
        });
        // An empty window would still have to be composited.
        show(&self.window, !icons.is_empty());
    }
}

fn draw_tags(root: &CALayer, icon: &Icon, style: &prefs::DesktopIcons, height: f64) {
    let colors = tag_colors(&desktop().join(&icon.name));
    let text = text_width(&icon.name, style.text as f64);
    let first = first_dot(icon.x, text, colors.len());
    let y = icon.y + style.icon / 2.0 + 4.0 + style.text * 0.65;
    // The first one is in front.
    for (i, color) in colors.iter().enumerate().rev() {
        let side = BULB * 2;
        let bulb = image_layer(&image(
            side,
            side,
            &raster::bulb_sprite(side, bulb_color(*color)),
        ));
        bulb.setBounds(NSRect::new(
            NSPoint::ZERO,
            NSSize::new(BULB as f64, BULB as f64),
        ));
        let x = first + i as f32 * DOT_STEP;
        bulb.setPosition(NSPoint::new(x as f64, height - y as f64));
        root.addSublayer(&bulb);
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.window.close();
    }
}

/// The middle of the first of `dots`, which are centered under the icon at `x`
/// together with `text`.
fn first_dot(x: f32, text: f32, dots: usize) -> f32 {
    const GAP: f32 = 4.0;
    let row = DOT + DOT_STEP * dots.saturating_sub(1) as f32;
    x - (row + GAP + text) / 2.0 + DOT / 2.0
}

/// Width of the first line of a name, in the Finder's font.
fn text_width(name: &str, size: f64) -> f32 {
    /// Longer names are wrapped.
    const MAX: f32 = 112.0;
    let font = NSFont::systemFontOfSize(size);
    // SAFETY: a constant exported by AppKit, with a value of its type.
    let style: Retained<NSDictionary<_, AnyObject>> =
        unsafe { NSDictionary::from_slices(&[NSFontAttributeName], &[font.as_ref()]) };
    let width = |s: &str| {
        // SAFETY: as above.
        unsafe { NSString::from_str(s).sizeWithAttributes(Some(&style)) }.width as f32
    };
    let whole = width(name);
    if whole <= MAX {
        return whole;
    }
    let mut line = String::new();
    for word in name.split_inclusive(' ') {
        if width(line.trim_end()) + width(word.trim_end()) > MAX {
            break;
        }
        line.push_str(word);
    }
    match width(line.trim_end()) {
        w if w > 0.0 => w,
        _ => MAX,
    }
}

fn desktop() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Desktop")
}

fn finder_is_active() -> bool {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .and_then(|app| app.bundleIdentifier())
        .is_some_and(|id| id.to_string() == "com.apple.finder")
}

/// Ask where the icons are, without waiting: the user may first have to allow it.
fn ask_finder() -> Receiver<Option<Vec<Icon>>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let output = Command::new("/usr/bin/osascript")
            .args(["-e", SCRIPT])
            .output();
        let icons = output
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_icons(&String::from_utf8_lossy(&o.stdout)));
        let _ = tx.send(icons);
    });
    rx
}

fn parse_icons(text: &str) -> Vec<Icon> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            Some(Icon {
                x: parts.next()?.parse().ok()?,
                y: parts.next()?.parse().ok()?,
                name: parts.next()?.to_string(),
            })
        })
        .collect()
}

/// The colors of the dots the Finder shows for `file`, as its numbers 1 to 7.
pub fn tag_colors(file: &Path) -> Vec<u8> {
    let name = c"com.apple.metadata:_kMDItemUserTags";
    let Some(value) = folders::attribute(file, name) else {
        return Vec::new();
    };
    // SAFETY: no format is asked for.
    let tags = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &NSData::with_bytes(&value),
            NSPropertyListMutabilityOptions(0),
            std::ptr::null_mut(),
        )
    };
    let Some(tags) = tags.ok().and_then(|t| t.downcast::<NSArray>().ok()) else {
        return Vec::new();
    };
    // The last ones are shown, the newest in front.
    let mut colors: Vec<_> = COLOR_NAMES.with(|names| {
        tags.iter()
            .filter_map(|t| t.downcast::<NSString>().ok())
            .filter_map(|t| tag_color(&t.to_string(), names))
            .collect()
    });
    colors.reverse();
    colors.truncate(MAX_DOTS);
    colors
}

/// A tag is its name, a line break and the number of its color. In other
/// languages than English that number can be wrong for the system's own tags, so
/// their names, in `names` by number, count first.
fn tag_color(tag: &str, names: &[String]) -> Option<u8> {
    let (name, number) = tag.split_once('\n').unwrap_or((tag, "0"));
    let named = names.iter().position(|n| n == name).map(|i| i as u8 + 1);
    named.or_else(|| number.parse().ok().filter(|n| (1..=7).contains(n)))
}

thread_local! {
    static COLOR_NAMES: Vec<String> = color_names().unwrap_or_default();
}

/// What the Finder calls the colors 1 to 7 in the user's language.
fn color_names() -> Option<Vec<String>> {
    let finder = "/System/Library/CoreServices/Finder.app";
    let bundle = NSBundle::bundleWithPath(&NSString::from_str(finder))?;
    let language = NSBundle::preferredLocalizationsFromArray_forPreferences(
        &bundle.localizations(),
        Some(&NSLocale::preferredLanguages()),
    )
    .firstObject()?;
    let path = format!("{finder}/Contents/Resources/{language}.lproj");
    let strings = NSBundle::bundleWithPath(&NSString::from_str(&path))?;
    let name = |number: u8, table: &str| {
        let key = NSString::from_str(&format!("TG_COLOR_{number}"));
        let table = NSString::from_str(table);
        let name = strings.localizedStringForKey_value_table(&key, None, Some(&table));
        (name != key).then(|| name.to_string())
    };
    (1..=7)
        .map(|n| name(n, "LocalizableMerged").or_else(|| name(n, "Localizable")))
        .collect()
}

/// The color of a bulb for a tag of the color `number`.
fn bulb_color(number: u8) -> (u8, u8, u8) {
    match number {
        1 => (170, 170, 178),
        2 => (70, 214, 110),
        3 => (190, 100, 240),
        4 => (84, 156, 255),
        5 => (255, 214, 60),
        6 => (255, 72, 66),
        _ => (255, 150, 40),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_finder_and_the_tags_say() {
        let icons = parse_icons("1700\t80\tMy\tfile.txt\n-5\t9\tb\n\nbad\tline\n");
        assert_eq!(icons.len(), 2);
        assert_eq!(icons[0].name, "My\tfile.txt");
        assert_eq!((icons[1].x, icons[1].y), (-5.0, 9.0));
        let names = ["Gri", "Verde", "Mov", "Albastru", "Galben", "Roșu"].map(String::from);
        assert_eq!(tag_color("Red\n6", &names), Some(6));
        assert_eq!(tag_color("Roșu\n1", &names), Some(6));
        assert_eq!(tag_color("Verde", &names), Some(2));
        assert_eq!(tag_color("Plain\n0", &names), None);
        assert_eq!(tag_color("Plain", &names), None);
        assert_eq!(color_names().map(|n| n.len()), Some(7));
        assert!(tag_colors(Path::new("/nowhere")).is_empty());
    }

    #[test]
    fn dots_and_name_are_centered_together() {
        let first = first_dot(100.0, 46.5, 1);
        assert_eq!(first - DOT / 2.0, 70.0);
        assert!(first_dot(100.0, 46.5, 2) < first);
        assert!(text_width("a", 12.0) > 0.0);
        assert!(text_width("a long name with many words in it", 12.0) <= 112.0);
        assert_eq!(text_width(&"w".repeat(80), 12.0), 112.0);
    }
}
