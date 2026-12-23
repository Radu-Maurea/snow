//! On the desktop: Christmas bulbs over the dots of the Finder's tags, and the
//! blinking of the lights on decorated folders.
//!
//! The Finder draws the dots, and icons cannot move, so both are laid over
//! them. Only the Finder knows where its icons are; asking it needs
//! the user's permission, and is done only when something may have moved.
//!
//! shortcut: only the primary display's desktop, as the Finder's windows do not
//! tell how far they are scrolled; needs Accessibility access to go further.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::CStr;
use std::os::macos::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSFont, NSFontAttributeName, NSFontWeightSemibold, NSScreen, NSStringDrawing, NSWindow,
    NSWindowOcclusionState, NSWorkspace,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::CGImage;
use objc2_foundation::{
    NSArray, NSBundle, NSData, NSDictionary, NSLocale, NSNumber, NSPoint,
    NSPropertyListMutabilityOptions, NSPropertyListSerialization, NSRect, NSSize, NSString,
    NSURLUbiquitousItemIsUploadedKey, NSURL,
};
use objc2_quartz_core::CALayer;

use super::season::{self, Season};
use super::sky::{image, image_layer, overlay_window};
use super::{art, folders, prefs, show, without_animation};
use crate::raster::{self, Bgra, Rgb};

/// Just above the desktop icons, below every window.
const LEVEL: isize = -20;

/// How often to look for changed tags while the Finder is in use.
const LOOK: Duration = Duration::from_secs(2);

/// After a click the Finder is asked at once, and again when it has surely
/// finished moving things.
const SETTLED: Duration = Duration::from_millis(900);

/// How long the same lights stay off. Seldom enough to cost next to nothing.
const BLINK: Duration = Duration::from_millis(800);

/// A dot and how far apart overlapping ones are, in points.
const DOT: f32 = 9.5;
const DOT_STEP: f32 = 4.6;

/// Between the dots and the name, and between the name and the cloud of what is
/// not on this Mac.
const GAP: f32 = 7.0;
const CLOUD_GAP: f32 = 4.9;
const CLOUD: f32 = 15.4;

/// Longer lines under an icon are wrapped.
const MAX_LINE: f32 = 115.0;

/// The bulb's glass covers the dot; the rest is glow.
const BULB: i32 = 40;

/// Where the tags of a file are.
const TAGS: &CStr = c"com.apple.metadata:_kMDItemUserTags";

/// The Finder shows this many dots at most.
const MAX_DOTS: usize = 3;

/// One line per icon: x, y, name and the name shown, maybe without extension.
const SCRIPT: &str = r#"
set out to ""
tell application "Finder"
    set names to name of every item of desktop
    try
        set shown to displayed name of every item of desktop
    on error
        set shown to names
    end try
    set places to desktop position of every item of desktop
end tell
repeat with i from 1 to count of names
    set {x, y} to item i of places
    set out to out & (x as integer) & tab & (y as integer) & tab & (item i of names) & tab & (item i of shown) & linefeed
end repeat
out"#;

#[derive(Clone, Debug, PartialEq)]
struct Icon {
    x: f32,
    y: f32,
    name: String,
    /// The name under it.
    label: String,
    /// Shown with a cloud after its name.
    cloud: bool,
    /// iCloud does not have all of it yet, which shows a cloud too.
    uploading: bool,
}

impl Icon {
    fn path(&self) -> PathBuf {
        // The Finder shows a colon in a file's name as a slash.
        desktop().join(self.name.replace('/', ":"))
    }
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
    /// What the Finder said last.
    icons: Vec<Icon>,
    /// Its answers to the question in flight.
    answer: Option<Receiver<Vec<Icon>>>,
    ask_again: Option<Instant>,
    /// Something may have moved since.
    stale: bool,
    /// Something else than the places of the icons changed.
    stale_drawing: bool,
    /// When we last looked at what iCloud and other apps change.
    last_check: Option<Instant>,
    /// Since when something is uploading.
    uploading_since: Option<Instant>,
    /// When the icons last changed, by their place in `icons`.
    changes: Vec<(i64, i64)>,
    was_pressed: bool,
    folder_time: Option<SystemTime>,
    style: prefs::DesktopIcons,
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
            icons: Vec::new(),
            answer: None,
            ask_again: None,
            stale: true,
            stale_drawing: true,
            last_check: None,
            uploading_since: None,
            changes: Vec::new(),
            was_pressed: false,
            folder_time: None,
            style: prefs::desktop_icons(),
        }
    }

    /// Switch the bulbs for tags and the blinking of folders on or off.
    /// Everything looks different in another season.
    pub fn redo(&mut self, height: f64) {
        self.find_folders();
        self.draw(height);
        self.look_again();
    }

    pub fn switch(&mut self, tags: bool, blink: bool, height: f64) {
        if (tags, blink) != (self.tags, self.blink) {
            (self.tags, self.blink) = (tags, blink);
            // At once, where the icons were last.
            self.redo(height);
        }
    }

    /// Something on the desktop changed.
    pub fn look_again(&mut self) {
        self.stale = true;
        self.last_look = None;
    }

    /// Whether to call `poll` now rather than at the next regular time.
    pub fn is_urgent(&self, pressed: bool) -> bool {
        self.answer.is_some() || pressed != self.was_pressed
    }

    pub fn waits(&self) -> bool {
        self.answer.is_some()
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
        let rested = self.last_look.is_none_or(|t| now - t >= LOOK);
        if (clicked || rested) && (self.last_look.is_none() || finder_is_active()) {
            self.last_look = Some(now);
            self.stale |= self.find_folders() || clicked;
            if clicked {
                self.ask_again = Some(now + SETTLED);
            }
        }
        if self.ask_again.is_some_and(|t| now >= t) {
            self.ask_again = None;
            self.stale = true;
        }
        self.stale |= self.tags && self.clouds_changed(now);

        while let Some(answer) = &self.answer {
            match answer.try_recv() {
                Ok(icons) => {
                    if icons != self.icons || self.stale_drawing {
                        self.icons = icons;
                        self.draw(height);
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.answer = None,
            }
        }
        if self.stale && self.answer.is_none() {
            self.stale = false;
            self.stale_drawing = true;
            if self.wanted() {
                self.answer = Some(ask_finder());
            } else {
                self.draw(height);
            }
        }
        self.twinkle(now);
    }

    /// Whether clouds may have come or gone without a click.
    fn clouds_changed(&mut self, now: Instant) -> bool {
        // An upload mostly takes seconds, but offline it lasts for hours.
        let every = match self.uploading_since {
            Some(since) if now - since < Duration::from_secs(30) => Duration::from_millis(400),
            Some(_) => Duration::from_secs(10),
            None => LOOK,
        };
        if self.last_check.is_some_and(|t| now - t < every) {
            return false;
        }
        self.last_check = Some(now);
        let mut uploading = self.icons.iter().filter(|i| i.uploading).peekable();
        self.uploading_since = match uploading.peek() {
            Some(_) => self.uploading_since.or(Some(now)),
            None => None,
        };
        let uploaded = uploading.any(|i| !is_uploading(&i.path()));
        let time = |i: &Icon| i.path().symlink_metadata().ok();
        let times = self.icons.iter().map(time);
        let changes = times.map(|m| m.map_or((0, 0), |m| (m.st_ctime(), m.st_ctime_nsec())));
        let changes: Vec<_> = changes.collect();
        let changed = changes != self.changes;
        self.changes = changes;
        uploaded || changed
    }

    fn wanted(&self) -> bool {
        // Nobody knows where sorted icons are.
        !self.style.sorted && (self.tags || self.blink && !self.folders.is_empty())
    }

    /// Bring the decorated folders up to date. Returns whether any changed.
    fn find_folders(&mut self) -> bool {
        let style = prefs::desktop_icons();
        let side = style.icon as i32 * 2;
        let mut old = std::mem::take(&mut self.folders);
        let count = old.len();
        let mut changed = style != self.style;
        self.style = style;
        for entry in std::fs::read_dir(desktop()).into_iter().flatten().flatten() {
            let path = entry.path();
            let Some(mark) = folders::refresh(&path) else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            let known = old.iter().position(|f| {
                f.name == name && f.mark == mark && !(self.blink && f.dark.is_empty())
            });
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

    fn draw(&mut self, height: f64) {
        self.stale_drawing = false;
        let icons: &[Icon] = if self.wanted() { &self.icons } else { &[] };
        let Some(root) = self.window.contentView().and_then(|v| v.layer()) else {
            return;
        };
        let style = &self.style;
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
                // Beside the icon, names are laid out in another way.
                if self.tags && style.name_below {
                    draw_tags(&root, icon, style, height);
                }
            }
        });
        // An empty window would still have to be composited.
        show(&self.window, !icons.is_empty());
    }
}

/// A bulb, or what there is instead in this season, in the color of a tag.
fn tag_sprite(side: i32, color: u8) -> Vec<Bgra> {
    let (r, g, b) = bulb_color(color);
    match season::current() {
        Season::Winter => raster::bulb_sprite(side, (r, g, b)),
        season => art::charm_in(season, side, Rgb(r as f32, g as f32, b as f32), true),
    }
}

fn draw_tags(root: &CALayer, icon: &Icon, style: &prefs::DesktopIcons, height: f64) {
    let colors = tag_colors(&icon.path());
    if colors.is_empty() {
        return;
    }
    let first = first_dot(icon, style.text as f64, colors.len());
    let y = icon.y + style.icon / 2.0 + 6.5 + style.text * 0.65;
    // The first one is in front.
    for (i, color) in colors.iter().enumerate().rev() {
        let side = BULB * 2;
        let bulb = image_layer(&image(side, side, &tag_sprite(side, *color)));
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

/// The middle of the first of `dots`, which are centered under the icon together
/// with the first line of its name and maybe the cloud.
fn first_dot(icon: &Icon, size: f64, dots: usize) -> f32 {
    let row = DOT + DOT_STEP * dots.saturating_sub(1) as f32 + GAP;
    let (text, whole) = first_line(&icon.label, size, MAX_LINE - row);
    let mut line = row + text;
    if (icon.cloud || icon.uploading) && whole {
        line += CLOUD_GAP;
        if line + CLOUD <= MAX_LINE {
            line += CLOUD;
        }
    }
    icon.x - line / 2.0 + DOT / 2.0
}

/// Width of the first line of a name, in the Finder's font, and whether that is
/// all of it.
fn first_line(name: &str, size: f64, max: f32) -> (f32, bool) {
    // SAFETY: a constant exported by AppKit.
    let font = NSFont::systemFontOfSize_weight(size, unsafe { NSFontWeightSemibold });
    // SAFETY: a constant exported by AppKit, with a value of its type.
    let style: Retained<NSDictionary<_, AnyObject>> =
        unsafe { NSDictionary::from_slices(&[NSFontAttributeName], &[font.as_ref()]) };
    let width = |s: &str| {
        // SAFETY: as above.
        unsafe { NSString::from_str(s).sizeWithAttributes(Some(&style)) }.width as f32
    };
    let whole = width(name.trim_end());
    if whole <= max {
        return (whole, true);
    }
    let mut line = String::new();
    for word in name.split_inclusive(' ') {
        if width(line.trim_end()) + width(word.trim_end()) > max {
            break;
        }
        line.push_str(word);
    }
    match width(line.trim_end()) {
        w if w > 0.0 => (w, false),
        _ => (max, false),
    }
}

/// Which folders had a cloud when we last looked, and until when to trust that.
static CLOUDS: Mutex<BTreeMap<PathBuf, (Instant, bool)>> = Mutex::new(BTreeMap::new());

/// Whether some of `path` was only in iCloud when we last looked.
fn known_cloud(path: &Path) -> Option<bool> {
    let known = CLOUDS.lock().unwrap_or_else(PoisonError::into_inner);
    known.get(path).map(|(_, cloud)| *cloud)
}

/// Whether some of `path` is only in iCloud, so the Finder shows a cloud.
fn has_cloud(path: &Path) -> bool {
    let clouds = || CLOUDS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((until, cloud)) = clouds().get(path) {
        if Instant::now() < *until {
            return *cloud;
        }
    }
    let start = Instant::now();
    let cloud = is_partly_remote(path);
    // The longer looking takes, the less often: at most 1% of the time.
    let until = Instant::now() + start.elapsed() * 100;
    clouds().insert(path.to_path_buf(), (until, cloud));
    cloud
}

/// Whether iCloud still lacks a change to `path` or to something in it.
fn is_uploading(path: &Path) -> bool {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let mut value = None;
    // SAFETY: the value of this key is a number, or nothing outside iCloud.
    let _ =
        unsafe { url.getResourceValue_forKey_error(&mut value, NSURLUbiquitousItemIsUploadedKey) };
    let uploaded = value.and_then(|v| v.downcast::<NSNumber>().ok());
    uploaded.is_some_and(|v| !v.as_bool())
}

fn is_partly_remote(path: &Path) -> bool {
    /// `SF_DATALESS`: only the name is on this Mac. Opening it would download it.
    const DATALESS: u32 = 0x4000_0000;
    // shortcut: in huge folders only the first items count, nearest first; look
    // further if a bulb misses its dot there.
    const ITEMS: usize = 5000;
    let mut queue = VecDeque::from([path.to_path_buf()]);
    let mut seen = 0;
    while let Some(path) = queue.pop_front() {
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.st_flags() & DATALESS != 0 {
            return true;
        }
        if meta.is_dir() && seen < ITEMS {
            for entry in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                seen += 1;
                queue.push_back(entry.path());
            }
        }
    }
    false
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
/// Clouds that take long to find out about come in a second answer.
fn ask_finder() -> Receiver<Vec<Icon>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let output = Command::new("/usr/bin/osascript")
            .args(["-e", SCRIPT])
            .output();
        let Some(output) = output.ok().filter(|o| o.status.success()) else {
            return;
        };
        let mut icons = parse_icons(&String::from_utf8_lossy(&output.stdout));
        let tagged = |icon: &Icon| folders::attribute(&icon.path(), TAGS).is_some();
        for icon in icons.iter_mut().filter(|i| tagged(i)) {
            icon.cloud = known_cloud(&icon.path()).unwrap_or(false);
            icon.uploading = is_uploading(&icon.path());
        }
        let _ = tx.send(icons.clone());
        for icon in icons.iter_mut().filter(|i| tagged(i)) {
            icon.cloud = has_cloud(&icon.path());
        }
        let _ = tx.send(icons);
    });
    rx
}

fn parse_icons(text: &str) -> Vec<Icon> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(4, '\t');
            Some(Icon {
                x: parts.next()?.parse().ok()?,
                y: parts.next()?.parse().ok()?,
                name: parts.next()?.to_string(),
                label: parts.next()?.to_string(),
                cloud: false,
                uploading: false,
            })
        })
        .collect()
}

/// The colors of the dots the Finder shows for `file`, as its numbers 1 to 7.
pub fn tag_colors(file: &Path) -> Vec<u8> {
    let Some(value) = folders::attribute(file, TAGS) else {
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
        let icons = parse_icons("1700\t80\ta/b.txt\ta/b\n-5\t9\tb\tb\n\nbad\tline\n");
        assert_eq!(icons.len(), 2);
        assert!(icons[0].path().ends_with("a:b.txt"));
        assert_eq!(icons[0].label, "a/b");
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

    /// Measured on a real desktop, with icons in the middle of 0.
    #[test]
    fn bulbs_are_where_the_finder_draws_dots() {
        let dot = |name: &str, dots, cloud| {
            first_dot(
                &Icon {
                    x: 0.0,
                    y: 0.0,
                    name: String::new(),
                    label: name.to_string(),
                    cloud: false,
                    uploading: cloud,
                },
                12.0,
                dots,
            )
        };
        for (name, dots, cloud, at) in [
            ("PAI", 1, false, -13.25),
            ("CV", 1, false, -12.25),
            ("SI", 1, false, -9.25),
            ("SI", 2, true, -21.0),
            ("Java", 2, false, -19.25),
            ("Projects", 2, true, -40.25),
            ("CyberSecurity", 1, true, -48.25),
            ("poze componente bega live ", 1, false, -17.25),
        ] {
            let found = dot(name, dots, cloud);
            assert!((found - at).abs() < 0.8, "{name}: {found} instead of {at}");
        }
    }

    #[test]
    fn what_is_on_this_mac_has_no_cloud() {
        assert!(!has_cloud(Path::new("/usr/share/man")));
        assert!(!has_cloud(Path::new("/nowhere")));
        assert!(!is_uploading(Path::new("/usr/share/man")));
    }
}
