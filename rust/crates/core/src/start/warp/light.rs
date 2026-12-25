//! Out of warp into the picture: its light comes along the stars' rays, stretched, and settles into the live picture.
//!
//! Worked out round the middle (an angle by a depth), where a stretch along the rays is a running sum along a row.

use super::super::soft::{enlarge, light, shrink, small, SMALLER};
use super::super::{ease, part, over_bands, Carry, Moment, Picture};
use super::{stars, Star, LOOK};
use std::f32::consts::TAU;

/// Angles and depths of the round pictures.
const ANGLES: usize = 1024;
const DEPTHS: usize = 160;

/// What one stream's opening keeps between its frames. Dropped with the opening.
#[derive(Default)]
pub struct Light {
    sky: Picture,
    size: (u32, u32),
    /// The picture, small.
    small: Vec<[f32; 4]>,
    /// For every small pixel: its angle and depth, and how far between two of each.
    places: Vec<(u16, u16, f32, f32)>,
    /// For every cell of a round picture: which small pixel it is.
    cells: Vec<u32>,
    /// How much further out each depth lies than the one before, as light flying past sees it.
    apart: Vec<f32>,
    /// Colour by angle, then depth.
    colour: Vec<[f32; 4]>,
    /// Brightness by depth, then angle.
    glow: Vec<f32>,
    /// What comes through, small.
    come: Vec<[u16; 4]>,
}

impl Carry for Light {
    fn open(&mut self, m: &Moment, lay: &mut dyn FnMut(&mut Picture), picture: &mut Picture) {
        let mut sky = std::mem::take(&mut self.sky);
        sky.clone_size(picture);
        // Once the light has come through everywhere there is no sky to draw
        if through(m) < 1.0 {
            lay(&mut sky);
        }
        self.compose(m, &stars(m), &mut sky, picture);
        std::mem::swap(picture, &mut sky);
        self.sky = sky;
    }
}

/// How much of the picture comes through where no star glows.
fn through(m: &Moment) -> f32 {
    part(m.open(LOOK.opens), 0.10, 0.66).powf(1.35)
}

impl Light {
    fn measure(&mut self, (w, h): (u32, u32)) {
        if self.size == (w, h) {
            return;
        }
        self.size = (w, h);
        let (sw, sh) = small((w, h));
        let (cx, cy) = (w as f32 / (2 * SMALLER) as f32, h as f32 / (2 * SMALLER) as f32);
        let corner = cx.hypot(cy);
        self.apart = (0..DEPTHS).map(|d| ((d as f32 + 0.5) / (d as f32 - 0.5).max(0.25)).ln()).collect();
        self.cells = (0..ANGLES * DEPTHS).map(|i| {
            let (sin, cos) = ((i / DEPTHS) as f32 * TAU / ANGLES as f32).sin_cos();
            let r = corner * ((i % DEPTHS) as f32 + 0.5) / DEPTHS as f32;
            // Past a side the picture's edge goes on
            let (x, y) = ((cx + r * cos).clamp(0.0, sw as f32 - 1.0), (cy + r * sin).clamp(0.0, sh as f32 - 1.0));
            y as u32 * sw as u32 + x as u32
        }).collect();
        self.places = (0..sw * sh).map(|i| {
            let (x, y) = ((i % sw) as f32 + 0.5 - cx, (i / sw) as f32 + 0.5 - cy);
            let a = y.atan2(x).rem_euclid(TAU) / TAU * ANGLES as f32;
            let d = (x.hypot(y) / corner * DEPTHS as f32 - 0.5).clamp(0.0, (DEPTHS - 1) as f32);
            let d0 = (d as usize).min(DEPTHS - 2);
            ((a as usize % ANGLES) as u16, d0 as u16, a.fract(), d - d0 as f32)
        }).collect();
        (self.colour, self.glow) = (vec![[0.0; 4]; ANGLES * DEPTHS], vec![0.0; ANGLES * DEPTHS]);
        (self.small, self.come) = (vec![[0.0; 4]; sw * sh], vec![[0; 4]; sw * sh]);
    }

    /// The picture's colours along every ray, each depth lit by what lies nearer the middle, `long` of the way back.
    fn stretch(&mut self, long: f32) {
        let takes: Vec<f32> = self.apart.iter().map(|a| 1.0 - (-a / long.max(1e-4)).exp()).collect();
        let (cells, small) = (&self.cells, &self.small);
        over_bands(&mut self.colour, DEPTHS, |first, rays| {
            for (ray, cells) in rays.as_chunks_mut::<DEPTHS>().0.iter_mut().zip(cells[first * DEPTHS..].as_chunks::<DEPTHS>().0) {
                // Each depth trails off outwards, with no edge where the trail ends
                let mut trail = small[cells[0] as usize];
                for ((out, cell), takes) in ray.iter_mut().zip(cells).zip(&takes) {
                    let seen = small[*cell as usize];
                    (0..4).for_each(|c| trail[c] += (seen[c] - trail[c]) * takes);
                    let share = 1.0 / trail[3];
                    *out = [trail[0] * share, trail[1] * share, trail[2] * share, 0.0];
                }
            }
        });
    }

    /// How brightly every ray glows, a row for each depth: a line for each star, spread to its sides until they meet.
    fn spread(&mut self, stars: &[Star], corner: f32, wide: f32) {
        self.glow.fill(0.0);
        for star in stars {
            let ray = (star.angle.rem_euclid(TAU) / TAU * ANGLES as f32) as usize % ANGLES;
            // The ray goes on past the star to the rim, and comes up softly behind it
            let from = star.tail * 0.45 / corner * DEPTHS as f32 + 0.5;
            let bright = 0.18 + 0.45 * star.shine;
            for d in from as usize..DEPTHS {
                self.glow[d * ANGLES + ray] += bright * (1.4 * ((d + 1) as f32 / from).ln()).min(1.0);
            }
        }
        over_bands(&mut self.glow, ANGLES, |_, rows| {
            let mut line = [0f32; ANGLES];
            for row in rows.as_chunks_mut::<ANGLES>().0 {
                // Three running sums across the rays are close to a round falloff
                for share in [1.0, 0.62, 0.38] {
                    let reach = ((wide * share).round() as usize).max(usize::from(share > 0.5));
                    line.copy_from_slice(row);
                    let mut sum: f32 = (0..=2 * reach).map(|a| line[(a + ANGLES - reach) % ANGLES]).sum();
                    let part = 1.0 / (2 * reach + 1) as f32;
                    for (a, out) in row.iter_mut().enumerate() {
                        *out = sum * part;
                        sum += line[(a + reach + 1) % ANGLES] - line[(a + ANGLES - reach) % ANGLES];
                    }
                }
            }
        });
    }

    /// Lays what is seen at this moment of the opening into `sky` (what the look drew without the picture).
    fn compose(&mut self, m: &Moment, stars: &[Star], sky: &mut Picture, picture: &Picture) {
        let open = m.open(LOOK.opens);
        self.measure((picture.width, picture.height));
        // Bright parts count for more, as light does
        shrink(picture, &mut self.small, |rgb| 0.12 + (rgb[0].max(rgb[1]).max(rgb[2]) / 255.0).powi(2));
        // The stretch lets go quickly at first and settles softly
        self.stretch(1.15 * (1.0 - part(open, 0.05, 0.92)).powf(2.8));
        self.spread(stars, m.corner(), 0.8 + 13.0 * part(open, 0.0, 0.7).powi(2));
        let (lit, there) = (5.5 * part(open, 0.0, 0.6), 1.0 - through(m));
        // More light than the picture has while the rays carry it, gone well before it is still
        let gain = 0.8 * (1.0 - ease(part(open, 0.25, 0.85)));
        let sharp = ease(part(open, 0.5, 0.94));
        let (colour, glow, places) = (&self.colour, &self.glow, &self.places);
        let (sw, _) = small(self.size);
        over_bands(&mut self.come, sw, |first, rows| {
            for (out, (a, d, fa, fd)) in rows.iter_mut().zip(&places[first * sw..]) {
                let (a, d) = (*a as usize, *d as usize);
                let next = (a + 1) % ANGLES;
                let share = [(1.0 - fa) * (1.0 - fd), (1.0 - fa) * fd, fa * (1.0 - fd), fa * fd];
                let [p, q, r, s] = [colour[a * DEPTHS + d], colour[a * DEPTHS + d + 1], colour[next * DEPTHS + d], colour[next * DEPTHS + d + 1]];
                let bright = glow[d * ANGLES + a] * share[0] + glow[(d + 1) * ANGLES + a] * share[1] + glow[d * ANGLES + next] * share[2] + glow[(d + 1) * ANGLES + next] * share[3];
                let come = (1.0 - (-bright * lit).exp() * there).clamp(0.0, 1.0);
                // The brightest rays carry the most light
                let by = come * (1.0 - sharp) * (1.0 + gain * ((bright * 3.0).min(1.6) - 0.42));
                let rgb = std::array::from_fn(|c| (p[c] * share[0] + q[c] * share[1] + r[c] * share[2] + s[c] * share[3]) * by);
                *out = light(rgb, 1.0 - come);
            }
        });
        enlarge(&self.come, sky, Some((picture, sharp)));
    }
}
