//! The seasons: when they are, what falls, what settles and who comes by.

#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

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

impl Season {
    pub fn has_sun(self) -> bool {
        matches!(self, Season::Summer | Season::Autumn | Season::Halloween)
    }

    pub fn flyer(self, night: bool) -> Flyer {
        match self {
            Season::Winter => Flyer::Santa,
            Season::Spring | Season::Easter => Flyer::Stork,
            Season::Summer if night => Flyer::Owl,
            Season::Summer => Flyer::Gull,
            Season::Autumn if !night => Flyer::Geese,
            Season::Autumn | Season::Halloween => Flyer::Witch,
        }
    }

    /// All that can drift, by day or by night.
    pub fn drifts(self) -> Vec<Drift> {
        match self {
            Season::Winter => vec![],
            Season::Spring | Season::Easter => vec![Drift::Petals],
            Season::Autumn | Season::Halloween => vec![Drift::Leaves],
            Season::Summer => vec![
                Drift::Dandelions,
                Drift::Butterflies,
                Drift::Bubbles,
                Drift::Fireflies,
            ],
        }
    }

    /// What lies on the windows.
    pub fn ground(self) -> Ground {
        match self {
            Season::Winter => Ground::Snow,
            Season::Spring => Ground::Petals,
            Season::Easter => Ground::Eggs,
            Season::Summer => Ground::Sand,
            Season::Autumn | Season::Halloween => Ground::Leaves,
        }
    }
}

/// Fireflies wait for the night, butterflies and children for the day, unless
/// there is nothing else to see.
pub fn awake(drifts: Vec<Drift>, night: bool) -> Vec<Drift> {
    let now: Vec<Drift> = drifts
        .iter()
        .copied()
        .filter(|d| match d {
            Drift::Fireflies => night,
            Drift::Butterflies | Drift::Bubbles => !night,
            _ => true,
        })
        .collect();
    if now.is_empty() {
        drifts
    } else {
        now
    }
}

/// Whether it is dark outside at this hour.
pub fn dark(hour: i32) -> bool {
    !(6..20).contains(&hour)
}

/// Whether a country with a `locale` like "ro_RO" celebrates Orthodox Easter.
pub fn orthodox(locale: &str) -> bool {
    const COUNTRIES: [&str; 13] = [
        "BG", "BY", "CY", "ET", "GE", "GR", "MD", "ME", "MK", "RO", "RS", "RU", "UA",
    ];
    let mut country = locale.split(['_', '-', '@']).skip(1);
    country.any(|c| COUNTRIES.contains(&c))
}

/// The season on a day.
//
// shortcut: that of the northern half of the world; elsewhere the user has to
// choose. Turn it around by the region's code if people there ask.
pub fn on(year: i32, month: i32, day: i32, orthodox: bool) -> Season {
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
    }

    #[test]
    fn orthodox_countries_are_told_by_the_locale() {
        assert!(orthodox("ro_RO") && orthodox("ro-RO") && orthodox("sr-Cyrl-RS"));
        assert!(!orthodox("en_US") && !orthodox("ro") && !orthodox(""));
    }
}
