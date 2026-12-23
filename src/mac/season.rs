//! The season shown now, by the date or as the user chose.

use std::cell::Cell;
use std::ffi::{c_char, c_int, c_long};

use super::prefs::{self, Feature};
use crate::raster::Ground;
use crate::season::{awake, dark, on};
pub use crate::season::{Drift, Flyer, Season, CHOICES};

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
    let evening = dark(hour);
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
    current().has_sun()
}

pub fn flyer() -> Flyer {
    current().flyer(night())
}

/// What drifts now.
pub fn drifts() -> Vec<Drift> {
    let mut drifts = current().drifts();
    drifts.retain(|d| match d {
        Drift::Petals => true,
        Drift::Dandelions => Feature::Dandelions.enabled(),
        Drift::Fireflies => Feature::Fireflies.enabled(),
        Drift::Butterflies => Feature::Butterflies.enabled(),
        Drift::Bubbles => Feature::Bubbles.enabled(),
        Drift::Leaves => Feature::Leaves.enabled(),
    });
    awake(drifts, night())
}

pub fn rains() -> bool {
    matches!(current(), Season::Autumn | Season::Halloween) && Feature::Rain.enabled()
}

/// What lies on the windows, or nothing: rain alone leaves none.
pub fn ground() -> Option<Ground> {
    let bare =
        matches!(current(), Season::Autumn | Season::Halloween) && !Feature::Leaves.enabled();
    (!bare).then(|| current().ground())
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
    fn the_clock_tells_a_real_time() {
        let (year, month, day, hour) = local_time();
        assert!(year >= 2026 && (1..=12).contains(&month));
        assert!((1..=31).contains(&day) && (0..24).contains(&hour));
    }
}
