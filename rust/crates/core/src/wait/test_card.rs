//! Test card: what television showed when there was nothing on, with the moth and its game of noughts and crosses.

use super::draw::*;
use super::moth::{Eyes, Moth};
use super::{rgb, Drawing, Screen, Spot, View};
use crate::i18n::n_;
use crate::start::{Path, Shape};

pub const SCREEN: Screen = Screen { id: "test_card", name: n_("Test card"), start: None, pace: 5.0, draw };

const BARS: [u32; 7] = [0xeef0f4, 0xf0c063, 0x5cc7c0, 0x7dbb6a, 0xaa9cf5, 0xe0726c, 0x5b83d6];

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let ((w, h), u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let (cx, cy) = (w / 2.0, h / 2.0);
    let all = Pose::new(0.0, 0.0, 1.0);
    let boxed = move |x: f32, y: f32, bw: f32, bh: f32, hex: u32| fill(all.poly(&[(x, y), (x + bw, y), (x + bw, y + bh), (x, y + bh)]), rgb(hex));
    let cell = u / 12.0;
    let r = cell * 5.0;
    let ring = Pose::new(cx, cy, r);
    d.still(move || {
    let mut back = vec![ground((w, h), rgb(0x3b3f4b))];
    let mut lines = Path::default();
    for i in -20..=20 {
        let at = (i as f32) * cell;
        lines.from(cx + at, 0.0).to(cx + at, h).from(0.0, cy + at).to(w, cy + at);
    }
    back.push(pen(lines, rgb(0x6a6f7e), (u * 0.0028).max(1.0)));
    // The edge of the picture, so anyone can see whether all of it arrives
    let mut edge = Path::default();
    let long = cell;
    for i in 0..((w / long) as i32 + 1) {
        for (y, off) in [(0.0, 0), (h - cell / 3.0, 1)] {
            if (i + off) % 2 == 0 {
                edge.from(i as f32 * long, y).to((i + 1) as f32 * long, y).to((i + 1) as f32 * long, y + cell / 3.0).to(i as f32 * long, y + cell / 3.0).close();
            }
        }
    }
    back.push(fill(edge, rgb(0xeef0f4)));
    let wide = w > h * 1.05;
    // Colours beside the circle, or above and below it in an upright picture
    if wide {
        let bw = cell * 1.0;
        for (side, order) in [(-1.0f32, false), (1.0, true)] {
            for (i, hex) in BARS.iter().enumerate() {
                let i = if order { BARS.len() - 1 - i } else { i };
                let x = if side < 0.0 { cx - cell * 7.0 } else { cx + cell * 6.0 };
                back.push(boxed(x, cy + (i as f32 - 3.5) * cell, bw, cell, *hex));
            }
        }
    } else {
        for (i, hex) in BARS.iter().enumerate() {
            back.push(boxed(cx + (i as f32 - 3.5) * cell, cy - cell * 7.0, cell, cell, *hex));
        }
    }
    back.push(fill(ring.oval((0.0, 0.0), 1.02, 1.02), rgb(0xeef0f4)));
    back.push(fill(ring.oval((0.0, 0.0), 1.0, 1.0), rgb(0xa893c8)));
    // The board
    let board = ring.part(0.42, -0.08, 0.36, 5.0);
    back.push(fill(board.slab((-1.0, -1.05), (2.0, 2.1), 0.08), rgb(0xc08f5a)));
    back.push(fill(board.slab((-0.87, -0.92), (1.74, 1.84), 0.03), rgb(0x2f4a44)));
    let chalk = rgb(0xeef3ea);
    let mut chalks = Path::default();
    for a in [-0.27f32, 0.27] {
        for (p, q) in [((a, -0.76), (a, 0.76)), ((-0.76, a), (0.76, a))] {
            let (p, q) = (board.at(p), board.at(q));
            chalks.from(p.0, p.1).to(q.0, q.1);
        }
    }
    for (x, y) in [(-0.54f32, -0.54f32), (0.0, 0.0), (0.54, -0.54)] {
        for s in [-1.0, 1.0] {
            let (p, q) = (board.at((x - 0.15, y - 0.15 * s)), board.at((x + 0.15, y + 0.15 * s)));
            chalks.from(p.0, p.1).to(q.0, q.1);
        }
    }
    back.push(pen(chalks, chalk, 0.022 * r));
    for (x, y) in [(0.0, -0.54), (-0.54, 0.54)] {
        back.push(pen(board.oval((x, y), 0.17, 0.17), rgb(0xf0c063), 0.022 * r));
    }
        back
    });

    let blink = v.moment_of(7.0, 0.7, 2.0);
    d.moving(blink, 0.34, move |b| {
        let eyes = if b > 0.9 { Eyes::Shut } else { Eyes::Open((0.25, 0.1), b) };
        let moth = Moth { eyes, wings: (36.0, 48.0), paws: ((-0.95, 1.9), (1.22, 1.2)), lean: -3.0, ..Moth::new(ring.part(-0.3, -0.04, 0.215, 0.0)) };
        let mut out: Vec<Shape> = moth.all();
        // Its chalk
        out.push(fill(moth.at.part(1.38, 1.02, 1.0, -35.0).slab((-0.07, -0.42), (0.14, 0.5), 0.04), rgb(0xffffff)));
        out
    });
    // The name of the station: today's words, or the app's
    let plate = Pose::new(cx, cy + r * 0.86, 1.0);
    let half = if v.words { (w * 0.42).min(cell * 6.0) } else { cell * 3.0 };
    d.still(move || vec![fill(plate.slab((-half, -cell * 0.62), (2.0 * half, cell * 1.24), 0.0), rgb(0x0f1216))]);
    d.name = "TELESCOPE";
    d.spot = Some(Spot { middle: (plate.x, plate.y), size: cell * 0.86, wide: 2.0 * half * 0.92, tall: cell * 1.24, colour: rgb(0xeef0f4), turn: 0.0, clear: None });
    d
}
