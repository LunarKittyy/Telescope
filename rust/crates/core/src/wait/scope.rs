//! The telescope: a violet tube on three legs. It turns on its mount, which is where it is placed; its tube is 3.6 long.

use super::draw::{fill, pen, Light, Pose};
use super::rgb;
use crate::start::Shape;

const TUBE: u32 = 0x9d8fe8;
const TUBE_LOW: u32 = 0x7365bd;
const TUBE_HIGH: u32 = 0xc3b8fa;
const DARK: u32 = 0x2b2740;
const BRASS: u32 = 0xe0b57a;
const LEG: u32 = 0x8a6a4c;
const LEG_LOW: u32 = 0x664b35;

/// The tube alone, along x, looking to the right.
pub fn tube(at: Pose, l: Light) -> Vec<Shape> {
    let c = |hex| l.on(rgb(hex));
    vec![
        fill(at.slab((-2.35, -0.1), (0.42, 0.2), 0.04), c(DARK)),
        fill(at.slab((-2.52, -0.15), (0.24, 0.3), 0.06), c(DARK)),
        fill(at.slab((-2.0, -0.17), (0.5, 0.34), 0.05), c(BRASS)),
        fill(at.slab((-1.6, -0.3), (2.6, 0.6), 0.06), c(TUBE)),
        fill(at.slab((-1.6, 0.08), (2.6, 0.22), 0.06), c(TUBE_LOW)),
        fill(at.slab((-1.45, -0.22), (2.3, 0.07), 0.035), c(TUBE_HIGH)),
        fill(at.slab((-1.66, -0.34), (0.2, 0.68), 0.05), c(DARK)),
        fill(at.slab((0.9, -0.39), (0.86, 0.78), 0.07), c(TUBE)),
        fill(at.slab((0.9, 0.12), (0.86, 0.27), 0.07), c(TUBE_LOW)),
        fill(at.slab((1.0, -0.31), (0.6, 0.07), 0.035), c(TUBE_HIGH)),
        fill(at.slab((0.84, -0.42), (0.14, 0.84), 0.05), c(BRASS)),
        fill(at.slab((1.68, -0.43), (0.14, 0.86), 0.05), c(DARK)),
    ]
}

/// The small one on its back to find things with.
fn finder(at: Pose, l: Light) -> Vec<Shape> {
    let c = |hex| l.on(rgb(hex));
    vec![
        fill(at.slab((-0.95, -0.62), (0.95, 0.17), 0.06), c(DARK)),
        fill(at.slab((-0.78, -0.48), (0.09, 0.2), 0.02), c(DARK)),
        fill(at.slab((-0.2, -0.48), (0.09, 0.2), 0.02), c(DARK)),
    ]
}

/// The tube turned up by this many degrees, on legs that reach `down`.
pub fn standing(at: Pose, up: f32, down: f32, l: Light) -> Vec<Shape> {
    let c = |hex| l.on(rgb(hex));
    let leg = |x: f32, hex: u32, wide: f32| fill(at.poly(&[(-wide, 0.5), (wide, 0.5), (x + wide * 0.62, down), (x - wide * 0.62, down)]), c(hex));
    let mut out = vec![
        leg(0.12, LEG_LOW, 0.1), leg(-1.15, LEG, 0.11), leg(1.15, LEG, 0.11),
        pen(at.line(&[(-0.62, 0.5 + (down - 0.5) * 0.52), (0.62, 0.5 + (down - 0.5) * 0.52)]), c(LEG_LOW), 0.07 * at.k),
        fill(at.slab((-0.26, 0.2), (0.52, 0.42), 0.08), c(DARK)),
    ];
    out.extend(finder(at.turned(-up), l));
    out.extend(tube(at.turned(-up), l));
    out.push(fill(at.oval((0.0, 0.0), 0.2, 0.2), c(BRASS)));
    out.push(fill(at.oval((0.0, 0.0), 0.09, 0.09), c(DARK)));
    out
}
