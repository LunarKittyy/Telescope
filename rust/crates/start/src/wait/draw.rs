//! Placing curves: a figure is drawn in its own small numbers and a [`Pose`] puts it on the picture.

use crate::{Colour, Path, Shape};

/// The same number for the same place in the same series every time, 0 to 1.
pub fn chance(i: u32, series: u32) -> f32 {
    let mut x = i.wrapping_mul(0x9e37_79b9) ^ series.wrapping_mul(0x85eb_ca6b) ^ 0x5bd1_e995;
    x = (x ^ (x >> 15)).wrapping_mul(0x2c1b_3c6d);
    x = (x ^ (x >> 12)).wrapping_mul(0x297a_2d39);
    ((x ^ (x >> 15)) & 0xff_ffff) as f32 / 0x100_0000 as f32
}

pub fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Where a figure is, how large, how it is turned and whether it faces the other way.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub x: f32,
    pub y: f32,
    pub k: f32,
    pub turn: f32,
    pub side: f32,
}

type P = (f32, f32);

impl Pose {
    pub fn new(x: f32, y: f32, k: f32) -> Pose {
        Pose { x, y, k, turn: 0.0, side: 1.0 }
    }

    /// Turned by this many degrees, clockwise as it is drawn.
    pub fn turned(self, degrees: f32) -> Pose {
        Pose { turn: self.turn + self.side * degrees.to_radians(), ..self }
    }

    pub fn flipped(self) -> Pose {
        Pose { side: -self.side, ..self }
    }

    /// A part of this figure with its own middle, size and turn.
    pub fn part(&self, x: f32, y: f32, k: f32, degrees: f32) -> Pose {
        let (x, y) = self.at((x, y));
        Pose { x, y, k: self.k * k, ..*self }.turned(degrees)
    }

    pub fn at(&self, (u, v): P) -> P {
        let (sin, cos) = self.turn.sin_cos();
        let u = u * self.side;
        (self.x + self.k * (u * cos - v * sin), self.y + self.k * (u * sin + v * cos))
    }

    /// Straight lines from point to point, closed.
    pub fn poly(&self, points: &[P]) -> Path {
        let mut path = Path::default();
        for (i, p) in points.iter().enumerate() {
            let p = self.at(*p);
            if i == 0 { path.from(p.0, p.1) } else { path.to(p.0, p.1) };
        }
        path.close();
        path
    }

    /// A soft closed outline through the points.
    pub fn round(&self, points: &[P]) -> Path {
        self.through(points, true)
    }

    /// A soft line through the points.
    pub fn line(&self, points: &[P]) -> Path {
        self.through(points, false)
    }

    fn through(&self, points: &[P], closed: bool) -> Path {
        let n = points.len() as i32;
        let get = |i: i32| self.at(points[if closed { i.rem_euclid(n) } else { i.clamp(0, n - 1) } as usize]);
        let mut path = Path::default();
        let first = get(0);
        path.from(first.0, first.1);
        for i in 0..if closed { n } else { n - 1 } {
            let (a, b, c, d) = (get(i - 1), get(i), get(i + 1), get(i + 2));
            path.curve([b.0 + (c.0 - a.0) / 6.0, b.1 + (c.1 - a.1) / 6.0, c.0 - (d.0 - b.0) / 6.0, c.1 - (d.1 - b.1) / 6.0, c.0, c.1]);
        }
        if closed {
            path.close();
        }
        path
    }

    pub fn oval(&self, (x, y): P, rx: f32, ry: f32) -> Path {
        const K: f32 = 0.5523;
        let p = |u: f32, v: f32| self.at((x + u * rx, y + v * ry));
        let mut path = Path::default();
        let a = p(1.0, 0.0);
        path.from(a.0, a.1);
        for [b, c, d] in [[(1.0, K), (K, 1.0), (0.0, 1.0)], [(-K, 1.0), (-1.0, K), (-1.0, 0.0)], [(-1.0, -K), (-K, -1.0), (0.0, -1.0)], [(K, -1.0), (1.0, -K), (1.0, 0.0)]] {
            let (b, c, d) = (p(b.0, b.1), p(c.0, c.1), p(d.0, d.1));
            path.curve([b.0, b.1, c.0, c.1, d.0, d.1]);
        }
        path.close();
        path
    }

    /// A limb between two points, as thick as said at each end.
    pub fn limb(&self, a: P, ra: f32, b: P, rb: f32) -> Path {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let long = dx.hypot(dy).max(1e-4);
        let (ux, uy) = (dx / long, dy / long);
        const K: f32 = 0.5523;
        let p = |c: P, r: f32, along: f32, across: f32| self.at((c.0 + r * (along * ux - across * uy), c.1 + r * (along * uy + across * ux)));
        let mut path = Path::default();
        let start = p(a, ra, 0.0, 1.0);
        path.from(start.0, start.1);
        // Half a circle round each end
        let end = |path: &mut Path, c: P, r: f32, way: f32| {
            for [q, s, t] in [[(way * K, way), (way, way * K), (way, 0.0)], [(way, -way * K), (way * K, -way), (0.0, -way)]] {
                let (q, s, t) = (p(c, r, q.0, -q.1), p(c, r, s.0, -s.1), p(c, r, t.0, -t.1));
                path.curve([q.0, q.1, s.0, s.1, t.0, t.1]);
            }
        };
        end(&mut path, a, ra, -1.0);
        let over = p(b, rb, 0.0, -1.0);
        path.to(over.0, over.1);
        end(&mut path, b, rb, 1.0);
        path.close();
        path
    }

    /// A box with round corners.
    pub fn slab(&self, (x, y): P, (w, h): P, r: f32) -> Path {
        const K: f32 = 0.4477;
        let p = |u: f32, v: f32| self.at((x + u, y + v));
        let mut path = Path::default();
        let a = p(r, 0.0);
        path.from(a.0, a.1);
        for [l, b, c, d] in [[(w - r, 0.0), (w - r * K, 0.0), (w, r * K), (w, r)], [(w, h - r), (w, h - r * K), (w - r * K, h), (w - r, h)],
            [(r, h), (r * K, h), (0.0, h - r * K), (0.0, h - r)], [(0.0, r), (0.0, r * K), (r * K, 0.0), (r, 0.0)]] {
            let (l, b, c, d) = (p(l.0, l.1), p(b.0, b.1), p(c.0, c.1), p(d.0, d.1));
            path.to(l.0, l.1).curve([b.0, b.1, c.0, c.1, d.0, d.1]);
        }
        path.close();
        path
    }

    /// The soft outline through the points with fur on it: `tufts` of them, `long` each, combed towards `comb`.
    pub fn fur(&self, points: &[P], long: f32, tufts: u32, comb: P) -> Path {
        let n = points.len() as i32;
        let get = |i: i32| points[i.rem_euclid(n) as usize];
        let mut line: Vec<P> = Vec::new();
        for i in 0..n {
            let (a, b, c, d) = (get(i - 1), get(i), get(i + 1), get(i + 2));
            for s in 0..16 {
                let t = s as f32 / 16.0;
                let on = |a: f32, b: f32, c: f32, d: f32| {
                    0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * b - a - 3.0 * c + d) * t * t * t)
                };
                line.push((on(a.0, b.0, c.0, d.0), on(a.1, b.1, c.1, d.1)));
            }
        }
        let m = line.len();
        let mut along = vec![0.0f32; m + 1];
        for i in 0..m {
            let (a, b) = (line[i], line[(i + 1) % m]);
            along[i + 1] = along[i] + (b.0 - a.0).hypot(b.1 - a.1);
        }
        let area: f32 = (0..m).map(|i| line[i].0 * line[(i + 1) % m].1 - line[(i + 1) % m].0 * line[i].1).sum();
        let out = if area > 0.0 { 1.0 } else { -1.0 };
        // A place on the outline and the way out from it
        let on = |share: f32| {
            let want = share.rem_euclid(1.0) * along[m];
            let i = along.partition_point(|a| *a <= want).clamp(1, m) - 1;
            let (a, b) = (line[i], line[(i + 1) % m]);
            let step = (along[i + 1] - along[i]).max(1e-5);
            let t = (want - along[i]) / step;
            ((mix(a.0, b.0, t), mix(a.1, b.1, t)), (out * (b.1 - a.1) / step, -out * (b.0 - a.0) / step))
        };
        let mut path = Path::default();
        let start = self.at(on(0.0).0);
        path.from(start.0, start.1);
        for i in 0..tufts {
            let share = |t: f32| (i as f32 + t) / tufts as f32;
            let (a, na) = on(share(0.0));
            let (tip, nt) = on(share(0.5));
            let (b, nb) = on(share(1.0));
            let reach = long * (0.55 + 0.9 * chance(i, tufts));
            let tip = self.at((tip.0 + (nt.0 + comb.0) * reach, tip.1 + (nt.1 + comb.1) * reach));
            let c1 = self.at((a.0 + na.0 * reach * 0.62, a.1 + na.1 * reach * 0.62));
            let c2 = self.at((b.0 + nb.0 * reach * 0.42, b.1 + nb.1 * reach * 0.42));
            let b = self.at(b);
            path.curve([c1.0, c1.1, tip.0, tip.1, tip.0, tip.1]).curve([tip.0, tip.1, c2.0, c2.1, b.0, b.1]);
        }
        path.close();
        path
    }
}

/// The light a figure stands in: every colour of it is seen through this.
#[derive(Clone, Copy, Debug)]
pub struct Light(pub [f32; 3]);

impl Light {
    pub fn on(self, colour: Colour) -> Colour {
        Colour(std::array::from_fn(|i| (colour.0[i] as f32 * self.0[i]).clamp(0.0, 255.0) as u8), colour.1)
    }
}

pub fn fill(path: Path, colour: Colour) -> Shape {
    Shape::filled(path, colour)
}

pub fn pen(path: Path, colour: Colour, width: f32) -> Shape {
    Shape::drawn(path, colour, width)
}

/// Everything, in one colour.
pub fn ground((w, h): P, colour: Colour) -> Shape {
    fill(Pose::new(0.0, 0.0, 1.0).poly(&[(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]), colour)
}

/// A few small stars at once, none on the others' place, in the part of the picture above `down`.
pub fn stars((w, h): P, count: u32, series: u32, size: (f32, f32), down: f32) -> Path {
    let mut path = Path::default();
    let columns = (count as f32 * w / (h * down).max(1.0)).sqrt().ceil().max(1.0);
    let rows = (count as f32 / columns).ceil();
    for i in 0..count {
        let (u, v) = ((i as f32 % columns + chance(i, series)) / columns, ((i as f32 / columns).floor() + chance(i, series + 1)) / rows);
        path.circle((w * u, h * down * v), mix(size.0, size.1, chance(i, series + 2).powi(3)));
    }
    path
}
