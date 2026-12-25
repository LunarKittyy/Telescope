//! Small soft copies of a picture and the way back to its own size, for openings that blur: nobody sees that a blur was worked out small.

use super::{over_bands, Picture};

/// How much smaller the copies are each way.
pub const SMALLER: usize = 4;

/// The size of a small copy.
pub fn small((w, h): (u32, u32)) -> (usize, usize) {
    ((w as usize).div_ceil(SMALLER), (h as usize).div_ceil(SMALLER))
}

/// A small copy: each colour times how much it counts for, and that.
pub fn shrink(picture: &Picture, out: &mut [[f32; 4]], counts: impl Fn([f32; 3]) -> f32 + Sync) {
    let (w, h) = (picture.width as usize, picture.height as usize);
    let (sw, _) = small((picture.width, picture.height));
    over_bands(out, sw, |first, rows| {
        for (n, row) in rows.chunks_exact_mut(sw).enumerate() {
            let y = (first + n) * SMALLER;
            // Two of its four rows are enough for a blur
            let [a, b] = [y, (y + 2).min(h - 1)].map(|y| &picture.data[y * w * 4..][..w * 4]);
            for ((out, a), b) in row.iter_mut().zip(a.chunks(4 * SMALLER)).zip(b.chunks(4 * SMALLER)) {
                let mut sum = [0u32; 3];
                for px in a.as_chunks::<4>().0.iter().chain(b.as_chunks::<4>().0) {
                    (0..3).for_each(|c| sum[c] += px[c] as u32);
                }
                let rgb = sum.map(|s| s as f32 / (a.len() / 2) as f32);
                let count = counts(rgb);
                *out = [rgb[0] * count, rgb[1] * count, rgb[2] * count, count];
            }
        }
    });
}

/// One small pixel of what `enlarge` lays down: its light, and how much of what is there stays.
pub fn light(rgb: [f32; 3], stays: f32) -> [u16; 4] {
    [rgb[0], rgb[1], rgb[2], 255.0 * stays].map(|v| (v * 4.0).clamp(0.0, 1020.0) as i32 as u16)
}

/// Lays small pixels made by `light` over `onto`, filled in between, with `sharp` of `picture` in place of what doesn't stay.
pub fn enlarge(come: &[[u16; 4]], onto: &mut Picture, picture: Option<(&Picture, f32)>) {
    let (w, (sw, sh)) = (onto.width as usize * 4, small((onto.width, onto.height)));
    let sharp = picture.map_or(0, |p| (p.1 * 256.0) as u16);
    let none = vec![0; w];
    // Half a step of noise, or slow glows show as bands
    let grain = GRAIN.map(|row| (0..w).map(|i| row[i / 4 % 4]).collect::<Vec<u16>>());
    over_bands(&mut onto.data, w, |first, rows| {
        let (mut above, mut below, mut at) = (Wide::default(), Wide::default(), None);
        for (n, row) in rows.chunks_exact_mut(w).enumerate() {
            let y = first + n;
            // Rows lie half a small one to the side of the middle, as do the pixels in a row
            let (upper, t) = ((y + SMALLER / 2) / SMALLER, (2 * ((y + SMALLER / 2) % SMALLER) + 1) as u16);
            if at != Some(upper) {
                if at.is_some() {
                    std::mem::swap(&mut above, &mut below);
                } else {
                    above.fill(&come[upper.saturating_sub(1) * sw..][..sw]);
                }
                at = Some(upper);
                below.fill(&come[upper.min(sh - 1) * sw..][..sw]);
            }
            // In 16-bit whole numbers and one plain loop, which a processor works through eight at a time
            let (out, from, grain) = (&mut row[..w], picture.map_or(&none[..], |p| &p.0.data[y * w..][..w]), &grain[y % 4][..w]);
            let (a, b, c, d) = (&above.colour[..w], &below.colour[..w], &above.stays[..w], &below.stays[..w]);
            for i in 0..w {
                let stays = (c[i] * (8 - t) + d[i] * t) >> 8;
                let own = ((255 - stays) * sharp) >> 8;
                let light = a[i] * (8 - t) + b[i] * t;
                out[i] = (light.saturating_add(out[i] as u16 * stays).saturating_add(from[i] as u16 * own).saturating_add(grain[i]) >> 8) as u8;
            }
            row.as_chunks_mut::<4>().0.iter_mut().for_each(|px| px[3] = 255);
        }
    });
}

/// A row of small pixels as wide as the picture: its light and how much stays, both times 32.
#[derive(Default)]
struct Wide {
    colour: Vec<u16>,
    stays: Vec<u16>,
}

impl Wide {
    fn fill(&mut self, row: &[[u16; 4]]) {
        let wide = row.len() * SMALLER * 4;
        self.colour.resize(wide, 0);
        self.stays.resize(wide, 0);
        let cells = self.colour.as_chunks_mut::<16>().0.iter_mut().zip(self.stays.as_chunks_mut::<16>().0);
        let mut before = row[0];
        for (n, (colour, stays)) in cells.enumerate() {
            let (here, after) = (row[n], row[(n + 1).min(row.len() - 1)]);
            for (i, (from, to, t)) in [(before, here, 5), (before, here, 7), (here, after, 1), (here, after, 3)].into_iter().enumerate() {
                let pixel: [u16; 4] = std::array::from_fn(|c| from[c] * (8 - t) + to[c] * t);
                colour[4 * i..][..4].copy_from_slice(&pixel);
                stays[4 * i..][..4].copy_from_slice(&[pixel[3]; 4]);
            }
            before = here;
        }
    }
}

const GRAIN: [[u16; 4]; 4] = [[8, 136, 41, 169], [200, 72, 233, 105], [56, 184, 23, 151], [248, 120, 215, 87]];
