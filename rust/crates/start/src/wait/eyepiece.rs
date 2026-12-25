//! Moth to the light: it has found the bright end of a telescope. First light turns the focus.

use super::draw::*;
use super::moth::Watcher;
use super::{rgb, Drawing, Screen, Spot, View};
use crate::{first_light, n_, Look};

pub const SCREEN: Screen = Screen { id: "eyepiece", name: n_("Moth to the light"), start: Some(&Look { draw: |m| super::carried(draw, m), ..first_light::LOOK }), pace: 4.0, draw };

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let ((w, h), u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let started = v.started();
    d.group(started.map_or(0, |_| (v.now * 1000.0) as i64), move || {
    let under = v.under(&first_light::LOOK);
    // The lights shine softly until the focus starts to turn
    let shown = 1.0 - ease(started.unwrap_or(0.0) / 0.4);
    let mut sky = under.clone();
    if shown > 0.0 {
        for (i, disc) in under[1..10].iter().enumerate() {
            sky.push(fill(disc.path.clone(), rgb([0xe4dcff, 0xb4a6ff, 0x9fb4ff][i % 3]).alpha([0.42, 0.34, 0.24][i / 3] * shown)));
        }
    }
        sky
    });
    let sunk = ease(v.moment().open(0.7) / 0.6) * u * 0.5;
    let twitch = v.moment_of(9.0, 1.4, 5.0);
    d.moving(if started.is_some() { v.now as f32 * 50.0 } else { twitch }, 0.1, move |t| {
        let t = if started.is_some() { 0.0 } else { t };
        let at = Pose::new(w / 2.0 - 0.02 * u, h / 2.0 + 0.392 * u + sunk, 0.062 * u);
        Watcher { lean: -7.0 + 3.0 * t, feelers: (-6.0 * t, 8.0 * t), ..Watcher::new(at, Light([0.84, 0.78, 0.98])) }.all()
    });
    d.spot = Some(Spot { middle: (w / 2.0, h * 0.5 + 0.44 * u), size: u * 0.06, wide: w * 0.84, tall: u * 0.09, colour: rgb(0xe7eaef), turn: 0.0, clear: None });
    d
}
