//! Note on the lens: the camera is taped off, as people do, and the note says for how long. It drops off when Iris opens.

use super::draw::*;
use super::{rgb, Drawing, Screen, Spot, View};
use crate::n_;
use crate::{iris, Look, Path, Shape};

pub const SCREEN: Screen = Screen { id: "taped", name: n_("Note on the lens"), start: Some(&Look { draw: |m| super::carried(draw, m), ..iris::LOOK }), pace: 0.0, draw };

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let ((w, h), u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let started = v.started();
    d.group(started.map_or(0, |_| (v.now * 1000.0) as i64), move || v.under(&iris::LOOK));
    let falls = started.map_or(0.0, |t| (t - 0.08).max(0.0));
    if falls > 1.2 {
        return d;
    }
    let down = 2.6 * falls * falls * u;
    let half = if v.words { (w / u * 0.42).min(0.44) } else { 0.31 };
    let sway = if falls > 0.0 { v.now as f32 * 50.0 } else { 0.0 };
    let turn = -3.0;
    d.moving(sway, 0.1, move |_| {
        let note = Pose::new(w / 2.0, h / 2.0 + 0.1 * u + down, u).turned(turn + falls * 26.0);
        let mut out = vec![
            fill(note.part(0.012, 0.016, 1.0, 0.0).slab((-half, -0.2), (2.0 * half, 0.46), 0.004), rgb(0x05070a).alpha(0.4)),
            fill(note.poly(&[(-half, -0.2), (half, -0.2), (half, 0.2), (half - 0.06, 0.26), (-half, 0.26)]), rgb(0xf4ead2)),
            fill(note.poly(&[(half, 0.2), (half - 0.06, 0.26), (half - 0.052, 0.208)]), rgb(0xd4c5a2)),
        ];
        out.extend(doodle(note.part(0.0, if v.words { -0.045 } else { 0.045 }, if v.words { 0.07 } else { 0.102 }, 0.0)));
        // Tape
        for (x, turn) in [(-half + 0.03, -42.0), (half - 0.03, 40.0)] {
            out.push(fill(note.part(x, -0.185, 1.0, turn).slab((-0.085, -0.026), (0.17, 0.052), 0.0), rgb(0xb9adf2).alpha(0.82)));
        }
        out
    });
    d.spot = Some(Spot { middle: (w / 2.0 + 0.006 * u, h / 2.0 + 0.262 * u), size: u * 0.078, wide: 2.0 * half * u * 0.86, tall: u * 0.17, colour: rgb(0x3b3158), turn, clear: None });
    d
}

/// The moth asleep, as somebody draws it with a pen in a hurry.
fn doodle(at: Pose) -> Vec<Shape> {
    let ink = rgb(0x3b3158);
    let mut out = Vec::new();
    let mut pens = |path: Path, wide: f32| out.push(pen(path, ink, wide * at.k));
    pens(at.line(&[(-0.62, 0.62), (-1.0, 0.1), (-0.72, -0.62), (0.02, -0.88), (0.74, -0.6), (1.0, 0.08), (0.62, 0.64), (0.0, 0.8), (-0.6, 0.6)]), 0.075);
    for side in [-1.0f32, 1.0] {
        let at = if side < 0.0 { at.flipped() } else { at };
        pens(at.line(&[(0.22, 0.02), (0.4, 0.14), (0.6, 0.04)]), 0.075);
        pens(at.line(&[(0.36, -0.82), (0.62, -1.3), (1.12, -1.62)]), 0.07);
        for (a, b) in [((0.5, -1.05), (0.82, -1.02)), ((0.5, -1.08), (0.4, -1.36)), ((0.7, -1.33), (1.02, -1.24)), ((0.7, -1.36), (0.68, -1.64)), ((0.9, -1.5), (1.2, -1.4)), ((0.92, -1.52), (0.96, -1.78))] {
            pens(at.line(&[a, b]), 0.055);
        }
        pens(at.line(&[(0.98, 0.3), (1.7, -0.3), (2.5, -0.35), (2.55, 0.35), (1.95, 0.92), (1.1, 0.95), (0.72, 0.7)]), 0.075);
        pens(at.oval((1.85, 0.2), 0.2, 0.2), 0.065);
    }
    pens(at.line(&[(-0.13, 0.36), (-0.06, 0.42), (0.0, 0.37), (0.06, 0.42), (0.13, 0.36)]), 0.06);
    out
}
