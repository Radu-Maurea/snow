//! Eco mode: snow falls in short spells, not at all while nobody is at the
//! computer, and lightly on battery.
//!
//! Measured, moving a single dot costs the window server nearly as much as a
//! whole snowfall: what counts is how often anything on screen changes. So the
//! only way to use next to nothing is for nothing to move most of the time.

use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel};
use objc2_foundation::{ns_string, NSArray, NSDictionary, NSNumber, NSProcessInfo, NSString};

/// Seconds from the start of one spell of snow to the next, and how long it
/// lasts.
const EVERY: f32 = 120.0;
const SPELL: f32 = 15.0;

/// Seconds for the last snow to fade away.
const FADE: f32 = 2.0;

/// Seconds into a spell at which the sleigh sets off.
const SLEIGH: f32 = 2.0;

/// Without any input for this long, nobody is watching.
const AWAY: Duration = Duration::from_secs(180);

/// When snow falls and the sleigh sets off.
#[derive(Clone, Copy, Default)]
pub struct Spells {
    /// Seconds since the last spell began.
    clock: f32,
}

impl Spells {
    /// Move on by `dt` seconds. While no display shows its sky (`!shows`) time
    /// stands still at the start, so uncovering the desktop starts a spell.
    /// Returns whether the sleigh sets off now.
    pub fn advance(&mut self, dt: f32, shows: bool) -> bool {
        if !shows {
            self.clock = 0.0;
            return false;
        }
        let before = self.clock;
        self.clock += dt;
        let sets_off = before < SLEIGH && self.clock >= SLEIGH;
        if self.clock >= EVERY {
            self.clock = 0.0;
        }
        sets_off
    }

    /// How visible the falling snow is, 0 to 1.
    pub fn snowfall(&self) -> f32 {
        if self.clock == 0.0 {
            return 0.0;
        }
        ((SPELL - self.clock) / FADE).clamp(0.0, 1.0)
    }
}

/// How the computer is powered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Power {
    #[default]
    Plugged,
    Battery,
    /// The user asked macOS to save energy.
    LowPowerMode,
}

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPSGetTimeRemainingEstimate() -> f64;
    fn IOPSCopyPowerSourcesInfo() -> *mut AnyObject;
    fn IOPSCopyPowerSourcesList(info: &AnyObject) -> *mut NSArray<AnyObject>;
    fn IOPSGetPowerSourceDescription(
        info: &AnyObject,
        source: &AnyObject,
    ) -> *mut NSDictionary<NSString, AnyObject>;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    fn CGSessionCopyCurrentDictionary() -> *mut NSDictionary<NSString, AnyObject>;
}

pub fn power() -> Power {
    let info = NSProcessInfo::processInfo();
    // Came with macOS 12.
    // SAFETY: only sent if it exists; it takes nothing and returns a BOOL.
    let low = unsafe {
        let known: bool = msg_send![&info, respondsToSelector: sel!(isLowPowerModeEnabled)];
        known && msg_send![&info, isLowPowerModeEnabled]
    };
    if low {
        return Power::LowPowerMode;
    }
    /// `kIOPSTimeRemainingUnlimited`: not running on a battery.
    const UNLIMITED: f64 = -2.0;
    // SAFETY: takes nothing and returns a number.
    if unsafe { IOPSGetTimeRemainingEstimate() } == UNLIMITED {
        Power::Plugged
    } else {
        Power::Battery
    }
}

/// How full the battery is, 0 to 1, and whether it is plugged in. Nothing on a
/// Mac without one.
pub fn battery() -> Option<(f32, bool)> {
    // SAFETY: "Copy" hands over the reference, "Get" does not; each is null if
    // there is nothing, and a dictionary or array of the types given.
    let sources = unsafe {
        let info = Retained::from_raw(IOPSCopyPowerSourcesInfo())?;
        let list = Retained::from_raw(IOPSCopyPowerSourcesList(&info))?;
        let source =
            |s: Retained<AnyObject>| Retained::retain(IOPSGetPowerSourceDescription(&info, &s));
        list.iter().filter_map(source).collect::<Vec<_>>()
    };
    let text = |d: &NSDictionary<NSString, AnyObject>, key: &str| {
        let value = d.objectForKey(&NSString::from_str(key))?;
        Some(value.downcast::<NSString>().ok()?.to_string())
    };
    let number = |d: &NSDictionary<NSString, AnyObject>, key: &str| {
        let value = d.objectForKey(&NSString::from_str(key))?;
        Some(value.downcast::<NSNumber>().ok()?.as_f32())
    };
    // Not a mouse's or an external one.
    let inside = |d: &&Retained<_>| text(d, "Type").as_deref() == Some("InternalBattery");
    let own = sources.iter().find(inside)?;
    let level = number(own, "Current Capacity")? / number(own, "Max Capacity")?.max(1.0);
    let plugged = text(own, "Power Source State").as_deref() == Some("AC Power");
    Some((level.clamp(0.0, 1.0), plugged))
}

/// Whether nobody can be looking: the display is off, the screen is locked or,
/// in `eco` mode, there was no input for a while.
pub fn nobody_watches(eco: bool) -> bool {
    /// The user's session, and any kind of event.
    const SESSION: i32 = 0;
    const ANY_EVENT: u32 = u32::MAX;
    // SAFETY: plain values in and out; asks for no permission.
    let (asleep, idle) = unsafe {
        (
            CGDisplayIsAsleep(CGMainDisplayID()) != 0,
            CGEventSourceSecondsSinceLastEventType(SESSION, ANY_EVENT),
        )
    };
    asleep || eco && idle >= AWAY.as_secs_f64() || locked()
}

/// Seconds since the left mouse button last went down, however briefly.
pub fn since_click() -> f64 {
    const SESSION: i32 = 0;
    const LEFT_MOUSE_DOWN: u32 = 1;
    // SAFETY: plain values in and out; asks for no permission.
    unsafe { CGEventSourceSecondsSinceLastEventType(SESSION, LEFT_MOUSE_DOWN) }
}

fn locked() -> bool {
    // SAFETY: "Copy" hands over the reference; null without a session.
    let session = unsafe { Retained::from_raw(CGSessionCopyCurrentDictionary()) };
    session
        .and_then(|s| s.objectForKey(ns_string!("CGSSessionScreenIsLocked")))
        .and_then(|v| v.downcast::<NSNumber>().ok())
        .is_some_and(|n| n.boolValue())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snow_falls_in_spells_with_one_sleigh_each() {
        let mut spells = Spells::default();
        let (mut visible, mut sleighs) = (0.0, 0);
        for _ in 0..(3.0 * EVERY / 0.05) as i32 {
            sleighs += spells.advance(0.05, true) as i32;
            if spells.snowfall() > 0.0 {
                visible += 0.05;
            }
        }
        assert_eq!(sleighs, 3);
        assert!((visible - 3.0 * SPELL).abs() < 1.0, "{visible}");
    }

    #[test]
    fn uncovering_the_desktop_starts_a_spell() {
        let mut spells = Spells::default();
        spells.advance(60.0, true);
        assert_eq!(spells.snowfall(), 0.0);
        spells.advance(1.0, false);
        spells.advance(1.0, true);
        assert!(spells.snowfall() > 0.0);
    }
}
