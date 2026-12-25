//! Layers out of focus: shapes drawn flat, blurred as a lens would and laid over each other in linear light.

use crate::{over_bands, Shape};
use crate::wait::draw::{chance, Pose};
use crate::wait::raster;

pub struct Rgb8 {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

pub struct Canvas {
    w: usize,
    h: usize,
    light: Vec<[f32; 3]>,
    /// Puts the 16 x 9 drawing on the picture.
    pub at: Pose,
}

fn linear(v: u8) -> f32 {
    let v = v as f32 / 255.0;
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

pub fn colour(hex: u32) -> [f32; 3] {
    [linear((hex >> 16) as u8), linear((hex >> 8) as u8), linear(hex as u8)]
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Canvas {
        let (w, h) = (width as usize, height as usize);
        let k = (w as f32 / 16.0).max(h as f32 / 9.0);
        Canvas { w, h, light: vec![[0.0; 3]; w * h], at: Pose::new((w as f32 - 16.0 * k) / 2.0, (h as f32 - 9.0 * k) / 2.0, k) }
    }

    /// Every pixel from its place in the drawing.
    fn each(&mut self, change: impl Fn(f32, f32, &mut [f32; 3]) + Sync) {
        let (at, w) = (self.at, self.w);
        over_bands(&mut self.light, w, |first, rows| {
            for (i, px) in rows.iter_mut().enumerate() {
                change(((i % w) as f32 + 0.5 - at.x) / at.k, ((first + i / w) as f32 + 0.5 - at.y) / at.k, px);
            }
        });
    }

    /// Light that a rule gives for every place, added to what is there.
    pub fn add(&mut self, light: impl Fn(f32, f32) -> [f32; 3] + Sync) {
        self.each(|x, y, px| {
            let more = light(x, y);
            (0..3).for_each(|c| px[c] += more[c]);
        });
    }

    /// Colours from the top down: (height, colour), the highest first.
    pub fn sky(&mut self, stops: &[(f32, u32)]) {
        let stops: Vec<(f32, [f32; 3])> = stops.iter().map(|(y, c)| (*y, colour(*c))).collect();
        self.each(|_, y, px| {
            let i = stops.iter().rposition(|s| s.0 <= y).unwrap_or(0);
            let (a, b) = (stops[i], stops[(i + 1).min(stops.len() - 1)]);
            let t = if b.0 > a.0 { ((y - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) } else { 0.0 };
            let t = t * t * (3.0 - 2.0 * t);
            *px = std::array::from_fn(|c| a.1[c] + (b.1[c] - a.1[c]) * t);
        });
    }

    /// Light from a place that falls off softly: more than 1 brightens what is there, less darkens it.
    pub fn lit(&mut self, (x, y): (f32, f32), (rx, ry): (f32, f32), by: [f32; 3]) {
        self.each(|u, v, px| {
            let far = ((u - x) / rx).powi(2) + ((v - y) / ry).powi(2);
            let share = (-far).exp();
            (0..3).for_each(|c| px[c] *= 1.0 + (by[c] - 1.0) * share);
        });
    }

    /// A glow in the air, added to what is there.
    pub fn glow(&mut self, (x, y): (f32, f32), (rx, ry): (f32, f32), hex: u32, much: f32) {
        let add = colour(hex);
        self.each(|u, v, px| {
            let far = (((u - x) / rx).powi(2) + ((v - y) / ry).powi(2)).sqrt();
            let share = much / (1.0 + 6.0 * far * far) * (1.0 - far * 0.35).max(0.0);
            (0..3).for_each(|c| px[c] += add[c] * share);
        });
    }

    /// Haze: everything a little nearer to one colour, most of all in this place.
    pub fn haze(&mut self, (x, y): (f32, f32), (rx, ry): (f32, f32), hex: u32, much: f32) {
        let to = colour(hex);
        self.each(|u, v, px| {
            let share = much * (-((u - x) / rx).powi(2) - ((v - y) / ry).powi(2)).exp();
            (0..3).for_each(|c| px[c] += (to[c] - px[c]) * share);
        });
    }

    /// Shapes this far out of focus. `gain` makes lamps brighter than white, so they stay bright when they blur.
    pub fn lay(&mut self, shapes: &[Shape], blur: f32, gain: f32) {
        let Some(flat) = raster::flat(self.w as u32, self.h as u32, shapes) else { return };
        // What is far out of focus holds nothing fine, so it is blurred small
        let radius = blur * self.at.k;
        let small = ((radius / 5.0) as usize).clamp(1, 8);
        let (sw, sh) = (self.w.div_ceil(small), self.h.div_ceil(small));
        let mut layer = vec![[0f32; 4]; sw * sh];
        for (y, row) in flat.chunks_exact(self.w * 4).enumerate() {
            for (x, px) in row.as_chunks::<4>().0.iter().enumerate().filter(|(_, px)| px[3] > 0) {
                let a = px[3] as f32 / 255.0;
                let to = &mut layer[y / small * sw + x / small];
                (0..3).for_each(|c| to[c] += linear((px[c] as f32 / a).min(255.0) as u8) * a * gain);
                to[3] += a;
            }
        }
        for (i, px) in layer.iter_mut().enumerate() {
            let (cw, ch) = ((self.w - i % sw * small).min(small), (self.h - i / sw * small).min(small));
            px.iter_mut().for_each(|v| *v /= (cw * ch) as f32);
        }
        for _ in 0..3 {
            smear(&mut layer, sw, sh, radius / small as f32);
        }
        let w = self.w;
        over_bands(&mut self.light, w, |first, rows| {
            for (i, px) in rows.iter_mut().enumerate() {
                let (x, y) = (((i % w) as f32 + 0.5) / small as f32 - 0.5, ((first + i / w) as f32 + 0.5) / small as f32 - 0.5);
                let (x0, y0) = (x.max(0.0) as usize, y.max(0.0) as usize);
                let (x1, y1) = ((x0 + 1).min(sw - 1), (y0 + 1).min(sh - 1));
                let (fx, fy) = ((x - x0 as f32).clamp(0.0, 1.0), (y - y0 as f32).clamp(0.0, 1.0));
                let v: [f32; 4] = std::array::from_fn(|c| {
                    let top = layer[y0 * sw + x0][c] * (1.0 - fx) + layer[y0 * sw + x1][c] * fx;
                    let low = layer[y1 * sw + x0][c] * (1.0 - fx) + layer[y1 * sw + x1][c] * fx;
                    top * (1.0 - fy) + low * fy
                });
                (0..3).for_each(|c| px[c] = px[c] * (1.0 - v[3].min(1.0)) + v[c]);
            }
        });
    }

    /// With a trace of grain, or the soft parts would show steps.
    pub fn finish(self) -> Rgb8 {
        let mut data = vec![0; self.w * self.h * 3];
        over_bands(&mut data, self.w * 3, |first, rows| {
            for (n, to) in rows.iter_mut().enumerate() {
                let i = first * self.w + n / 3;
                let (grain, v) = ((chance(i as u32, 77) + chance(i as u32, 78) - 1.0) * 1.6, &self.light[i][n % 3]);
                // A soft shoulder in place of a hard white
                let v = if *v > 0.7 { 0.7 + 0.3 * (1.0 - (-(v - 0.7) / 0.3).exp()) } else { v.max(0.0) };
                let s = if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
                *to = (s * 255.0 + grain).round().clamp(0.0, 255.0) as u8;
            }
        });
        Rgb8 { width: self.w as u32, height: self.h as u32, data }
    }
}

/// A running mean along the rows and then the columns; three of them are close to a round blur.
fn smear(layer: &mut [[f32; 4]], w: usize, h: usize, radius: f32) {
    let r = (radius * 0.98).round() as i64;
    if r < 1 {
        return;
    }
    let run = |from: &[[f32; 4]], to: &mut [[f32; 4]], long: usize, across: usize| {
        for line in 0..across {
            let at = |i: i64| from[line * long + i.clamp(0, long as i64 - 1) as usize];
            let mut sum = [0f32; 4];
            (-r..=r).for_each(|i| (0..4).for_each(|c| sum[c] += at(i)[c]));
            for i in 0..long as i64 {
                // The other way round when written, so the second run goes down the columns
                to[i as usize * across + line] = sum.map(|v| v / (2 * r + 1) as f32);
                (0..4).for_each(|c| sum[c] += at(i + r + 1)[c] - at(i - r)[c]);
            }
        }
    };
    let mut turned = vec![[0f32; 4]; w * h];
    run(layer, &mut turned, w, h);
    run(&turned, layer, h, w);
}
