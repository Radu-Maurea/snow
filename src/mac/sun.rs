//! The sun in the top left corner of the desktop, in summer and autumn. A click
//! turns it into the moon, and day into night.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSEvent, NSView, NSWindow};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_quartz_core::CALayer;

use super::sky::{image, overlay_window, SKY_LEVEL};
use super::{art, show, to_cocoa, with_app, App};
use crate::geom::Rect;

/// Its size, and how far it is from the corner, in points.
const SIZE: i32 = 120;
const FROM_CORNER: (i32, i32) = (28, 18);

pub struct Sun {
    window: Retained<NSWindow>,
    layer: Retained<CALayer>,
    /// Whether it is the moon now.
    night: Option<bool>,
}

impl Sun {
    pub fn new(mtm: MainThreadMarker) -> Self {
        let window = overlay_window(mtm, SKY_LEVEL);
        window.setIgnoresMouseEvents(false);
        let view = SunView::new(mtm);
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        let layer = CALayer::new();
        let side = SIZE as f64;
        layer.setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(side, side)));
        if let Some(root) = view.layer() {
            root.addSublayer(&layer);
        }
        Self {
            window,
            layer,
            night: None,
        }
    }

    /// Hang in the corner of `area`, as the moon at `night`.
    pub fn place(&mut self, area: Rect, primary_height: f64, night: bool) {
        let (left, top) = (area.left + FROM_CORNER.0, area.top + FROM_CORNER.1);
        let frame = Rect::new(left, top, left + SIZE, top + SIZE);
        self.window
            .setFrame_display(to_cocoa(frame, primary_height), false);
        if self.night != Some(night) {
            self.night = Some(night);
            let side = SIZE * 2;
            let picture = image(side, side, &art::sun(side, night));
            let picture: &AnyObject = picture.as_ref();
            // One melts into the other: the default animation, for once.
            // SAFETY: a CGImage is a documented `contents` type.
            unsafe { self.layer.setContents(Some(picture)) };
        }
    }

    pub fn set_visible(&self, visible: bool) {
        show(&self.window, visible);
    }
}

impl Drop for Sun {
    fn drop(&mut self) {
        self.window.close();
    }
}

define_class!(
    /// Takes the clicks on the sun.
    // SAFETY: NSView has no subclassing requirements and there is no `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    struct SunView;

    unsafe impl NSObjectProtocol for SunView {}

    impl SunView {
        // This app is never the active one.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            with_app(App::toggle_night);
        }
    }
);

impl SunView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's `initWithFrame:` returns the object.
        unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] }
    }
}
