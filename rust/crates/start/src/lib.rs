//! The start animations: what the preview and the virtual camera show before a stream's first picture and how they open onto it.
//!
//! A look is one file that turns a [`Moment`] into a [`Scene`] of flat shapes and one line in [`LOOKS`]. [`raster`] draws that over a picture,
//! for the window as for the virtual camera, and when things happen comes from the marks, so both run alike.
//!
//! Its [`wait`] has the wait screens, of which some carry on as one of the looks, and [`rooms`] Background's pictures.
//!
//! A crate apart from the others so that a development build can optimise it. It needs none of them: the threads its loops are spread over
//! and the way to write a line come from outside ([`spread_with`], [`Write`]).

mod bands;
mod clock;
mod constellation;
mod first_light;
pub mod i420;
mod iris;
mod path;
pub mod raster;
pub mod rooms;
mod simple;
mod soft;
mod star_trails;
pub mod wait;
mod warp;

use bands::over_bands;
pub use bands::{spread_with, Spread};
pub use clock::Clock;
pub use path::Path;
pub use simple::WORDS;

/// Marks a text for the translations, as core's does: whoever shows it translates it.
const fn n_(text: &'static str) -> &'static str {
    text
}

/// The mark of a stream whose picture is there. Before it come 0 (at rest) and the three steps of a start: asked, the camera opens, connecting.
pub const LIVE: usize = 4;

/// One look.
pub struct Look {
    /// As it is saved.
    pub id: &'static str,
    /// As the picker lists it, translated where it is shown.
    pub name: &'static str,
    /// Seconds from the first picture until nothing covers it.
    pub opens: f32,
    /// Nothing of it shows while nothing streams, which leaves the place for a line of text there.
    pub bare: bool,
    pub draw: fn(&Moment) -> Scene,
    /// For a look whose opening is worked into the picture itself, where there's time for that.
    pub carry: Option<fn() -> Box<dyn Carry>>,
}

/// Every look, as the picker lists them. The first is what someone who never chose has.
pub const LOOKS: [Look; 6] = [simple::LOOK, warp::LOOK, first_light::LOOK, iris::LOOK, star_trails::LOOK, constellation::LOOK];

/// Seconds a look takes to come up over the wait screen in the virtual camera, and to go again when a start comes to nothing.
pub const COMES: f64 = 0.45;

/// What is saved for the look that carries on from the wait screen, whichever that is.
pub const WITH_WAIT_SCREEN: &str = "wait_screen";

/// What is saved for no start animation at all.
pub const OFF: &str = "off";

/// The look saved as id, None for Off and for the one that goes with the wait screen.
pub fn look(id: &str) -> Option<&'static Look> {
    LOOKS.iter().find(|l| l.id == id)
}

/// Every choice as it is saved, Off the last.
pub fn choices() -> impl Iterator<Item = &'static str> {
    LOOKS.iter().map(|l| l.id).chain([WITH_WAIT_SCREEN, OFF])
}

/// What was saved, or the first look for what isn't known.
pub fn choice(saved: &str) -> &'static str {
    choices().find(|id| *id == saved).unwrap_or(LOOKS[0].id)
}

/// How a look is shown where one is picked: all the way through a wait, `played` seconds into going there.
pub fn sample(look: &Look, played: Option<f64>, colours: Colours, picture: &mut Picture) {
    let marks = [(0.0, 1), (0.5, 2), (1.2, 3)];
    let now = played.unwrap_or(4.0);
    let m = Moment { size: (picture.width as f32, picture.height as f32), now, marks: &marks, still: false, colours, through: false };
    raster::Canvas::default().paint(look, &m, None, picture);
}

/// An opening worked into the picture: made for one opening, dropped after it.
pub trait Carry: Send {
    /// Turns the live picture into what is seen now. `lay` puts the look's scene over a picture.
    fn open(&mut self, m: &Moment, lay: &mut dyn FnMut(&mut Picture), picture: &mut Picture);
}

/// A colour with how much of it there is, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colour(pub [u8; 3], pub f32);

impl Colour {
    pub fn alpha(self, share: f32) -> Colour {
        Colour(self.0, (self.1 * share).clamp(0.0, 1.0))
    }

    /// This much of it in other.
    pub fn over(self, other: Colour, share: f32) -> Colour {
        Colour(std::array::from_fn(|i| mix(other.0[i] as f32, self.0[i] as f32, share).round() as u8), 1.0)
    }
}

/// The colours a look draws in: the window's theme, or the wait screen's in the virtual camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colours {
    pub ground: Colour,
    pub ink: Colour,
    pub accent: Colour,
    pub warm: Colour,
    /// What stands in front of the sky, and its edge where the theme gives cards one.
    pub card: Colour,
    pub edge: Colour,
    pub light: bool,
}

impl Default for Colours {
    fn default() -> Colours {
        Colours {
            ground: Colour([0x0f, 0x12, 0x16], 1.0), ink: Colour([0xe7, 0xea, 0xef], 1.0), accent: Colour([0xaa, 0x9c, 0xf5], 1.0), warm: Colour([0xe8, 0xb0, 0x6a], 1.0),
            card: Colour([0x20, 0x25, 0x2d], 1.0), edge: Colour([0x20, 0x25, 0x2d], 0.0), light: false,
        }
    }
}

/// When a drawing is of: its size, the clock and what happened when.
#[derive(Clone, Debug)]
pub struct Moment<'a> {
    pub size: (f32, f32),
    pub now: f64,
    /// (seconds, 0 to LIVE), the oldest first. A stream that ends or doesn't start goes back to 0.
    pub marks: &'a [(f64, usize)],
    /// Nothing moves: every step is a picture of its own.
    pub still: bool,
    pub colours: Colours,
    /// Whoever draws this can let a look's opening work on the picture itself (`Look::carry`).
    pub through: bool,
}

impl Moment<'_> {
    fn at(&self) -> usize {
        self.marks.iter().rev().find(|m| m.0 <= self.now).map_or(0, |m| m.1.min(LIVE))
    }

    /// Every change of a value that is to[step] at each step: when, and by how much. While a step lasts it creeps on to `creeps` of the way to the next.
    fn changes(&self, to: &[f32; 5], creeps: f32) -> Vec<(f64, f32)> {
        const EVERY: f64 = 0.5;
        let (mut all, mut was) = (Vec::new(), to[0]);
        for (i, (at, step)) in self.marks.iter().copied().enumerate().filter(|(_, m)| m.0 <= self.now) {
            let until = self.marks.get(i + 1).map_or(self.now, |next| next.0.min(self.now));
            let more = if creeps > 0.0 && (1..LIVE).contains(&step) { ((until - at) / EVERY).min(80.0) as i32 } else { 0 };
            for n in 0..=more {
                let level = to[step.min(LIVE)];
                let level = if n == 0 { level } else { level + (to[step + 1] - level) * creeps * (1.0 - 0.94f32.powi(n)) };
                all.push((self.now - at - n as f64 * EVERY, level - was));
                was = level;
            }
        }
        all
    }

    /// A value that eases to its number for each step, without a jump however fast they come.
    pub fn follow(&self, to: [f32; 5], pace: f64) -> f32 {
        self.speed(to, 0.0, pace)
    }

    /// `follow` for a speed, which never quite settles while a step takes long (`changes`).
    pub fn speed(&self, to: [f32; 5], creeps: f32, pace: f64) -> f32 {
        if self.still {
            // The last one before the picture is what fades off it
            return to[self.at().min(LIVE - 1)];
        }
        to[0] + self.changes(&to, creeps).into_iter().map(|(t, by)| by * (1.0 - (1.0 + pace * t) * (-pace * t).exp()) as f32).sum::<f32>()
    }

    /// How far something has come that goes at that `speed`.
    pub fn travelled(&self, to: [f32; 5], creeps: f32, pace: f64) -> f32 {
        if self.still {
            return 0.0;
        }
        self.changes(&to, creeps).into_iter().map(|(t, by)| by as f64 * (t - 2.0 / pace + (t + 2.0 / pace) * (-pace * t).exp())).sum::<f64>() as f32
    }

    /// How far the picture has come through, 0 to 1. A stream that ends closes over it again.
    pub fn open(&self, opens: f32) -> f32 {
        if self.still { 0.0 } else { self.passed(opens) }
    }

    /// `open` for what fades a still picture in.
    pub fn passed(&self, opens: f32) -> f32 {
        const CLOSES: f32 = 0.35;
        let (mut open, mut then, mut live) = (0f32, 0f64, false);
        for (at, step) in self.marks.iter().copied().filter(|m| m.0 <= self.now).chain([(self.now, LIVE + 1)]) {
            let by = (at - then) as f32 / if live { opens } else { -CLOSES };
            (open, then, live) = ((open + by).clamp(0.0, 1.0), at, step == LIVE);
        }
        open
    }

    /// How much of what a stage says at rest shows while a stream's picture goes: nothing in the first half of that, all of it at the end.
    pub fn words(&self, opens: f32) -> f32 {
        let past: Vec<_> = self.marks.iter().take_while(|m| m.0 <= self.now).collect();
        let Some(live) = past.iter().rposition(|m| m.1 == LIVE) else { return 1.0 };
        let Some((ended, _)) = past.get(live + 1) else { return 0.0 };
        // One that stops while it opens has less of a picture to close over
        let had = Moment { now: *ended, ..self.clone() }.passed(opens);
        if had > 0.0 { ease(part(1.0 - self.passed(opens) / had, 0.5, 1.0)) } else { 1.0 }
    }

    /// The start this is of: the seconds it has waited, or did, and until when. None once its stream has ended.
    pub fn wait(&self) -> Option<(f64, f64)> {
        let mut wait = None;
        let mut was = 0;
        for (at, step) in self.marks.iter().copied().filter(|m| m.0 <= self.now) {
            wait = match (was, step) {
                (0, 1..LIVE) => Some((at, None)),
                (LIVE, 0) => None,
                (_, 0 | LIVE) => wait.map(|(began, _)| (began, Some(at))),
                _ => wait,
            };
            was = step;
        }
        wait.map(|(began, over)| (over.unwrap_or(self.now) - began, over.unwrap_or(self.now)))
    }

    /// Whether anything still moves, so a drawing at rest is made once.
    pub fn moves(&self, opens: f32) -> bool {
        if self.at() == LIVE {
            return self.passed(opens) < 1.0;
        }
        let Some((at, step)) = self.marks.iter().rev().find(|m| m.0 <= self.now) else { return false };
        (1..LIVE).contains(step) && !self.still || self.now - at < 2.5
    }

    /// A slow swing from -1 to 1 while a start waits, at rest otherwise.
    pub fn swing(&self) -> f32 {
        if self.still {
            return 0.0;
        }
        self.follow([0.0, 1.0, 1.0, 1.0, 0.0], 8.0) * (self.now * std::f64::consts::TAU / 2.6).sin() as f32
    }

    pub fn unit(&self) -> f32 {
        self.size.0.min(self.size.1)
    }

    pub fn middle(&self) -> (f32, f32) {
        (self.size.0 / 2.0, self.size.1 / 2.0)
    }

    /// From the middle to a corner.
    pub fn corner(&self) -> f32 {
        self.size.0.hypot(self.size.1) / 2.0
    }
}

/// One flat shape of a scene, over the ones before it.
#[derive(Clone, Debug, Default)]
pub struct Shape {
    pub path: Path,
    pub fill: Option<Colour>,
    /// The line round it: colour, width and whether its ends are round.
    pub line: Option<(Colour, f32, bool)>,
}

impl Shape {
    pub fn filled(path: Path, colour: Colour) -> Shape {
        Shape { path, fill: Some(colour), ..Default::default() }
    }

    pub fn drawn(path: Path, colour: Colour, width: f32) -> Shape {
        Shape { path, line: Some((colour, width, true)), ..Default::default() }
    }
}

/// A line of text: its middle, its size and its colour.
pub type Line = ((f32, f32), f32, Colour);

/// Puts a line of text on a picture.
pub type Write<'a> = &'a dyn Fn(&mut Picture, Line);

/// What lies over the picture at one moment. What no shape covers is the picture.
#[derive(Clone, Debug, Default)]
pub struct Scene {
    pub shapes: Vec<Shape>,
    pub text: Option<Line>,
}

/// An RGBA picture, rows packed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Picture {
    pub fn plain(size: (u32, u32), colour: Colour) -> Picture {
        let mut picture = Picture::default();
        picture.fill(size, colour);
        picture
    }

    /// This size and all one colour, in the memory it has.
    pub fn fill(&mut self, (w, h): (u32, u32), Colour([r, g, b], _): Colour) {
        (self.width, self.height) = (w, h);
        self.data.resize((w * h * 4) as usize, 255);
        self.data.as_chunks_mut().0.fill([r, g, b, 255]);
    }

    /// This picture come up over `under`, 0 to 1 of the way.
    pub fn come_over(&mut self, under: &Picture, there: f32) {
        if there < 1.0 && self.data.len() == under.data.len() {
            let there = (ease(there.max(0.0)) * 256.0) as u16;
            self.data.iter_mut().zip(&under.data).for_each(|(to, from)| *to = ((*to as u16 * there + *from as u16 * (256 - there)) >> 8) as u8);
        }
    }

    /// Makes this one as large as other, keeping its memory.
    fn clone_size(&mut self, other: &Picture) {
        (self.width, self.height) = (other.width, other.height);
        self.data.resize(other.data.len(), 255);
    }
}

pub(crate) fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// The way from a to b as 0 to 1.
pub(crate) fn part(t: f32, a: f32, b: f32) -> f32 {
    ((t - a) / (b - a)).clamp(0.0, 1.0)
}

pub fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// The same number for the same place in the list every time, 0 to 1.
pub(crate) fn chance(i: u32, pick: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9e37_79b9) ^ pick.wrapping_mul(0x85eb_ca6b);
    x = (x ^ (x >> 15)).wrapping_mul(0x2c1b_3c6d);
    x = (x ^ (x >> 12)).wrapping_mul(0x297a_2d39);
    ((x ^ (x >> 15)) & 0xff_ffff) as f32 / 0x100_0000 as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: [(f64, usize); 4] = [(0.5, 1), (0.9, 2), (1.6, 3), (2.4, LIVE)];

    fn moment<'a>(marks: &'a [(f64, usize)], now: f64, through: bool) -> Moment<'a> {
        Moment { size: (320.0, 180.0), now, marks, still: false, colours: Colours::default(), through }
    }

    fn picture() -> Picture {
        let data = (0..320 * 180).flat_map(|i| [(i % 320 / 2) as u8 + 60, (i / 320) as u8 + 40, 120, 255]).collect();
        Picture { width: 320, height: 180, data }
    }

    fn painted(look: &Look, marks: &[(f64, usize)], now: f64, through: bool) -> Picture {
        let mut seen = picture();
        raster::Canvas::default().paint(look, &moment(marks, now, through), None, &mut seen);
        seen
    }

    /// The most any part of the picture changes by, of 255, averaged over blocks: thin stars may jump, a face may not.
    fn apart(a: &Picture, b: &Picture) -> f32 {
        let blocks = |p: &Picture| -> Vec<f32> {
            (0..36).map(|n| (0..30 * 53).map(|i| p.data[(((n / 6 * 30 + i / 53) * 320 + n % 6 * 53 + i % 53) * 4) as usize + 1] as f32).sum::<f32>() / 1590.0).collect()
        };
        blocks(a).iter().zip(blocks(b)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn nothing_covers_the_picture_once_a_look_has_opened_and_nothing_jumps_on_the_way() {
        for look in &LOOKS {
            for through in [false, true] {
                let mut before = painted(look, &START, 2.4, through);
                for i in 1..=(look.opens * 60.0).ceil() as u32 {
                    let now = painted(look, &START, 2.4 + i as f64 / 60.0, through);
                    assert!(apart(&before, &now) < 60.0, "{} jumps by {} at frame {i} of its opening", look.id, apart(&before, &now));
                    before = now;
                }
                assert!(apart(&before, &picture()) < 2.0, "{} still covers the picture by {}", look.id, apart(&before, &picture()));
            }
        }
    }

    #[test]
    fn before_the_first_picture_none_of_it_shows() {
        let black = |p: &Picture| p.data.as_chunks::<4>().0.iter().map(|_| [0, 0, 0, 255]).collect::<Vec<[u8; 4]>>().concat();
        for look in &LOOKS {
            for now in [0.0, 0.7, 1.2, 2.3] {
                let mut over = picture();
                over.data = black(&over);
                raster::Canvas::default().paint(look, &moment(&START, now, true), None, &mut over);
                assert!(painted(look, &START, now, true) == over, "{} at {now}: what lies under it shines through", look.id);
            }
        }
    }

    #[test]
    fn steps_that_come_at_once_never_make_a_value_jump() {
        let marks = [(1.0, 1), (1.0, 2), (1.01, 3), (1.02, LIVE)];
        let at = |now| moment(&marks, now, false).follow([0.0, 1.0, 2.0, 3.0, 4.0], 6.0);
        assert!((0..200).all(|i| (at(i as f64 / 60.0 + 1.0 / 60.0) - at(i as f64 / 60.0)).abs() < 0.2));
        assert!((at(5.0) - 4.0).abs() < 0.01);
    }

    #[test]
    fn a_long_wait_keeps_getting_faster_and_never_as_fast_as_the_next_step() {
        let marks = [(0.0, 1), (0.5, 2), (1.0, 3)];
        let at = |now| moment(&marks, now, false).speed([0.0, 0.1, 0.3, 0.8, 2.0], 0.5, 3.0);
        let speeds: Vec<f32> = (3..20).map(|s| at(s as f64)).collect();
        assert!(speeds.windows(2).all(|w| w[1] > w[0]) && speeds[16] < 1.4, "{speeds:?}");
    }

    #[test]
    fn the_words_of_a_stage_at_rest_come_up_only_as_the_picture_goes() {
        const OPENS: f32 = 0.6;
        // Stopped after a while, stopped in the middle of the opening, started again while it closes
        for (marks, closes) in [(vec![(0.0, 3), (1.0, LIVE), (5.0, 0)], 0.35), (vec![(0.0, 3), (1.0, LIVE), (1.3, 0)], 0.175), (vec![(0.0, 3), (1.0, LIVE), (5.0, 0), (5.1, 1)], 0.35)] {
            let ended = marks[2].0;
            let words: Vec<f32> = (0..=100).map(|i| moment(&marks, ended + closes * i as f64 / 100.0 + 1e-6, false).words(OPENS)).collect();
            assert!(words[..49].iter().all(|w| *w < 0.001) && words[100] > 0.999, "{words:?}");
            assert!(words.windows(2).all(|w| w[1] >= w[0] - 1e-6 && w[1] - w[0] < 0.05), "{words:?}");
        }
        assert_eq!(moment(&[], 0.0, false).words(OPENS), 1.0);
        assert_eq!(moment(&[(0.0, 1), (2.0, 0)], 2.0, false).words(OPENS), 1.0, "a start that failed had no picture");
    }

    #[test]
    fn what_was_saved_is_kept_and_anything_else_is_the_first_look() {
        assert!(choices().all(|id| choice(id) == id));
        assert_eq!((choice("fireworks"), look(OFF).is_none()), ("simple", true));
    }
}
