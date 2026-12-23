//! Pixel work on a picture's own planes on the processor, for effects without a graphics card: rows spread over the helpers, and colours by 2 x 2 blocks. The four
//! pixels of a block share one colour sample, so an effect only works out what becomes of the darkest and the brightest of them, and the block's pixels move
//! along the line between those.

use crate::frame::{Frame, PixelFormat};
use crate::image::spare_bytes;
use crate::workers::each_part;

/// An I420 picture's planes, w x h with the colour planes half that, rounded up.
pub struct Planes<'a> {
    pub y: &'a mut [u8],
    pub u: &'a mut [u8],
    pub v: &'a mut [u8],
    pub w: usize,
    pub h: usize,
}

/// How much a colour sample away from the middle moves red, green (by u and v) and blue, brightness being 1 for the whole video range.
pub const RED_V: f32 = 1.402 / 224.0;
pub const GREEN_U: f32 = -0.344_136 / 224.0;
pub const GREEN_V: f32 = -0.714_136 / 224.0;
pub const BLUE_U: f32 = 1.772 / 224.0;

/// Runs a filter on a frame's planes. A frame in another format gets what changed added to its own pixels, so the ones a filter leaves alone stay the same bytes.
pub fn on_planes(frame: &mut Frame, work: impl FnOnce(&mut Planes)) {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w == 0 || h == 0 {
        return;
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let split = |data: &'_ mut [u8], work: &mut dyn FnMut(&mut Planes)| {
        let (y, c) = data.split_at_mut(w * h);
        let (u, v) = c.split_at_mut(cw * ch);
        work(&mut Planes { y, u, v, w, h });
    };
    let mut work = Some(work);
    let mut once = |p: &mut Planes| (work.take().expect("run once"))(p);
    match frame.format {
        PixelFormat::I420 => split(&mut frame.data_mut()[..w * h + 2 * cw * ch], &mut once),
        PixelFormat::Nv12 => {
            let data = frame.data_mut();
            let (y, uv) = data.split_at_mut(w * h);
            let (mut u, mut v): (Vec<u8>, Vec<u8>) = uv.as_chunks::<2>().0.iter().map(|c| (c[0], c[1])).unzip();
            once(&mut Planes { y, u: &mut u, v: &mut v, w, h });
            uv.as_chunks_mut::<2>().0.iter_mut().zip(u.iter().zip(&v)).for_each(|(c, (u, v))| *c = [*u, *v]);
        }
        PixelFormat::Rgba | PixelFormat::Bgra => {
            let red = if frame.format == PixelFormat::Rgba { 0 } else { 2 };
            let data = frame.data_mut();
            let mut before = spare_bytes(w * h + 2 * cw * ch);
            let (y, c) = before.split_at_mut(w * h);
            let (u, v) = c.split_at_mut(cw * ch);
            for (row, out) in data.chunks_exact(w * 4).zip(y.chunks_exact_mut(w)) {
                for (o, p) in out.iter_mut().zip(row.as_chunks::<4>().0) {
                    *o = byte(16.0 + 0.256_788 * p[red] as f32 + 0.504_129 * p[1] as f32 + 0.097_906 * p[2 - red] as f32);
                }
            }
            for j in 0..ch {
                for i in 0..cw {
                    let mut sum = [0f32; 3];
                    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let p = &data[((j * 2 + y).min(h - 1) * w + (i * 2 + x).min(w - 1)) * 4..][..3];
                        sum = [sum[0] + p[red] as f32 / 4.0, sum[1] + p[1] as f32 / 4.0, sum[2] + p[2 - red] as f32 / 4.0];
                    }
                    u[j * cw + i] = byte(128.0 - 0.148_223 * sum[0] - 0.290_993 * sum[1] + 0.439_216 * sum[2]);
                    v[j * cw + i] = byte(128.0 + 0.439_216 * sum[0] - 0.367_788 * sum[1] - 0.071_427 * sum[2]);
                }
            }
            let mut after = before.clone();
            split(&mut after, &mut once);
            let moved = |i: usize| after[i] as f32 - before[i] as f32;
            for (y, row) in data.chunks_exact_mut(w * 4).enumerate() {
                for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let c = w * h + y / 2 * cw + x / 2;
                    let (dy, du, dv) = (moved(y * w + x) * 255.0 / 219.0, moved(c) * 255.0, moved(c + cw * ch) * 255.0);
                    if (dy, du, dv) != (0.0, 0.0, 0.0) {
                        p[red] = byte(p[red] as f32 + dy + RED_V * dv);
                        p[1] = byte(p[1] as f32 + dy + GREEN_U * du + GREEN_V * dv);
                        p[2 - red] = byte(p[2 - red] as f32 + dy + BLUE_U * du);
                    }
                }
            }
        }
    }
}

/// The nearest whole number, for one well inside 22 bits. `as` holds every value to its limits by itself, which costs a row its vector lanes; this reads the number off the float's low bits.
#[inline(always)]
pub fn whole(v: f32) -> i32 {
    (v + 12_582_912.0).to_bits() as i32 - 0x4B40_0000
}

/// To a byte, held to its limits. No number at all is 0.
#[inline(always)]
pub fn byte(v: f32) -> u8 {
    // Not clamp, which lets a NaN through
    #[allow(clippy::manual_clamp)]
    let v = v.max(0.0).min(255.0);
    whole(v) as u8
}

#[inline(always)]
pub fn luma_of(r: f32, g: f32, b: f32) -> f32 {
    0.299 * r + 0.587 * g + 0.114 * b
}

/// Runs work(first row, rows) over a picture's rows in a few parts at once.
pub fn in_rows<T: Send>(out: &mut [T], row: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    let per = (out.len() / row).div_ceil(PARTS).max(1);
    let mut parts: Vec<&mut [T]> = out.chunks_mut(per * row).collect();
    each_part(&mut parts, |n, part| work(n * per, part));
}

pub const PARTS: usize = 8;

/// The rows of blocks of a picture in parts: work(first row of blocks, y, u, v).
pub fn in_block_rows(p: &mut Planes, work: impl Fn(usize, &mut [u8], &mut [u8], &mut [u8]) + Sync) {
    let (w, cw, ch) = (p.w, p.w.div_ceil(2), p.h.div_ceil(2));
    let per = ch.div_ceil(PARTS).max(1);
    let mut parts: Vec<_> = p.y.chunks_mut(per * 2 * w).zip(p.u.chunks_mut(per * cw)).zip(p.v.chunks_mut(per * cw)).map(|((y, u), v)| (y, u, v)).collect();
    each_part(&mut parts, |n, (y, u, v)| work(n * per, y, u, v));
}

/// A row of 2 x 2 blocks as colours, 0..1: the first half of r, g and b is each block's darkest pixel, the second half its brightest.
pub struct Blocks {
    pub n: usize,
    pub r: Vec<f32>,
    pub g: Vec<f32>,
    pub b: Vec<f32>,
    /// The brightness of those pixels as the planes have it, and as the colours came out clamped.
    pub level: Vec<f32>,
    pub luma: Vec<f32>,
    lines: Lines,
}

/// What becomes of a row's brightness, by pixel: times `slope` in 1/8192ths, and `lift` added in 1/32nds of a level.
pub struct Lines {
    slope: Vec<i16>,
    lift: Vec<i16>,
}

impl Lines {
    /// For rows of n blocks.
    pub fn new(n: usize) -> Lines {
        Lines { slope: vec![0; 2 * n], lift: vec![0; 2 * n] }
    }

    /// Sets a row up from what each block's brightness is multiplied by, -3.9 to 3.9, and what is added, in levels.
    pub fn set(&mut self, slope: &[f32], lift: &[f32]) {
        lines_of(slope, lift, &mut self.slope, &mut self.lift);
    }

    pub fn apply(&self, y: &mut [u8]) {
        move_row(&self.slope, &self.lift, y);
    }
}

impl Blocks {
    pub fn new(n: usize) -> Blocks {
        let two = || vec![0f32; 2 * n];
        Blocks { n, r: two(), g: two(), b: two(), level: two(), luma: two(), lines: Lines::new(n) }
    }

    /// Takes a row of blocks from its two rows of brightness and its colour samples.
    pub fn load(&mut self, y0: &[u8], y1: &[u8], u: &[u8], v: &[u8]) {
        load_blocks(self.n, y0, y1, u, v, &mut self.level, &mut self.r, &mut self.g, &mut self.b, &mut self.luma);
    }

    /// Puts what became of the colours back: each pixel moves along the line between its block's darkest and brightest.
    pub fn store(&mut self, y0: &mut [u8], y1: &mut [u8], u: &mut [u8], v: &mut [u8]) {
        colours_back(self.n, &self.r, &self.g, &self.b, &self.level, &self.luma, &mut self.lines, u, v);
        self.lines.apply(y0);
        self.lines.apply(y1);
    }
}

crate::avx2_too! {
    fn load_blocks(n: usize, y0: &[u8], y1: &[u8], u: &[u8], v: &[u8], level: &mut [f32], r: &mut [f32], g: &mut [f32], b: &mut [f32], luma: &mut [f32]) {
        let (y0, y1, u, v) = (&y0[..2 * n], &y1[..2 * n], &u[..n], &v[..n]);
        {
            let (low, high) = level.split_at_mut(n);
            let (low, high) = (&mut low[..n], &mut high[..n]);
            for i in 0..n {
                let (a, b, c, d) = (y0[2 * i], y0[2 * i + 1], y1[2 * i], y1[2 * i + 1]);
                low[i] = a.min(b).min(c.min(d)) as f32;
                high[i] = a.max(b).max(c.max(d)) as f32;
            }
        }
        for half in 0..2 {
            let level = &level[half * n..][..n];
            let (r, g, b, luma) = (&mut r[half * n..][..n], &mut g[half * n..][..n], &mut b[half * n..][..n], &mut luma[half * n..][..n]);
            for i in 0..n {
                let (y, du, dv) = ((level[i] - 16.0) * (1.0 / 219.0), u[i] as f32 - 128.0, v[i] as f32 - 128.0);
                r[i] = (y + RED_V * dv).clamp(0.0, 1.0);
                g[i] = (y + GREEN_U * du + GREEN_V * dv).clamp(0.0, 1.0);
                b[i] = (y + BLUE_U * du).clamp(0.0, 1.0);
                luma[i] = luma_of(r[i], g[i], b[i]);
            }
        }
    }
}

crate::avx2_too! {
    fn colours_back(n: usize, r: &[f32], g: &[f32], b: &[f32], level: &[f32], luma: &[f32], lines: &mut Lines, u: &mut [u8], v: &mut [u8]) {
        let ((r0, r1), (g0, g1), (b0, b1)) = (r[..2 * n].split_at(n), g[..2 * n].split_at(n), b[..2 * n].split_at(n));
        let ((l0, l1), (w0, w1)) = (level[..2 * n].split_at(n), luma[..2 * n].split_at(n));
        let (slope, lift, u, v) = (&mut lines.slope.as_chunks_mut::<2>().0[..n], &mut lines.lift.as_chunks_mut::<2>().0[..n], &mut u[..n], &mut v[..n]);
        for i in 0..n {
            let by0 = (luma_of(r0[i], g0[i], b0[i]) - w0[i]) * 219.0;
            let by1 = (luma_of(r1[i], g1[i], b1[i]) - w1[i]) * 219.0;
            // Held to what fits the 16 bits, which only a pair of near-equal pixels goes past
            let k = ((by1 - by0) / (l1[i] - l0[i]).max(1.0)).clamp(-4.9, 2.9);
            slope[i] = [whole((1.0 + k) * 8192.0) as i16; 2];
            lift[i] = [whole((by0 - l0[i] * k) * 32.0) as i16; 2];
        }
        for i in 0..n {
            let (r, g, b) = (r0[i] + r1[i], g0[i] + g1[i], b0[i] + b1[i]);
            u[i] = byte(128.0 - 18.898 * r - 37.102 * g + 56.0 * b);
            v[i] = byte(128.0 + 56.0 * r - 46.893 * g - 9.107 * b);
        }
    }
}

crate::avx2_too! {
    fn lines_of(k: &[f32], add: &[f32], slope: &mut [i16], lift: &mut [i16]) {
        for (o, v) in slope.as_chunks_mut::<2>().0.iter_mut().zip(k) {
            *o = [whole(*v * 8192.0) as i16; 2];
        }
        for (o, v) in lift.as_chunks_mut::<2>().0.iter_mut().zip(add) {
            *o = [whole(*v * 32.0) as i16; 2];
        }
    }
}

crate::lanes_too! {
    fn move_row<L>(slope: &[i16], lift: &[i16], y: &mut [u8]) {
        let half = L::all(16);
        for ((y, slope), lift) in y.chunks_mut(L::N).zip(slope.chunks(L::N)).zip(lift.chunks(L::N)) {
            L::load_bytes(y).up::<7>().times(L::load(slope)).plus(L::load(lift)).plus(half).down::<5>().store_bytes(y);
        }
    }
}

/// The mean brightness of each 2 x 2 block of two rows, in levels.
pub fn means(y0: &[u8], y1: &[u8], out: &mut [f32]) {
    mean_row(y0, y1, out);
    if y0.len() % 2 == 1 {
        out[y0.len() / 2] = (y0[y0.len() - 1] as f32 + y1[y0.len() - 1] as f32) * 0.5;
    }
}

crate::avx2_too! {
    fn mean_row(y0: &[u8], y1: &[u8], out: &mut [f32]) {
        for (o, (a, b)) in out.iter_mut().zip(y0.as_chunks::<2>().0.iter().zip(y1.as_chunks::<2>().0)) {
            *o = (a[0] as u16 + a[1] as u16 + b[0] as u16 + b[1] as u16) as f32 * 0.25;
        }
    }
}

/// Runs work(row of blocks, colours) over the picture and puts the colours it leaves back.
pub fn each_block_row(p: &mut Planes, work: impl Fn(usize, &mut Blocks) + Sync) {
    let (w, n) = (p.w, p.w.div_ceil(2));
    in_block_rows(p, |first, y, u, v| {
        let mut blocks = Blocks::new(n);
        // An odd edge is the pixels there are, twice
        let (mut top, mut low) = (vec![0u8; 2 * n], vec![0u8; 2 * n]);
        for (k, ((y, u), v)) in y.chunks_mut(2 * w).zip(u.chunks_mut(n)).zip(v.chunks_mut(n)).enumerate() {
            let one = y.len() < 2 * w;
            let (y0, y1) = y.split_at_mut(w);
            if w == 2 * n && !one {
                blocks.load(y0, y1, u, v);
                work(first + k, &mut blocks);
                blocks.store(y0, y1, u, v);
                continue;
            }
            let from: &[u8] = if one { y0 } else { y1 };
            low[..w].copy_from_slice(from);
            top[..w].copy_from_slice(y0);
            (top[2 * n - 1], low[2 * n - 1]) = (top[w - 1], low[w - 1]);
            blocks.load(&top, &low, u, v);
            work(first + k, &mut blocks);
            blocks.store(&mut top, &mut low, u, v);
            y0.copy_from_slice(&top[..w]);
            y1.copy_from_slice(&low[..y1.len()]);
        }
    });
}

/// What each block of the picture is, worked out by read(colours, row of the result): for a look at the whole picture before it is changed.
pub fn look_at_blocks<T: Send + Default + Clone>(p: &Planes, per_block: usize, read: impl Fn(&Blocks, &mut [T]) + Sync) -> Vec<T> {
    let (w, n) = (p.w, p.w.div_ceil(2));
    let mut out = vec![T::default(); n * p.h.div_ceil(2) * per_block];
    in_rows(&mut out, n * per_block, |first, rows| {
        let mut blocks = Blocks::new(n);
        let mut edge = [vec![0u8; 2 * n], vec![0u8; 2 * n]];
        for (k, out) in rows.chunks_exact_mut(n * per_block).enumerate() {
            let j = first + k;
            let lines = [2 * j, (2 * j + 1).min(p.h - 1)].map(|y| &p.y[y * w..][..w]);
            let (u, v) = (&p.u[j * n..][..n], &p.v[j * n..][..n]);
            if w == 2 * n {
                blocks.load(lines[0], lines[1], u, v);
            } else {
                for (e, l) in edge.iter_mut().zip(lines) {
                    e[..w].copy_from_slice(l);
                    e[w] = l[w - 1];
                }
                blocks.load(&edge[0], &edge[1], u, v);
            }
            read(&blocks, out);
        }
    });
    out
}

/// A row with `n` more values at each end, the edge ones again.
pub fn padded<T: Copy>(row: &[T], n: usize, out: &mut Vec<T>) {
    out.clear();
    out.extend(std::iter::repeat_n(row[0], n));
    out.extend_from_slice(row);
    out.extend(std::iter::repeat_n(row[row.len() - 1], n));
}

/// The picture as it was, in a buffer from the stream's spare ones.
pub struct Copied(pub Vec<u8>);

impl Copied {
    pub fn of(plane: &[u8]) -> Copied {
        let mut kept = spare_bytes(plane.len());
        kept.copy_from_slice(plane);
        Copied(kept)
    }
}

impl Drop for Copied {
    fn drop(&mut self) {
        crate::image::keep_bytes(std::mem::take(&mut self.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: usize, h: usize, format: PixelFormat) -> Frame {
        let data = (0..format.size(w as u32, h as u32)).map(|i| if i % 4 == 3 && matches!(format, PixelFormat::Rgba | PixelFormat::Bgra) { 255 } else { (40 + i * 7 % 160) as u8 }).collect();
        Frame::new(w as u32, h as u32, format, data)
    }

    #[test]
    fn colours_left_alone_come_back_as_they_were() {
        for (w, h) in [(64usize, 36usize), (63, 35), (2, 2), (1, 1), (5, 1)] {
            for format in [PixelFormat::I420, PixelFormat::Nv12, PixelFormat::Rgba, PixelFormat::Bgra] {
                let before = frame(w, h, format);
                // Only colours that RGB can hold come back the same from there
                let mut kept = before.clone();
                on_planes(&mut kept, |p| p.u.fill(128));
                on_planes(&mut kept, |p| p.v.fill(128));
                let mut after = kept.clone();
                on_planes(&mut after, |p| each_block_row(p, |_, _| ()));
                let most = kept.data.iter().zip(after.data.iter()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                assert!(most <= if format == PixelFormat::I420 || format == PixelFormat::Nv12 { 1 } else { 2 }, "{format:?} {w}x{h}: {most}");
            }
        }
    }

    #[test]
    fn a_byte_is_the_nearest_one_inside_its_limits() {
        for (v, want) in [(-3.0, 0), (0.4, 0), (0.6, 1), (99.49, 99), (254.7, 255), (900.0, 255), (f32::NAN, 0), (f32::INFINITY, 255)] {
            assert_eq!(byte(v), want, "{v}");
        }
        assert_eq!([whole(-7.4), whole(-7.6), whole(3.2)], [-7, -8, 3]);
    }

    #[test]
    fn each_pixel_moves_along_its_blocks_line() {
        let (mut y, mut u, mut v) = (vec![50u8, 90, 130, 170], vec![128u8], vec![128u8]);
        each_block_row(&mut Planes { y: &mut y, u: &mut u, v: &mut v, w: 2, h: 2 }, |_, b| [&mut b.r, &mut b.g, &mut b.b].into_iter().for_each(|c| c.iter_mut().for_each(|c| *c *= 0.5)));
        assert_eq!(y, [33, 53, 73, 93]);
    }
}
