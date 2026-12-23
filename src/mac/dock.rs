//! Where the Dock is, so that snow can lie on it.

use std::ffi::{c_char, c_void};

use objc2_core_foundation::{CGPoint, CGRect, CGSize};

use crate::geom::Rect;

extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// The Dock's bounds in global top-left points.
///
/// The public ways need Accessibility access, which would let the app control
/// others. So this asks a function that macOS has but does not document, and
/// does without snow on the Dock if it is ever gone.
pub fn bounds() -> Option<Rect> {
    /// `RTLD_DEFAULT`: look in everything that is loaded.
    const ANYWHERE: *mut c_void = -2isize as *mut c_void;
    let mut r = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
    // SAFETY: the function, unchanged since macOS 10.5, fills in one CGRect.
    unsafe {
        let f = dlsym(ANYWHERE, c"CoreDockGetRect".as_ptr());
        if f.is_null() {
            return None;
        }
        let f: extern "C" fn(*mut CGRect) = std::mem::transmute(f);
        f(&mut r);
    }
    (r.size.width > 0.0 && r.size.height > 0.0).then(|| {
        Rect::new(
            r.origin.x.round() as i32,
            r.origin.y.round() as i32,
            (r.origin.x + r.size.width).round() as i32,
            (r.origin.y + r.size.height).round() as i32,
        )
    })
}
