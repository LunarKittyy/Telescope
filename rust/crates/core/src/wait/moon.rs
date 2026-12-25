//! Tonight's moon: the moon as it really is today, behind a branch with the moth on it. Thin clouds go by.

use super::draw::*;
use super::moth::Watcher;
use super::{rgb, Drawing, Screen, Spot, View};
use crate::i18n::n_;
use crate::start::{Path, Shape};
use std::f32::consts::{FRAC_PI_2, TAU};

pub const SCREEN: Screen = Screen { id: "moon", name: n_("Tonight's moon"), start: None, pace: 4.0, draw };

/// The dark seas: soft outlines on a moon of size 1.
const SEAS: [&[(f32, f32)]; 6] = [
    &[(-0.62, -0.42), (-0.35, -0.62), (-0.08, -0.52), (-0.12, -0.24), (-0.38, -0.16), (-0.6, -0.2)],
    &[(0.06, -0.5), (0.3, -0.56), (0.42, -0.36), (0.28, -0.2), (0.08, -0.26)],
    &[(0.24, -0.16), (0.52, -0.22), (0.66, -0.02), (0.5, 0.18), (0.3, 0.12)],
    &[(0.68, -0.36), (0.82, -0.3), (0.84, -0.14), (0.7, -0.14)],
    &[(-0.86, -0.1), (-0.66, -0.12), (-0.5, 0.1), (-0.6, 0.34), (-0.8, 0.24)],
    &[(-0.42, 0.22), (-0.16, 0.16), (-0.04, 0.34), (-0.24, 0.48), (-0.42, 0.42)],
];
const CRATERS: [(f32, f32, f32); 7] = [(-0.12, 0.7, 0.075), (0.3, 0.52, 0.05), (0.52, 0.5, 0.035), (-0.42, 0.68, 0.04), (0.1, 0.42, 0.03), (-0.28, -0.02, 0.05), (0.02, -0.76, 0.035)];

/// The part of the disc that is dark on this day.
fn shadow(at: Pose, day: f32) -> Path {
    let phase = day / 29.53;
    // The edge of the light is half an ellipse, from one rim over the middle to the other
    let edge = (phase * TAU).cos();
    let rim = if phase < 0.5 { -1.0 } else { 1.0 };
    let mut points = Vec::new();
    for i in 0..=24 {
        let a = -FRAC_PI_2 + i as f32 / 24.0 * std::f32::consts::PI;
        points.push((rim * a.cos() * 1.004, a.sin() * 1.004));
    }
    for i in (1..24).rev() {
        let a = -FRAC_PI_2 + i as f32 / 24.0 * std::f32::consts::PI;
        points.push((-rim * edge * a.cos(), a.sin()));
    }
    at.poly(&points)
}

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let ((w, h), u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let up = if v.words { 0.05 } else { 0.0 };
    let moon = Pose::new(w / 2.0, h / 2.0 - u * (0.02 + up), u * 0.335);
    let sky = rgb(0x151a30);
    d.still(move || {
    let mut back = vec![ground((w, h), sky)];
    back.push(fill(stars((w, h), 110, 21, (u * 0.0009, u * 0.0034), 1.0), rgb(0xdfe3f5).alpha(0.7)));
    back.push(fill(moon.oval((0.0, 0.0), 1.13, 1.13), rgb(0x1e2441)));
    back.push(fill(moon.oval((0.0, 0.0), 1.0, 1.0), rgb(0xf2e6c9)));
    for sea in SEAS {
        back.push(fill(moon.round(sea), rgb(0xd8c5a4)));
    }
    for (x, y, r) in CRATERS {
        back.push(fill(moon.oval((x, y), r, r * 0.94), rgb(0xdfcdac)));
        back.push(fill(moon.oval((x + r * 0.16, y + r * 0.18), r * 0.74, r * 0.7), rgb(0xfaf1da)));
    }
    back.push(fill(shadow(moon, v.moon), rgb(0x20273f).alpha(0.94)));
        back
    });

    for (i, (y, size, speed)) in [(-0.13, 0.5, 0.006), (0.2, 0.62, 0.0085)].into_iter().enumerate() {
        let room = w + 2.6 * size * u;
        let x = (([0.44, 0.9][i] * room) as f64 + v.now * (speed * u) as f64).rem_euclid(room as f64) as f32 - 1.3 * size * u;
        d.moving(x, 1.0, move |x| {
            let at = Pose::new(x, moon.y + y * u, size * u);
            // Three flat strips with round ends, as they are on old prints
            [(-0.55, -0.055, 1.1, 0.05), (-1.0, 0.0, 1.75, 0.052), (-0.35, 0.055, 1.25, 0.04)].into_iter()
                .map(|(x, y, long, thick)| fill(at.slab((x, y), (long, thick), thick / 2.0), rgb(0x56618c).alpha(0.62))).collect()
        });
    }

    let twitch = v.moment_of(13.0, 1.4, 6.0);
    d.moving(twitch, 0.1, move |t| branch(w, moon, u, t));
    d.spot = Some(Spot { middle: (w / 2.0, h / 2.0 + u * 0.405), size: u * 0.075, wide: w * 0.84, tall: u * 0.17, colour: rgb(0xf2e6c9), turn: 0.0, clear: Some(sky) });
    d
}

fn branch(w: f32, moon: Pose, u: f32, t: f32) -> Vec<Shape> {
    let bark = rgb(0x0b0e1b);
    // From the side of the picture in, whatever its shape
    let from = -(w / 2.0) / u - 0.05;
    let at = Pose::new(moon.x, moon.y + 0.19 * u, u);
    let mut out = vec![
        fill(at.round(&[(from, 0.115), (from * 0.6 - 0.1, 0.062), (-0.2, 0.012), (0.02, -0.004), (0.16, -0.028), (0.3, -0.075), (0.162, -0.01), (0.02, 0.018), (-0.2, 0.044), (from * 0.6 - 0.1, 0.108), (from, 0.185)]), bark),
        fill(at.round(&[(-0.24, 0.03), (-0.1, 0.07), (0.0, 0.125), (0.05, 0.17), (-0.02, 0.128), (-0.12, 0.09)]), bark),
        fill(at.round(&[(-0.42, 0.04), (-0.36, -0.03), (-0.32, -0.12), (-0.31, -0.04), (-0.36, 0.05)]), bark),
    ];
    for (x, y, turn, k) in [(0.27, -0.07, -62.0, 1.0), (0.215, -0.045, 20.0, 0.9), (0.3, -0.075, -15.0, 1.1), (0.045, 0.165, 70.0, 0.9), (0.0, 0.125, 150.0, 0.85), (-0.32, -0.115, -80.0, 1.0), (-0.335, -0.05, -10.0, 0.8), (-0.35, -0.02, -160.0, 0.8), (-0.44, 0.04, 40.0, 0.9)] {
        out.push(fill(at.part(x, y, 0.05 * k, turn).round(&[(0.0, 0.0), (0.4, -0.27), (1.0, 0.0), (0.4, 0.27)]), bark));
    }
    let moth = Watcher { lean: -6.0, feelers: (10.0 * t, -5.0 * t), ..Watcher::new(at.part(-0.12, 0.028, 0.055, 0.0), Light([0.46, 0.41, 0.52])) };
    out.extend(moth.all());
    out
}
