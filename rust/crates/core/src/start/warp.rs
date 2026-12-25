//! Warp: a still night sky that starts to move. Every step goes faster and stretches the stars, and their light turns into the picture.

mod light;

use super::*;
use crate::i18n::n_;

pub const LOOK: Look = Look { id: "warp", name: n_("Warp"), opens: 0.75, draw, carry: Some(|| Box::new(light::Light::default())) };

const STARS: u32 = 1800;
/// Depths a second at each step, and how gently it changes.
const SPEED: [f32; 5] = [0.0, 0.10, 0.34, 0.85, 1.9];
const PACE: f64 = 3.2;
/// The nearest a star comes before it starts again far away.
const NEAR: f32 = 0.08;

/// One star and the light it leaves while the shutter is open: distances from the middle in pixels.
#[derive(Clone, Copy, Debug)]
struct Star {
    angle: f32,
    head: f32,
    tail: f32,
    half: f32,
    shine: f32,
    tinted: bool,
}

fn draw(m: &Moment) -> Scene {
    let open = m.open(LOOK.opens);
    // The sky stays a night sky on a light theme too
    let sky = if m.colours.light { Colour([0x0d, 0x0e, 0x14], 1.0) } else { m.colours.ground };
    // Carried through by the light, the sky is only taken over; without that it fades off the picture
    let stays = if m.through { 1.0 } else { 1.0 - ease(part(open, 0.1, 0.9)) };
    let mut layers: [Path; 5] = Default::default();
    for star in stars(m) {
        if star.shine > 0.3 {
            streak(&Star { half: star.half * 3.4, ..star }, m.middle(), &mut layers[4]);
        }
        streak(&star, m.middle(), &mut layers[if star.tinted { 3 } else if star.shine < 0.05 { 0 } else if star.shine < 0.3 { 1 } else { 2 }]);
    }
    let lit = stays * (1.0 + 0.4 * part(m.follow(SPEED, PACE), 0.0, 0.8));
    let white = Colour([0xf2, 0xf3, 0xf8], 1.0);
    let blue = Colour([0xbc, 0xb8, 0xff], 1.0);
    let tints = [white.alpha(0.42 * lit), white.alpha(0.68 * lit), white.alpha(0.95 * lit), blue.alpha(0.85 * lit), blue.alpha(0.12 * lit)];
    let mut shapes = vec![Shape::filled(Path::around(m.size, m.middle(), 0.0), sky.alpha(stays))];
    shapes.extend(layers.into_iter().zip(tints).map(|(path, tint)| Shape::filled(path, tint)));
    Scene { shapes, text: None }
}

/// The stars on the stage now.
fn stars(m: &Moment) -> Vec<Star> {
    let (gone, speed) = (m.travelled(SPEED, PACE), m.follow(SPEED, PACE));
    let (corner, pixel) = (m.corner(), (m.unit() / 640.0).max(0.6));
    let long = 0.05 * speed + 0.13 * speed * speed;
    let (w, h) = (m.size.0 / 2.0 + 4.0, m.size.1 / 2.0 + 4.0);
    (0..STARS).filter_map(|i| {
        let (x, y) = (2.0 * chance(i, 1) - 1.0, 2.0 * chance(i, 2) - 1.0);
        let z = NEAR + (1.0 - NEAR) * (chance(i, 3) - gone).rem_euclid(1.0);
        let on = |z: f32| (x * corner / z).abs() < w && (y * corner / z).abs() < h;
        if !on(z + long) {
            return None;
        }
        let (far, shine) = (x.hypot(y) * corner, chance(i, 4).powf(2.6));
        // Out of the dark at the far end, larger the nearer
        let half = pixel * (0.62 + 1.15 * shine) * (0.55 / z.sqrt() + 0.35).min(1.9) * ((1.0 - z) * 7.0).min(1.0);
        Some(Star { angle: y.atan2(x), head: far / z, tail: far / (z + long), half, shine, tinted: i % 6 == 0 })
    }).collect()
}

fn streak(star: &Star, middle: (f32, f32), path: &mut Path) {
    let (sin, cos) = star.angle.sin_cos();
    let at = |r: f32, side: f32| (middle.0 + r * cos - side * sin, middle.1 + r * sin + side * cos);
    if star.head - star.tail < 1.5 * star.half {
        path.circle(at(star.head, 0.0), star.half);
        return;
    }
    let half = star.half;
    let points = [at(star.head - half, -half), at(star.head, -half / 2.0), at(star.head, half / 2.0), at(star.head - half, half)];
    let tail = at(star.tail, 0.0);
    path.from(tail.0, tail.1);
    points.iter().for_each(|p| _ = path.to(p.0, p.1));
    path.close();
}
