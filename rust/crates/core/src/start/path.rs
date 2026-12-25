//! Lines and curves both renderers can take.

use std::f32::consts::FRAC_PI_2;
use std::fmt::Write;

#[derive(Clone, Copy, Debug)]
enum Piece {
    Move(f32, f32),
    Line(f32, f32),
    Curve([f32; 6]),
    Close,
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
                Piece::Close => write!(out, "Z"),
            };
        }
        out
    }

    pub(super) fn skia(&self) -> Option<tiny_skia::Path> {
        let mut out = tiny_skia::PathBuilder::with_capacity(self.0.len(), self.0.len() * 2);
        for piece in &self.0 {
            match *piece {
                Piece::Move(x, y) => out.move_to(x, y),
                Piece::Line(x, y) => out.line_to(x, y),
                Piece::Curve([a, b, c, d, e, f]) => out.cubic_to(a, b, c, d, e, f),
                Piece::Close => out.close(),
            }
        }
        out.finish()
    }
}
