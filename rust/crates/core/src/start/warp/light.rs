//! Out of warp into the picture: its light comes along the stars' rays, stretched, and settles into the live picture.
//!
//! Worked out round the middle (an angle by a depth), where a stretch along the rays is a running sum along a row.

use super::super::{ease, mix, part, split, Carry, Moment, Picture};
use super::{stars, Star, LOOK};
use std::f32::consts::TAU;

/// Angles and depths of the round pictures.
const ANGLES: usize = 2048;
const DEPTHS: usize = 256;
/// The first depth, as a share of the way to a corner.
const INNER: f32 = 0.012;

/// What one stream's opening keeps between its frames. Dropped with the opening.
#[derive(Default)]
pub struct Light {
    sky: Picture,
    size: (u32, u32),
    /// For every second pixel of every second row: where it is in the round pictures.
    places: Vec<(f32, f32)>,
    /// For every cell of a round picture: which two pixels it is seen through, one on either side of its depth.
    cells: Vec<[u32; 2]>,
    colour: Vec<[f32; 4]>,
    glow: Vec<f32>,
    /// Colour and how far it has come through, at every second pixel.
    half: Vec<[f32; 4]>,
}

impl Carry for Light {
    fn open(&mut self, m: &Moment, lay: &mut dyn FnMut(&mut Picture), picture: &mut Picture) {
        let mut sky = std::mem::take(&mut self.sky);
        sky.clone_size(picture);
        lay(&mut sky);
        self.compose(m, &stars(m), &mut sky, picture);
        std::mem::swap(picture, &mut sky);
        self.sky = sky;
    }
}

impl Light {
    fn measure(&mut self, (w, h): (u32, u32)) {
        if self.size == (w, h) {
            return;
        }
        self.size = (w, h);
        let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
        let corner = cx.hypot(cy);
        let deep = -INNER.ln();
        self.cells = (0..ANGLES * DEPTHS).map(|i| {
            let (a, d) = ((i / DEPTHS) as f32 * TAU / ANGLES as f32, (i % DEPTHS) as f32 / (DEPTHS - 1) as f32);
            [-0.25, 0.25].map(|side| {
                let r = corner * INNER * (deep * (d + side / DEPTHS as f32)).exp();
                let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
                // Past a side the picture's edge goes on
                y.clamp(0.0, h as f32 - 1.0) as u32 * w + x.clamp(0.0, w as f32 - 1.0) as u32
            })
        }).collect();
        let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
        self.places = (0..hw * hh).map(|i| {
            let (x, y) = ((i % hw) as f32 * 2.0 + 1.0 - cx, (i / hw) as f32 * 2.0 + 1.0 - cy);
            let depth = (x.hypot(y) / (corner * INNER)).max(1.0).ln() / deep;
            (y.atan2(x).rem_euclid(TAU) / TAU * ANGLES as f32, depth.min(1.0) * (DEPTHS - 1) as f32)
        }).collect();
        (self.colour, self.glow) = (vec![[0.0; 4]; ANGLES * DEPTHS], vec![0.0; ANGLES * DEPTHS]);
        self.half = vec![[0.0; 4]; (hw * hh) as usize];
    }

    /// The picture's colours along every ray, each depth lit by what lies nearer the middle, `long` of the way back. Bright parts count for more, as light does.
    fn stretch(&mut self, picture: &Picture, long: f32) {
        let takes = 1.0 / (1.0 + long * DEPTHS as f32);
        let cells = &self.cells;
        split(&mut self.colour, DEPTHS, |first, rays| {
            let mut line = [[0f32; 4]; DEPTHS];
            for (n, ray) in rays.chunks_exact_mut(DEPTHS).enumerate() {
                for (out, cell) in line.iter_mut().zip(&cells[(first + n) * DEPTHS..]) {
                    let [a, b] = cell.map(|c| &picture.data[c as usize * 4..][..3]);
                    let rgb: [f32; 3] = std::array::from_fn(|c| (a[c] as f32 + b[c] as f32) / 2.0);
                    let weight = 0.12 + (rgb[0].max(rgb[1]).max(rgb[2]) / 255.0).powi(2);
                    *out = [rgb[0] * weight, rgb[1] * weight, rgb[2] * weight, weight];
                }
                // Each depth trails off outwards, with no edge where the trail ends
                let mut trail = line[0];
                for (out, seen) in ray.iter_mut().zip(&line) {
                    for c in 0..4 {
                        trail[c] += (seen[c] - trail[c]) * takes;
                    }
                    *out = [trail[0] / trail[3], trail[1] / trail[3], trail[2] / trail[3], 0.0];
                }
            }
        });
    }

    /// How brightly every ray glows: a line for each star, spread to its sides until they meet.
    fn spread(&mut self, stars: &[Star], corner: f32, wide: f32) {
        self.glow.fill(0.0);
        let deep = -INNER.ln();
        let depth = |r: f32| ((r / (corner * INNER)).max(1.0).ln() / deep * (DEPTHS - 1) as f32).min((DEPTHS - 1) as f32);
        for star in stars {
            let ray = (star.angle.rem_euclid(TAU) / TAU * ANGLES as f32) as usize % ANGLES;
            // The ray goes on past the star to the rim, and comes up softly behind it
            let from = depth(star.tail * 0.45) as usize;
            let bright = 0.35 + 0.9 * star.shine;
            self.glow[ray * DEPTHS + from..(ray + 1) * DEPTHS].iter_mut().zip(1..).for_each(|(g, n)| *g += bright * (n as f32 / 42.0).min(1.0));
        }
        // Three running sums across the rays are close to a round falloff
        let mut line = vec![[0f32; DEPTHS]; ANGLES];
        for pass in 0..3 {
            let reach = ((wide * [1.0, 0.62, 0.38][pass]) as usize).max(1);
            let mut sum = [0f32; DEPTHS];
            for a in 0..2 * reach + 1 {
                add(&mut sum, &self.glow[(a + ANGLES - reach) % ANGLES * DEPTHS..], 1.0);
            }
            let share = 1.0 / (2 * reach + 1) as f32;
            for (a, out) in line.iter_mut().enumerate() {
                for (o, s) in out.iter_mut().zip(&sum) {
                    *o = s * share;
                }
                add(&mut sum, &self.glow[(a + reach + 1) % ANGLES * DEPTHS..], 1.0);
                add(&mut sum, &self.glow[(a + ANGLES - reach) % ANGLES * DEPTHS..], -1.0);
            }
            for (to, from) in self.glow.chunks_exact_mut(DEPTHS).zip(&line) {
                to.copy_from_slice(from);
            }
        }
    }

    /// Lays what is seen at this moment of the opening into `sky` (what the look drew without the picture).
    fn compose(&mut self, m: &Moment, stars: &[Star], sky: &mut Picture, picture: &Picture) {
        let open = m.open(LOOK.opens);
        self.measure((picture.width, picture.height));
        // The stretch lets go quickly at first and settles softly
        let long = 0.26 * (1.0 - part(open, 0.05, 0.92)).powf(2.8);
        self.stretch(picture, long);
        self.spread(stars, m.corner(), 1.5 + 26.0 * part(open, 0.0, 0.7).powi(2));
        let (lit, there) = (5.5 * part(open, 0.0, 0.6), part(open, 0.10, 0.66).powf(1.35));
        // More light than the picture has while the rays carry it, gone well before it is still
        let gain = 0.8 * (1.0 - ease(part(open, 0.25, 0.85)));
        let (colour, glow, places) = (&self.colour, &self.glow, &self.places);
        let hw = picture.width.div_ceil(2) as usize;
        split(&mut self.half, hw, |first, rows| {
            for (i, out) in rows.iter_mut().enumerate() {
                let (a, d) = places[first * hw + i];
                let (a0, d0) = (a as usize % ANGLES, (d as usize).min(DEPTHS - 2));
                let (fa, fd) = (a.fract(), d - d0 as f32);
                let at = [a0 * DEPTHS + d0, a0 * DEPTHS + d0 + 1, (a0 + 1) % ANGLES * DEPTHS + d0, (a0 + 1) % ANGLES * DEPTHS + d0 + 1];
                let share = [(1.0 - fa) * (1.0 - fd), (1.0 - fa) * fd, fa * (1.0 - fd), fa * fd];
                let mut seen = [0f32; 4];
                for (at, share) in at.into_iter().zip(share) {
                    for c in 0..3 {
                        seen[c] += colour[at][c] * share;
                    }
                    seen[3] += glow[at] * share;
                }
                let come = (1.0 - (-seen[3] * lit).exp() * (1.0 - there.min(1.0))).clamp(0.0, 1.0);
                // The brightest rays carry the most light
                let gain = 1.0 + gain * ((seen[3] * 3.0).min(1.6) - 0.42);
                *out = [seen[0] * gain, seen[1] * gain, seen[2] * gain, come];
            }
        });
        let (half, sharp) = (&self.half, ease(part(open, 0.5, 0.94)));
        let (w, hh) = (picture.width as usize, half.len() / hw);
        split(&mut sky.data, w * 4, |first, rows| {
            for (n, row) in rows.chunks_exact_mut(w * 4).enumerate() {
                let y = first + n;
                let near = (y.saturating_sub(1) / 2).min(hh - 1);
                let (above, below) = (&half[near * hw..][..hw], &half[(near + 1).min(hh - 1) * hw..][..hw]);
                let down = if y % 2 == 0 { 0.75 } else { 0.25 };
                let source = &picture.data[y * w * 4..];
                for (x, px) in row.chunks_exact_mut(4).enumerate() {
                    let left = (x.saturating_sub(1) / 2).min(hw - 1);
                    let right = (left + 1).min(hw - 1);
                    let over = if x % 2 == 0 { 0.75 } else { 0.25 };
                    let seen: [f32; 4] = std::array::from_fn(|c| mix(mix(above[left][c], above[right][c], over), mix(below[left][c], below[right][c], over), down));
                    // Half a step of noise, or slow glows show as bands
                    let grain = ((x * 7 + y * 13) % 16) as f32 / 16.0;
                    for c in 0..3 {
                        let shown = mix(seen[c], source[x * 4 + c] as f32, sharp);
                        px[c] = (mix(px[c] as f32, shown, seen[3]) + grain).min(255.0) as u8;
                    }
                }
            }
        });
    }
}

fn add(sum: &mut [f32; DEPTHS], ray: &[f32], by: f32) {
    sum.iter_mut().zip(ray).for_each(|(s, r)| *s += r * by);
}
