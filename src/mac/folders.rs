//! "Christmas it!": tinsel and lights on the icon of a folder, from the
//! Finder's context menu. Asking again takes them off.
//!
//! The Finder offers it because `Info.plist` lists it as a service. The icon is
//! an ordinary custom folder icon, so it costs nothing and stays without the
//! app.

use std::ffi::{c_char, c_int, c_void, CString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use objc2::AnyThread;
use objc2_app_kit::{
    NSGraphicsContext, NSImage, NSTIFFCompression, NSWorkspace, NSWorkspaceIconCreationOptions,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use super::garland::{spaced, swag};
use super::lights::BULB_COLORS;
use super::sky::image;
use crate::raster;

/// Pixels on each side of the icon.
const SIDE: i32 = 512;

/// Marks a folder with our icon. It stays with the folder when that moves.
const MARK: &std::ffi::CStr = c"io.github.radu-maurea.snow.lights";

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

/// Put lights on `folder`, or take them off.
pub fn toggle(folder: &Path) {
    // Apps and the like are folders too, but changing them breaks them.
    if !folder.is_dir()
        || folder
            .extension()
            .is_some_and(|e| folder.join("Contents").exists() || e == "app")
    {
        return;
    }
    let done = if is_marked(folder) {
        undo(folder)
    } else {
        decorate(folder)
    };
    if done.is_none() {
        eprintln!("snow: could not change the icon of {}", folder.display());
    }
}

fn decorate(folder: &Path) -> Option<()> {
    let workspace = NSWorkspace::sharedWorkspace();
    let path = NSString::from_str(folder.to_str()?);
    let icon = workspace.iconForFile(&path);
    // An icon the user chose must come back later, so without a copy, stop.
    if folder.join("Icon\r").exists() {
        let copy = kept_icon(folder)?;
        let tiff = icon.TIFFRepresentationUsingCompression_factor(NSTIFFCompression::LZW, 0.0)?;
        std::fs::create_dir_all(copy.parent()?).ok()?;
        std::fs::write(copy, tiff.to_vec()).ok()?;
    }
    let picture = with_lights(&icon)?;
    let size = NSSize::new(SIDE as f64, SIDE as f64);
    let picture = NSImage::initWithCGImage_size(NSImage::alloc(), &picture, size);
    let c_path = c_path(folder)?;
    // SAFETY: valid strings, and an empty value.
    let marked = unsafe {
        setxattr(
            c_path.as_ptr(),
            MARK.as_ptr(),
            c"1".as_ptr().cast(),
            1,
            0,
            0,
        )
    };
    if marked != 0 {
        return None;
    }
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

fn is_marked(folder: &Path) -> bool {
    c_path(folder).is_some_and(|path| {
        // SAFETY: valid strings; without a buffer only the size is returned.
        unsafe { getxattr(path.as_ptr(), MARK.as_ptr(), std::ptr::null_mut(), 0, 0, 0) >= 0 }
    })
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

/// `icon` with two garlands across the front of the folder.
fn with_lights(icon: &NSImage) -> Option<CFRetained<CGImage>> {
    let side = SIDE as f64;
    // SAFETY: no buffer is passed, so the context makes one of the right size.
    let context = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            SIDE as usize,
            SIDE as usize,
            8,
            0,
            CGColorSpace::new_device_rgb().as_deref(),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }?;
    let whole = NSRect::new(NSPoint::ZERO, NSSize::new(side, side));
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(
        &NSGraphicsContext::graphicsContextWithCGContext_flipped(&context, false),
    ));
    icon.drawInRect(whole);
    NSGraphicsContext::restoreGraphicsState_class();

    // Where the front of the system's folder is.
    let paths = [
        swag((44.0, 178.0), (256.0, 178.0), 66.0),
        swag((256.0, 178.0), (468.0, 178.0), 66.0),
        swag((44.0, 300.0), (468.0, 300.0), 84.0),
    ];
    let tinsel = raster::tinsel_sprite(SIDE, SIDE, 24.0, &paths);
    CGContext::draw_image(Some(&context), whole, Some(&image(SIDE, SIDE, &tinsel)));
    /// Large, to be seen on a small icon.
    const BULB: i32 = 104;
    let bulbs = BULB_COLORS.map(|c| image(BULB, BULB, &raster::bulb_sprite(BULB, c)));
    let points = paths.iter().flat_map(|p| spaced(p, 62.0));
    for (i, (x, y)) in points.enumerate() {
        let half = BULB as f64 / 2.0;
        let at = NSPoint::new(x as f64 - half, side - y as f64 - half - 20.0);
        let area = NSRect::new(at, NSSize::new(BULB as f64, BULB as f64));
        CGContext::draw_image(Some(&context), area, Some(&bulbs[i % bulbs.len()]));
    }
    CGBitmapContextCreateImage(Some(&context))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lights_go_on_and_off_a_folder() {
        let folder = std::env::temp_dir().join(format!("snow-folder-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        toggle(&folder);
        assert!(is_marked(&folder) && folder.join("Icon\r").exists());
        if let Some(out) = std::env::var_os("SNOW_TEST_ICON") {
            let path = NSString::from_str(folder.to_str().unwrap());
            let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
            icon.setSize(NSSize::new(512.0, 512.0));
            std::fs::write(out, icon.TIFFRepresentation().unwrap().to_vec()).unwrap();
        }
        toggle(&folder);
        assert!(!is_marked(&folder) && !folder.join("Icon\r").exists());

        // An icon of the user's own comes back.
        let own = image(16, 16, &raster::present_sprite(16, (200, 0, 0)));
        let own = NSImage::initWithCGImage_size(NSImage::alloc(), &own, NSSize::new(16.0, 16.0));
        set_icon(&folder, Some(&own)).unwrap();
        toggle(&folder);
        assert!(is_marked(&folder) && kept_icon(&folder).unwrap().exists());
        toggle(&folder);
        assert!(!is_marked(&folder) && folder.join("Icon\r").exists());
        assert!(!kept_icon(&folder).unwrap().exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn apps_are_left_alone() {
        let app = std::env::temp_dir().join(format!("snow-{}.app", std::process::id()));
        std::fs::create_dir_all(app.join("Contents")).unwrap();
        toggle(&app);
        assert!(!is_marked(&app) && !app.join("Icon\r").exists());
        std::fs::remove_dir_all(&app).unwrap();
    }
}
