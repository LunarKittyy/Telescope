//! Star trails: a long exposure over a small hill. Every step leaves the shutter open longer, and the picture opens from the pole outwards.

use super::path::Ring;
use super::*;
use crate::i18n::n_;

pub const LOOK: Look = Look { id: "star_trails", name: n_("Star trails"), opens: 0.6, draw, carry: None };

const STARS: u32 = 96;
const LAYERS: u32 = 4;

fn draw(m: &Moment) -> Scene {
    let (w, h) = m.size;
    let open = m.open(LOOK.opens);
    // The pole comes to the middle, so a face there isn't cut in half
    let centred = m.follow([0.0, 0.12, 0.3, 0.6, 1.0], 9.0);
    let pole = (mix(w * 0.57, w * 0.5, centred), mix(h * 0.40, h * 0.47, centred));
    let reach = pole.0.max(w - pole.0).hypot(pole.1.max(h - pole.1));
    let gap = reach * 1.03 * ease(part(open, 0.0, 0.92)).powf(0.7);
    let turned = m.follow([13.0, 40.0, 80.0, 125.0, 150.0], 7.0) + m.travelled([0.0, 2.5, 2.5, 2.5, 0.0], 0.0, 6.0).min(60.0);
    let c = &m.colours;
    let tints = [(c.ink.alpha(0.82), 1.5), (c.ink.alpha(0.36), 1.0), (c.warm.over(c.ink, 0.55).alpha(0.6), 1.0), (c.accent.alpha(0.7), 1.0)];
    let pixel = (m.unit() / 620.0).max(1.0);
    let mut shapes = vec![Shape::filled(Path::around(m.size, pole, gap), c.ground)];
    // The picture lights up inside the first small circle, so what shows of it is never an eye alone
    let mut dusk = Path::default();
    if gap > 0.0 {
        dusk.circle(pole, gap + 1.0);
    }
    shapes.push(Shape::filled(dusk, c.ground.alpha(1.0 - ease(part(open, 0.12, 0.42)))));
    for (group, (tint, wide)) in (0..LAYERS).zip(tints) {
        shapes.push(Shape::drawn(trails(group, pole, reach, turned, gap), tint, wide * pixel));
    }
    let sunk = ease(part(open, 0.0, 0.6)) * m.unit() * 0.46;
    shapes.push(Shape { line: Some((c.edge, 1.0, false)), ..Shape::filled(watchers(m, sunk), c.card) });
    shapes.push(Shape { line: Some((c.edge, 1.0, false)), ..Shape::filled(hill(m, sunk), c.card) });
    Scene { shapes, text: None }
}

fn trails(group: u32, pole: (f32, f32), reach: f32, turned: f32, inside: f32) -> Path {
    let mut path = Path::default();
    for i in (0..STARS).filter(|i| i % LAYERS == group) {
        // Evenly many to an area would crowd the rim, evenly many to a radius the pole
        let r = reach * ((i as f32 + 0.2 + 0.6 * chance(i, 1)) / STARS as f32).powf(0.75);
        if r > inside && r > 5.0 {
            // The golden angle keeps neighbours apart
            let from = i as f32 * 2.4 + 1.1 * chance(i, 2);
            path.ring(Ring { middle: pole, r, from, to: from + turned.to_radians() });
        }
    }
    path
}

fn hill(m: &Moment, sunk: f32) -> Path {
    let ((w, h), k) = ((m.size.0, m.size.1 + sunk), m.unit() / 400.0);
    Path::of(&[
        &[-4.0, h + 4.0], &[-4.0, h - 46.0 * k], &[w * 0.12, h - 74.0 * k, w * 0.24, h - 84.0 * k, w * 0.36, h - 66.0 * k],
        &[w * 0.48, h - 48.0 * k, w * 0.66, h - 22.0 * k, w * 0.8, h - 30.0 * k], &[w * 0.94, h - 38.0 * k, w, h - 44.0 * k, w + 4.0, h - 40.0 * k], &[w + 4.0, h + 4.0], &[],
    ])
}

/// The telescope aimed at the pole and the moth beside it, looking up.
fn watchers(m: &Moment, sunk: f32) -> Path {
    const SCOPE: [&[f32]; 22] = [
        &[44.0, 46.0], &[48.0, 46.0], &[62.0, 88.0], &[58.5, 88.0], &[46.5, 54.0], &[34.0, 88.0], &[30.5, 88.0], &[],
        &[20.5, 52.5], &[70.0, 18.5], &[76.5, 28.0], &[27.0, 62.0], &[], &[71.0, 14.0], &[82.0, 30.0], &[77.6, 33.0], &[66.6, 17.0], &[],
        &[15.5, 58.6], &[22.8, 53.6], &[26.6, 59.2], &[19.3, 64.2],
    ];
    // Half of it: a feeler, then from the top of the head round to the foot
    const FEELER: [[f32; 6]; 2] = [[3.5, -13.5, 9.0, -19.0, 17.5, -19.9], [14.0, -17.1, 7.4, -11.5, 4.6, -3.9]];
    const SIDE: [[f32; 6]; 8] = [
        [4.4, -7.5, 7.2, -4.5, 7.2, -0.7], [7.2, 1.5, 6.4, 3.3, 5.0, 4.5], [5.8, 4.9, 6.4, 5.5, 6.8, 6.3], [14.0, -2.5, 24.0, -7.9, 35.0, -7.5],
        [35.6, 1.5, 32.6, 10.1, 26.6, 14.5], [29.0, 19.5, 26.0, 28.1, 18.6, 32.9], [13.6, 32.9, 9.4, 30.1, 6.8, 26.1], [6.0, 31.1, 3.8, 35.5, 0.0, 35.5],
    ];
    let k = m.unit() / 400.0;
    let (x, y) = (m.size.0 * 0.235 - 45.0 * k, m.size.1 - 158.0 * k + sunk);
    let mut path = Path::of(&SCOPE);
    path.close();
    for side in [1.0, -1.0] {
        let moth = |c: [f32; 6]| std::array::from_fn(|i| if i % 2 == 0 { 94.0 + side * 0.944 * c[i] } else { 66.2 + 0.944 * c[i] });
        path.from(94.0 + side * 2.3, 61.4).curve(moth(FEELER[0])).curve(moth(FEELER[1])).close();
        path.from(94.0, 59.1);
        SIDE.iter().for_each(|c| _ = path.curve(moth(*c)));
        path.close();
    }
    path.placed((x, y), k)
}
