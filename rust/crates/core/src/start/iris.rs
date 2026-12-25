//! Iris: the blades of a real one round Telescope's own lens. Every step lets in more light, and the picture opens it all the way.

use super::*;
use crate::i18n::n_;
use std::f32::consts::{PI, TAU};

pub const LOOK: Look = Look { id: "iris", name: n_("Iris"), opens: 0.6, draw, carry: None };

const BLADES: usize = 9;
/// The rings down the barrel: size, how much of it shows at rest and the step that lights it.
const RINGS: [(f32, f32, usize); 4] = [(0.166, 0.42, 4), (0.128, 0.22, 3), (0.092, 0.13, 2), (0.052, 0.05, 1)];

fn draw(m: &Moment) -> Scene {
    let (u, middle, c) = (m.unit(), m.middle(), &m.colours);
    let open = m.open(LOOK.opens);
    let waits = u * m.follow([0.2, 0.088, 0.118, 0.155, 0.155], 6.0) * (1.0 + 0.05 * m.swing());
    let gap = mix(waits, m.corner() * 1.22, ease(part(open, 0.0, 0.95)).powf(1.3));
    let glass = 1.0 - part(open, 0.0, 0.2);
    let white = Colour([255; 3], 1.0);
    let mut shapes = vec![Shape::filled(Path::around(m.size, middle, 0.0), c.accent.over(c.ground, 0.32).alpha(glass))];
    for (i, (size, rest, on)) in RINGS.into_iter().enumerate() {
        let lit = m.follow(std::array::from_fn(|step| f32::from(u8::from(step >= on && on < 4))), 5.0) * (0.9 + 0.08 * m.swing());
        let full = match i {
            _ if c.light => c.accent.over(white, 0.75 - 0.25 * i as f32),
            3 => white.over(c.accent, 0.45),
            2 => c.accent.over(c.ground, 0.8),
            _ => c.accent.over(c.ground, 0.62),
        };
        let mut ring = Path::default();
        ring.circle(middle, u * size);
        shapes.push(Shape { line: Some((c.accent.alpha(0.35 * glass), 1.0, false)), ..Shape::filled(ring, full.over(c.accent.over(c.ground, rest), lit).alpha(glass)) });
    }
    // What the room leaves on the glass
    let mut glints = Path::default();
    glints.circle((middle.0 - u * 0.052, middle.1 - u * 0.058), u * 0.016).circle((middle.0 + u * 0.05, middle.1 + u * 0.056), u * 0.0075);
    shapes.push(Shape::filled(glints, white.alpha(0.2 * glass)));
    for i in 0..BLADES {
        let facing = 0.5 + 0.5 * (i as f32 * TAU / BLADES as f32 + 1.13).cos();
        let edge = if c.edge.1 > 0.0 { c.edge.alpha(0.35 + 0.5 * facing) } else { c.ink.alpha(0.05 + 0.13 * facing) };
        shapes.push(Shape { line: Some((edge, 1.0, false)), ..Shape::filled(blade(i as f32, gap, m), c.card.over(c.ground, 0.12 + 0.6 * facing)) });
    }
    Scene { shapes, text: None }
}

/// What shows of one blade: its inner edge is an arc, and it lies over the next one's back.
fn blade(i: f32, open: f32, m: &Moment) -> Path {
    let (corner, middle, half) = (m.corner(), m.middle(), PI / BLADES as f32);
    let mut out = Path::default();
    if open >= corner {
        return out;
    }
    let (far, r) = (corner * 1.3, corner * 1.35);
    let d = r - open.max(0.0);
    let vertex = (r * r - (d * half.sin()).powi(2)).max(0.0).sqrt() - d * half.cos();
    // How far round its own circle a blade's edge is `dist` from the middle, from where it comes nearest
    let round = |dist: f32| PI - ((dist * dist - d * d - r * r) / (2.0 * d * r)).clamp(-1.0, 1.0).acos();
    let (side, end) = (round(vertex), round(far));
    let angle = |i: f32| i * 2.0 * half + 62f32.to_radians() * (1.0 - open / r);
    let centre = |i: f32| (middle.0 + d * angle(i).cos(), middle.1 + d * angle(i).sin());
    let outer = |i: f32| {
        let (c, t) = (centre(i), angle(i) + PI + end);
        (c.1 + r * t.sin() - middle.1).atan2(c.0 + r * t.cos() - middle.0)
    };
    let (from, mut to) = (outer(i), outer(i - 1.0));
    while to > from {
        to -= TAU;
    }
    out.arc(centre(i), r, angle(i) + PI - side, angle(i) + PI + end, false).arc(middle, far, from, to, true);
    out.arc(centre(i - 1.0), r, angle(i - 1.0) + PI + end, angle(i - 1.0) + PI + side, true).close();
    out
}
