//! Desk mode's clean-up of a straightened sheet on the processor, on the picture's own planes. The light on the paper is smooth, so it is worked out at an eighth of
//! the size: Contrast divides it out of the sheet, Black and white compares each pixel with the mean around it.

use crate::filters_cpu::{blend_rows, stretch};
use crate::imgops::blur_quick;
use crate::sheet::{bw_block, dilate_ellipse, shade_size, INK};
use telescope_core::avx2_too;
use telescope_core::blocks::{byte, in_block_rows, in_rows, luma_of, means, Planes, BLUE_U, GREEN_U, GREEN_V, RED_V};

/// The sigma the paper's shading is blurred with at its small size.
const SHADE_SIGMA: f64 = 2.0;
/// Black and white: how much darker than the mean around it a pixel is to be ink, out of 255.
const INK_BELOW: f32 = 12.0;

/// x, y, width and height in pixels.
type Rect = (usize, usize, usize, usize);

/// Contrast or black and white on the sheet inside `rect`; what is around it becomes paper.
pub fn clean(p: &mut Planes, rect: Rect, black_and_white: bool) {
    if rect.2 < 2 || rect.3 < 2 {
        return;
    }
    if black_and_white {
        ink_or_paper(p, rect);
    } else {
        whiten(p, rect);
    }
}

avx2_too! {
    fn add_line(line: &[u8], sums: &mut [u32]) {
        sums.iter_mut().zip(line).for_each(|(s, v)| *s += *v as u32);
    }
}

/// The mean of each cell of a part of a plane cut into small.0 x small.1 of them.
fn shrunk(plane: &[u8], w: usize, (x, y, rw, rh): Rect, (sw, sh): (usize, usize)) -> Vec<f32> {
    let mut out = vec![0f32; sw * sh];
    let cut = |i: usize, n: usize, cells: usize| (i * n / cells, ((i + 1) * n / cells).max(i * n / cells + 1));
    in_rows(&mut out, sw, |first, rows| {
        let mut sums = vec![0u32; rw];
        for (k, out) in rows.chunks_exact_mut(sw).enumerate() {
            let (top, bottom) = cut(first + k, rh, sh);
            sums.fill(0);
            (top..bottom).for_each(|j| add_line(&plane[(y + j) * w + x..][..rw], &mut sums));
            for (i, o) in out.iter_mut().enumerate() {
                let (left, right) = cut(i, rw, sw);
                *o = sums[left..right].iter().sum::<u32>() as f32 / ((right - left) * (bottom - top)) as f32;
            }
        }
    });
    out
}

/// Where n places, the first at `first` and `apart` from each other, sit between the middles of the cells `rect` is cut into along an axis.
fn places(n: usize, first: f32, apart: f32, start: usize, len: usize, cells: usize) -> Vec<(u32, u32, f32)> {
    (0..n).map(|i| {
        let at = ((first + i as f32 * apart - start as f32) * cells as f32 / len as f32 - 0.5).clamp(0.0, cells as f32 - 1.0);
        (at as u32, (at as u32 + 1).min(cells as u32 - 1), at.fract())
    }).collect()
}

avx2_too! {
    /// Brings a row of blocks to an even light: each colour times its own gain, which moves brightness along one line for the whole block. `light` is each block's mean
    /// brightness; `slope` and `lift` say what becomes of its pixels.
    fn even_out(gains: &[f32], light: &[f32], u: &mut [u8], v: &mut [u8], slope: &mut [f32], lift: &mut [f32]) {
        let n = light.len();
        let (r, g, b) = (&gains[..n], &gains[n..2 * n], &gains[2 * n..3 * n]);
        let (u, v, slope, lift) = (&mut u[..n], &mut v[..n], &mut slope.as_chunks_mut::<2>().0[..n], &mut lift.as_chunks_mut::<2>().0[..n]);
        for i in 0..n {
            let (y, du, dv) = ((light[i] - 16.0) * (1.0 / 219.0), u[i] as f32 - 128.0, v[i] as f32 - 128.0);
            let off = (RED_V * dv, GREEN_U * du + GREEN_V * dv, BLUE_U * du);
            let k = luma_of(r[i], g[i], b[i]);
            let to = ((y + off.0) * r[i], (y + off.1) * g[i], (y + off.2) * b[i]);
            // No colour goes past white, which holds the brightness back too
            let held = (to.0.min(1.0), to.1.min(1.0), to.2.min(1.0));
            let over = luma_of(to.0 - held.0, to.1 - held.1, to.2 - held.2);
            let add = 219.0 * (luma_of(r[i] * off.0, g[i] * off.1, b[i] * off.2) - over) + 16.0 - 16.0 * k;
            slope[i] = [k; 2];
            lift[i] = [add; 2];
            u[i] = byte(128.0 - 37.797 * held.0 - 74.203 * held.1 + 112.0 * held.2);
            v[i] = byte(128.0 + 112.0 * held.0 - 93.786 * held.1 - 18.214 * held.2);
        }
    }
}

avx2_too! {
    fn move_row(slope: &[f32], lift: &[f32], y: &mut [u8]) {
        for (y, (k, by)) in y.iter_mut().zip(slope.iter().zip(lift)) {
            *y = byte((*y as f32 * k + by).clamp(16.0, 235.0));
        }
    }
}

/// Makes what is outside the sheet paper.
fn paper_around(p: &mut Planes, (x, y, rw, rh): Rect) {
    let (w, cw) = (p.w, p.w.div_ceil(2));
    for (j, row) in p.y.chunks_exact_mut(w).enumerate() {
        if (y..y + rh).contains(&j) {
            row[..x].fill(235);
            row[x + rw..].fill(235);
        } else {
            row.fill(235);
        }
    }
    for plane in [&mut *p.u, &mut *p.v] {
        for (j, row) in plane.chunks_exact_mut(cw).enumerate() {
            if (y.div_ceil(2)..(y + rh).div_ceil(2)).contains(&j) {
                row[..x / 2].fill(128);
                row[(x + rw).div_ceil(2)..].fill(128);
            } else {
                row.fill(128);
            }
        }
    }
}

/// The paper's uneven light divided out, so it goes white and the ink stays dark.
fn whiten(p: &mut Planes, rect: Rect) {
    let (x, y, rw, rh) = rect;
    let (w, n) = (p.w, p.w.div_ceil(2));
    let (sw, sh) = shade_size(rw, rh);
    let half = (x / 2, y / 2, (rw / 2).max(1), (rh / 2).max(1));
    let (light, u, v) = (shrunk(p.y, w, rect, (sw, sh)), shrunk(p.u, n, half, (sw, sh)), shrunk(p.v, n, half, (sw, sh)));
    let small: Vec<u8> = light.iter().zip(u.iter().zip(&v)).flat_map(|(y, (u, v))| {
        let (y, du, dv) = ((y - 16.0) / 219.0, u - 128.0, v - 128.0);
        [y + RED_V * dv, y + GREEN_U * du + GREEN_V * dv, y + BLUE_U * du].map(|c| byte(c * 255.0))
    }).collect();
    // Ink is thin: the max is paper
    let paper: Vec<f32> = dilate_ellipse(&small, sw, sh, 3).iter().map(|v| *v as f32).collect();
    let gains: Vec<f32> = blur_quick(&paper, sw, sh, 3, SHADE_SIGMA).iter().map(|c| INK * 255.0 / c.max(1.0)).collect();
    let (across, down) = (places(n, 1.0, 2.0, x, rw, sw), places(p.h.div_ceil(2), 1.0, 2.0, y, rh, sh));
    // Each small row stretched over the blocks, as three runs
    let mut wide = vec![0f32; 3 * n * sh];
    in_rows(&mut wide, 3 * n, |first, rows| {
        let mut line = vec![0f32; 3 * n];
        for (k, out) in rows.chunks_exact_mut(3 * n).enumerate() {
            stretch(&gains[(first + k) * sw * 3..][..sw * 3], 3, &across, &mut line);
            for (i, c) in line.as_chunks::<3>().0.iter().enumerate() {
                (out[i], out[n + i], out[2 * n + i]) = (c[0], c[1], c[2]);
            }
        }
    });
    in_block_rows(p, |first, y, us, vs| {
        let mut gains = vec![0f32; 3 * n];
        let (mut light, mut slope, mut lift) = (vec![0f32; n], vec![0f32; 2 * n], vec![0f32; 2 * n]);
        for (k, ((y, u), v)) in y.chunks_mut(2 * w).zip(us.chunks_mut(n)).zip(vs.chunks_mut(n)).enumerate() {
            let (a, b, t) = down[first + k];
            blend_rows(&wide[a as usize * 3 * n..][..3 * n], &wide[b as usize * 3 * n..][..3 * n], t, &mut gains);
            let (y0, y1) = y.split_at_mut(w);
            means(y0, if y1.is_empty() { y0 } else { y1 }, &mut light);
            even_out(&gains, &light, u, v, &mut slope, &mut lift);
            move_row(&slope, &lift, y0);
            move_row(&slope, &lift, y1);
        }
    });
    paper_around(p, rect);
}

avx2_too! {
    fn add_times(from: &[f32], by: f32, to: &mut [f32]) {
        to.iter_mut().zip(from).for_each(|(t, f)| *t += f * by);
    }
}

avx2_too! {
    fn ink_row(mean: &[f32], y: &mut [u8]) {
        for (y, mean) in y.iter_mut().zip(mean) {
            *y = if *y as f32 > *mean { 235 } else { 16 };
        }
    }
}

/// Ink black, paper white: a threshold that follows the light across the sheet.
fn ink_or_paper(p: &mut Planes, rect: Rect) {
    let (x, y, rw, rh) = rect;
    let (w, (sw, sh)) = (p.w, shade_size(rw, rh));
    let small = shrunk(p.y, w, rect, (sw, sh));
    let block = bw_block(rw, rh) as f32;
    // Half the block in small pixels, less what shrinking and stretching spread it already
    let far = |whole: usize, small: usize| 0.5 * ((block * small as f32 / whole as f32).powi(2) - 3.0).max(1.0).sqrt();
    let weights = |far: f32| (-(far.ceil() as isize)..=far.ceil() as isize).map(move |i| (i, (far + 0.5 - i.abs() as f32).clamp(0.0, 1.0) / (2.0 * far))).collect::<Vec<_>>();
    let (down, across) = (weights(far(rh, sh)), weights(far(rw, sw)));
    let places_across = places(w, 0.5, 1.0, x, rw, sw);
    // The mean around each small row, stretched over the pixels
    let mut wide = vec![0f32; w * sh];
    in_rows(&mut wide, w, |first, rows| {
        let (mut tall, mut row) = (vec![0f32; sw], vec![0f32; sw]);
        for (k, out) in rows.chunks_exact_mut(w).enumerate() {
            let j = (first + k) as isize;
            tall.fill(0.0);
            for (i, by) in &down {
                add_times(&small[(j + i).clamp(0, sh as isize - 1) as usize * sw..][..sw], *by, &mut tall);
            }
            for (i, o) in row.iter_mut().enumerate() {
                *o = across.iter().map(|(d, by)| tall[(i as isize + d).clamp(0, sw as isize - 1) as usize] * by).sum::<f32>() - INK_BELOW * 219.0 / 255.0;
            }
            stretch(&row, 1, &places_across, out);
        }
    });
    let places_down = places(p.h, 0.5, 1.0, y, rh, sh);
    in_rows(p.y, w, |first, rows| {
        let mut mean = vec![0f32; w];
        for (k, row) in rows.chunks_exact_mut(w).enumerate() {
            let (a, b, t) = places_down[first + k];
            blend_rows(&wide[a as usize * w..][..w], &wide[b as usize * w..][..w], t, &mut mean);
            ink_row(&mean, row);
        }
    });
    p.u.fill(128);
    p.v.fill(128);
    paper_around(p, rect);
}

#[cfg(test)]
#[path = "sheet_clean_tests.rs"]
mod tests;
