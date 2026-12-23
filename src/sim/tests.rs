use super::*;

const W: u64 = 1;

fn cfg() -> Config {
    Config::default()
}

/// A field with no automatic snowfall or wind, so tests control every flake.
fn quiet_field(width: f32, height: f32, seed: u64) -> SnowField {
    let mut c = cfg();
    c.density = 0;
    c.wind = 0.0;
    SnowField::new_seeded(width, height, c, seed)
}

fn window(id: u64, left: i32, top: i32, right: i32, bottom: i32) -> Window {
    Window {
        id,
        rect: Rect::new(left, top, right, bottom),
    }
}

fn drop_flake(field: &mut SnowField, x: f32, y: f32) {
    field.flakes.push(Snowflake {
        pos: Vec2::new(x, y),
        vel: Vec2::new(0.0, 90.0),
        radius: 0.0,
        drift_phase: 0.0,
        terminal_speed: 90.0,
        debris: false,
        crystal: false,
        from: 0,
        snow: 0.0,
    });
}

/// Grow piles for `seconds` with snow falling in `columns`.
fn grow(field: &mut SnowField, seconds: f32, columns: &[f32]) {
    let steps = (seconds / 0.05) as usize;
    for _ in 0..steps {
        field.grow_with_snow_at(0.05, columns);
    }
}

/// The window-top piles (those with a window in front count below the total)
/// rendered for window index `z`.
fn window_piles(field: &SnowField, z: usize) -> Vec<(f32, f32, f32)> {
    field
        .renderables()
        .filter_map(|r| match r {
            Renderable::Pile {
                left,
                top_y,
                base_y,
                behind,
                ..
            } if behind == z && z < field.windows.len() => Some((left, top_y, base_y)),
            _ => None,
        })
        .collect()
}

// --- Falling snow is behind windows ---------------------------------------

#[test]
fn flake_falls_past_a_window_down_to_the_floor() {
    let mut field = quiet_field(800.0, 600.0, 1);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    drop_flake(&mut field, 400.0, 0.0);

    let mut lowest = 0.0f32;
    for _ in 0..400 {
        if let Some(f) = field.flakes.first() {
            lowest = lowest.max(f.pos.y);
        }
        field.step(0.05);
    }
    assert_eq!(field.active_count(), 0, "flake should reach the floor");
    assert!(
        lowest > 400.0,
        "flake should pass behind the window and below it (lowest={lowest})"
    );
    assert!(lowest <= 600.0);
}

#[test]
fn flake_settles_on_raised_floor_above_taskbar() {
    let mut field = quiet_field(800.0, 600.0, 31);
    // A 48 px taskbar along the bottom: the work area ends at y = 552.
    field.set_floor(552.0);
    drop_flake(&mut field, 400.0, 0.0);
    let mut lowest = 0.0f32;
    for _ in 0..400 {
        if let Some(f) = field.flakes.first() {
            lowest = lowest.max(f.pos.y);
        }
        field.step(0.05);
    }
    assert_eq!(field.active_count(), 0, "flake should have settled");
    assert!(lowest <= 552.0, "flake fell into the taskbar (y={lowest})");

    grow(&mut field, 20.0, &[400.0]);
    let base = field
        .renderables()
        .find_map(|r| match r {
            Renderable::Pile { left, base_y, .. } if left <= 400.0 && 400.0 < left + BUCKET_PX => {
                Some(base_y)
            }
            _ => None,
        })
        .expect("a pile should have grown at x = 400");
    assert_eq!(base, 552.0);
}

#[test]
fn set_floor_out_of_range_falls_back_to_bottom_and_resize_resets_it() {
    let mut field = quiet_field(800.0, 600.0, 32);
    field.set_floor(700.0);
    assert_eq!(field.floor_y(), 600.0);
    field.set_floor(0.0);
    assert_eq!(field.floor_y(), 600.0);
    field.set_floor(552.0);
    assert_eq!(field.floor_y(), 552.0);
    field.resize(1000.0, 800.0);
    assert_eq!(field.floor_y(), 800.0);
}

#[test]
fn floor_snow_also_gathers_behind_a_window() {
    let mut field = quiet_field(800.0, 600.0, 2);
    field.set_windows(&[window(W, 300, 200, 500, 600)]);
    grow(&mut field, 20.0, &[400.0]);
    assert!(field.ground_height_at(400.0) > 0.0);
}

// --- Snow on window tops ---------------------------------------------------

#[test]
fn window_pile_grows_on_its_top_after_the_delay() {
    let mut field = quiet_field(800.0, 600.0, 3);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    // Delay is 1 s + 200 px / 90 px/s ≈ 3.2 s.
    grow(&mut field, 2.0, &[400.0]);
    assert_eq!(field.window_pile_at(W, 400.0), 0.0, "too early to grow");
    grow(&mut field, 10.0, &[400.0]);
    assert!(field.window_pile_at(W, 400.0) > 0.0);
    assert!(field.window_pile_at(W, 400.0) <= field.cfg.dusting_cap);
    // Only columns with falling snow grow.
    assert_eq!(field.window_pile_at(W, 320.0), 0.0);
}

#[test]
fn piles_do_not_grow_while_not_snowing() {
    let mut field = quiet_field(800.0, 600.0, 4);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    for _ in 0..400 {
        field.step(0.05);
    }
    assert_eq!(field.window_pile_at(W, 400.0), 0.0);
    assert_eq!(field.ground_height_at(400.0), 0.0);
}

#[test]
fn covered_part_of_a_window_top_gathers_no_snow() {
    let mut field = quiet_field(800.0, 600.0, 5);
    // The front window covers the back window's top edge for x in [350, 450).
    field.set_windows(&[
        window(2, 350, 100, 450, 300),
        window(W, 300, 200, 500, 400),
    ]);
    grow(&mut field, 20.0, &[320.0, 400.0]);
    assert!(field.window_pile_at(W, 320.0) > 0.0, "visible part grows");
    assert_eq!(field.window_pile_at(W, 400.0), 0.0, "covered part stays bare");
    // The front window's own top is visible and grows.
    assert!(field.window_pile_at(2, 400.0) > 0.0);
}

#[test]
fn moving_a_window_carries_its_snow() {
    let mut field = quiet_field(800.0, 600.0, 6);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    grow(&mut field, 20.0, &[400.0]);
    let before = field.window_pile_at(W, 400.0);
    assert!(before > 0.0);

    // Drag 150 px right and 50 px up, same size.
    field.set_windows(&[window(W, 450, 150, 650, 350)]);
    assert_eq!(field.window_pile_at(W, 550.0), before, "snow moved with it");
    assert_eq!(field.active_count(), 0, "nothing was shaken off");
    let piles = window_piles(&field, 0);
    assert!(!piles.is_empty());
    assert!(piles.iter().all(|&(left, _, base)| base == 150.0 && left >= 450.0));
}

#[test]
fn moving_a_window_partly_off_screen_keeps_its_snow() {
    let mut field = quiet_field(800.0, 600.0, 7);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    grow(&mut field, 20.0, &[480.0]);
    let before = field.window_pile_at(W, 480.0);
    field.set_windows(&[window(W, 700, 200, 900, 400)]);
    assert_eq!(field.window_pile_at(W, 880.0), before);
    assert_eq!(field.active_count(), 0);
}

#[test]
fn resizing_a_window_shakes_its_snow_off() {
    let mut field = quiet_field(800.0, 600.0, 8);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    grow(&mut field, 20.0, &[400.0, 420.0]);
    assert!(field.window_pile_at(W, 400.0) > 0.0);

    field.set_windows(&[window(W, 300, 200, 560, 400)]);
    assert_eq!(field.window_pile_at(W, 400.0), 0.0, "pile cleared");
    assert!(field.active_count() >= 2, "pile turned into flakes");
    assert!(
        field.flakes.iter().all(|f| f.pos.y < 200.0),
        "flakes start at the old top edge"
    );
    // The resized window starts gathering from scratch.
    grow(&mut field, 1.0, &[400.0]);
    assert_eq!(field.window_pile_at(W, 400.0), 0.0);
}

#[test]
fn a_one_pixel_size_wobble_keeps_the_snow() {
    let mut field = quiet_field(800.0, 600.0, 9);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    grow(&mut field, 20.0, &[400.0]);
    let before = field.window_pile_at(W, 400.0);
    field.set_windows(&[window(W, 300, 200, 501, 401)]);
    assert_eq!(field.window_pile_at(W, 400.0), before);
    assert_eq!(field.active_count(), 0);
}

#[test]
fn closing_or_minimizing_a_window_shakes_its_snow_off() {
    let mut field = quiet_field(800.0, 600.0, 10);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    grow(&mut field, 20.0, &[400.0]);
    field.set_windows(&[]);
    assert!(field.active_count() > 0);
    assert_eq!(field.window_rects().count(), 0);
}

#[test]
fn shaken_snow_falls_to_the_floor() {
    let mut field = quiet_field(800.0, 600.0, 11);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    grow(&mut field, 20.0, &[400.0]);
    field.set_windows(&[]);
    for _ in 0..400 {
        field.step(0.05);
    }
    assert_eq!(field.active_count(), 0);
}

#[test]
fn window_pile_tapers_to_a_rounded_shoulder_at_the_edges() {
    let mut field = quiet_field(800.0, 600.0, 12);
    field.set_windows(&[window(W, 0, 200, 160, 400)]);
    let columns: Vec<f32> = (0..20).map(|k| k as f32 * BUCKET_PX + 4.0).collect();
    grow(&mut field, 20.0, &columns);
    let piles = window_piles(&field, 0);
    let height = |left: f32| {
        piles
            .iter()
            .find(|p| p.0 == left)
            .map_or(0.0, |&(_, top, base)| base - top)
    };
    let edge = height(0.0);
    let interior = height(80.0);
    assert!(interior > 0.0);
    assert!(edge < interior, "edge {edge} should be lower than {interior}");
    // Every drawn crest stays between the window top and the full pile.
    for &(_, top, base) in &piles {
        assert!(top <= base && base - top <= field.cfg.dusting_cap + 1e-3);
    }
}

// --- Layers for the renderer ------------------------------------------------

#[test]
fn renderables_say_how_many_windows_are_in_front() {
    let mut field = quiet_field(800.0, 600.0, 13);
    field.set_windows(&[
        window(2, 100, 100, 250, 300),
        window(W, 300, 200, 500, 400),
    ]);
    grow(&mut field, 20.0, &[150.0, 400.0, 700.0]);
    let mut seen = std::collections::BTreeSet::new();
    for r in field.renderables() {
        if let Renderable::Pile { behind, base_y, .. } = r {
            seen.insert(behind);
            match behind {
                0 => assert_eq!(base_y, 100.0, "front window's pile"),
                1 => assert_eq!(base_y, 200.0, "back window's pile"),
                2 => assert_eq!(base_y, 600.0, "floor snow is behind both"),
                _ => panic!("unexpected layer {behind}"),
            }
        }
    }
    assert_eq!(seen.len(), 3);
    let rects: Vec<Rect> = field.window_rects().collect();
    assert_eq!(rects[0], Rect::new(100, 100, 250, 300), "frontmost first");
}

// --- Cursor ----------------------------------------------------------------

#[test]
fn cursor_clears_a_visible_window_pile_but_not_hidden_floor_snow() {
    let mut field = quiet_field(800.0, 600.0, 14);
    // The window reaches the floor, so floor snow under it is hidden.
    field.set_windows(&[window(W, 300, 200, 500, 600)]);
    grow(&mut field, 20.0, &[400.0]);
    assert!(field.ground_height_at(400.0) > 0.0);
    assert!(field.window_pile_at(W, 400.0) > 0.0);

    field.apply_cursor(Vec2::new(400.0, 597.0), 35.0, 75.0);
    assert!(field.ground_height_at(400.0) > 0.0, "hidden snow untouched");

    field.apply_cursor(Vec2::new(400.0, 196.0), 35.0, 75.0);
    assert_eq!(field.window_pile_at(W, 400.0), 0.0);
    assert!(field.active_count() > 0);
}

#[test]
fn cursor_clears_visible_floor_snow_and_leaves_far_snow() {
    let mut field = quiet_field(1000.0, 600.0, 15);
    grow(&mut field, 20.0, &[100.0, 900.0]);
    field.apply_cursor(Vec2::new(100.0, 595.0), 35.0, 75.0);
    assert_eq!(field.ground_height_at(100.0), 0.0);
    assert!(field.ground_height_at(900.0) > 0.0);
}

#[test]
fn cursor_deflects_a_nearby_falling_flake() {
    let mut field = quiet_field(800.0, 600.0, 16);
    drop_flake(&mut field, 410.0, 300.0);
    field.apply_cursor(Vec2::new(400.0, 300.0), 35.0, 75.0);
    assert!(field.flakes[0].vel.x > 0.0, "pushed away from the cursor");
    assert!(field.flakes[0].pos.x > 410.0, "slid sideways");
    assert_eq!(field.flakes[0].vel.y, 90.0, "never pushed up");
}

/// Regression: a cursor resting right above a flake's path used to push it
/// up harder than gravity pulled it down, so flakes hovered over the cursor
/// forever.
#[test]
fn a_resting_cursor_does_not_trap_falling_flakes() {
    let mut field = quiet_field(800.0, 600.0, 30);
    for dx in [-3.0, 0.0, 0.0, 4.0] {
        drop_flake(&mut field, 400.0 + dx, 200.0);
    }
    for _ in 0..60 * 20 {
        field.apply_cursor(Vec2::new(400.0, 300.0), 35.0, 75.0);
        field.step(1.0 / 60.0);
    }
    assert_eq!(field.active_count(), 0, "every flake got past the cursor");
}

/// Regression: a cursor resting just above a window pile used to knock each
/// freshly regrown sliver loose every frame, pouring out flakes until they
/// filled the whole snowfall budget and new snow stopped falling.
#[test]
fn a_resting_cursor_next_to_a_pile_does_not_stop_the_snowfall() {
    let mut c = cfg();
    c.density = 200;
    let mut field = SnowField::new_seeded(800.0, 600.0, c, 31);
    field.set_windows(&[window(W, 200, 300, 600, 500)]);
    // Let a pile build up first.
    for _ in 0..60 * 15 {
        field.step(1.0 / 60.0);
    }
    assert!(field.window_pile_at(W, 400.0) > 0.0);

    for _ in 0..60 * 60 {
        field.apply_cursor(Vec2::new(400.0, 285.0), 35.0, 75.0);
        field.step(1.0 / 60.0);
        assert!(field.debris_count() <= MAX_DEBRIS);
    }
    // Within a few of the full budget (flakes that landed this step are
    // replaced at the start of the next).
    assert!(field.snowfall_count() >= 190, "snowfall keeps its full budget");
    assert!(
        field.debris_count() < 20,
        "only a brief puff of loose snow, got {}",
        field.debris_count()
    );
    // The cleared patch stays clear while the cursor is there...
    assert!(field.window_pile_at(W, 400.0) < MIN_KNOCK_PX);
    // ...and snow away from it keeps gathering.
    assert!(field.window_pile_at(W, 250.0) > 0.0);
    // Flakes are still arriving at the top of the screen.
    assert!(field.flakes.iter().any(|f| !f.debris && f.pos.y < 100.0));
}

#[test]
fn snow_regrows_where_the_cursor_was_once_it_leaves() {
    let mut field = quiet_field(800.0, 600.0, 32);
    field.set_windows(&[window(W, 200, 300, 600, 500)]);
    grow(&mut field, 20.0, &[400.0]);
    field.apply_cursor(Vec2::new(400.0, 290.0), 35.0, 75.0);
    assert_eq!(field.window_pile_at(W, 400.0), 0.0);
    // A frame without the cursor: it has moved away.
    field.step(1.0 / 60.0);
    grow(&mut field, 10.0, &[400.0]);
    assert!(field.window_pile_at(W, 400.0) > 0.0);
}

// --- Persistence, melt, resize ------------------------------------------------

#[test]
fn piles_persist_with_the_default_config() {
    let mut field = quiet_field(800.0, 600.0, 17);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    grow(&mut field, 20.0, &[400.0]);
    let (ground, top) = (field.ground_height_at(400.0), field.window_pile_at(W, 400.0));
    for _ in 0..400 {
        field.step(0.05);
    }
    assert_eq!(field.ground_height_at(400.0), ground);
    assert_eq!(field.window_pile_at(W, 400.0), top);
}

#[test]
fn positive_melt_rate_decays_piles() {
    let mut field = quiet_field(800.0, 600.0, 18);
    field.set_windows(&[window(W, 300, 200, 500, 400)]);
    grow(&mut field, 20.0, &[400.0]);
    field.cfg.melt_rate = 1.0;
    for _ in 0..400 {
        field.step(0.05);
    }
    assert_eq!(field.ground_height_at(400.0), 0.0);
    assert_eq!(field.window_pile_at(W, 400.0), 0.0);
}

#[test]
fn resize_preserves_floor_snow() {
    let mut field = quiet_field(800.0, 600.0, 19);
    grow(&mut field, 20.0, &[400.0]);
    field.resize(1600.0, 1200.0);
    assert!(field.ground_height_at(800.0) > 0.0);
}

// --- Flake motion -------------------------------------------------------------

#[test]
fn step_keeps_the_flake_count_at_or_below_density() {
    let mut c = cfg();
    c.density = 50;
    let mut field = SnowField::new_seeded(800.0, 600.0, c, 20);
    for _ in 0..200 {
        field.step(0.05);
        assert!(field.active_count() <= 50);
    }
    assert!(field.active_count() >= 25, "snowfall keeps going");
}

#[test]
fn gravity_brings_an_upward_flung_flake_back_down() {
    let mut field = quiet_field(400.0, 600.0, 21);
    field.flakes.push(Snowflake {
        pos: Vec2::new(200.0, 300.0),
        vel: Vec2::new(0.0, -200.0),
        radius: 2.0,
        drift_phase: 0.0,
        terminal_speed: 90.0,
        debris: false,
        crystal: false,
        from: 0,
        snow: 0.0,
    });
    let mut min_y = 300.0f32;
    let mut turned = false;
    for _ in 0..200 {
        field.step(0.02);
        let Some(f) = field.flakes.first() else {
            turned = true;
            break;
        };
        min_y = min_y.min(f.pos.y);
        turned |= f.vel.y >= 0.0;
    }
    assert!(turned, "gravity must reverse the upward motion");
    assert!(min_y < 300.0, "it rose briefly first");
    assert!(min_y >= -TOP_CULL_MARGIN_PX, "it never flew off the top");
}

#[test]
fn falling_speed_settles_at_the_terminal_speed() {
    let mut field = quiet_field(200.0, 100_000.0, 22);
    field.flakes.push(Snowflake {
        pos: Vec2::new(100.0, 0.0),
        vel: Vec2::new(0.0, 0.0),
        radius: 2.0,
        drift_phase: 0.0,
        terminal_speed: 90.0,
        debris: false,
        crystal: false,
        from: 0,
        snow: 0.0,
    });
    for _ in 0..200 {
        field.step(0.02);
    }
    assert!((field.flakes[0].vel.y - 90.0).abs() < 1e-2);
}

#[test]
fn flakes_flung_above_the_screen_are_culled() {
    let mut field = quiet_field(400.0, 600.0, 23);
    field.flakes.push(Snowflake {
        pos: Vec2::new(200.0, -TOP_CULL_MARGIN_PX - 10.0),
        vel: Vec2::new(0.0, -2000.0),
        radius: 1.0,
        drift_phase: 0.0,
        terminal_speed: 90.0,
        debris: false,
        crystal: false,
        from: 0,
        snow: 0.0,
    });
    field.step(0.01);
    assert_eq!(field.active_count(), 0);
}

// --- Snow falls continuously, not in bands -------------------------------------

/// Share of flakes in each of `bands` equal horizontal bands of the screen.
fn band_shares(field: &SnowField, bands: usize) -> Vec<f32> {
    let mut counts = vec![0usize; bands];
    for f in &field.flakes {
        let band = ((f.pos.y.max(0.0) / field.floor) * bands as f32) as usize;
        counts[band.min(bands - 1)] += 1;
    }
    let total = field.flakes.len().max(1) as f32;
    counts.into_iter().map(|c| c as f32 / total).collect()
}

#[test]
fn first_batch_of_flakes_fills_the_whole_screen() {
    let mut c = cfg();
    c.density = 300;
    let mut field = SnowField::new_seeded(800.0, 600.0, c, 40);
    field.step(0.016);
    let shares = band_shares(&field, 4);
    assert!(
        shares.iter().all(|&s| s > 0.15),
        "flakes should be spread top to bottom, got {shares:?}"
    );
}

#[test]
fn snow_keeps_falling_evenly_instead_of_in_bands() {
    let mut c = cfg();
    c.density = 300;
    let mut field = SnowField::new_seeded(800.0, 600.0, c, 41);
    // Check repeatedly over 40 s of snowfall: every quarter of the screen
    // always holds a fair share of the flakes.
    for second in 0..40 {
        for _ in 0..60 {
            field.step(1.0 / 60.0);
        }
        let shares = band_shares(&field, 4);
        assert!(
            shares.iter().all(|&s| s > 0.1),
            "snow bunched into a band after {second} s: {shares:?}"
        );
    }
}

#[test]
fn set_config_density_change_takes_effect() {
    // Start at a low density and let the field settle to it.
    let mut c = cfg();
    c.density = 50;
    let mut field = SnowField::new_seeded(800.0, 600.0, c, 70);
    for _ in 0..60 {
        field.step(1.0 / 60.0);
    }
    assert!(field.active_count() <= 50);

    // Raise the density: the next steps top the population up to the new
    // target. maintain_density spawns up to `density` each step, so the count
    // climbs promptly.
    let mut hi = cfg();
    hi.density = 400;
    field.set_config(hi);
    for _ in 0..5 {
        field.step(1.0 / 60.0);
    }
    assert!(
        field.active_count() > 50,
        "raising density should grow the flake count (got {})",
        field.active_count()
    );
    assert!(field.active_count() <= 400);
    // And it steadies at the new ceiling.
    for _ in 0..120 {
        field.step(1.0 / 60.0);
        assert!(field.active_count() <= 400);
    }

    // Lowering the density stops topping up; the count falls off as flakes
    // reach the floor rather than being force-culled.
    let mut lo = cfg();
    lo.density = 20;
    field.set_config(lo);
    let before = field.active_count();
    for _ in 0..600 {
        field.step(1.0 / 60.0);
    }
    assert!(
        field.active_count() <= 20,
        "lowering density should let the count fall to the new target (was {before}, now {})",
        field.active_count()
    );
}

#[test]
fn flakes_keep_different_fall_speeds() {
    let mut c = cfg();
    c.density = 100;
    c.wind = 0.0;
    let mut field = SnowField::new_seeded(800.0, 600.0, c, 42);
    for _ in 0..30 {
        field.step(1.0 / 60.0);
    }
    let speeds: Vec<f32> = field.flakes.iter().map(|f| f.vel.y).collect();
    let min = speeds.iter().cloned().fold(f32::INFINITY, f32::min);
    let max = speeds.iter().cloned().fold(0.0, f32::max);
    assert!(max - min > 30.0, "speeds should differ: {min}..{max}");
}

#[test]
fn snow_settles_only_where_it_is_wanted() {
    for (on_windows, on_floor) in [(true, true), (true, false), (false, true), (false, false)] {
        let cfg = Config {
            simulate_snowfall: false,
            snow_on_windows: on_windows,
            snow_on_floor: on_floor,
            ..Config::default()
        };
        let mut field = SnowField::new(800.0, 600.0, cfg);
        field.set_windows(&[Window {
            id: 1,
            rect: Rect::new(100, 200, 500, 400),
        }]);
        for _ in 0..200 {
            field.step(0.1);
        }
        assert_eq!(field.windows[0].piles.iter().any(|&h| h > 0.0), on_windows);
        assert_eq!(field.ground.iter().any(|&h| h > 0.0), on_floor);
    }
}

// --- Loose snow that settles ---------------------------------------------------

/// Two windows side by side with full piles, the left one in front.
fn settling_pair() -> SnowField {
    let cfg = Config {
        simulate_snowfall: false,
        loose_snow_settles: true,
        resize_keeps_snow: true,
        ..Config::default()
    };
    let mut field = SnowField::new_seeded(1000.0, 800.0, cfg, 7);
    field.set_windows(&pair(100, 500));
    for _ in 0..200 {
        field.step(0.1);
    }
    field
}

fn pair(left: i32, right: i32) -> [Window; 2] {
    [
        Window {
            id: 1,
            rect: Rect::new(left, 200, right, 500),
        },
        Window {
            id: 2,
            rect: Rect::new(560, 300, 960, 600),
        },
    ]
}

#[test]
fn a_shrinking_window_loses_only_the_snow_on_the_part_that_goes() {
    // From the right, in small steps like a drag.
    let mut field = settling_pair();
    let full = field.window_pile_at(1, 300.0);
    assert!(full > 5.0);
    for right in (400..500).rev().step_by(3) {
        field.set_windows(&pair(100, right));
    }
    assert!(field.window_pile_at(1, 300.0) == full && field.active_count() > 10);
    assert!(field.flakes.iter().all(|f| f.pos.x > 390.0));

    // From the left.
    let mut field = settling_pair();
    for left in (100..200).step_by(3) {
        field.set_windows(&pair(left, 500));
    }
    assert!(field.window_pile_at(1, 300.0) == full && field.active_count() > 10);
    assert!(field.flakes.iter().all(|f| f.pos.x < 210.0));
}

#[test]
fn a_window_pushed_towards_another_spills_snow_onto_it() {
    let mut field = settling_pair();
    let before = field.window_pile_at(2, 600.0);
    let total = |f: &SnowField| f.windows.iter().find(|w| w.id == 2).unwrap().piles.iter().sum::<f32>();
    let had = total(&field);
    for i in 0..20 {
        field.set_windows(&pair(100 + i * 5, 500 + i * 5));
        field.step(0.016);
    }
    for _ in 0..100 {
        field.step(0.05);
    }
    assert!(total(&field) > had + 10.0);
    assert!(before <= field.cfg.dusting_cap);

    // Pushed away from it, nothing spills.
    let mut field = settling_pair();
    for i in 0..15 {
        field.set_windows(&pair(100 - i * 5, 500 - i * 5));
    }
    assert_eq!(field.active_count(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn swept_snow_stays_away_for_a_while() {
    let mut field = settling_pair();
    let (left, right) = field.snowy_span(Some(1)).unwrap();
    assert!(left < 110.0 && right > 490.0);
    field.sweep(Some(1), left, right, 1.0);
    for _ in 0..100 {
        field.step(0.1);
    }
    assert_eq!(field.snowy_span(Some(1)), None);
    assert!(field.snowy_span(None).is_some() && field.snowy_span(Some(9)).is_none());
    for _ in 0..800 {
        field.step(0.1);
    }
    assert!(field.snowy_span(Some(1)).is_some());
}

#[test]
fn without_settling_no_window_gets_more_than_its_own_layer() {
    let mut field = settling_pair();
    let cap = field.cfg.dusting_cap;
    let highest = |f: &SnowField| f.windows.iter().flat_map(|w| &w.piles).fold(0.0, |a: f32, &h| a.max(h));
    field.windows[1].piles[10] = 30.0;
    field.set_config(Config {
        loose_snow_settles: false,
        ..field.cfg
    });
    assert!(highest(&field) <= cap);
    for i in 0..20 {
        field.set_windows(&pair(100 + i * 5, 500 + i * 5));
        field.step(0.016);
    }
    assert_eq!(field.active_count(), 0, "nothing spills");

    // Shrinking still drops only the part that goes, and it lands nowhere.
    field.set_windows(&pair(195, 450));
    assert!(field.active_count() > 10 && field.window_pile_at(1, 300.0) > 5.0);
    for _ in 0..200 {
        field.step(0.05);
    }
    assert!(highest(&field) <= cap);
}
