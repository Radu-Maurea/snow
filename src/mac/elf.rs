//! The elf who waits in the bottom left corner, or in his gingerbread house
//! there. In other seasons a bunny, a crab or a hedgehog. Clicked, it offers to sweep the snow off the windows, the Dock or the
//! bottom of the screen. The windows of the house show how full the battery is.

use std::collections::VecDeque;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSEvent, NSMenu, NSMenuItem, NSView, NSWindow};
use objc2_core_foundation::{CFRetained, CGAffineTransform};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{kCAFilterNearest, CALayer};

use super::art;
use super::season::{self, Season};
use super::sky::{image, image_layer, overlay_window};
use super::sleigh::in_layer;
use super::{show, to_cocoa, with_app, without_animation, OVERLAY_LEVEL};
use crate::geom::{Rect, Vec2};
use crate::raster;
use crate::sim::{SnowField, Window, DOCK};

/// Size on screen: 2 points for each pixel of the picture.
const SIZE: (i32, i32) = (raster::ELF_SIZE.0 * 2, raster::ELF_SIZE.1 * 2);

/// Where it waits: its center, from the left edge of the screen.
const HOME: f32 = 46.0;

/// Size of the house on screen.
const HOUSE: (i32, i32) = (raster::HOUSE_SIZE.0 * 2, raster::HOUSE_SIZE.1 * 2);

/// How the house looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct House {
    /// Windows with light, of three.
    lit: usize,
    smoke: bool,
}

impl House {
    /// For what [`super::eco::battery`] says.
    pub fn new(battery: Option<(f32, bool)>) -> Self {
        let (level, plugged) = battery.unwrap_or((1.0, false));
        let lit = [0.1, 0.4, 0.7].iter().filter(|&&l| level > l).count();
        let smoke = plugged;
        Self { lit, smoke }
    }
}

/// Points per second while sweeping.
const SPEED: f32 = 190.0;

/// Seconds to jump from one place to the next, and how high.
const JUMP_SECONDS: f32 = 0.7;
const JUMP_HEIGHT: f32 = 70.0;

/// How far the broom reaches ahead, and the feet behind, of its center.
const BROOM: f32 = 26.0;
const FEET: f32 = 10.0;

/// Windows closer to the top than this have no room to stand on.
const HEADROOM: i32 = 30;

/// What to sweep: `None` is the floor.
type Surface = Option<u64>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Everything,
    Windows,
    Dock,
    Floor,
}

const JOBS: [(Job, &str); 4] = [
    (Job::Everything, "Sweep everything"),
    (Job::Windows, "Sweep the windows"),
    (Job::Dock, "Sweep the Dock"),
    (Job::Floor, "Sweep the bottom of the screen"),
];

#[derive(Clone, Copy, Debug)]
enum Move {
    Jump {
        from: Vec2,
        to: f32,
        on: Surface,
        /// Where to sweep to after landing, or nowhere: it is home.
        sweep_to: Option<f32>,
        time: f32,
    },
    Sweep {
        on: Surface,
        to: f32,
    },
}

/// The way of an elf at work, apart from how it is shown.
struct Round {
    left: VecDeque<Surface>,
    /// Between its feet.
    pos: Vec2,
    /// 1 to the right, -1 to the left.
    direction: f32,
    current: Option<Move>,
}

impl Round {
    fn new(job: Job, windows: &[Window], floor: f32) -> Self {
        // From the top down, as swept snow falls down.
        let mut tops: Vec<&Window> = windows
            .iter()
            .filter(|w| w.id != DOCK && w.rect.top >= HEADROOM)
            .collect();
        tops.sort_by_key(|w| w.rect.top);
        let all = job == Job::Everything;
        let mut left = VecDeque::new();
        if all || job == Job::Windows {
            left.extend(tops.iter().map(|w| Some(w.id)));
        }
        if all || job == Job::Dock {
            left.push_back(Some(DOCK));
        }
        if all || job == Job::Floor {
            left.push_back(None);
        }
        Self {
            left,
            pos: Vec2::new(HOME, floor),
            direction: 1.0,
            current: None,
        }
    }

    /// Move on by `dt` seconds. Returns whether there is more to do.
    fn advance(&mut self, field: &mut SnowField, dt: f32) -> bool {
        match self.current {
            None => {
                self.current = Some(self.next(field));
            }
            Some(Move::Jump {
                from,
                to,
                on,
                sweep_to,
                time,
            }) => {
                let Some(y) = field.surface_y(on) else {
                    self.current = None;
                    return true;
                };
                let time = time + dt;
                let t = (time / JUMP_SECONDS).min(1.0);
                let arc = 4.0 * t * (1.0 - t) * JUMP_HEIGHT;
                self.pos = Vec2::new(from.x + (to - from.x) * t, from.y + (y - from.y) * t - arc);
                if to != from.x {
                    self.direction = (to - from.x).signum();
                }
                self.current = Some(match sweep_to {
                    _ if t < 1.0 => Move::Jump {
                        from,
                        to,
                        on,
                        sweep_to,
                        time,
                    },
                    Some(to) => Move::Sweep { on, to },
                    None => return false,
                });
            }
            Some(Move::Sweep { on, to }) => {
                let Some(y) = field.surface_y(on) else {
                    self.current = None;
                    return true;
                };
                let way = to - self.pos.x;
                if way != 0.0 {
                    self.direction = way.signum();
                }
                let before = self.pos.x;
                self.pos.x += way.clamp(-SPEED * dt, SPEED * dt);
                self.pos.y = y;
                let (left, right) = self.reach(before);
                field.sweep(on, left, right, self.direction);
                if self.pos.x == to {
                    self.current = None;
                }
            }
        }
        true
    }

    /// What it sweeps on the way here from `before`.
    fn reach(&self, before: f32) -> (f32, f32) {
        let ends = [
            before - self.direction * FEET,
            self.pos.x + self.direction * BROOM,
        ];
        (ends[0].min(ends[1]), ends[0].max(ends[1]))
    }

    /// Jump to the nearer end of the next surface with snow, or home.
    fn next(&mut self, field: &SnowField) -> Move {
        while let Some(on) = self.left.pop_front() {
            if let Some((left, right)) = field.snowy_span(on) {
                let near_left = (self.pos.x - left).abs() <= (self.pos.x - right).abs();
                let (to, end) = if near_left {
                    (left, right)
                } else {
                    (right, left)
                };
                return Move::Jump {
                    from: self.pos,
                    to,
                    on,
                    sweep_to: Some(end),
                    time: 0.0,
                };
            }
        }
        Move::Jump {
            from: self.pos,
            to: HOME,
            on: None,
            sweep_to: None,
            time: 0.0,
        }
    }
}

/// The elf on one display.
pub struct Elf {
    /// Holds the waiting elf and takes its clicks.
    window: Retained<NSWindow>,
    /// What that window shows: the elf, or its house.
    waiting: Retained<CALayer>,
    house: Option<House>,
    pictures: [CFRetained<CGImage>; 3],
    asked: Option<Job>,
    round: Option<Round>,
    /// Shows it at work.
    layer: Retained<CALayer>,
    visible: bool,
    steps: f32,
}

impl Elf {
    /// `display` is the id of the display it is on.
    pub fn new(mtm: MainThreadMarker, display: u32) -> Self {
        let (w, h) = raster::ELF_SIZE;
        let pictures = [0, 1, 2].map(|step| {
            let pixels = match season::current() {
                Season::Winter => raster::elf_sprite(step),
                season => art::sweeper(season, step),
            };
            image(w, h, &pixels)
        });
        let window = overlay_window(mtm, OVERLAY_LEVEL);
        window.setIgnoresMouseEvents(false);
        let view = ElfView::new(mtm, display);
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        let waiting = pixel_layer(&pictures[0]);
        waiting.setFrame(NSRect::new(NSPoint::ZERO, size(SIZE)));
        if let Some(root) = view.layer() {
            root.addSublayer(&waiting);
        }
        let layer = pixel_layer(&pictures[0]);
        layer.setBounds(NSRect::new(NSPoint::ZERO, size(SIZE)));
        Self {
            window,
            waiting,
            house: None,
            pictures,
            asked: None,
            round: None,
            layer,
            visible: false,
            steps: 0.0,
        }
    }

    /// Wait in the corner of the display with these `bounds`, in a `house` or not.
    pub fn place(&mut self, bounds: Rect, primary_height: f64, house: Option<House>) {
        let (w, h) = if house.is_some() { HOUSE } else { SIZE };
        if house != self.house {
            self.house = house;
            let own;
            let picture: &AnyObject = match house {
                Some(House { lit, smoke }) => {
                    let (w, h) = raster::HOUSE_SIZE;
                    let colors = art::house_colors(season::current());
                    own = image(w, h, &raster::house_sprite(lit, smoke, colors));
                    own.as_ref()
                }
                None => self.pictures[0].as_ref(),
            };
            without_animation(|| {
                self.waiting
                    .setFrame(NSRect::new(NSPoint::ZERO, size((w, h))));
                // SAFETY: a CGImage is a documented `contents` type.
                unsafe { self.waiting.setContents(Some(picture)) };
            });
        }
        let left = bounds.left + HOME as i32 - w / 2;
        let corner = Rect::new(left, bounds.bottom - h, left + w, bounds.bottom);
        self.window
            .setFrame_display(to_cocoa(corner, primary_height), false);
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        show(
            &self.window,
            visible && (self.round.is_none() || self.house.is_some()),
        );
    }

    /// Whether it is out sweeping, or about to be.
    pub fn working(&self) -> bool {
        self.round.is_some() || self.asked.is_some()
    }

    /// Send it off, or on another round if it is already out.
    pub fn send(&mut self, job: Job) {
        self.asked = Some(job);
    }

    /// Where it is sweeping: the surface, from and to.
    pub fn sweeps(&self) -> Option<(Surface, f32, f32)> {
        let round = self.round.as_ref()?;
        let Some(Move::Sweep { on, .. }) = round.current else {
            return None;
        };
        let (left, right) = round.reach(round.pos.x);
        Some((on, left, right))
    }

    /// Move on by `dt` seconds, drawn into `root`, which is `height` points
    /// tall. `windows` are local.
    pub fn advance(
        &mut self,
        root: &CALayer,
        height: f32,
        windows: &[Window],
        field: &mut SnowField,
        dt: f32,
    ) {
        if let Some(job) = self.asked.take() {
            self.round = Some(Round::new(job, windows, height));
            root.addSublayer(&self.layer);
            show(&self.window, self.visible && self.house.is_some());
        }
        let Some(round) = &mut self.round else {
            return;
        };
        if !round.advance(field, dt) {
            self.round = None;
            self.layer.removeFromSuperlayer();
            show(&self.window, self.visible);
            return;
        }
        self.steps += dt * 8.0;
        let step = match round.current {
            Some(Move::Sweep { .. }) => 1 + self.steps as usize % 2,
            _ => 1,
        };
        let picture: &AnyObject = self.pictures[step].as_ref();
        // SAFETY: a CGImage is a documented `contents` type.
        unsafe { self.layer.setContents(Some(picture)) };
        let center = Vec2::new(round.pos.x, round.pos.y - SIZE.1 as f32 / 2.0);
        self.layer.setPosition(in_layer(center, height));
        self.layer.setAffineTransform(CGAffineTransform {
            a: round.direction as f64,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        });
    }
}

impl Drop for Elf {
    fn drop(&mut self) {
        without_animation(|| self.layer.removeFromSuperlayer());
        self.window.close();
    }
}

fn size((w, h): (i32, i32)) -> NSSize {
    NSSize::new(w as f64, h as f64)
}

/// Pixel art: enlarged without blurring.
fn pixel_layer(picture: &CGImage) -> Retained<CALayer> {
    let layer = image_layer(picture);
    // SAFETY: a constant exported by QuartzCore.
    layer.setMagnificationFilter(unsafe { kCAFilterNearest });
    layer
}

define_class!(
    /// Takes the clicks on the waiting elf. Knows its display.
    // SAFETY: NSView has no subclassing requirements and there is no `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = u32]
    struct ElfView;

    unsafe impl NSObjectProtocol for ElfView {}

    impl ElfView {
        // This app is never the active one.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            let mtm = self.mtm();
            let menu = NSMenu::new(mtm);
            for (tag, (_, title)) in (0..).zip(JOBS) {
                let item = NSMenuItem::new(mtm);
                item.setTitle(&NSString::from_str(title));
                item.setTag(tag);
                // SAFETY: this class implements the action, and outlives the
                // menu, which is gone when this returns.
                unsafe {
                    item.setTarget(Some(self));
                    item.setAction(Some(sel!(sweep:)));
                }
                menu.addItem(&item);
            }
            let above = NSPoint::new(SIZE.0 as f64, SIZE.1 as f64 + 100.0);
            menu.popUpMenuPositioningItem_atLocation_inView(None, above, Some(self));
        }

        #[unsafe(method(sweep:))]
        fn sweep(&self, sender: &NSMenuItem) {
            if let Some(&(job, _)) = JOBS.get(sender.tag() as usize) {
                with_app(|app| app.send_elf(*self.ivars(), job));
            }
        }
    }
);

impl ElfView {
    fn new(mtm: MainThreadMarker, display: u32) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(display);
        // SAFETY: NSView's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::Config;

    #[test]
    fn a_round_sweeps_what_was_asked_and_ends_at_home() {
        let cfg = Config {
            simulate_snowfall: false,
            loose_snow_settles: true,
            ..Config::default()
        };
        let windows = [
            Window {
                id: DOCK,
                rect: Rect::new(300, 540, 600, 600),
            },
            Window {
                id: 5,
                rect: Rect::new(100, 200, 700, 500),
            },
        ];
        let snowy = || {
            let mut field = SnowField::new(900.0, 600.0, cfg);
            field.set_windows(&windows);
            for _ in 0..200 {
                field.step(0.1);
            }
            field
        };
        let run = |job| {
            let mut field = snowy();
            let mut round = Round::new(job, &windows, 600.0);
            let mut ticks = 0;
            while round.advance(&mut field, 0.033) {
                field.step(0.033);
                ticks += 1;
                assert!(ticks < 1000, "never done");
            }
            assert_eq!((round.pos.x, round.pos.y), (HOME, 600.0));
            [Some(5), Some(DOCK), None].map(|on| field.snowy_span(on).is_some())
        };
        assert_eq!(run(Job::Everything), [false; 3]);
        assert_eq!(run(Job::Windows), [false, true, true]);
        assert_eq!(run(Job::Dock), [true, false, true]);
        assert_eq!(run(Job::Floor), [true, true, false]);
    }

    #[test]
    fn the_house_shows_the_battery() {
        let lit = |level| House::new(Some((level, false))).lit;
        assert_eq!([0.05, 0.3, 0.5, 1.0].map(lit), [0, 1, 2, 3]);
        assert!(House::new(Some((0.5, true))).smoke);
        assert_eq!(House::new(None).lit, 3);
        // Light changes the picture, each window by itself.
        let picture = |lit| {
            raster::house_sprite(lit, false, art::house_colors(Season::Winter))
                .iter()
                .map(|p| p.r as u32)
                .sum()
        };
        let bright: [u32; 4] = [0, 1, 2, 3].map(picture);
        assert!(bright.windows(2).all(|p| p[0] < p[1]), "{bright:?}");
    }

    #[test]
    fn a_window_that_closes_does_not_stop_the_round() {
        let mut field = SnowField::new(900.0, 600.0, Config::default());
        let mut round = Round::new(Job::Everything, &[], 600.0);
        round.current = Some(Move::Sweep {
            on: Some(5),
            to: 400.0,
        });
        let mut ticks = 0;
        while round.advance(&mut field, 0.033) {
            ticks += 1;
            assert!(ticks < 100);
        }
    }
}
