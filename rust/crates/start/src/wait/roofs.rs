//! Over the roofs: the moth on a chimney looks up at a constellation it knows.

use super::draw::*;
use super::moth::Watcher;
use super::{rgb, Drawing, Screen, Spot, View};
use crate::n_;
use crate::{constellation, Look, Path, Shape};

pub const SCREEN: Screen = Screen { id: "roofs", name: n_("Over the roofs"), start: Some(&Look { draw: |m| super::carried(draw, m), ..constellation::LOOK }), pace: 3.0, draw };

fn draw<'a>(v: &View<'a>) -> Drawing<'a> {
    let v = *v;
    let (size, u) = (v.size, v.unit());
    let mut d = Drawing::default();
    let started = v.started();
    d.group(started.map_or(0, |_| (v.now * 1000.0) as i64), move || {
    let mut sky = v.under(&constellation::LOOK);
    // It is all there until the start draws it anew, line by line
    let shown = 1.0 - ease(started.unwrap_or(0.0) / 0.5);
    let (figure, accent, ink) = (sky.clone(), rgb(0xaa9cf5), rgb(0xe7eaef));
    if shown > 0.0 {
        for step in 0..3 {
            sky.push(pen(figure[4 + 3 * step].path.clone(), accent.alpha(0.3 * shown), 0.0022 * u));
            sky.push(pen(figure[5 + 3 * step].path.clone(), accent.alpha(0.75 * shown), 0.0032 * u));
        }
        for i in 0..3 {
            let stars = &figure[figure.len() - 3 + i].path;
            sky.push(pen(stars.clone(), accent.over(rgb(0x0f1216), 0.24).alpha(shown), 0.02 * u));
            sky.push(fill(stars.clone(), ink.alpha(shown)));
        }
    }
        sky
    });
    let sunk = ease(v.moment().open(0.65) / 0.6) * u * 0.5;
    let still = started.is_some();
    let twitch = if still { v.now as f32 * 50.0 } else { v.moment_of(12.0, 1.4, 5.0) };
    // Someone up late: one window goes dark and another comes on, every now and then
    let late = if still { 0 } else { (v.now / 21.0) as i64 % 4 };
    d.group(if still { (v.now * 1000.0) as i64 } else { late }, move || roofs(size, u, sunk, late));
    d.moving(twitch, 0.1, move |t| {
        let at = Pose::new(size.0 / 2.0, size.1 + sunk, u);
        Watcher { lean: 9.0, feelers: (0.0, if still { 0.0 } else { 9.0 * t }), ..Watcher::new(at.part(-0.31, -0.193, 0.043, 0.0), Light([0.74, 0.7, 0.86])) }.all()
    });
    d.spot = Some(Spot { middle: (size.0 / 2.0, size.1 * 0.5 - 0.418 * u), size: u * 0.068, wide: size.0 * 0.84, tall: u * 0.105, colour: rgb(0xe7eaef), turn: 0.0, clear: Some(crate::Colours::default().ground) });
    d
}

fn roofs((w, h): (f32, f32), u: f32, sunk: f32, late: i64) -> Vec<Shape> {
    let at = Pose::new(w / 2.0, h + sunk, u);
    let mut out = Vec::new();
    let half = w / 2.0 / u;
    // The town farther off, one flat edge with gables and towers
    let mut far = Path::default();
    let mut x = -half - 0.05;
    let start = at.at((x, 0.1));
    far.from(start.0, start.1);
    let mut i = 0;
    while x < half + 0.05 {
        let (wide, tall) = (0.07 + 0.08 * chance(i, 30), 0.085 + 0.06 * chance(i, 31));
        // Lower where a wing of the constellation comes down
        let tall = if (-0.2..0.0).contains(&(x + wide / 2.0)) { 0.075 } else { tall };
        let gable = if tall > 0.08 && chance(i, 32) > 0.35 { 0.035 } else { 0.0 };
        for p in [(x, -tall), (x + wide / 2.0, -tall - gable), (x + wide, -tall)] {
            let p = at.at(p);
            far.to(p.0, p.1);
        }
        x += wide;
        i += 1;
    }
    let end = at.at((x, 0.1));
    far.to(end.0, end.1).close();
    out.push(fill(far, rgb(0x171c27)));
    let window = move |x: f32, y: f32, on: bool| fill(at.slab((x - 0.011, y), (0.022, 0.03), 0.002), if on { rgb(0xf0b765) } else { rgb(0x151a24) });
    // The near houses: where they stand, how wide, how high the wall and the roof on it are, and their windows
    let houses: [(f32, f32, f32, f32); 6] = [(-0.46, 0.30, 0.075, 0.075), (-0.10, 0.25, 0.05, 0.06), (0.17, 0.32, 0.07, 0.085), (0.52, 0.30, 0.06, 0.07), (-0.80, 0.33, 0.055, 0.08), (0.86, 0.3, 0.075, 0.075)];
    for (n, (x, wide, wall, roof)) in houses.into_iter().enumerate() {
        out.push(fill(at.poly(&[(x, 0.02), (x, -wall), (x + wide, -wall), (x + wide, 0.02)]), rgb(0x252c3b)));
        out.push(fill(at.poly(&[(x - 0.018, -wall + 0.006), (x + wide * 0.18, -wall - roof), (x + wide * 0.82, -wall - roof), (x + wide + 0.018, -wall + 0.006)]), rgb(0x333b4e)));
        for i in 0..3 {
            let on = match (n, i) { (0, 1) => late < 2, (2, 0) => true, (2, 2) => late == 1 || late == 2, (1, 1) => late != 0, (4, 2) | (5, 0) | (3, 1) => true, _ => false };
            out.push(window(x + wide * (0.22 + 0.28 * i as f32), -wall + 0.02, on));
        }
    }
    // Chimneys, and an aerial
    for (x, top, foot) in [(-0.31, -0.195, -0.1), (0.40, -0.19, -0.1), (0.02, -0.14, -0.08), (-0.66, -0.17, -0.1)] {
        out.push(fill(at.slab((x - 0.026, top), (0.052, foot - top), 0.0), rgb(0x3e475c)));
        out.push(fill(at.slab((x - 0.033, top), (0.066, 0.016), 0.003), rgb(0x4d576f)));
    }
    let mut aerial = Path::default();
    for (a, b) in [((0.66, -0.12), (0.66, -0.23)), ((0.625, -0.222), (0.695, -0.222)), ((0.636, -0.204), (0.684, -0.204))] {
        let (a, b) = (at.at(a), at.at(b));
        aerial.from(a.0, a.1).to(b.0, b.1);
    }
    out.push(pen(aerial, rgb(0x3e475c), 0.004 * u));
    out
}
