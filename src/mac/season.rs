//! The time of year, which decides what falls, what settles and who comes by.

use std::cell::Cell;
use std::ffi::{c_char, c_int, c_long};

use super::prefs::{self, Feature};
use crate::raster::Ground;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Season {
    Winter,
    Spring,
    Easter,
    Summer,
    Autumn,
    Halloween,
}

/// What drifts through the sky one by one. Snow and rain fall in sheets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drift {
    Petals,
    Dandelions,
    Fireflies,
    Butterflies,
    Bubbles,
    Leaves,
}

/// Who flies by now and then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flyer {
    Santa,
    Stork,
    Gull,
    Owl,
    Geese,
    Witch,
}

/// The choices in the menu, with how each is saved. The first follows the date.
pub const CHOICES: [(Option<Season>, &str, &str); 7] = [
    (None, "📅 Automatic, by the date", "auto"),
    (Some(Season::Winter), "❄️ Winter", "winter"),
    (Some(Season::Spring), "🌸 Spring", "spring"),
    (Some(Season::Easter), "🐰 Easter", "easter"),
    (Some(Season::Summer), "☀️ Summer", "summer"),
    (Some(Season::Autumn), "🍁 Autumn", "autumn"),
    (Some(Season::Halloween), "🎃 Halloween", "halloween"),
];

thread_local! {
    static CURRENT: Cell<Season> = const { Cell::new(Season::Winter) };
    /// Whether it is dark outside.
    static EVENING: Cell<bool> = const { Cell::new(false) };
    /// What the user made of it, until it comes true.
    static NIGHT: Cell<Option<bool>> = const { Cell::new(None) };
}

/// The season shown.
pub fn current() -> Season {
    CURRENT.get()
}

/// Which of [`CHOICES`] the user made.
pub fn choice() -> usize {
    let saved = prefs::text("season").unwrap_or_default();
    CHOICES.iter().position(|c| c.2 == saved).unwrap_or(0)
}

pub fn choose(choice: usize) {
    prefs::set_text("season", CHOICES[choice].2);
}

/// Pretend that it is `season`, on this thread.
#[cfg(test)]
pub fn pretend(season: Season) {
    CURRENT.set(season);
}

/// Look at the choice, the date and the time.
pub fn update() {
    let (year, month, day, hour) = local_time();
    let by_date = || on(year, month, day, prefs::orthodox_country());
    CURRENT.set(CHOICES[choice()].0.unwrap_or_else(by_date));
    let evening = !(6..20).contains(&hour);
    EVENING.set(evening);
    if NIGHT.get() == Some(evening) {
        NIGHT.set(None);
    }
}

/// Whether the seasons with a sun show the moon instead.
pub fn night() -> bool {
    NIGHT.get().unwrap_or(EVENING.get())
}

pub fn toggle_night() {
    NIGHT.set(Some(!night()));
}

pub fn has_sun() -> bool {
    matches!(
        current(),
        Season::Summer | Season::Autumn | Season::Halloween
    )
}

pub fn flyer() -> Flyer {
    match current() {
        Season::Winter => Flyer::Santa,
        Season::Spring | Season::Easter => Flyer::Stork,
        Season::Summer if night() => Flyer::Owl,
        Season::Summer => Flyer::Gull,
        Season::Autumn if !night() => Flyer::Geese,
        Season::Autumn | Season::Halloween => Flyer::Witch,
    }
}

/// What drifts now.
pub fn drifts() -> Vec<Drift> {
    let mut drifts = match current() {
        Season::Winter => vec![],
        Season::Spring | Season::Easter => vec![Drift::Petals],
        Season::Autumn | Season::Halloween => vec![Drift::Leaves],
        Season::Summer => vec![
            Drift::Dandelions,
            Drift::Butterflies,
            Drift::Bubbles,
            Drift::Fireflies,
        ],
    };
    drifts.retain(|d| match d {
        Drift::Petals => true,
        Drift::Dandelions => Feature::Dandelions.enabled(),
        Drift::Fireflies => Feature::Fireflies.enabled(),
        Drift::Butterflies => Feature::Butterflies.enabled(),
        Drift::Bubbles => Feature::Bubbles.enabled(),
        Drift::Leaves => Feature::Leaves.enabled(),
    });
    // Fireflies wait for the night, butterflies and children for the day, unless
    // there is nothing else to see.
    let now: Vec<Drift> = drifts
        .iter()
        .copied()
        .filter(|d| match d {
            Drift::Fireflies => night(),
            Drift::Butterflies | Drift::Bubbles => !night(),
            _ => true,
        })
        .collect();
    if now.is_empty() {
        drifts
    } else {
        now
    }
}

pub fn rains() -> bool {
    matches!(current(), Season::Autumn | Season::Halloween) && Feature::Rain.enabled()
}

/// What lies on the windows, or nothing: rain alone leaves none.
pub fn ground() -> Option<Ground> {
    Some(match current() {
        Season::Winter => Ground::Snow,
        Season::Spring => Ground::Petals,
        Season::Easter => Ground::Eggs,
        Season::Summer => Ground::Sand,
        Season::Autumn | Season::Halloween if !Feature::Leaves.enabled() => return None,
        Season::Autumn | Season::Halloween => Ground::Leaves,
    })
}

/// The season on a day.
//
// shortcut: that of the northern half of the world; elsewhere the user has to
// choose. Turn it around by the region's code if people there ask.
fn on(year: i32, month: i32, day: i32, orthodox: bool) -> Season {
    let easter = easter(year, orthodox);
    let today = day_of_year(year, month, day);
    // From Palm Sunday to Easter Monday.
    if (easter - 7..=easter + 1).contains(&today) {
        return Season::Easter;
    }
    match (month, day) {
        (12 | 1 | 2, _) => Season::Winter,
        (3..=5, _) => Season::Spring,
        (6..=8, _) => Season::Summer,
        (10, 24..) | (11, 1) => Season::Halloween,
        _ => Season::Autumn,
    }
}

fn day_of_year(year: i32, month: i32, day: i32) -> i32 {
    const BEFORE: [i32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    BEFORE[month as usize - 1] + day + (leap && month > 2) as i32
}

/// The day of the year of Easter Sunday.
fn easter(year: i32, orthodox: bool) -> i32 {
    let (a, b, c) = (year % 19, year / 100, year % 100);
    if orthodox {
        // In the Julian calendar, 13 days behind until 2100.
        let d = (19 * a + 15) % 30;
        let e = (2 * (year % 4) + 4 * (year % 7) - d + 34) % 7;
        let n = d + e + 114;
        return day_of_year(year, n / 31, n % 31 + 1) + 13;
    }
    let g = (8 * b + 13) / 25;
    let h = (19 * a + b - b / 4 - g + 15) % 30;
    let l = (32 + 2 * (b % 4) + 2 * (c / 4) - h - c % 4) % 7;
    let m = (a + 11 * h + 22 * l) / 451;
    let n = h + l - 7 * m + 114;
    day_of_year(year, n / 31, n % 31 + 1)
}

/// `struct tm`.
#[repr(C)]
struct Tm {
    sec: c_int,
    min: c_int,
    hour: c_int,
    mday: c_int,
    mon: c_int,
    year: c_int,
    wday: c_int,
    yday: c_int,
    isdst: c_int,
    gmtoff: c_long,
    zone: *const c_char,
}

// From libSystem, which every program links.
extern "C" {
    fn time(out: *mut c_long) -> c_long;
    fn localtime_r(time: *const c_long, out: *mut Tm) -> *mut Tm;
}

/// The year, month, day and hour here.
fn local_time() -> (i32, i32, i32, i32) {
    let mut tm = std::mem::MaybeUninit::<Tm>::zeroed();
    // SAFETY: zeros are a valid `Tm`, which `localtime_r` fills in.
    let tm = unsafe {
        let now = time(std::ptr::null_mut());
        localtime_r(&now, tm.as_mut_ptr());
        tm.assume_init()
    };
    (tm.year + 1900, tm.mon + 1, tm.mday, tm.hour)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easter_is_on_the_right_day_in_both_calendars() {
        for (year, western, orthodox) in [
            (2024, (3, 31), (5, 5)),
            (2025, (4, 20), (4, 20)),
            (2026, (4, 5), (4, 12)),
            (2027, (3, 28), (5, 2)),
            (2028, (4, 16), (4, 16)),
        ] {
            let day = |(m, d)| day_of_year(year, m, d);
            assert_eq!(easter(year, false), day(western), "{year}");
            assert_eq!(easter(year, true), day(orthodox), "{year}");
        }
    }

    #[test]
    fn each_day_has_its_season() {
        let at = |m, d| on(2027, m, d, true);
        assert_eq!(at(12, 23), Season::Winter);
        assert_eq!(at(2, 28), Season::Winter);
        assert_eq!(at(3, 1), Season::Spring);
        assert_eq!(at(3, 28), Season::Spring);
        assert_eq!(on(2027, 3, 28, false), Season::Easter);
        assert_eq!(at(5, 3), Season::Easter);
        assert_eq!(at(5, 4), Season::Spring);
        assert_eq!(at(7, 1), Season::Summer);
        assert_eq!(at(9, 1), Season::Autumn);
        assert_eq!(at(10, 31), Season::Halloween);
        assert_eq!(at(11, 2), Season::Autumn);
        let (year, month, day, hour) = local_time();
        assert!(year >= 2026 && (1..=12).contains(&month));
        assert!((1..=31).contains(&day) && (0..24).contains(&hour));
    }
}
