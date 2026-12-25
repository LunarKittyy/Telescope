//! First light: the Pleiades in an eyepiece, out of focus. Every step turns the focus, and the picture comes into it as the circle opens.

mod focus;

use super::path::Ring;
use super::*;
use crate::i18n::n_;
use std::f32::consts::{FRAC_PI_2, TAU};

pub const LOOK: Look = Look { id: "first_light", name: n_("First light"), opens: 0.7, draw, carry: Some(|| Box::new(focus::Focus::default())) };

/// Where each star is and how bright.
const STARS: [(f32, f32, f32); 9] = [
    (-0.11, 0.10, 1.0), (-0.52, 0.16, 0.72), (0.52, 0.09, 0.7), (0.29, -0.18, 0.64), (0.17, 0.27, 0.55), (0.44, -0.29, 0.5),
    (-0.52, 0.07, 0.24), (0.54, -0.10, 0.18), (0.27, -0.39, 0.12),
];

fn draw(m: &Moment) -> Scene {
    let (middle, c, open) = (m.middle(), &m.colours, m.open(LOOK.opens));
    let field = m.unit() * 0.37;
    let r = mix(field, m.corner() * 1.03, ease(part(open, 0.05, 0.95)));
    let blur = m.follow([1.0, 0.62, 0.3, 0.022, 0.0], 6.0) * (1.0 + 0.09 * m.swing());
    let (size, sky, marks) = (field / 170.0, 1.0 - part(open, 0.0, 0.3), 1.0 - part(open, 0.05, 0.55));
    let light = c.ink.over(c.accent, 0.5);
    let far = part(blur, 0.0, 0.35);
    let mut dusk = Path::default();
    dusk.circle(middle, r);
    // The two meet on one edge, which would show a hair of what lies under them
    let shut = Shape::filled(Path::around(m.size, middle, 0.0), c.ground.alpha(if open > 0.0 { 0.0 } else { 1.0 }));
    let mut shapes = vec![shut, Shape::filled(dusk.clone(), c.accent.over(c.ground, 0.07).alpha(sky))];
    let (mut rings, mut rims, mut spikes): ([Path; 3], [Path; 3], Path) = Default::default();
    for (i, (x, y, b)) in STARS.into_iter().enumerate() {
        let at = (middle.0 + x * field * 1.12, middle.1 + (y + 0.02) * field * 1.12);
        let disc = (1.1 + 2.3 * b) * size + blur * field * 0.31;
        // Out of focus it is a stack of fine rings, as light bends round the telescope's own edge, and they close up into the point
        if blur > 0.03 {
            (0..8).for_each(|n| rings[i / 3].ring(Ring::whole(at, disc * mix(0.26, 0.93, (n as f32 / 7.0).powf(0.8)))));
            rims[i / 3].ring(Ring::whole(at, disc));
        }
        // What a telescope's own frame puts on a bright star once it's sharp
        if b > 0.45 && blur < 0.22 {
            let long = b * 17.0 * size * (1.0 - part(blur, 0.02, 0.22));
            spikes.from(at.0 - long, at.1).to(at.0 + long, at.1).from(at.0, at.1 - long).to(at.0, at.1 + long);
        }
        let mut path = Path::default();
        path.circle(at, disc);
        shapes.push(Shape::filled(path, light.alpha((0.03 + 0.05 * b + (0.55 + 0.5 * b) * (1.0 - (blur * 1.02).min(1.0)).powi(9)) * sky)));
    }
    for ((ring, rim), b) in rings.into_iter().zip(rims).zip([0.8, 0.56, 0.18]) {
        shapes.push(Shape::drawn(ring, light.alpha((0.09 + 0.26 * b) * far * sky), size.max(0.8)));
        shapes.push(Shape::drawn(rim, light.alpha((0.16 + 0.5 * b) * far * sky), 1.5 * size.max(0.8)));
    }
    shapes.push(Shape::drawn(spikes, light.alpha(0.5 * (1.0 - part(blur, 0.02, 0.22)) * sky), size.max(0.8)));
    shapes.push(Shape::filled(Path::around(m.size, middle, r), c.ground));
    // The scale round the focus ring
    let turn = -FRAC_PI_2 + (1.0 - blur) * 1.75;
    let (mut minor, mut major) = (Path::default(), Path::default());
    for i in 0..120 {
        let (sin, cos) = (turn + i as f32 * TAU / 120.0).sin_cos();
        let (path, to) = if i % 10 == 0 { (&mut major, r + 20.0 * size) } else { (&mut minor, r + 15.0 * size) };
        path.from(middle.0 + (r + 9.0 * size) * cos, middle.1 + (r + 9.0 * size) * sin).to(middle.0 + to * cos, middle.1 + to * sin);
    }
    let mut mark = Path::default();
    mark.from(middle.0, middle.1 - r - 25.0 * size).to(middle.0, middle.1 - r - 34.0 * size);
    let pen = size.max(0.8);
    shapes.extend([
        Shape::drawn(dusk, c.ink.alpha(0.34 * marks), pen), Shape::drawn(minor, c.ink.alpha(0.2 * marks), pen), Shape::drawn(major, c.ink.alpha(0.5 * marks), pen),
        Shape::drawn(mark, c.accent.alpha(marks), 2.0 * pen),
    ]);
    Scene { shapes, text: None }
}
