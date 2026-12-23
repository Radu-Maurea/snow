//! The macOS-only switches, kept in the user's preferences, and the system's
//! own screenshot settings.

use objc2::runtime::AnyObject;
use objc2_core_foundation::{
    CFBoolean, CFPreferencesAppSynchronize, CFPreferencesCopyAppValue,
    CFPreferencesGetAppBooleanValue, CFPreferencesSetAppValue, CFRetained, CFString,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

/// Preferences domain of this app, the same with and without an app bundle.
const OWN: &str = "snow-overlay";

const SCREENSHOTS: &str = "com.apple.screencapture";
const THUMBNAIL: &str = "show-thumbnail";

/// Set while the thumbnail is off because of us, so that only we undo it.
const WE_HID_THUMBNAIL: &str = "hidSystemThumbnail";

/// The submenu that also has the amount of snow.
pub const FALLING_SNOW: &str = "❄️ Falling snow";

/// What can be switched on and off in the menu, all but one on at first.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    Eco,
    FallingSnow,
    /// Snow moves 30 times a second, however much of it there is.
    SmoothSnow,
    /// Falling snow in the shapes of real crystals.
    TrueWinter,
    SnowOnWindows,
    /// Snow that falls off one window gathers on the next.
    SnowPilesUp,
    SnowOnDock,
    SnowAtBottom,
    Snowballs,
    Elf,
    /// The elf waits in a house whose windows show the battery.
    House,
    /// Notes hanging from the top of the screen.
    Notes,
    Sleigh,
    Lights,
    /// Screenshots go straight to the lights, without the system's thumbnail.
    DirectScreenshots,
    /// Tinsel on the open Control Center.
    ControlCenter,
    /// Bulbs in place of the tags' dots on the desktop.
    TagBulbs,
    /// The lights on decorated folders on the desktop.
    BlinkingFolders,
}

impl Feature {
    /// The submenus of the menu, with what is in them.
    pub const GROUPS: [(&str, &[Feature]); 5] = [
        (
            FALLING_SNOW,
            &[
                Feature::FallingSnow,
                Feature::TrueWinter,
                Feature::SmoothSnow,
                Feature::Eco,
            ],
        ),
        (
            "🏔 Settled snow",
            &[
                Feature::SnowOnWindows,
                Feature::SnowPilesUp,
                Feature::SnowOnDock,
                Feature::SnowAtBottom,
                Feature::Snowballs,
            ],
        ),
        (
            "🎅 Santa and the elf",
            &[Feature::Sleigh, Feature::Elf, Feature::House],
        ),
        (
            "📸 Screenshots and notes",
            &[Feature::Lights, Feature::DirectScreenshots, Feature::Notes],
        ),
        (
            "🎄 Decorations",
            &[
                Feature::BlinkingFolders,
                Feature::TagBulbs,
                Feature::ControlCenter,
            ],
        ),
    ];

    /// All of them, in the order of the menu.
    pub fn all() -> impl Iterator<Item = Feature> {
        Self::GROUPS
            .iter()
            .flat_map(|(_, features)| *features)
            .copied()
    }

    pub fn title(self) -> &'static str {
        match self {
            Feature::Eco => "🔋 Eco: snow and Santa come by every 2 minutes",
            Feature::FallingSnow => "🌨 Falling snow",
            Feature::SmoothSnow => "🎞 Smooth snowfall (switch off on old Macs)",
            Feature::TrueWinter => "🔬 True Winter: 160 real snowflake shapes",
            Feature::SnowOnWindows => "💻 Snow on windows",
            Feature::SnowPilesUp => "🗻 Snow from one window piles up on another",
            Feature::SnowOnDock => "🗂 Snow on the Dock",
            Feature::Elf => "🧝 Elf in the corner (click it to sweep snow)",
            Feature::House => "🏠 Gingerbread house for the elf (shows the battery)",
            Feature::Notes => "📝 Notes on baubles at the top of the screen",
            Feature::SnowAtBottom => "⬇️ Snow at the bottom of the screen",
            Feature::Snowballs => "⛄ Snowballs and snowmen (hold ⌥ and drag snow)",
            Feature::Sleigh => "🎅 Santa's sleigh",
            Feature::Lights => "💡 Screenshot lights",
            Feature::DirectScreenshots => "📌 Screenshots go straight to the lights",
            Feature::ControlCenter => "🎀 Tinsel on Control Center",
            Feature::TagBulbs => "🏷 Bulbs for tags on the desktop (asks for access to Finder)",
            Feature::BlinkingFolders => "📁 Blinking lights on folders on the desktop",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Feature::Eco => "eco",
            Feature::FallingSnow => "fallingSnow",
            Feature::SmoothSnow => "smoothSnow",
            Feature::TrueWinter => "trueWinter",
            Feature::SnowOnWindows => "snowOnWindows",
            Feature::SnowPilesUp => "snowPilesUp",
            Feature::SnowOnDock => "snowOnDock",
            Feature::Elf => "elf",
            Feature::House => "house",
            Feature::Notes => "notes",
            Feature::SnowAtBottom => "snowAtBottom",
            Feature::Snowballs => "snowballs",
            Feature::Sleigh => "sleigh",
            Feature::Lights => "lights",
            Feature::DirectScreenshots => "directScreenshots",
            Feature::ControlCenter => "controlCenter",
            Feature::TagBulbs => "tagBulbs",
            Feature::BlinkingFolders => "blinkingFolders",
        }
    }

    pub fn enabled(self) -> bool {
        // The bulbs need access to the Finder, so the user has to ask for them.
        let at_first = !matches!(self, Feature::TagBulbs | Feature::TrueWinter);
        read_bool(OWN, self.key()).unwrap_or(at_first)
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

/// Between two notes.
const NOTES_END: &str = "\u{1e}";

/// The notes as they were saved.
pub fn notes() -> Vec<String> {
    let value = CFPreferencesCopyAppValue(
        &CFString::from_static_str("noteTexts"),
        &CFString::from_static_str(OWN),
    );
    let text = value.and_then(|v| v.downcast::<CFString>().ok());
    let text = text.map(|t| t.to_string()).unwrap_or_default();
    let notes = text.split(NOTES_END).filter(|n| !n.is_empty());
    notes.map(String::from).collect()
}

pub fn set_notes(notes: &[String]) {
    let app = CFString::from_static_str(OWN);
    let text = CFString::from_str(&notes.join(NOTES_END));
    // SAFETY: a string is a property list.
    unsafe {
        CFPreferencesSetAppValue(
            &CFString::from_static_str("noteTexts"),
            Some(text.as_ref()),
            &app,
        )
    };
    CFPreferencesAppSynchronize(&app);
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

/// How the desktop shows its icons; sizes are in points.
#[derive(PartialEq)]
pub struct DesktopIcons {
    /// Whether the Finder sorts them. Then it does not tell where they are, only
    /// where they were before.
    pub sorted: bool,
    pub icon: f32,
    pub text: f32,
    /// Names are under the icons, not beside them.
    pub name_below: bool,
}

pub fn desktop_icons() -> DesktopIcons {
    // The Finder may have changed them.
    CFPreferencesAppSynchronize(&CFString::from_static_str("com.apple.finder"));
    let view = CFPreferencesCopyAppValue(
        &CFString::from_static_str("DesktopViewSettings"),
        &CFString::from_static_str("com.apple.finder"),
    );
    // A dictionary in both worlds.
    let view = view.map(|v| {
        // SAFETY: every CF property list value is an Objective-C object too.
        unsafe { objc2::rc::Retained::retain(CFRetained::as_ptr(&v).as_ptr().cast::<AnyObject>()) }
    });
    let entry = |key: &str| {
        let view = view.clone()??.downcast::<NSDictionary>().ok()?;
        let entry = |d: &NSDictionary, key: &str| d.objectForKey(&NSString::from_str(key));
        let icons = entry(&view, "IconViewSettings")?
            .downcast::<NSDictionary>()
            .ok()?;
        entry(&icons, key)
    };
    let number = |key: &str| Some(entry(key)?.downcast::<NSNumber>().ok()?.as_f32());
    let order = entry("arrangeBy").and_then(|o| o.downcast::<NSString>().ok());
    DesktopIcons {
        // By hand, or snapping to the grid.
        sorted: order.is_some_and(|o| !["none", "grid"].contains(&o.to_string().as_str())),
        icon: number("iconSize").unwrap_or(64.0),
        text: number("textSize").unwrap_or(12.0),
        name_below: number("labelOnBottom") != Some(0.0),
    }
}
