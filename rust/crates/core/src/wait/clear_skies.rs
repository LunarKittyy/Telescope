//! Waiting for clear skies: the telescope is set up, the moth sits next to it, and the clouds take their time.

use super::draw::*;
use super::moth::Watcher;
use super::{rgb, scope, Drawing, Screen, Spot, View};
use crate::i18n::n_;
use crate::start::{Path, Shape};

pub const SCREEN: Screen = Screen { id: "clear_skies", name: n_("Clear skies soon"), start: None, pace: 4.0, draw };

/// A cloud with a flat bottom, 2 wide: (where, how large) its heaps are.
const HEAPS: [&[(f32, f32)]; 3] = [
    &[(-0.72, 0.17), (-0.4, 0.3), (0.0, 0.43), (0.4, 0.33), (0.74, 0.18)],
    &[(-0.76, 0.14), (-0.46, 0.24), (-0.12, 0.31), (0.26, 0.45), (0.62, 0.27), (0.82, 0.12)],
    &[(-0.7, 0.2), (-0.3, 0.24), (0.1, 0.2), (0.46, 0.25), (0.78, 0.14)],
];

fn cloud(at: Pose, kind: usize) -> Path {
    // Heaps meet in a dip, so the way along the top goes in and out
    let mut path = Path::default();
    let start = at.at((-1.0, 0.0));
    path.from(start.0, start.1);
    let mut from = (-1.0f32, 0.0f32);
    for (i, (x, r)) in HEAPS[kind].iter().enumerate() {
        let next = HEAPS[kind].get(i + 1);
        let end = next.map_or((1.0, 0.0), |n| ((x + r + n.0 - n.1) / 2.0, -(r.min(n.1)) * 0.78));
        let (a, b, c) = (at.at((from.0 - r * 0.2, -r * 1.62)), at.at((end.0 + r * 0.2, -r * 1.62)), at.at(end));
        path.curve([a.0, a.1, b.0, b.1, c.0, c.1]);
        from = end;
    }
    for [b, c, d] in [[(1.0, 0.05), (0.97, 0.07), (0.92, 0.07)], [(0.3, 0.07), (-0.3, 0.07), (-0.92, 0.07)], [(-0.97, 0.07), (-1.0, 0.05), (-1.0, 0.0)]] {
        let (b, c, d) = (at.at(b), at.at(c), at.at(d));
        path.curve([b.0, b.1, c.0, c.1, d.0, d.1]);
    }
    path.close();
    path
}

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let ((w, h), u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let all = Pose::new(0.0, 0.0, 1.0);
    // Dusk as sheets of paper, one over the other
    d.still(move || {
    let mut back = vec![ground((w, h), rgb(0x3a3566))];
    for (i, (y, colour)) in [(0.16, 0x524682), (0.30, 0x755a97), (0.43, 0xa0719f), (0.55, 0xcb8c9c), (0.66, 0xeaa98f), (0.75, 0xf8cb98)].into_iter().enumerate() {
        let wave = |x: f32| h * y + u * 0.012 * (x * 5.0 + i as f32 * 2.1).sin();
        let mut points: Vec<(f32, f32)> = (0..=10).map(|n| (w * (n as f32 / 10.0 * 2.0 - 0.5), wave(n as f32 / 10.0))).collect();
        points.extend([(w * 1.5, h * 1.6), (-w * 0.5, h * 1.6)]);
        back.push(fill(all.round(&points), rgb(colour)));
    }
    back.push(fill(stars((w, h), 26, 5, (u * 0.0012, u * 0.0036), 0.24), rgb(0xf5ecff).alpha(0.75)));
        back
    });

    // Three rows of clouds: the lower ones are farther off, smaller and slower
    let rows: [(f32, f32, f32, u32, u32, usize); 6] = [
        (0.60, 0.17, 0.0016, 0xf3b79a, 0xe39c93, 2), (0.57, 0.14, 0.0016, 0xf3b79a, 0xe39c93, 0), (0.46, 0.27, 0.0030, 0xd99bab, 0xb77da2, 1),
        (0.43, 0.22, 0.0030, 0xd99bab, 0xb77da2, 0), (0.28, 0.40, 0.0048, 0xb08cc0, 0x8a6bab, 1), (0.23, 0.33, 0.0048, 0xb08cc0, 0x8a6bab, 2),
    ];
    for (i, (y, size, speed, light, low, kind)) in rows.into_iter().enumerate() {
        let room = w + 2.4 * size * u;
        let start = [0.12, 0.72, 0.26, 0.93, 0.56, 0.05][i];
        let x = ((start * room) as f64 + v.now * (speed * u) as f64).rem_euclid(room as f64) as f32 - 1.2 * size * u;
        d.moving(x, 0.5, move |x| {
            let at = Pose::new(x, h * y, size * u);
            let mut out: Vec<Shape> = vec![fill(cloud(at, kind), rgb(low))];
            out.push(fill(cloud(at.part(-0.02, -0.075, 0.9, 0.0), kind), rgb(light)));
            out
        });
    }

    // The hill, and the two on it
    let dark = Light([0.8, 0.62, 0.74]);
    let top = h * 0.5 + u * 0.3;
    let hill = move |lift: f32, bend: f32| all.round(&[(-w * 0.1, top + u * (0.07 - lift)), (w * 0.22, top + u * (0.02 - lift)), (w * 0.5, top - u * lift), (w * 0.78, top + u * (0.035 + bend - lift)), (w * 1.1, top + u * (0.1 - lift)), (w * 1.1, h * 1.2), (-w * 0.1, h * 1.2)]);
    let at = move |x: f32, y: f32, k: f32| Pose::new(w / 2.0 + x * u, top + y * u, k * u);
    let twitch = v.moment_of(11.0, 1.2, 4.0);
    d.moving(twitch, 0.1, move |t| {
        let mut out = vec![fill(hill(0.035, -0.06), rgb(0x6b4a76)), fill(hill(0.0, 0.0), rgb(0x33274a))];
        out.extend(scope::standing(at(0.15, -0.205, 0.105), 42.0, 2.12, dark));
        let moth = Watcher { lean: 5.0, feelers: (-4.0 * t, 9.0 * t), ..Watcher::new(at(-0.125, 0.028, 0.098), dark) };
        out.extend(moth.all());
        // What the last light leaves on the grass
        let mut grass = Path::default();
        for i in 0..if v.words { 0 } else { 60u32 } {
            let x = (chance(i, 1) - 0.5) * 1.5;
            let foot = at(x, 0.045 + 0.09 * chance(i, 2) + 0.05 * x.abs(), 1.0);
            let (a, b) = (foot.at((0.0, 0.0)), foot.at((0.006 * (chance(i, 3) - 0.5), -0.014)));
            grass.from(a.0, a.1).to(b.0, b.1);
        }
        out.push(pen(grass, rgb(0x55406b), u * 0.003));
        out
    });
    d.spot = Some(Spot { middle: (w / 2.0, h * 0.5 + u * 0.42), size: u * 0.072, wide: w * 0.84, tall: u * 0.17, colour: rgb(0xfbdcb8), turn: 0.0, clear: None });
    d
}
