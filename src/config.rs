//! Persisted user settings and the pure mapping/decision logic behind them.
//!
//! This module is the platform-independent "brain" of the settings feature. It
//! holds no Win32 or Slint types, so the whole data model, the
//! intensity->density mapping, the display-selection logic and the pause-scope
//! decision are exercised directly by host `cargo test`. Only the tiny bit that
//! resolves and reads/writes the on-disk file is gated to the platforms the app
//! runs on (Windows and macOS).
//!
//! # Persisted shape
//!
//! [`Settings`] is serialized to TOML. Each field carries `#[serde(default)]`,
//! so an older or partial config file still loads: any missing field falls back
//! to its [`Default`]. The first-run defaults are intensity = Medium, all
//! displays selected, and pause scope = "that display" (today's behavior).
//!
//! # On-disk location
//!
//! The config lives at `%APPDATA%\snow\config.toml`. The path is resolved via
//! the [`directories`] crate's `ProjectDirs::from("", "", "snow")`, whose
//! `config_dir()` returns `%APPDATA%\snow` (the Roaming AppData folder) on
//! Windows and `~/Library/Application Support/snow` on macOS. The
//! (de)serialization and defaults are platform-independent and host-tested.
//
// On other hosts `main` is empty and the path/load/save fns are compiled out, so the only non-test consumer of this module is absent there
// (matching sim.rs / geom.rs).
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

use serde::{Deserialize, Serialize};

/// How heavy the snowfall is. Maps to a target flake count (density) per
/// monitor via [`Intensity::density`].
///
/// Serialized as a lowercase string (`"low"`, `"medium"`, `"high"`, `"max"`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Intensity {
    Low,
    /// The first-run default. Equals today's `sim::Config::default().density`.
    #[default]
    Medium,
    High,
    Max,
}

/// What to pause when a display is covered by a maximized / fullscreen window.
///
/// Serialized as a kebab-case string: [`PauseScope::ThatDisplay`] is
/// `"that-display"` and [`PauseScope::AllDisplays`] is `"all-displays"`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PauseScope {
    /// Pause only the covered display's overlay (today's behavior, the
    /// first-run default).
    #[default]
    ThatDisplay,
    /// Pause every display's overlay when any one display is covered.
    AllDisplays,
}

/// Which monitors get a snow overlay.
///
/// Selection is by display **index/order** (as returned by monitor
/// enumeration) because the Win32 `HMONITOR` handles are not stable across
/// sessions, so they can not be persisted. [`DisplaySelection::All`] is the
/// default and normal case.
///
/// Serialized as a snake_case internally-tagged-ish enum: `All` round-trips as
/// `all = "all"` and `Some(indices)` as `some = [..]`. Concretely, via serde's
/// default external tagging this is `{ all = {} }` or `{ some = [0, 2] }` in
/// TOML; the chosen representation is documented here so the on-disk form is
/// stable.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplaySelection {
    /// Every enumerated display gets an overlay. The first-run default.
    #[default]
    All,
    /// Only the listed display indices get an overlay.
    Some(Vec<usize>),
}

impl DisplaySelection {
    /// Build a selection from the per-display selected flags the picker holds,
    /// collapsing two cases to [`DisplaySelection::All`]:
    ///
    /// * every display selected (`selected.len() == count`), so newly added
    ///   monitors in a later session are covered too; and
    /// * **nothing** selected (an empty list), which is treated as "all"
    ///   rather than "no overlays anywhere". Running with zero overlays makes
    ///   the snow silently vanish with no feedback, so an empty selection is
    ///   never persisted; it falls back to the sensible default of snowing on
    ///   every display. This guard lives here (pure logic) so both the Slint
    ///   picker path and anything else that constructs a selection share it,
    ///   and it is host-tested.
    ///
    /// `selected` holds the chosen display indices (any order); `count` is the
    /// number of displays the picker was built from.
    pub fn from_selected_indices(selected: Vec<usize>, count: usize) -> Self {
        if selected.is_empty() || (count > 0 && selected.len() >= count) {
            DisplaySelection::All
        } else {
            DisplaySelection::Some(selected)
        }
    }

    /// A normalized copy that can never leave the app with zero overlays: an
    /// empty [`DisplaySelection::Some`] (e.g. a hand-edited `some = []` in the
    /// config file, or a stale selection whose indices are all out of range for
    /// the current `monitor_count`) collapses to [`DisplaySelection::All`].
    ///
    /// Applied on load and before the selection is used so the empty-selection
    /// guard holds across restarts, not just in the live picker.
    pub fn normalized(&self, monitor_count: usize) -> DisplaySelection {
        match self {
            DisplaySelection::All => DisplaySelection::All,
            DisplaySelection::Some(_) => {
                let indices = self.selected_indices(monitor_count);
                if indices.is_empty() {
                    DisplaySelection::All
                } else {
                    DisplaySelection::Some(indices)
                }
            }
        }
    }

    /// Whether the display at `index` is selected. [`DisplaySelection::All`]
    /// selects every index; [`DisplaySelection::Some`] selects only listed
    /// indices.
    pub fn is_selected(&self, index: usize) -> bool {
        match self {
            DisplaySelection::All => true,
            DisplaySelection::Some(indices) => indices.contains(&index),
        }
    }

    /// The selected display indices for a run with `monitor_count` monitors.
    ///
    /// For [`DisplaySelection::All`] this is `0..monitor_count`. For
    /// [`DisplaySelection::Some`] it is the listed indices that are in range
    /// and in ascending order with duplicates removed, so a stale or malformed
    /// selection can never produce an out-of-range monitor index.
    pub fn selected_indices(&self, monitor_count: usize) -> Vec<usize> {
        match self {
            DisplaySelection::All => (0..monitor_count).collect(),
            DisplaySelection::Some(indices) => {
                let mut out: Vec<usize> = indices
                    .iter()
                    .copied()
                    .filter(|&i| i < monitor_count)
                    .collect();
                out.sort_unstable();
                out.dedup();
                out
            }
        }
    }
}

/// Flake density (target active flake count per monitor) for [`Intensity::Low`].
///
/// A light dusting of snow.
pub const DENSITY_LOW: usize = 120;
/// Flake density for [`Intensity::Medium`].
///
/// Equal to [`crate::sim::Config::default`]'s `density` (300), i.e. today's app
/// already runs at "medium".
pub const DENSITY_MEDIUM: usize = 300;
/// Flake density for [`Intensity::High`]. Twice medium.
pub const DENSITY_HIGH: usize = 600;
/// Flake density for [`Intensity::Max`]. A heavy blizzard.
pub const DENSITY_MAX: usize = 1000;

impl Intensity {
    /// The target active flake count per monitor for this intensity. Density is
    /// the primary knob the simulation reads; see the `DENSITY_*` constants.
    pub fn density(self) -> usize {
        match self {
            Intensity::Low => DENSITY_LOW,
            Intensity::Medium => DENSITY_MEDIUM,
            Intensity::High => DENSITY_HIGH,
            Intensity::Max => DENSITY_MAX,
        }
    }
}

/// The persisted user settings for the snow overlay.
///
/// The derived [`Default`] gives the first-run defaults, since each field's own
/// `Default` is the first-run value: medium snowfall ([`Intensity::Medium`]) on
/// every display ([`DisplaySelection::All`]), pausing only the covered display
/// ([`PauseScope::ThatDisplay`]).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Settings {
    /// How heavy the snowfall is.
    #[serde(default)]
    pub intensity: Intensity,
    /// Which displays get an overlay.
    #[serde(default)]
    pub displays: DisplaySelection,
    /// What to pause when a display is covered.
    #[serde(default)]
    pub pause_scope: PauseScope,
    /// What is chosen in the tray menu on Windows. macOS keeps its own.
    #[serde(default)]
    pub extras: Extras,
}

/// The season and what comes with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Extras {
    /// The name of one of [`crate::season::CHOICES`]; any other follows the date.
    pub season: String,
    pub lights: bool,
    /// Whether Santa and the like fly by.
    pub visitors: bool,
    pub rain: bool,
}

impl Default for Extras {
    fn default() -> Self {
        Self {
            season: "auto".into(),
            lights: true,
            visitors: true,
            rain: false,
        }
    }
}

impl Settings {
    /// Build a [`crate::sim::Config`] for these settings.
    ///
    /// Starts from the tuned [`crate::sim::Config::default`] and overrides only
    /// the `density` from the chosen intensity. Every other field (fall speed,
    /// wind, pile caps, growth, shake) keeps its tuned default. This is the
    /// bridge the live-apply path pushes into each monitor's `SnowField`.
    #[cfg(any(target_os = "macos", test))] // Windows: `scene::Look::sim_config`.
    pub fn to_sim_config(&self) -> crate::sim::Config {
        crate::sim::Config {
            density: self.intensity.density(),
            ..crate::sim::Config::default()
        }
    }

    /// A copy of these settings with the display selection normalized against
    /// `monitor_count` (see [`DisplaySelection::normalized`]): an empty or
    /// fully out-of-range `Some` selection becomes [`DisplaySelection::All`] so
    /// the app is never left with zero overlays. Everything else is unchanged.
    pub fn normalized(&self, monitor_count: usize) -> Settings {
        Settings {
            intensity: self.intensity,
            displays: self.displays.normalized(monitor_count),
            pause_scope: self.pause_scope,
            extras: self.extras.clone(),
        }
    }

    /// Serialize these settings to a TOML string.
    pub fn to_toml_string(&self) -> Result<String, toml::ser::Error> {
        toml::to_string(self)
    }

    /// Parse settings from a TOML string. Missing fields (where
    /// `#[serde(default)]` applies) fall back to their [`Default`]; a string
    /// that is not valid TOML, or whose present fields have the wrong type,
    /// returns `Err`.
    pub fn from_toml_str(s: &str) -> Result<Settings, toml::de::Error> {
        toml::from_str(s)
    }
}

/// Decide which overlays to hide given per-monitor "covered" flags and the
/// pause scope.
///
/// `covered[i]` is whether monitor `i` is covered by a maximized / fullscreen
/// window this frame. The returned vector is parallel to `covered`:
///
/// * [`PauseScope::ThatDisplay`] mirrors `covered` exactly: hide only the
///   overlays on covered displays.
/// * [`PauseScope::AllDisplays`] hides every overlay when ANY display is
///   covered, and hides none when none is covered.
///
/// This isolates the one decision the frame loop consumes, so it is unit-tested
/// without any Win32 state.
pub fn overlays_hidden(scope: PauseScope, covered: &[bool]) -> Vec<bool> {
    match scope {
        PauseScope::ThatDisplay => covered.to_vec(),
        PauseScope::AllDisplays => {
            let any = covered.iter().any(|&c| c);
            vec![any; covered.len()]
        }
    }
}

/// On-disk path, load and save; the serialization these call is the
/// platform-independent code above.
#[cfg(any(windows, target_os = "macos"))]
mod platform {
    use super::{DisplaySelection, Settings};
    use std::path::PathBuf;

    /// The full path to the settings file, `config.toml` in the per-user
    /// config directory.
    ///
    /// Resolved via `directories::ProjectDirs::from("", "", "snow")`, whose
    /// `config_dir()` is `%APPDATA%\snow` (Roaming AppData) on Windows and
    /// `~/Library/Application Support/snow` on macOS. Returns `None` only if
    /// the home/AppData directory can not be determined.
    pub fn config_path() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "snow")
            .map(|dirs| dirs.config_dir().join("config.toml"))
    }

    /// Load the persisted settings, falling back to [`Settings::default`] on
    /// any error (missing file on first run, unreadable file, or corrupt TOML),
    /// so the app always starts with sane settings.
    pub fn load() -> Settings {
        let Some(path) = config_path() else {
            return Settings::default();
        };
        let mut settings = match std::fs::read_to_string(&path) {
            Ok(contents) => Settings::from_toml_str(&contents).unwrap_or_default(),
            Err(_) => Settings::default(),
        };
        // An empty `Some([])` (e.g. a hand-edited `some = []`) is always wrong:
        // it would leave the app with zero overlays. Collapse it to All here,
        // independent of the live monitor count. A non-empty selection is left
        // alone and range-checked against the real enumeration at use time (via
        // DisplaySelection::normalized / selected_indices in src/app.rs).
        if matches!(&settings.displays, DisplaySelection::Some(v) if v.is_empty()) {
            settings.displays = DisplaySelection::All;
        }
        settings
    }

    /// Write the settings to `config.toml`, creating the parent directory if
    /// needed.
    pub fn save(settings: &Settings) -> std::io::Result<()> {
        let path = config_path().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "could not resolve the snow config directory",
            )
        })?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let toml = settings
            .to_toml_string()
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&path, toml)
    }
}

// Re-export the load/save API at the module root, consumed by the
// settings window (save) and the startup load in src/app.rs. `config_path`
// stays module-private: it is an implementation detail of load/save.
#[cfg(any(windows, target_os = "macos"))]
pub use platform::{load, save};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_medium_all_that_display() {
        let s = Settings::default();
        assert_eq!(s.intensity, Intensity::Medium);
        assert_eq!(s.displays, DisplaySelection::All);
        assert_eq!(s.pause_scope, PauseScope::ThatDisplay);
    }

    #[test]
    fn toml_round_trip_default() {
        let s = Settings::default();
        let toml = s.to_toml_string().expect("serialize");
        let back = Settings::from_toml_str(&toml).expect("deserialize");
        assert_eq!(back, s);
    }

    #[test]
    fn toml_round_trip_non_default() {
        let s = Settings {
            intensity: Intensity::Max,
            displays: DisplaySelection::Some(vec![0, 2]),
            pause_scope: PauseScope::AllDisplays,
            extras: Extras {
                season: "easter".into(),
                rain: true,
                ..Extras::default()
            },
        };
        let toml = s.to_toml_string().expect("serialize");
        let back = Settings::from_toml_str(&toml).expect("deserialize");
        assert_eq!(back, s);
    }

    #[test]
    fn partial_toml_fills_defaults() {
        // Only the intensity is present; the rest must default.
        let back = Settings::from_toml_str("intensity = \"high\"\n").expect("deserialize");
        assert_eq!(back.intensity, Intensity::High);
        assert_eq!(back.displays, DisplaySelection::All);
        assert_eq!(back.pause_scope, PauseScope::ThatDisplay);
    }

    #[test]
    fn empty_toml_is_all_defaults() {
        let back = Settings::from_toml_str("").expect("deserialize");
        assert_eq!(back, Settings::default());
    }

    #[test]
    fn unparseable_toml_is_err() {
        assert!(Settings::from_toml_str("this is = = not valid toml").is_err());
        // A wrong-typed field is also an error (intensity must be a string).
        assert!(Settings::from_toml_str("intensity = 5").is_err());
        // An unknown intensity value is an error.
        assert!(Settings::from_toml_str("intensity = \"blizzard\"").is_err());
    }

    #[test]
    fn intensity_serializes_lowercase() {
        let s = Settings {
            intensity: Intensity::Low,
            ..Settings::default()
        };
        let toml = s.to_toml_string().expect("serialize");
        assert!(
            toml.contains("intensity = \"low\""),
            "expected lowercase intensity, got:\n{toml}"
        );
    }

    #[test]
    fn pause_scope_serializes_kebab_case() {
        let s = Settings {
            pause_scope: PauseScope::AllDisplays,
            ..Settings::default()
        };
        let toml = s.to_toml_string().expect("serialize");
        assert!(
            toml.contains("pause_scope = \"all-displays\""),
            "expected kebab-case pause scope, got:\n{toml}"
        );
    }

    #[test]
    fn density_mapping_values() {
        assert_eq!(Intensity::Low.density(), 120);
        assert_eq!(Intensity::Medium.density(), 300);
        assert_eq!(Intensity::High.density(), 600);
        assert_eq!(Intensity::Max.density(), 1000);
    }

    #[test]
    fn medium_equals_sim_default_density() {
        assert_eq!(
            Intensity::Medium.density(),
            crate::sim::Config::default().density
        );
    }

    #[test]
    fn to_sim_config_overrides_density_only() {
        let default_cfg = crate::sim::Config::default();
        for (intensity, expected) in [
            (Intensity::Low, 120),
            (Intensity::Medium, 300),
            (Intensity::High, 600),
            (Intensity::Max, 1000),
        ] {
            let s = Settings {
                intensity,
                ..Settings::default()
            };
            let cfg = s.to_sim_config();
            assert_eq!(cfg.density, expected, "density for {intensity:?}");
            // Every other field stays at the tuned default.
            assert_eq!(cfg.fall_speed, default_cfg.fall_speed);
            assert_eq!(cfg.wind, default_cfg.wind);
            assert_eq!(cfg.max_pile, default_cfg.max_pile);
            assert_eq!(cfg.melt_rate, default_cfg.melt_rate);
            assert_eq!(cfg.dusting_cap, default_cfg.dusting_cap);
            assert_eq!(cfg.growth_rate, default_cfg.growth_rate);
            assert_eq!(cfg.base_growth_delay, default_cfg.base_growth_delay);
            assert_eq!(cfg.shake_strength, default_cfg.shake_strength);
        }
    }

    #[test]
    fn is_selected_all() {
        let sel = DisplaySelection::All;
        assert!(sel.is_selected(0));
        assert!(sel.is_selected(5));
    }

    #[test]
    fn is_selected_some() {
        let sel = DisplaySelection::Some(vec![0, 2]);
        assert!(sel.is_selected(0));
        assert!(!sel.is_selected(1));
        assert!(sel.is_selected(2));
        assert!(!sel.is_selected(3));
    }

    #[test]
    fn selected_indices_all() {
        assert_eq!(DisplaySelection::All.selected_indices(3), vec![0, 1, 2]);
        assert_eq!(
            DisplaySelection::All.selected_indices(0),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn selected_indices_some_filters_and_sorts() {
        // Out-of-range (5) dropped, order normalized, duplicate removed.
        let sel = DisplaySelection::Some(vec![2, 0, 5, 2]);
        assert_eq!(sel.selected_indices(3), vec![0, 2]);
    }

    #[test]
    fn overlays_hidden_that_display_mirrors() {
        let covered = [true, false, true];
        assert_eq!(
            overlays_hidden(PauseScope::ThatDisplay, &covered),
            vec![true, false, true]
        );
    }

    #[test]
    fn overlays_hidden_all_displays_any_covered() {
        assert_eq!(
            overlays_hidden(PauseScope::AllDisplays, &[false, true, false]),
            vec![true, true, true]
        );
        assert_eq!(
            overlays_hidden(PauseScope::AllDisplays, &[false, false, false]),
            vec![false, false, false]
        );
    }

    #[test]
    fn from_selected_indices_all_when_full() {
        // Every display selected collapses to All.
        assert_eq!(
            DisplaySelection::from_selected_indices(vec![0, 1, 2], 3),
            DisplaySelection::All
        );
    }

    #[test]
    fn from_selected_indices_empty_is_all() {
        // The empty-selection guard: deselecting everything is treated as All,
        // never as "no overlays". This is the core fix for the review issue.
        assert_eq!(
            DisplaySelection::from_selected_indices(vec![], 3),
            DisplaySelection::All
        );
        // Even with zero displays known, empty stays All (not Some([])).
        assert_eq!(
            DisplaySelection::from_selected_indices(vec![], 0),
            DisplaySelection::All
        );
    }

    #[test]
    fn from_selected_indices_partial_is_some() {
        assert_eq!(
            DisplaySelection::from_selected_indices(vec![0, 2], 3),
            DisplaySelection::Some(vec![0, 2])
        );
    }

    #[test]
    fn normalized_empty_some_becomes_all() {
        // A hand-edited `Some([])` collapses to All so overlays are never zero.
        assert_eq!(
            DisplaySelection::Some(vec![]).normalized(2),
            DisplaySelection::All
        );
        // A selection whose indices are all out of range for the live monitor
        // count also collapses to All rather than selecting nothing.
        assert_eq!(
            DisplaySelection::Some(vec![5, 6]).normalized(2),
            DisplaySelection::All
        );
    }

    #[test]
    fn normalized_keeps_valid_subset() {
        // A valid partial selection is preserved (and cleaned up).
        assert_eq!(
            DisplaySelection::Some(vec![2, 0, 2]).normalized(3),
            DisplaySelection::Some(vec![0, 2])
        );
        // All stays All.
        assert_eq!(DisplaySelection::All.normalized(3), DisplaySelection::All);
    }

    #[test]
    fn settings_normalized_fixes_empty_selection() {
        let s = Settings {
            intensity: Intensity::High,
            displays: DisplaySelection::Some(vec![]),
            pause_scope: PauseScope::AllDisplays,
            extras: Extras::default(),
        };
        let n = s.normalized(2);
        assert_eq!(n.displays, DisplaySelection::All);
        // Other fields are untouched.
        assert_eq!(n.intensity, Intensity::High);
        assert_eq!(n.pause_scope, PauseScope::AllDisplays);
    }

    #[test]
    fn overlays_hidden_empty() {
        assert_eq!(
            overlays_hidden(PauseScope::ThatDisplay, &[]),
            Vec::<bool>::new()
        );
        assert_eq!(
            overlays_hidden(PauseScope::AllDisplays, &[]),
            Vec::<bool>::new()
        );
    }
}
