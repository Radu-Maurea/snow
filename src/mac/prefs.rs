//! The macOS-only switches, kept in the user's preferences, and the system's
//! own screenshot settings.

use objc2_core_foundation::{
    CFBoolean, CFPreferencesAppSynchronize, CFPreferencesCopyAppValue,
    CFPreferencesGetAppBooleanValue, CFPreferencesSetAppValue, CFString,
};

/// Preferences domain of this app, the same with and without an app bundle.
const OWN: &str = "snow-overlay";

const SCREENSHOTS: &str = "com.apple.screencapture";
const THUMBNAIL: &str = "show-thumbnail";

/// Set while the thumbnail is off because of us, so that only we undo it.
const WE_HID_THUMBNAIL: &str = "hidSystemThumbnail";

/// What can be switched on and off in the menu, all on at first.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    Eco,
    FallingSnow,
    SnowOnWindows,
    SnowOnDock,
    SnowAtBottom,
    Snowballs,
    Elf,
    Sleigh,
    Lights,
    /// Screenshots go straight to the lights, without the system's thumbnail.
    DirectScreenshots,
}

impl Feature {
    pub const ALL: [Feature; 10] = [
        Feature::Eco,
        Feature::FallingSnow,
        Feature::SnowOnWindows,
        Feature::SnowOnDock,
        Feature::SnowAtBottom,
        Feature::Snowballs,
        Feature::Elf,
        Feature::Sleigh,
        Feature::Lights,
        Feature::DirectScreenshots,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Feature::Eco => "Eco: snow and Santa come by every 2 minutes",
            Feature::FallingSnow => "Falling snow",
            Feature::SnowOnWindows => "Snow on windows",
            Feature::SnowOnDock => "Snow on the Dock",
            Feature::Elf => "Elf in the corner (click it to sweep snow)",
            Feature::SnowAtBottom => "Snow at the bottom of the screen",
            Feature::Snowballs => "Snowballs and snowmen (hold ⌥ and drag snow)",
            Feature::Sleigh => "Santa's sleigh",
            Feature::Lights => "Screenshot lights",
            Feature::DirectScreenshots => "Screenshots go straight to the lights",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Feature::Eco => "eco",
            Feature::FallingSnow => "fallingSnow",
            Feature::SnowOnWindows => "snowOnWindows",
            Feature::SnowOnDock => "snowOnDock",
            Feature::Elf => "elf",
            Feature::SnowAtBottom => "snowAtBottom",
            Feature::Snowballs => "snowballs",
            Feature::Sleigh => "sleigh",
            Feature::Lights => "lights",
            Feature::DirectScreenshots => "directScreenshots",
        }
    }

    pub fn enabled(self) -> bool {
        read_bool(OWN, self.key()).unwrap_or(true)
    }

    pub fn set_enabled(self, on: bool) {
        write_bool(OWN, self.key(), Some(on));
    }
}

/// Turn the system's floating thumbnail off, which also delays the file by
/// several seconds, or back on if it was us who turned it off.
pub fn hide_system_thumbnail(hide: bool) {
    let ours = read_bool(OWN, WE_HID_THUMBNAIL).unwrap_or(false);
    if hide && read_bool(SCREENSHOTS, THUMBNAIL).unwrap_or(true) {
        write_bool(OWN, WE_HID_THUMBNAIL, Some(true));
        write_bool(SCREENSHOTS, THUMBNAIL, Some(false));
    } else if !hide && ours {
        // Absent means shown.
        write_bool(SCREENSHOTS, THUMBNAIL, None);
        write_bool(OWN, WE_HID_THUMBNAIL, None);
    }
}

/// The folder chosen for screenshots, if not the default one.
pub fn screenshot_folder() -> Option<String> {
    CFPreferencesCopyAppValue(
        &CFString::from_static_str("location"),
        &CFString::from_static_str(SCREENSHOTS),
    )?
    .downcast::<CFString>()
    .ok()
    .map(|s| s.to_string())
    .filter(|s| !s.is_empty())
}

fn read_bool(app: &'static str, key: &'static str) -> Option<bool> {
    let mut exists = 0;
    // SAFETY: `exists` outlives the call.
    let value = unsafe {
        CFPreferencesGetAppBooleanValue(
            &CFString::from_static_str(key),
            &CFString::from_static_str(app),
            &mut exists,
        )
    };
    (exists != 0).then_some(value)
}

/// `None` removes the value.
fn write_bool(app: &'static str, key: &'static str, value: Option<bool>) {
    let app = CFString::from_static_str(app);
    let value = value.map(CFBoolean::new);
    // SAFETY: a boolean is a property list.
    unsafe {
        CFPreferencesSetAppValue(
            &CFString::from_static_str(key),
            value.map(|v| v.as_ref()),
            &app,
        )
    };
    CFPreferencesAppSynchronize(&app);
}
