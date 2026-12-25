//! Night flight: the moth on its telescope between the stars, ready to go. Warp takes them away.

use super::draw::*;
use super::moth::{Eyes, Moth};
use super::{rgb, scope, Drawing, Screen, Spot, View};
use crate::i18n::n_;

pub const SCREEN: Screen = Screen { id: "flight", name: n_("Night flight"), start: Some("warp"), pace: 5.0, draw };

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let ((w, h), u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let key = v.started().map_or(0, |_| (v.now * 1000.0) as i64);
    d.group(key, move || v.under("warp"));
    // Off they go: a little back first, then ahead until they are a star
    let gone = v.started().map_or(0.0, |t| ((t - 0.1) / 1.5).clamp(0.0, 1.0));
    let up = if v.words { 0.05 } else { 0.0 };
    let k = if gone > 0.0 { (1.0 + 0.25 * (gone * 6.0).min(1.0) * (1.0 - gone)) * (1.0 - ease(gone).powf(1.4)) } else { 1.0 };
    if gone >= 1.0 {
        return d;
    }
    // Something to fly past
    let past = (w / 2.0 / u - 0.17).min(0.66);
    let away = 1.0 + 5.0 * gone * gone;
    let planet = Pose::new(w / 2.0 + past * u * away, h / 2.0 - 0.3 * u * away, 0.085 * u * away).turned(-22.0);
    d.group(key, move || vec![
        fill(planet.oval((0.0, 0.0), 1.0, 1.0), rgb(0xd98f6c)),
        fill(planet.round(&[(-0.98, -0.18), (0.0, -0.3), (0.98, -0.18), (1.0, 0.06), (0.0, -0.04), (-1.0, 0.06)]), rgb(0xf0b98c)),
        fill(planet.round(&[(-0.86, 0.5), (0.0, 0.42), (0.86, 0.5), (0.5, 0.86), (0.0, 1.0), (-0.5, 0.86)]), rgb(0xb06a5c)),
        fill(planet.round(&[(-1.0, -0.12), (-1.95, 0.12), (-1.3, 0.42), (0.0, 0.5), (1.3, 0.36), (1.95, 0.02), (1.0, -0.14), (1.5, 0.05), (1.0, 0.24), (0.0, 0.33), (-1.0, 0.28), (-1.5, 0.12)]), rgb(0xcfc4fb)),
    ]);
    let float = v.swing(8.0, 0.0);
    let trot = if gone > 0.0 { v.now as f32 * 100.0 } else { float };
    d.moving(trot, 0.05, move |f| {
        let f = if gone > 0.0 { float } else { f };
        let middle = (mix(w / 2.0 - 0.02 * u, w / 2.0, gone), mix(h / 2.0 + u * (0.10 - up + 0.012 * f), h / 2.0, ease(gone)));
        let ride = Pose::new(middle.0, middle.1, u * 0.205 * k * (w / u / 1.12).min(1.0)).turned(-17.0 + 1.2 * f);
        let light = Light([1.0, 0.97, 1.0]);
        let moth = Moth {
            light, eyes: Eyes::Open((0.9, -0.35), 0.0), lean: 10.0, feelers: (26.0 + 2.0 * f, -88.0 - 2.0 * f), wings: (4.0 + 5.0 * f, -4.0 + 5.0 * f), legs: false,
            paws: ((-0.35, 2.05), (0.95, 1.95)), ..Moth::new(ride.part(-0.3, -1.16, 0.41, 8.0))
        };
        let mut out = moth.wings();
        out.extend(moth.body());
        out.extend(scope::tube(ride, light));
        // Its feet on this side, and the paws that hold on
        for x in [-0.68, 0.04] {
            out.push(fill(ride.limb((x, -0.16), 0.13, (x + 0.05, 0.27), 0.155), light.on(rgb(0xcfa274))));
        }
        out.extend(moth.arms());
        out.extend(moth.head());
        out
    });
    d.spot = Some(Spot { middle: (w / 2.0, h / 2.0 + u * 0.4), size: u * 0.075, wide: w * 0.84, tall: u * 0.17, colour: rgb(0xeceaf8), turn: 0.0, clear: Some(crate::start::Colours::default().ground) });
    d
}
