//! "Decorate it!" and "Gift wrap it!": lights, or what hangs on strings in this
//! season, or a ribbon around the icon of a folder, from the Finder's context menu. Asking again takes them off.
//!
//! The Finder offers them because `Info.plist` lists them as services. The icon is
//! an ordinary custom folder icon, so it costs nothing. The app takes all of them
//! off when it quits, and puts them back when it starts.

use std::cell::RefCell;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{
    NSGraphicsContext, NSImage, NSTIFFCompression, NSWorkspace, NSWorkspaceIconCreationOptions,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, CGInterpolationQuality,
};
use objc2_foundation::{NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSURL};

use super::prefs;
use super::season::{self, Season};
use super::sky::image;
use super::tags;
use super::wraps::{self, Design, SIDE};
use crate::raster::Bgra;

/// Raise it when the drawings change, to redo the folders on the desktop.
const VERSION: u32 = 2;

/// Marks a folder with our icon. It stays with the folder when that moves.
const MARK: &CStr = c"io.github.radu-maurea.snow.lights";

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
    fn setxattr(
        path: *const c_char,
        name: *const c_char,
        value: *const c_void,
        size: usize,
        position: u32,
        options: c_int,
    ) -> c_int;
    fn removexattr(path: *const c_char, name: *const c_char, options: c_int) -> c_int;
}

thread_local! {
    /// Every decorated folder known, in a form that follows it when it moves.
    static DECORATED: RefCell<Vec<(Design, Retained<NSURL>)>> = const { RefCell::new(Vec::new()) };
}

fn current_path(folder: &NSURL) -> Option<PathBuf> {
    Some(folder.filePathURL()?.path()?.to_string().into())
}

/// Note that `folder` is now wrapped in `design`, or in nothing.
fn note(folder: &Path, design: Option<Design>) {
    let Some(path) = folder.to_str() else {
        return;
    };
    DECORATED.with_borrow_mut(|all| {
        let known =
            |(_, url): &(Design, Retained<NSURL>)| current_path(url).as_deref() == Some(folder);
        if design.is_some() && all.iter().any(|d| known(d) && Some(d.0) == design) {
            return;
        }
        all.retain(|d| !known(d));
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        all.extend(design.zip(url.fileReferenceURL()));
        save(all);
    });
}

fn save(all: &[(Design, Retained<NSURL>)]) {
    let line = |(design, url): &(Design, Retained<NSURL>)| {
        Some(format!("{design:?} {}", current_path(url)?.to_str()?))
    };
    prefs::set_decorated(&all.iter().filter_map(line).collect::<Vec<_>>());
}

/// Give every decorated folder its own icon back until the app starts again.
pub fn undress() {
    let all = DECORATED.take();
    save(&all);
    for folder in all.iter().filter_map(|(_, url)| current_path(url)) {
        if mark(&folder).is_some() {
            undo(&folder);
        }
    }
}

/// Decorate the folders again that were when the app quit.
pub fn dress() {
    for line in prefs::decorated() {
        let Some((design, folder)) = line.split_once(' ') else {
            continue;
        };
        let folder = Path::new(folder);
        // Still decorated if the app did not get to quit.
        if folder.is_dir() && refresh(folder).is_none() {
            decorate(folder, design_of(design));
        }
    }
}

/// Wrap `folder` in `design`, or unwrap it if it already is.
pub fn toggle(folder: &Path, design: Design) {
    // Apps and the like are folders too, but changing them breaks them.
    if !folder.is_dir()
        || folder
            .extension()
            .is_some_and(|e| folder.join("Contents").exists() || e == "app")
    {
        return;
    }
    let done = match mark(folder).map(|m| design_of(&m)) {
        Some(now) if now == design => {
            note(folder, None);
            undo(folder)
        }
        Some(_) => replace(folder, design),
        None => decorate(folder, design),
    };
    if done.is_none() {
        eprintln!("snow: could not change the icon of {}", folder.display());
    }
}

/// Bring a decorated `folder` up to date after its tag changed, which takes a
/// moment. Returns its mark, which tells what the icon looks like now.
pub fn refresh(folder: &Path) -> Option<String> {
    let now = mark(folder)?;
    let design = design_of(&now);
    note(folder, Some(design));
    if now != mark_for(folder, design) {
        replace(folder, design)?;
    }
    Some(now)
}

/// Change the design of a decorated `folder`. The Finder goes on showing the old
/// icon unless the folder has none for a moment.
fn replace(folder: &Path, design: Design) -> Option<()> {
    /// Long enough for the Finder to notice.
    const PAUSE: Duration = Duration::from_millis(1500);
    set_icon(folder, None)?;
    let folder = folder.to_path_buf();
    slint::Timer::single_shot(PAUSE, move || {
        // Unless it was unwrapped in the meantime.
        if mark(&folder).is_some() {
            decorate(&folder, design);
        }
    });
    Some(())
}

fn decorate(folder: &Path, design: Design) -> Option<()> {
    // An icon the user chose must come back later, so without a copy, stop. On a
    // decorated folder it is ours.
    if mark(folder).is_none() && folder.join("Icon\r").exists() {
        let path = NSString::from_str(folder.to_str()?);
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
        let copy = kept_icon(folder)?;
        let tiff = icon.TIFFRepresentationUsingCompression_factor(NSTIFFCompression::LZW, 0.0)?;
        std::fs::create_dir_all(copy.parent()?).ok()?;
        std::fs::write(copy, tiff.to_vec()).ok()?;
    }
    let picture = image(
        SIDE,
        SIDE,
        &wraps::wrap(design, season::current(), &bare(folder)?, None),
    );
    let size = NSSize::new(SIDE as f64, SIDE as f64);
    let picture = NSImage::initWithCGImage_size(NSImage::alloc(), &picture, size);
    let c_path = c_path(folder)?;
    let value = mark_for(folder, design);
    // SAFETY: valid strings, and a value of the size given.
    let marked = unsafe {
        setxattr(
            c_path.as_ptr(),
            MARK.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    if marked != 0 {
        return None;
    }
    note(folder, Some(design));
    set_icon(folder, Some(&picture))
}

fn undo(folder: &Path) -> Option<()> {
    let copy = kept_icon(folder)?;
    let own =
        NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(copy.to_str()?));
    if own.is_none() && copy.exists() {
        return None;
    }
    set_icon(folder, own.as_deref())?;
    // SAFETY: valid strings.
    unsafe { removexattr(c_path(folder)?.as_ptr(), MARK.as_ptr(), 0) };
    if own.is_some() {
        let _ = std::fs::remove_file(copy);
    }
    Some(())
}

fn set_icon(folder: &Path, icon: Option<&NSImage>) -> Option<()> {
    let path = NSString::from_str(folder.to_str()?);
    NSWorkspace::sharedWorkspace()
        .setIcon_forFile_options(icon, &path, NSWorkspaceIconCreationOptions(0))
        .then_some(())
}

/// The design, its version, the color of the folder's tag, and the season.
fn mark_for(folder: &Path, design: Design) -> String {
    let color = tags::tag_colors(folder).first().copied();
    match season::current() {
        // As it was when there was only winter.
        Season::Winter => format!("{design:?} {VERSION} {color:?}"),
        season => format!("{design:?} {VERSION} {color:?} {season:?}"),
    }
}

/// Folders decorated by the first version have another mark, for lights.
fn design_of(mark: &str) -> Design {
    if mark.starts_with("Gift") {
        Design::Gift
    } else {
        Design::Lights
    }
}

/// What we noted on `folder`, if it is decorated.
fn mark(folder: &Path) -> Option<String> {
    attribute(folder, MARK).map(|v| String::from_utf8_lossy(&v).into_owned())
}

/// The value of an extended attribute, up to 4 KB.
pub fn attribute(path: &Path, name: &CStr) -> Option<Vec<u8>> {
    let path = c_path(path)?;
    let mut value = vec![0u8; 4096];
    // SAFETY: valid strings, and a buffer of the size given.
    let len = unsafe {
        getxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            value.len(),
            0,
            0,
        )
    };
    value.truncate(usize::try_from(len).ok()?);
    Some(value)
}

fn c_path(path: &Path) -> Option<CString> {
    CString::new(path.as_os_str().as_bytes()).ok()
}

/// Where the icon that `folder` had before is kept. By number, not name, so it
/// is found after a rename.
fn kept_icon(folder: &Path) -> Option<PathBuf> {
    let meta = folder.metadata().ok()?;
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let name = format!("{}-{}.tiff", meta.dev(), meta.ino());
    Some(
        home.join("Library/Application Support/snow/folder-icons")
            .join(name),
    )
}

/// `icon` as pixels, a little smaller than the whole image.
fn pixels(icon: &NSImage) -> Option<Vec<Bgra>> {
    let n = SIDE as usize;
    let mut buf = vec![
        Bgra {
            b: 0,
            g: 0,
            r: 0,
            a: 0
        };
        n * n
    ];
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: `buf` has four bytes per pixel and outlives the context.
    let context = unsafe {
        CGBitmapContextCreate(
            buf.as_mut_ptr().cast(),
            n,
            n,
            8,
            n * 4,
            CGColorSpace::new_device_rgb().as_deref(),
            info,
        )
    }?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(
        &NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, false),
    ));
    let side = SIDE as f64 * wraps::SCALE as f64;
    let x = (SIDE as f64 - side) / 2.0;
    icon.drawInRect(NSRect::new(
        NSPoint::new(x, x - 6.0),
        NSSize::new(side, side),
    ));
    NSGraphicsContext::restoreGraphicsState_class();
    drop(context);
    Some(buf)
}

/// The bare folder: with the user's own icon, or in the color of its tag, which
/// the Finder gives only to folders without one, since macOS 26.
fn bare(folder: &Path) -> Option<Vec<Bgra>> {
    let kept = kept_icon(folder)?;
    if kept.exists() {
        let path = NSString::from_str(kept.to_str()?);
        return pixels(&*NSImage::initWithContentsOfFile(NSImage::alloc(), &path)?);
    }
    // Once it is decorated, only another folder still shows the plain icon.
    // shortcut: folders like Downloads lose their symbol when the design changes,
    // until they are unwrapped; keep a copy of that icon too if it matters.
    let plain = if mark(folder).is_some() {
        Path::new("/usr/share")
    } else {
        folder
    };
    let path = NSString::from_str(plain.to_str()?);
    let mut buf = pixels(&NSWorkspace::sharedWorkspace().iconForFile(&path))?;
    let colored = NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
        >= 26;
    if let (true, Some(&tag)) = (colored, tags::tag_colors(folder).first()) {
        wraps::tint(&mut buf, tag);
    }
    Some(buf)
}

/// What to lay over the icon of a decorated `folder`, `side` pixels wide, to
/// make some of its lights look off, for each phase of blinking.
pub fn dark_lights(folder: &Path, side: i32) -> Option<Vec<CFRetained<CGImage>>> {
    let design = design_of(&mark(folder)?);
    let bare = bare(folder)?;
    let lit = wraps::wrap(design, season::current(), &bare, None);
    (0..wraps::PHASES)
        .map(|phase| {
            let mut dark = wraps::wrap(design, season::current(), &bare, Some(phase));
            for (d, l) in dark.iter_mut().zip(&lit) {
                if (d.b, d.g, d.r, d.a) == (l.b, l.g, l.r, l.a) {
                    *d = Bgra {
                        b: 0,
                        g: 0,
                        r: 0,
                        a: 0,
                    };
                }
            }
            smaller(&image(SIDE, SIDE, &dark), side)
        })
        .collect()
}

fn smaller(picture: &CGImage, side: i32) -> Option<CFRetained<CGImage>> {
    // SAFETY: no buffer is passed, so the context makes one of the right size.
    let context = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            side as usize,
            side as usize,
            8,
            0,
            CGColorSpace::new_device_rgb().as_deref(),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }?;
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
    let whole = NSRect::new(NSPoint::ZERO, NSSize::new(side as f64, side as f64));
    CGContext::draw_image(Some(&context), whole, Some(picture));
    CGBitmapContextCreateImage(Some(&context))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// Icons are set from one thread only, as in the app.
    fn one_at_a_time() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    fn lights_go_on_and_off_a_folder() {
        let _lock = one_at_a_time();
        let folder = std::env::temp_dir().join(format!("snow-folder-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        toggle(&folder, Design::Lights);
        assert!(mark(&folder).is_some() && folder.join("Icon\r").exists());
        if let Some(out) = std::env::var_os("SNOW_TEST_ICON") {
            let path = NSString::from_str(folder.to_str().unwrap());
            let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
            icon.setSize(NSSize::new(512.0, 512.0));
            std::fs::write(out, icon.TIFFRepresentation().unwrap().to_vec()).unwrap();
        }
        toggle(&folder, Design::Lights);
        assert!(mark(&folder).is_none() && !folder.join("Icon\r").exists());

        // An icon of the user's own comes back.
        let own = image(16, 16, &crate::raster::present_sprite(16, (200, 0, 0)));
        let own = NSImage::initWithCGImage_size(NSImage::alloc(), &own, NSSize::new(16.0, 16.0));
        set_icon(&folder, Some(&own)).unwrap();
        toggle(&folder, Design::Lights);
        let kept = std::fs::read(kept_icon(&folder).unwrap()).unwrap();
        // Another design must not take ours for the user's.
        decorate(&folder, Design::Gift).unwrap();
        decorate(&folder, Design::Lights).unwrap();
        assert!(mark(&folder).is_some());
        assert!(std::fs::read(kept_icon(&folder).unwrap()).unwrap() == kept);
        toggle(&folder, Design::Lights);
        assert!(mark(&folder).is_none() && folder.join("Icon\r").exists());
        assert!(!kept_icon(&folder).unwrap().exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn quitting_undresses_folders_until_the_next_start() {
        let _lock = one_at_a_time();
        let folder = |name| {
            std::env::temp_dir()
                .canonicalize()
                .unwrap()
                .join(format!("snow-{name}-{}", std::process::id()))
        };
        let (old, new, plain) = (folder("quit"), folder("moved"), folder("plain"));
        for folder in [&old, &plain] {
            std::fs::create_dir_all(folder).unwrap();
        }
        toggle(&old, Design::Gift);
        toggle(&plain, Design::Lights);
        toggle(&plain, Design::Lights);
        std::fs::rename(&old, &new).unwrap();

        undress();
        assert!(mark(&new).is_none() && !new.join("Icon\r").exists());
        dress();
        assert_eq!(design_of(&mark(&new).unwrap()), Design::Gift);
        assert!(new.join("Icon\r").exists() && mark(&plain).is_none());

        toggle(&new, Design::Gift);
        assert!(mark(&new).is_none() && prefs::decorated().is_empty());
        for folder in [&new, &plain] {
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    #[test]
    fn follows_the_tag_and_changes_design() {
        let _lock = one_at_a_time();
        let folder = std::env::temp_dir().join(format!("snow-tagged-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let tag = |tag: &str| {
            let plist =
                format!("<plist version=\"1.0\"><array><string>{tag}</string></array></plist>");
            let name = c"com.apple.metadata:_kMDItemUserTags";
            let path = c_path(&folder).unwrap();
            // SAFETY: valid strings, and a value of the size given.
            let done = unsafe {
                setxattr(
                    path.as_ptr(),
                    name.as_ptr(),
                    plist.as_ptr().cast(),
                    plist.len(),
                    0,
                    0,
                )
            };
            assert_eq!(done, 0);
        };
        // The middle of the folder's back, which nothing covers.
        // The system takes a moment to notice a new icon.
        let color = || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let path = NSString::from_str(folder.to_str().unwrap());
            let p = pixels(&NSWorkspace::sharedWorkspace().iconForFile(&path)).unwrap()
                [(150 * SIDE + 130) as usize];
            (p.r, p.g, p.b)
        };
        tag("Red\n6");
        toggle(&folder, Design::Lights);
        let (r, g, b) = color();
        assert!(r > 150 && r / 2 > g && r / 2 > b, "{r} {g} {b}");
        if let Some(out) = std::env::var_os("SNOW_TEST_ICON") {
            let path = NSString::from_str(folder.to_str().unwrap());
            let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
            icon.setSize(NSSize::new(512.0, 512.0));
            std::fs::write(out, icon.TIFFRepresentation().unwrap().to_vec()).unwrap();
        }
        let before = refresh(&folder).unwrap();
        assert_eq!(before, mark_for(&folder, Design::Lights));
        assert!(folder.join("Icon\r").exists(), "up to date");
        tag("Blue\n4");
        assert_eq!(refresh(&folder).unwrap(), before);
        assert!(!folder.join("Icon\r").exists(), "taken off for a moment");
        // What the timer does.
        decorate(&folder, Design::Lights).unwrap();
        assert_ne!(refresh(&folder).unwrap(), before);
        let (r, _, b) = color();
        assert!(b > 150 && b > r, "{r} {b}");

        // The other design replaces it; the lights that go dark are few.
        decorate(&folder, Design::Gift).unwrap();
        assert_eq!(design_of(&mark(&folder).unwrap()), Design::Gift);
        assert_eq!(dark_lights(&folder, 128).unwrap().len(), wraps::PHASES);
        toggle(&folder, Design::Gift);
        assert!(mark(&folder).is_none() && !folder.join("Icon\r").exists());
        assert!(refresh(&folder).is_none() && dark_lights(&folder, 128).is_none());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn apps_are_left_alone() {
        let _lock = one_at_a_time();
        let app = std::env::temp_dir().join(format!("snow-{}.app", std::process::id()));
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        toggle(&app, Design::Lights);
        assert!(mark(&app).is_none() && !app.join("Icon\r").exists());
        std::fs::remove_dir_all(&app).unwrap();
    }
}
