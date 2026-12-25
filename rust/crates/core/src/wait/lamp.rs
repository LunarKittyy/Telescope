//! Lamp: the moth has found the lamp and has no other plans.

use super::draw::*;
use super::moth::{Eyes, Moth};
use super::{rgb, Drawing, Screen, Spot, View};
use crate::i18n::n_;

pub const SCREEN: Screen = Screen { id: "lamp", name: n_("Lamp"), start: None, pace: 5.0, draw };

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let ((w, h), u) = (v.size, v.unit());
    let mut d = Drawing::default();
    // Room for the words under it
    let (up, s) = if v.words { (0.055, 0.87) } else { (0.0, 1.0) };
    let (cx, top) = (w / 2.0, h / 2.0 - u * (0.27 + up));
    let at = move |x: f32, y: f32, k: f32| Pose::new(cx + x * u * s, top + y * u * s, k * u * s);
    let floor = 0.655;
    d.still(move || {
    let mut back = vec![ground((w, h), rgb(0x1a1420))];
    // The light comes down in one cone, brighter in its middle
    for (wide, deep, colour) in [(0.62, 0.09, 0x33232a), (0.45, 0.066, 0x523530), (0.29, 0.043, 0x7a4e38)] {
        // Its sides touch the pool of light on the floor without a corner
        let from = 0.10f32 + wide * 0.1;
        let (a, b) = (from / wide, floor / deep);
        let touch = (1.0 / a.hypot(b)).acos() - b.atan2(a);
        let (x, y) = (wide * touch.cos(), floor + deep * touch.sin());
        back.push(fill(at(0.0, 0.0, 1.0).poly(&[(-from, 0.0), (from, 0.0), (x, y), (-x, y)]), rgb(colour)));
        back.push(fill(at(0.0, floor, 1.0).oval((0.0, 0.0), wide, deep), rgb(colour)));
    }
    back.push(fill(at(0.0, floor + 0.002, 1.0).oval((0.0, 0.0), 0.29, 0.043), rgb(0xb67a4c)));
    // Its cord goes up out of the picture
    back.push(pen(Pose::new(cx, 0.0, 1.0).poly(&[(0.0, -9.0), (0.0, top - 0.13 * u)]), rgb(0x0e0b12), 0.009 * u));
    back.push(fill(at(0.0, 0.0, 0.17).oval((0.0, 0.02), 0.42, 0.42), rgb(0xfff3cc)));
    let shade = at(0.0, 0.0, 0.17);
    back.push(fill(shade.round(&[(-1.13, 0.04), (-0.98, -0.25), (-0.62, -0.6), (-0.2, -0.8), (0.2, -0.8), (0.62, -0.6), (0.98, -0.25), (1.13, 0.04), (1.05, 0.12), (0.0, 0.06), (-1.05, 0.12)]), rgb(0x8d7de0)));
    back.push(fill(shade.round(&[(-0.78, -0.18), (-0.45, -0.52), (-0.3, -0.56), (-0.5, -0.2), (-0.62, 0.0), (-0.86, 0.0)]), rgb(0xb8acf6)));
    back.push(fill(shade.slab((-0.17, -1.0), (0.34, 0.28), 0.06), rgb(0x2b2740)));
        back
    });

    let float = v.swing(6.4, 0.0);
    d.moving(float, 0.05, move |f| vec![fill(at(0.0, floor + 0.004, 1.0).oval((0.0, 0.0), 0.12 - 0.008 * f, 0.016 - 0.001 * f), rgb(0x7d5038))]);
    d.moving(float, 0.05, move |f| {
        let moth = Moth {
            light: Light([1.05, 0.97, 0.86]), eyes: Eyes::Open((0.0, -2.1), 0.0), glint: rgb(0xffe9a8), feelers: (16.0 + 2.0 * f, 16.0 + 2.0 * f), wings: (6.0 + 5.0 * f, 6.0 + 5.0 * f),
            paws: ((-1.5, -0.2 - 0.07 * f), (1.5, -0.2 - 0.07 * f)), breath: 0.5 + 0.5 * f, ..Moth::new(at(0.0, 0.342 + 0.008 * f, 0.083))
        };
        moth.all()
    });
    d.spot = Some(Spot { middle: (cx, h / 2.0 + u * 0.415), size: u * 0.075, wide: w * 0.84, tall: u * 0.17, colour: rgb(0xf6d9a6), turn: 0.0, clear: None });
    d
}
