//! Camp: a long night out on the hill of Star trails, with a tent that is still lit.

use super::draw::*;
use super::moth::Watcher;
use super::{rgb, scope, Drawing, Screen, Spot, View};
use crate::n_;
use crate::{star_trails, Look, Path, Shape};

pub const SCREEN: Screen = Screen { id: "camp", name: n_("Camp"), start: Some(&Look { draw: |m| super::carried(draw, m), ..star_trails::LOOK }), pace: 4.0, draw };

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let (size, u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let started = v.started();
    // The two on the hill are drawn here, in the light of the tent
    d.group(started.map_or(0, |_| (v.now * 1000.0) as i64), move || {
        let mut sky = v.under(&star_trails::LOOK);
        sky.truncate(sky.len() - 2);
        sky
    });
    // The hill sinks as the picture opens, and what is on it with it
    let sunk = ease(v.moment().open(0.6) / 0.6) * u * 0.46;
    let glow = if started.is_some() { v.now as f32 * 50.0 } else { v.swing(7.0, 0.0) };
    let twitch = v.moment_of(12.0, 1.4, 5.0);
    let still = started.is_some();
    // Closer together in an upright picture
    let close = (size.0 / u / 1.25).min(1.0);
    let at = move |x: f32, y: f32, k: f32| Pose::new(size.0 * 0.5 + x * u * close, size.1 + sunk + y * u, k * u);
    d.moving(if still { glow } else { twitch }, 0.1, move |t| {
        let t = if still { 0.0 } else { t };
        let night = Light([0.76, 0.67, 0.78]);
        let mut out = scope::standing(at(-0.385, -0.338, 0.078), 34.0, 2.3, night);
        out.extend(Watcher { lean: 5.0, feelers: (0.0, 8.0 * t), ..Watcher::new(at(-0.17, -0.147, 0.056), night) }.all());
        out
    });
    d.moving(if still { glow } else { 0.0 }, 0.2, move |_| {
        let mut out = vec![pines(size, u, sunk)];
        out.extend(v.under(&star_trails::LOOK).pop());
        out
    });
    d.moving(glow, 0.2, move |g| tent(at(0.27, -0.062, 1.0), if still { 0.0 } else { g }));
    d.spot = Some(Spot { middle: (size.0 / 2.0, size.1 * 0.5 - 0.37 * u), size: u * 0.075, wide: size.0 * 0.84, tall: u * 0.17, colour: rgb(0xf0e4d0), turn: 0.0, clear: Some(crate::Colours::default().ground) });
    d
}

/// Trees at both ends of the hill.
fn pines((w, h): (f32, f32), u: f32, sunk: f32) -> Shape {
    let mut path = Vec::new();
    let wide = w > 1.5 * u;
    for i in if wide { 0 } else { 4 }..9u32 {
        let from = if i < 4 { 0.035 * w - 0.02 * u + i as f32 * 0.048 * u } else { w * 1.01 - (i - 4) as f32 * 0.052 * u };
        let foot = Pose::new(from, h + sunk - if i < 4 { 0.12 } else { 0.05 } * u, u * (0.17 + 0.09 * chance(i, 81)));
        path.push((from, foot));
    }
    let mut points = Path::default();
    for (_, at) in path {
        let tree = [(0.0, -1.0), (0.1, -0.76), (0.055, -0.77), (0.16, -0.52), (0.085, -0.53), (0.21, -0.25), (0.11, -0.26), (0.26, 0.05), (-0.26, 0.05), (-0.11, -0.26), (-0.21, -0.25), (-0.085, -0.53), (-0.16, -0.52), (-0.055, -0.77), (-0.1, -0.76)];
        for (i, p) in tree.into_iter().enumerate() {
            let p = at.at(p);
            if i == 0 { points.from(p.0, p.1) } else { points.to(p.0, p.1) };
        }
        points.close();
    }
    // The dark between them
    for (from, to, tall) in [(-0.05 * w, if wide { 0.035 * w + 0.17 * u } else { -0.04 * w }, 0.19), (w * 1.02 - 0.24 * u, w * 1.05, 0.125)] {
        points.from(from, h + sunk).to(from, h + sunk - tall * 0.8 * u).to(from + 0.03 * u, h + sunk - tall * u).to(to - 0.03 * u, h + sunk - tall * u).to(to, h + sunk - tall * 0.8 * u).to(to, h + sunk).close();
    }
    fill(points, rgb(0x191e26))
}

/// Seen a little from the side, with its door not quite closed.
fn tent(at: Pose, g: f32) -> Vec<Shape> {
    let mut out = Vec::new();
    for (wide, a) in [(0.33, 0.05), (0.25, 0.07), (0.17, 0.10)] {
        out.push(fill(at.oval((0.02, 0.006), wide * (1.0 + 0.015 * g), wide * 0.12), rgb(0xf2a65a).alpha(a)));
    }
    let glow = |hex: u32, low: u32| rgb(hex).over(rgb(low), 0.93 + 0.07 * g);
    // Ropes
    let mut ropes = Path::default();
    for (a, b) in [((-0.02, -0.165), (-0.185, 0.008)), ((0.17, -0.142), (0.29, 0.0))] {
        let (a, b) = (at.at(a), at.at(b));
        ropes.from(a.0, a.1).to(b.0, b.1);
    }
    out.push(pen(ropes, rgb(0x8d6a48).alpha(0.7), 0.0022 * at.k));
    out.push(fill(at.poly(&[(-0.02, -0.17), (0.17, -0.145), (0.235, -0.006), (0.085, 0.008)]), glow(0xc87a3c, 0x9a5a2c)));
    out.push(fill(at.poly(&[(-0.02, -0.17), (0.17, -0.145), (0.182, -0.12), (0.0, -0.137)]), glow(0xdb9450, 0xa8683a)));
    out.push(fill(at.poly(&[(-0.02, -0.17), (0.085, 0.008), (-0.13, 0.008)]), glow(0xf0ad5c, 0xc07c3c)));
    out.push(fill(at.poly(&[(-0.02, -0.15), (0.03, 0.008), (-0.062, 0.008)]), glow(0xffe3a4, 0xe8ba70)));
    // The flap, turned back
    out.push(fill(at.poly(&[(-0.02, -0.15), (0.03, 0.008), (0.056, 0.008), (0.012, -0.075)]), glow(0xd88f48, 0xa8683a)));
    out
}
