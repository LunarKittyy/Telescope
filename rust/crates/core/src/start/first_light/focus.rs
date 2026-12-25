//! The picture coming into focus in the eyepiece.

use super::super::{ease, mix, part, split, Carry, Moment, Picture};
use super::LOOK;

/// How much smaller the soft copy is.
const SMALLER: usize = 4;

#[derive(Default)]
pub struct Focus {
    soft: Vec<[f32; 3]>,
    turned: Vec<[f32; 3]>,
}

impl Carry for Focus {
    fn open(&mut self, m: &Moment, lay: &mut dyn FnMut(&mut Picture), picture: &mut Picture) {
        let open = m.open(LOOK.opens);
        let out = (1.0 - part(open, 0.0, 0.9)).powf(1.6);
        let sharp = ease(part(open, 0.55, 0.95));
        if sharp < 1.0 {
            self.soften(picture, out * 0.045 * picture.width as f32 / SMALLER as f32, sharp);
        }
        lay(picture);
    }
}

impl Focus {
    fn soften(&mut self, picture: &mut Picture, reach: f32, sharp: f32) {
        let (w, h) = (picture.width as usize, picture.height as usize);
        let (sw, sh) = (w.div_ceil(SMALLER), h.div_ceil(SMALLER));
        self.soft.resize(sw * sh, [0.0; 3]);
        self.turned.resize(sw * sh, [0.0; 3]);
        let data = &picture.data;
        split(&mut self.soft, sw, |first, rows| {
            for (i, out) in rows.iter_mut().enumerate() {
                let (x, y) = ((i % sw) * SMALLER, (first + i / sw) * SMALLER);
                let mut sum = [0u32; 3];
                for n in 0..SMALLER * SMALLER {
                    let at = ((y + n / SMALLER).min(h - 1) * w + (x + n % SMALLER).min(w - 1)) * 4;
                    (0..3).for_each(|c| sum[c] += data[at + c] as u32);
                }
                *out = sum.map(|s| s as f32 / (SMALLER * SMALLER) as f32);
            }
        });
        // Two rounds of running sums each way are close to what a lens does
        for _ in 0..2 {
            blur(&self.soft, &mut self.turned, sw, reach);
            blur(&self.turned, &mut self.soft, sh, reach);
        }
        let soft = &self.soft;
        split(&mut picture.data, w * 4, |first, rows| {
            for (i, px) in rows.chunks_exact_mut(4).enumerate() {
                let place = |v: usize, most: usize| {
                    let at = ((v as f32 + 0.5) / SMALLER as f32 - 0.5).clamp(0.0, (most - 1) as f32);
                    (at as usize, (at as usize + 1).min(most - 1), at.fract())
                };
                let ((x0, x1, fx), (y0, y1, fy)) = (place(i % w, sw), place(first + i / w, sh));
                for c in 0..3 {
                    let seen = mix(mix(soft[y0 * sw + x0][c], soft[y0 * sw + x1][c], fx), mix(soft[y1 * sw + x0][c], soft[y1 * sw + x1][c], fx), fy);
                    px[c] = mix(seen, px[c] as f32, sharp).round() as u8;
                }
            }
        });
    }
}

/// Every row of `from` blurred and laid down as a column of `to`.
fn blur(from: &[[f32; 3]], to: &mut [[f32; 3]], row: usize, reach: f32) {
    let reach = reach.round() as usize;
    let rows = from.len() / row;
    for y in 0..rows {
        let line = &from[y * row..][..row];
        let at = |x: isize| line[x.clamp(0, row as isize - 1) as usize];
        let mut sum = [0f32; 3];
        for x in -(reach as isize)..=reach as isize {
            (0..3).for_each(|c| sum[c] += at(x)[c]);
        }
        for x in 0..row {
            to[x * rows + y] = sum.map(|s| s / (2 * reach + 1) as f32);
            let (next, gone) = (at((x + reach + 1) as isize), at(x as isize - reach as isize));
            (0..3).for_each(|c| sum[c] += next[c] - gone[c]);
        }
    }
}
