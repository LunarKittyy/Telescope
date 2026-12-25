//! Constellation: a star atlas' moth, only just there until its lines are drawn, a third for each step. Then the view goes through its stars.

use super::*;
use crate::i18n::n_;
use std::f32::consts::PI;

pub const LOOK: Look = Look { id: "constellation", name: n_("Constellation"), opens: 0.65, draw, carry: None };

/// The moth as a constellation: where each star is (the figure is about 2 wide), how bright (0 the brightest).
const MOTH: [(f32, f32, i32); 19] = [
    (0.0, -0.42, 0), (0.0, -0.14, 1), (0.0, 0.47, 1),
    (-0.17, -0.70, 2), (-0.42, -0.86, 1), (0.17, -0.70, 2), (0.42, -0.86, 1),
    (-0.50, -0.62, 2), (-1.06, -0.56, 0), (-0.87, -0.06, 2), (-0.40, 0.04, 1),
    (0.50, -0.62, 2), (1.06, -0.56, 0), (0.87, -0.06, 2), (0.40, 0.04, 1),
    (-0.74, 0.36, 1), (-0.45, 0.99, 2), (0.74, 0.36, 1), (0.45, 0.99, 2),
];
/// The lines, by the step that draws them: body and feelers, upper wings, lower wings.
const FIGURE: [&[(usize, usize)]; 3] = [
    &[(2, 1), (1, 0), (0, 3), (0, 5), (3, 4), (5, 6)],
    &[(1, 7), (1, 11), (7, 8), (11, 12), (8, 9), (12, 13), (9, 10), (13, 14), (10, 1), (14, 1)],
    &[(10, 15), (14, 17), (15, 16), (17, 18), (16, 2), (18, 2)],
];
/// The moth as an old star atlas draws it over its stars, right half only: curves of eight numbers each, by the step they come with.
const DRAWN: [&[[f32; 8]]; 3] = [
    &[[0.06, -0.50, 0.10, -0.66, 0.22, -0.80, 0.42, -0.86], [0.0, -0.52, 0.12, -0.52, 0.13, -0.36, 0.04, -0.32], [0.04, -0.32, 0.17, -0.27, 0.16, -0.04, 0.09, 0.03],
      [0.09, 0.03, 0.12, 0.22, 0.08, 0.38, 0.0, 0.47], [0.0, 0.10, 0.05, 0.10, 0.08, 0.09, 0.10, 0.07], [0.0, 0.21, 0.05, 0.21, 0.08, 0.20, 0.105, 0.18], [0.0, 0.32, 0.04, 0.32, 0.07, 0.31, 0.09, 0.29]],
    &[[0.10, -0.29, 0.26, -0.56, 0.72, -0.76, 1.06, -0.56], [1.06, -0.56, 1.05, -0.38, 0.93, -0.24, 0.87, -0.06], [0.87, -0.06, 0.66, 0.04, 0.36, 0.08, 0.12, -0.02],
      [0.94, -0.53, 0.92, -0.38, 0.82, -0.24, 0.77, -0.07], [0.12, -0.24, 0.34, -0.42, 0.62, -0.52, 0.94, -0.53]],
    &[[0.40, 0.04, 0.58, 0.05, 0.72, 0.14, 0.74, 0.36], [0.74, 0.36, 0.66, 0.60, 0.50, 0.66, 0.45, 0.99], [0.45, 0.99, 0.32, 0.88, 0.32, 0.52, 0.10, 0.26],
      [0.62, 0.32, 0.56, 0.50, 0.44, 0.54, 0.40, 0.72]],
];
/// The eyespots on its wings: step, place, size.
const SPOTS: [(i32, f32, f32, f32); 4] = [(1, 0.56, -0.29, 0.085), (1, 0.56, -0.29, 0.04), (2, 0.47, 0.29, 0.07), (2, 0.47, 0.29, 0.03)];


/// The figure on the stage: a point of it, tilted a little as nothing in the sky is upright.
struct Place {
    middle: (f32, f32),
    k: f32,
}

impl Place {
    fn at(&self, (u, v): (f32, f32)) -> (f32, f32) {
        let (sin, cos) = (-9f32).to_radians().sin_cos();
        (self.middle.0 + self.k * (u * cos - v * sin), self.middle.1 + self.k * (u * sin + v * cos))
    }
}

fn draw(m: &Moment) -> Scene {
    let (c, open) = (&m.colours, m.open(LOOK.opens));
    let zoom = 1.0 + 2.4 * open.powf(1.6);
    let k = m.unit() * 0.33;
    let place = Place { middle: m.middle(), k: k * zoom };
    let stays = 1.0 - part(open, 0.2, 0.75);
    let pen = (m.unit() / 560.0).max(1.0);
    let mut shapes = vec![Shape::filled(Path::around(m.size, m.middle(), 0.0), c.ground.alpha(1.0 - ease(part(open, 0.02, 0.72))))];
    for i in 0..3 {
        shapes.push(Shape::filled(field(m, i, zoom), c.ink.alpha((0.5 - 0.14 * i as f32) * stays)));
    }
    let gap = 0.07 * k;
    for i in 0..3 {
        let drawn = m.follow(std::array::from_fn(|step| f32::from(u8::from(step > i))), 7.0);
        shapes.push(Shape::drawn(art(i, &place), c.ink.alpha((0.13 + 0.17 * part(drawn, 0.4, 1.0)) * stays), pen));
        shapes.push(Shape::drawn(lines(i, &place, 1.0, gap), c.ink.alpha(0.1 * stays), pen));
        shapes.push(Shape::drawn(lines(i, &place, drawn, gap), c.accent.alpha(stays), 1.5 * pen));
    }
    let lit = m.follow([0.0, 1.0, 1.0, 1.0, 1.0], 6.0);
    for (i, size) in [0.026, 0.018, 0.013].into_iter().enumerate() {
        let mut path = Path::default();
        MOTH.iter().filter(|s| s.2 == i as i32).for_each(|s| _ = path.circle(place.at((s.0, s.1)), k * size * zoom.sqrt()));
        shapes.push(Shape::filled(path, c.ink.alpha(((0.8 - 0.13 * i as f32) + 0.2 * lit + 0.12 * m.swing()) * stays)));
    }
    Scene { shapes, text: None }
}

/// Small stars over the whole stage, going apart from its middle as `zoom` grows.
fn field(m: &Moment, group: u32, zoom: f32) -> Path {
    const COUNT: f32 = 84.0;
    let (w, h) = m.size;
    // Each its own cell of a loose grid, so there are no clumps and no holes
    let columns = (COUNT * w / h.max(1.0)).sqrt().ceil().max(1.0);
    let rows = (COUNT / columns).ceil();
    let mut path = Path::default();
    for i in (0..COUNT as u32).filter(|i| i % 3 == group) {
        let (u, v) = ((i as f32 % columns + chance(i, 3)) / columns, ((i as f32 / columns).floor() + chance(i, 4)) / rows);
        // What is nearer goes by faster
        let near = 1.0 + (zoom - 1.0) * (0.35 + 1.1 * chance(i, 5));
        let size = (0.7 + 0.25 * group as f32) * (m.unit() / 420.0).max(0.8);
        path.circle((w * (0.5 + (u - 0.5) * near), h * (0.5 + (v - 0.5) * near)), size * (0.6 + 0.7 * chance(i, 6).powi(2)) * near.sqrt());
    }
    path
}

fn art(part: usize, place: &Place) -> Path {
    let mut path = Path::default();
    for side in [-1.0, 1.0] {
        let p = |u: f32, v: f32| place.at((side * u, v));
        for c in DRAWN[part] {
            let (a, b, d, e) = (p(c[0], c[1]), p(c[2], c[3]), p(c[4], c[5]), p(c[6], c[7]));
            path.from(a.0, a.1).curve([b.0, b.1, d.0, d.1, e.0, e.1]);
        }
        SPOTS.iter().filter(|s| s.0 == part as i32).for_each(|(_, u, v, r)| _ = path.circle(p(*u, *v), r * place.k));
        // A moth's feelers are feathers: barbs along both sides, shorter towards the ends
        for i in 1..(if part == 0 { 17 } else { 0 }) {
            let (t, c) = (i as f32 / 17.0, DRAWN[0][0]);
            let s = 1.0 - t;
            let on = |n: usize| s * s * s * c[n] + 3.0 * s * s * t * c[n + 2] + 3.0 * s * t * t * c[n + 4] + t * t * t * c[n + 6];
            let along = |n: usize| s * s * (c[n + 2] - c[n]) + 2.0 * s * t * (c[n + 4] - c[n + 2]) + t * t * (c[n + 6] - c[n + 4]);
            let ((x, y), (dx, dy)) = ((on(0), on(1)), (along(0), along(1)));
            let long = 0.085 * (PI * t.powf(0.8)).sin() / dx.hypot(dy);
            for across in [-1.0, 1.0] {
                let (a, b) = (p(x, y), p(x + long * (0.55 * dx - across * dy), y + long * (0.55 * dy + across * dx)));
                path.from(a.0, a.1).to(b.0, b.1);
            }
        }
    }
    path
}

/// One step's lines, `drawn` of the way along (one after another, a pair of wings at a time), each ending a little short of its stars.
fn lines(part: usize, place: &Place, drawn: f32, gap: f32) -> Path {
    let mut path = Path::default();
    let steps = FIGURE[part].len().div_ceil(2) as f32;
    for (i, (from, to)) in FIGURE[part].iter().enumerate() {
        let t = (drawn * steps - (i / 2) as f32).clamp(0.0, 1.0);
        let (a, b) = (place.at((MOTH[*from].0, MOTH[*from].1)), place.at((MOTH[*to].0, MOTH[*to].1)));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let long = dx.hypot(dy);
        if t > 0.0 && long > 2.0 * gap {
            let (ux, uy, reach) = (dx / long, dy / long, gap + (long - 2.0 * gap) * t);
            path.from(a.0 + ux * gap, a.1 + uy * gap).to(a.0 + ux * reach, a.1 + uy * reach);
        }
    }
    path
}
