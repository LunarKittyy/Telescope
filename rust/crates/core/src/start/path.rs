//! Lines and curves both renderers can take.

use std::f32::consts::FRAC_PI_2;
use std::fmt::Write;

#[derive(Clone, Copy, Debug)]
enum Piece {
    Move(f32, f32),
    Line(f32, f32),
    Curve([f32; 6]),
    Streak(Streak),
    Ring(Ring),
    Close,
}

/// A line that grows from nothing at its tail to `half` on each side at its head, or a dot where both are one place.
#[derive(Clone, Copy, Debug)]
pub struct Streak {
    pub tail: (f32, f32),
    pub head: (f32, f32),
    pub half: f32,
}

/// Part of a thin circle, between two angles.
#[derive(Clone, Copy, Debug)]
pub struct Ring {
    pub middle: (f32, f32),
    pub r: f32,
    pub from: f32,
    pub to: f32,
}

impl Ring {
    pub fn whole(middle: (f32, f32), r: f32) -> Ring {
        Ring { middle, r, from: 0.0, to: 4.0 * FRAC_PI_2 }
    }
}

impl Streak {
    pub fn long(&self) -> f32 {
        (self.head.0 - self.tail.0).hypot(self.head.1 - self.tail.1)
    }

    fn svg(&self, out: &mut String) -> std::fmt::Result {
        let (long, half) = (self.long(), self.half);
        if long < 1.5 * half {
            out.push_str(&Path::default().circle(self.head, half).svg());
            return Ok(());
        }
        let (cos, sin) = ((self.head.0 - self.tail.0) / long, (self.head.1 - self.tail.1) / long);
        let at = |back: f32, side: f32| (self.head.0 - back * cos - side * sin, self.head.1 - back * sin + side * cos);
        write!(out, "M{:.1} {:.1}", self.tail.0, self.tail.1)?;
        [at(half, -half), at(0.0, -half / 2.0), at(0.0, half / 2.0), at(half, half)].iter().try_for_each(|(x, y)| write!(out, "L{x:.1} {y:.1}"))?;
        write!(out, "Z")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Path(Vec<Piece>);

impl Path {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn from(&mut self, x: f32, y: f32) -> &mut Path {
        self.0.push(Piece::Move(x, y));
        self
    }

    pub fn to(&mut self, x: f32, y: f32) -> &mut Path {
        self.0.push(Piece::Line(x, y));
        self
    }

    pub fn curve(&mut self, to: [f32; 6]) -> &mut Path {
        self.0.push(Piece::Curve(to));
        self
    }

    pub fn close(&mut self) -> &mut Path {
        self.0.push(Piece::Close);
        self
    }

    /// Part of a circle between two angles, carrying on from the pen when `on`.
    pub fn arc(&mut self, (x, y): (f32, f32), r: f32, from: f32, to: f32, on: bool) -> &mut Path {
        let pieces = ((to - from).abs() / FRAC_PI_2).ceil().max(1.0);
        let step = (to - from) / pieces;
        let k = r * 4.0 / 3.0 * (step / 4.0).tan();
        let at = |a: f32| (x + r * a.cos(), y + r * a.sin(), a.sin(), a.cos());
        let a = at(from);
        if on { self.to(a.0, a.1) } else { self.from(a.0, a.1) };
        for i in 0..pieces as u32 {
            let (a, b) = (at(from + step * i as f32), at(from + step * (i + 1) as f32));
            self.curve([a.0 - k * a.2, a.1 + k * a.3, b.0 + k * b.2, b.1 - k * b.3, b.0, b.1]);
        }
        self
    }

    pub fn circle(&mut self, at: (f32, f32), r: f32) -> &mut Path {
        self.arc(at, r, 0.0, 4.0 * FRAC_PI_2, false).close()
    }

    /// Quicker to draw than the same shape from lines: a sky has a thousand of them.
    pub fn streak(&mut self, streak: Streak) {
        self.0.push(Piece::Streak(streak));
    }

    /// Quicker to draw than an arc, for a sky full of trails.
    pub fn ring(&mut self, ring: Ring) {
        self.0.push(Piece::Ring(ring));
    }

    /// The whole stage but for a round hole.
    pub fn around(size: (f32, f32), at: (f32, f32), r: f32) -> Path {
        let mut path = Path::default();
        path.from(0.0, 0.0).to(size.0, 0.0).to(size.0, size.1).to(0.0, size.1).close();
        if r > 0.0 {
            path.arc(at, r, 4.0 * FRAC_PI_2, 0.0, false).close();
        }
        path
    }

    /// Every point moved and scaled.
    pub fn placed(mut self, (x, y): (f32, f32), k: f32) -> Path {
        for piece in &mut self.0 {
            match piece {
                Piece::Move(a, b) | Piece::Line(a, b) => (*a, *b) = (x + *a * k, y + *b * k),
                Piece::Curve(c) => c.chunks_mut(2).for_each(|p| (p[0], p[1]) = (x + p[0] * k, y + p[1] * k)),
                Piece::Streak(s) => {
                    s.half *= k;
                    [&mut s.tail, &mut s.head].into_iter().for_each(|p| *p = (x + p.0 * k, y + p.1 * k));
                }
                Piece::Ring(g) => (g.middle, g.r) = ((x + g.middle.0 * k, y + g.middle.1 * k), g.r * k),
                Piece::Close => {}
            }
        }
        self
    }

    /// From numbers: two after the first are a line, six a curve, and an empty list closes.
    pub fn of(parts: &[&[f32]]) -> Path {
        let mut path = Path::default();
        let mut open = false;
        for part in parts {
            match (*part, open) {
                (&[x, y], false) => _ = path.from(x, y),
                (&[x, y], true) => _ = path.to(x, y),
                (&[a, b, c, d, e, f], _) => _ = path.curve([a, b, c, d, e, f]),
                _ => _ = path.close(),
            }
            open = !part.is_empty();
        }
        path
    }

    /// As SVG path commands, which Slint takes.
    pub fn svg(&self) -> String {
        let mut out = String::with_capacity(self.0.len() * 16);
        for piece in &self.0 {
            let _ = match piece {
                Piece::Move(x, y) => write!(out, "M{x:.1} {y:.1}"),
                Piece::Line(x, y) => write!(out, "L{x:.1} {y:.1}"),
                Piece::Curve([a, b, c, d, e, f]) => write!(out, "C{a:.1} {b:.1} {c:.1} {d:.1} {e:.1} {f:.1}"),
                Piece::Streak(s) => s.svg(&mut out),
                Piece::Ring(g) => write!(out, "{}", Path::default().arc(g.middle, g.r, g.from, g.to, false).svg()),
                Piece::Close => write!(out, "Z"),
            };
        }
        out
    }

    /// For tiny-skia, without the streaks and rings.
    pub(super) fn skia(&self) -> Option<tiny_skia::Path> {
        let mut out = tiny_skia::PathBuilder::new();
        for piece in &self.0 {
            match *piece {
                Piece::Move(x, y) => out.move_to(x, y),
                Piece::Line(x, y) => out.line_to(x, y),
                Piece::Curve([a, b, c, d, e, f]) => out.cubic_to(a, b, c, d, e, f),
                Piece::Streak(_) | Piece::Ring(_) => {}
                Piece::Close => out.close(),
            }
        }
        out.finish()
    }

    pub(super) fn streaks(&self) -> impl Iterator<Item = &Streak> {
        self.0.iter().filter_map(|p| if let Piece::Streak(s) = p { Some(s) } else { None })
    }

    pub(super) fn rings(&self) -> impl Iterator<Item = &Ring> {
        self.0.iter().filter_map(|p| if let Piece::Ring(g) = p { Some(g) } else { None })
    }
}
