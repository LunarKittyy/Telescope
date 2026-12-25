//! The wait screens drawn by the app: what the virtual camera shows while nothing streams.
//!
//! A screen is one file that turns a [`View`] into groups of flat shapes (the start animations' own [`Shape`]) and one line in [`SCREENS`].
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

use crate::start::{self, Colour, Colours, Look, Moment, Scene, Shape};

/// One wait screen.
pub struct Screen {
    /// As it is saved.
    pub id: &'static str,
    pub name: &'static str,
    /// The start animation that carries on from this picture.
    pub start: Option<&'static str>,
    /// Pictures a second while a program reads the camera, 0 for one that stands still.
    pub pace: f32,
    pub draw: for<'a> fn(&View<'a>) -> Drawing<'a>,
}

pub const SCREENS: [Screen; 8] = [
    camp::SCREEN, moon::SCREEN, taped::SCREEN, clear_skies::SCREEN, test_card::SCREEN, roofs::SCREEN, lamp::SCREEN, eyepiece::SCREEN,
];

/// Where in the list a screen is; one that isn't there doesn't compile.
const fn place(id: &str) -> usize {
    let (id, mut i) = (id.as_bytes(), 0);
    loop {
        let (one, mut n) = (SCREENS[i].id.as_bytes(), 0);
        while n < id.len() && n < one.len() && id[n] == one[n] {
            n += 1;
        }
        if n == id.len() && n == one.len() {
            return i;
        }
        i += 1;
    }
}

pub fn screen(id: &str) -> Option<&'static Screen> {
    SCREENS.iter().find(|s| s.id == id)
}

/// The start that carries on from the screen at this place in the list: the look's drawing with all that stands on it.
fn scene<const SCREEN: usize>(m: &Moment) -> Scene {
    let drawing = (SCREENS[SCREEN].draw)(&View { size: m.size, now: m.now, words: false, moon: 0.0, marks: m.marks, through: m.through });
    Scene { shapes: drawing.groups.into_iter().flat_map(|g| (g.shapes)()).collect(), text: None }
}

impl Screen {
    /// Its start animation, with the screen's own figures in it.
    pub fn starts_as(&self) -> Option<Look> {
        let draw = match self.id {
            "taped" => scene::<{ place("taped") }>,
            "camp" => scene::<{ place("camp") }>,
            "roofs" => scene::<{ place("roofs") }>,
            "eyepiece" => scene::<{ place("eyepiece") }>,
            _ => return None,
        };
        start::look(self.start?).map(|l| Look { id: l.id, name: l.name, opens: l.opens, draw, carry: l.carry })
    }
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
    fn under(&self, look: &str) -> Vec<Shape> {
        let m = self.moment();
        start::look(look).map_or_else(Vec::new, |l| (l.draw)(&m).shapes)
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
