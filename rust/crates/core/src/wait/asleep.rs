//! Asleep: the moth under its blanket in the attic window, against the telescope. It breathes, and the lantern burns low.

use super::draw::*;
use super::moth::{Eyes, Moth};
use super::{rgb, scope, Drawing, Screen, Spot, View};
use crate::i18n::n_;

pub const SCREEN: Screen = Screen { id: "asleep", name: n_("Asleep"), start: None, pace: 5.0, draw };

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let ((w, h), u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let (cx, sill) = (w / 2.0, h * 0.5 + u * 0.28);
    let at = move |x: f32, y: f32, k: f32| Pose::new(cx + x * u, sill + y * u, k * u);
    // Its flame is drawn apart
    let lamp = at(0.36, 0.015, 0.1);
    let night = Light([0.86, 0.78, 0.86]);
    let r = 0.352;
    let window = at(0.0, -0.345, 1.0);
    d.still(move || {
    let mut back = vec![ground((w, h), rgb(0x241e33))];
    // Boards of the wall
    for i in -12..=12 {
        let x = cx + i as f32 * u * 0.19;
        back.push(pen(Pose::new(0.0, 0.0, 1.0).poly(&[(x, 0.0), (x, sill)]), rgb(0x1d182a), u * 0.004));
    }
    // What the lantern gives the wall
    for (size, a) in [(0.40, 0.035), (0.33, 0.04), (0.26, 0.05), (0.19, 0.07)] {
        back.push(fill(at(0.33, -0.09, size).oval((0.0, 0.0), 1.0, 0.92), rgb(0xf0a860).alpha(a)));
    }
    back.push(fill(window.oval((0.0, 0.0), r + 0.034, r + 0.034), rgb(0x4a3d5c)));
    back.push(fill(window.oval((0.0, 0.006), r + 0.012, r + 0.012), rgb(0x352b45)));
    back.push(fill(window.oval((0.0, 0.0), r, r), rgb(0x27305a)));
    // Hills far off, up to the round frame
    let mut hills = vec![(-0.341, 0.085), (-0.2, 0.05), (-0.08, 0.085), (0.02, 0.115), (0.14, 0.075), (0.25, 0.06), (0.341, 0.085)];
    hills.extend((1..12).map(|i| { let a = 0.244 + i as f32 / 12.0 * 2.654; (a.cos() * r, a.sin() * r) }));
    back.push(fill(window.poly(&hills), rgb(0x313c6c)));
    let mut stars = crate::start::Path::default();
    for i in 0..60u32 {
        let (a, far) = (i as f32 * 2.4, 0.335 * ((i as f32 + 0.5) / 60.0).sqrt());
        if a.sin() * far > 0.03 {
            continue;
        }
        let p = window.at((a.cos() * far, a.sin() * far));
        stars.circle(p, u * mix(0.0011, 0.0034, chance(i, 4).powi(2)));
    }
    back.push(fill(stars, rgb(0xe9e6f5).alpha(0.8)));
    // A thin moon
    let moon = window.part(0.185, -0.235, 0.054, 24.0);
    back.push(fill(moon.round(&[(0.0, -1.0), (0.72, -0.72), (1.0, 0.0), (0.72, 0.72), (0.0, 1.0), (0.38, 0.55), (0.52, 0.0), (0.38, -0.55)]), rgb(0xf6e9c4)));
    back.push(fill(window.slab((-0.0085, -r), (0.017, 2.0 * r), 0.0), rgb(0x4a3d5c)));
    back.push(fill(window.slab((-r, -0.0085), (2.0 * r, 0.017), 0.0), rgb(0x4a3d5c)));
    // The sill it all stands on
    let floor = Pose::new(0.0, 0.0, 1.0);
    back.push(fill(floor.poly(&[(0.0, sill - u * 0.012), (w, sill - u * 0.012), (w, h), (0.0, h)]), rgb(0x3a2d3e)));
    back.push(fill(floor.poly(&[(0.0, sill - u * 0.012), (w, sill - u * 0.012), (w, sill + u * 0.052), (0.0, sill + u * 0.052)]), rgb(0x5d4552)));
    back.push(fill(at(0.33, 0.018, 1.0).oval((0.0, 0.0), 0.3, 0.03), rgb(0x8a6156)));
    // What it reads before it falls asleep
    for (x, y, wide, hex) in [(-0.62, 0.0, 0.17, 0x6b4f7cu32), (-0.61, -0.032, 0.15, 0x3f6470), (-0.625, -0.064, 0.16, 0x9a5b4d)] {
        back.push(fill(at(x, y, 1.0).slab((0.0, -0.02), (wide, 0.032), 0.005), rgb(hex)));
        back.push(fill(at(x, y, 1.0).slab((wide - 0.02, -0.015), (0.022, 0.022), 0.0), rgb(0xcdbfa6)));
    }
    let mug = at(-0.55, -0.084, 0.03);
    back.push(pen(mug.oval((0.85, -0.85), 0.42, 0.42), rgb(0xc9bdf5), 0.008 * u));
    back.push(fill(mug.slab((-0.8, -1.7), (1.6, 1.7), 0.25), rgb(0xc9bdf5)));
    back.push(fill(mug.slab((-0.8, -0.75), (1.6, 0.3), 0.0), rgb(0x8f80d2)));
    back.extend(scope::standing(at(0.13, -0.29, 0.125), 38.0, 2.45, night));
    // The lantern, its flame aside
    let brass = rgb(0xb98a55);
    back.push(pen(lamp.line(&[(-0.5, -1.62), (-0.42, -2.25), (0.0, -2.5), (0.42, -2.25), (0.5, -1.62)]), rgb(0x8d6742), 0.007 * u));
    back.push(fill(lamp.round(&[(-0.5, -1.6), (-0.66, -0.9), (-0.5, -0.28), (0.5, -0.28), (0.66, -0.9), (0.5, -1.6)]), rgb(0xffcf86).alpha(0.4)));
    back.push(fill(lamp.slab((-0.62, -0.32), (1.24, 0.32), 0.08), brass));
    back.push(fill(lamp.slab((-0.52, -1.8), (1.04, 0.24), 0.08), brass));
    back.push(fill(lamp.poly(&[(-0.34, -1.78), (0.34, -1.78), (0.2, -2.02), (-0.2, -2.02)]), rgb(0x8d6742)));
        back
    });

    let flame = 1.0 + 0.05 * v.swing(3.1, 0.2) + 0.03 * v.swing(1.9, 0.0);
    d.moving(flame, 0.02, move |f| vec![
        fill(lamp.part(0.0, -0.36, f, 0.0).round(&[(0.0, -0.92), (0.22, -0.42), (0.2, -0.12), (0.0, 0.0), (-0.2, -0.12), (-0.22, -0.42)]), rgb(0xffb450)),
        fill(lamp.part(0.0, -0.36, f, 0.0).round(&[(0.0, -0.58), (0.11, -0.28), (0.0, -0.04), (-0.11, -0.28)]), rgb(0xfff0c0)),
    ]);

    let breath = 0.5 + 0.5 * v.swing(5.2, -0.25);
    d.moving(breath, 0.05, move |b| {
        let warm = Light([1.0, 0.9, 0.88]);
        let hr = 0.112;
        let moth = Moth {
            light: warm, eyes: Eyes::Shut, lean: 13.0 + 1.6 * b, feelers: (-22.0, 44.0), breath: b, legs: false, paws: ((-0.62, 1.35), (0.66, 1.4)),
            ..Moth::new(at(-0.13, -0.30 - 0.006 * b, hr))
        };
        let mut out = Vec::new();
        for at in [moth.at.flipped(), moth.at] {
            out.extend(super::moth::wing(at.part(0.45, 0.75, 0.86, 57.0), warm));
        }
        out.extend(moth.body());
        // The blanket up to its middle, over the paws' lower half
        let lap = at(-0.13, 0.0, hr);
        let top = -1.62 - 0.07 * b;
        let cover = [(-1.02, top + 0.16), (-0.5, top + 0.02), (0.5, top + 0.02), (1.02, top + 0.16), (1.36, -0.95), (1.86, -0.34), (1.9, 0.02), (1.1, 0.2), (-1.1, 0.2), (-1.9, 0.02), (-1.86, -0.34), (-1.36, -0.95)];
        out.push(fill(lap.round(&cover), rgb(0x6f5fb4)));
        for (y, colour, thick) in [(0.36, 0xcfc4fb, 0.13), (0.62, 0xcfc4fb, 0.05), (1.08, 0x57489a, 0.12)] {
            let half = 0.98 + 0.42 * y;
            out.push(pen(lap.line(&[(-half, top + y + 0.17), (-0.5, top + y + 0.03), (0.5, top + y + 0.03), (half, top + y + 0.17)]), rgb(colour), thick * hr * u));
        }
        out.extend(moth.arms());
        out.extend(moth.head());
        out
    });
    d.spot = Some(Spot { middle: (cx, sill + (h - sill + u * 0.052) / 2.0), size: u * 0.075, wide: w * 0.84, tall: u * 0.17, colour: rgb(0xf3e3cf), turn: 0.0, clear: None });
    d
}
