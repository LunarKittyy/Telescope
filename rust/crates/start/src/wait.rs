//! The wait screens drawn by the app: what the virtual camera shows while nothing streams.
//!
//! A screen is one file that turns a [`View`] into groups of flat shapes  and one line in [`SCREENS`].
//! A group whose key didn't change is not drawn again, so a screen with a little life in it costs only what moves ([`raster`]).

mod camp;
mod clear_skies;
pub(crate) mod draw;
mod eyepiece;
mod lamp;
mod moon;
mod moth;
pub mod raster;
mod roofs;
pub(crate) mod scope;
mod taped;
mod test_card;

use crate::{Colour, Colours, Look, Moment, Scene, Shape};

/// One wait screen.
pub struct Screen {
    /// As it is saved.
    pub id: &'static str,
    pub name: &'static str,
    /// The start animation that carries on from this picture, with the figures of this one in it.
    pub start: Option<&'static Look>,
    /// Pictures a second while a program reads the camera, 0 for one that stands still.
    pub pace: f32,
    pub draw: for<'a> fn(&View<'a>) -> Drawing<'a>,
}

pub const SCREENS: [Screen; 8] = [
    camp::SCREEN, moon::SCREEN, taped::SCREEN, clear_skies::SCREEN, test_card::SCREEN, roofs::SCREEN, lamp::SCREEN, eyepiece::SCREEN,
];

/// The one saved as id, None for the logo and name.
pub fn screen(id: &str) -> Option<&'static Screen> {
    SCREENS.iter().find(|s| s.id == id)
}

/// What a screen's own start draws: the screen itself, which has the start's look under its figures.
fn carried(draw: for<'a> fn(&View<'a>) -> Drawing<'a>, m: &Moment) -> Scene {
    let drawing = draw(&View { size: m.size, now: m.now, words: false, moon: 0.0, marks: m.marks, through: m.through });
    Scene { shapes: drawing.groups.into_iter().flat_map(|g| (g.shapes)()).collect(), text: None }
}

/// Days since the last new moon, this many seconds after 1970 began.
pub fn moon_age(seconds: f64) -> f32 {
    const A_NEW_MOON: f64 = 947_182_440.0;
    const MONTH: f64 = 29.530_588_853;
    ((seconds - A_NEW_MOON) / 86_400.0).rem_euclid(MONTH) as f32
}

/// When a drawing is of.
#[derive(Clone, Copy, Debug)]
pub struct View<'a> {
    pub size: (f32, f32),
    /// Seconds, 0 for a picture that stands still.
    pub now: f64,
    /// Someone's own line is on it.
    pub words: bool,
    /// Days since a new moon, 0 to 29.53.
    pub moon: f32,
    /// What a start has done so far, as `Moment` has it.
    pub marks: &'a [(f64, usize)],
    /// The opening works on the live picture itself (`Moment::through`).
    pub through: bool,
}

impl View<'_> {
    pub fn unit(&self) -> f32 {
        self.size.0.min(self.size.1)
    }

    /// The start look's own picture now, which this screen is laid on.
    fn under(&self, look: &Look) -> Vec<Shape> {
        (look.draw)(&self.moment()).shapes
    }

    fn moment(&self) -> Moment<'_> {
        Moment { size: self.size, now: self.now, marks: self.marks, still: false, colours: Colours::default(), through: self.through }
    }

    /// How long ago the start began, if it did.
    fn started(&self) -> Option<f32> {
        self.marks.iter().find(|m| m.1 > 0 && m.0 <= self.now).map(|m| (self.now - m.0) as f32)
    }

    /// A slow swing from -1 to 1 that takes `seconds`.
    fn swing(&self, seconds: f64, offset: f64) -> f32 {
        ((self.now / seconds + offset) * std::f64::consts::TAU).sin() as f32
    }

    /// For a movement that comes now and then: 0 to 1 and back within `lasts`, once every `every` seconds.
    fn moment_of(&self, every: f64, lasts: f64, offset: f64) -> f32 {
        let t = (self.now + offset).rem_euclid(every) / lasts;
        if t < 1.0 { (t * std::f64::consts::PI).sin() as f32 } else { 0.0 }
    }
}

/// Shapes that change together. The same key as in the picture before means the same shapes, which aren't made again.
pub struct Group<'a> {
    pub key: i64,
    pub shapes: Box<dyn FnOnce() -> Vec<Shape> + 'a>,
}

/// Where a screen has its line of text.
#[derive(Clone, Copy, Debug)]
pub struct Spot {
    pub middle: (f32, f32),
    /// The largest it gets and the room it has across; a longer text gets smaller, then takes a second line.
    pub size: f32,
    pub wide: f32,
    /// The room it has from top to bottom, for two lines.
    pub tall: f32,
    pub colour: Colour,
    /// Turned a little, for the one written on paper.
    pub turn: f32,
    /// The ground's colour where lines or stars would run through the words: they stop short of them.
    pub clear: Option<Colour>,
}

#[derive(Default)]
pub struct Drawing<'a> {
    pub groups: Vec<Group<'a>>,
    pub spot: Option<Spot>,
    /// What the spot says when nobody wrote anything, for a screen that has a place for a name.
    pub name: &'static str,
}

impl<'a> Drawing<'a> {
    /// What never changes.
    fn still(&mut self, shapes: impl FnOnce() -> Vec<Shape> + 'a) {
        self.group(0, shapes);
    }

    fn group(&mut self, key: i64, shapes: impl FnOnce() -> Vec<Shape> + 'a) {
        self.groups.push(Group { key, shapes: Box::new(shapes) });
    }

    /// What changes with `value`, in steps this fine.
    fn moving(&mut self, value: f32, step: f32, shapes: impl FnOnce(f32) -> Vec<Shape> + 'a) {
        let key = (value / step).round();
        self.group(key as i64, move || shapes(key * step));
    }
}

const fn rgb(hex: u32) -> Colour {
    Colour([(hex >> 16) as u8, (hex >> 8) as u8, hex as u8], 1.0)
}

#[cfg(test)]
mod tests {
    use super::raster::{Letters, Painter, Words};
    use super::*;
    use crate::Picture;

    /// Every letter a block, for a test without fonts.
    struct Blocks;

    impl Letters for Blocks {
        fn width(&self, text: &str, size: f32) -> f32 {
            text.chars().count() as f32 * size * 0.5
        }
        fn draw(&self, text: &str, size: f32, (x, y): (f32, f32), colour: [u8; 3], put: &mut dyn FnMut(i32, i32, [f32; 3], f32)) {
            for (u, v) in (0..self.width(text, size) as i32).flat_map(|u| (0..(size * 0.6) as i32).map(move |v| (u, v))) {
                put(x as i32 + u, y as i32 - v, colour.map(f32::from), 1.0);
            }
        }
    }

    fn painted(screen: &Screen, size: (u32, u32), words: &str) -> Picture {
        let view = View { size: (size.0 as f32, size.1 as f32), now: 0.0, words: false, moon: 9.0, marks: &[], through: false };
        let mut seen = Picture::default();
        Painter::default().paint(screen, &view, Words { text: words, letters: &Blocks }, &mut |_, picture| seen = picture);
        seen
    }

    /// The box round everything that is other in the two.
    fn differs(a: &Picture, b: &Picture) -> Option<(u32, u32, u32, u32)> {
        let at = |i: usize| (i as u32 % a.width, i as u32 / a.width);
        a.data.as_chunks::<4>().0.iter().zip(b.data.as_chunks::<4>().0).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| at(i))
            .fold(None, |all, (x, y)| Some(all.map_or((x, y, x, y), |(l, t, r, b): (u32, u32, u32, u32)| (l.min(x), t.min(y), r.max(x), b.max(y)))))
    }

    #[test]
    fn a_line_however_long_stays_in_the_picture_in_every_shape() {
        for screen in &SCREENS {
            for size in [(480, 270), (270, 480), (360, 270)] {
                let long = painted(screen, size, "Back at the telescope in a moment, the clouds are nearly gone and the kettle is on");
                let place = differs(&painted(screen, size, "I"), &long).unwrap_or_else(|| panic!("{} has no line", screen.id));
                assert!(place.0 > 0 && place.1 > 0 && place.2 < size.0 - 1 && place.3 < size.1 - 1, "{} at {size:?}: {place:?}", screen.id);
            }
        }
    }

    #[test]
    fn nothing_shines_through_a_screen() {
        for screen in &SCREENS {
            assert!(painted(screen, (320, 180), "").data.as_chunks::<4>().0.iter().all(|p| p[3] == 255), "{}", screen.id);
        }
    }

    #[test]
    fn a_screens_own_start_ends_with_nothing_over_the_picture() {
        let marks = [(0.5, 1), (0.9, 2), (1.6, 3), (2.4, crate::LIVE)];
        for screen in &SCREENS {
            let Some(look) = screen.start else { continue };
            let plain = Picture::plain((160, 90), Colour([70, 140, 90], 1.0));
            let paint = |now: f64| {
                let mut seen = plain.clone();
                let m = Moment { size: (160.0, 90.0), now, marks: &marks, still: false, colours: Colours::default(), through: true };
                crate::raster::Canvas::default().paint(look, &m, None, &mut seen);
                seen
            };
            assert!(paint(1.0) != plain, "{}", screen.id);
            let last = paint(2.5 + f64::from(look.opens));
            let left = last.data.iter().zip(&plain.data).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(left <= Some(2), "{} still covers it: {left:?}", screen.id);
        }
    }

    #[test]
    fn the_moon_is_new_when_it_was() {
        assert!(moon_age(947_182_440.0) < 0.01);
        // Full on 25 December 2015, new on 29 December 2016
        assert!((moon_age(1_451_041_860.0) - 14.77).abs() < 1.0);
        assert!(moon_age(1_482_994_380.0).min(29.53 - moon_age(1_482_994_380.0)) < 1.0);
    }

    #[test]
    fn every_screen_has_an_id_and_a_name_of_its_own() {
        let mut ids: Vec<_> = SCREENS.iter().flat_map(|s| [s.id, s.name]).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 2 * SCREENS.len());
        assert!(SCREENS.iter().all(|s| std::ptr::eq(screen(s.id).unwrap().id, s.id)));
    }
}
