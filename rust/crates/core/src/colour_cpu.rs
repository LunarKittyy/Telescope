//! The colour LUT without the graphics card: what the Colour stage runs while core::balance says the card has no room. It has to pass for
//! the shader, so a picture is graded by its 2 x 2 blocks, which share a colour sample as on the card's way out (blocks.rs).

use crate::colour::{Baked, LEVELS};
use crate::frame::{CpuStep, Frame, FrameContext, PixelFormat};
use crate::blocks::{byte, each_block_row_with, luma_of, on_planes, Planes};
use crate::image::over_rows;
use std::sync::Arc;

/// Where one 8-bit level lands along a side of the cube.
#[derive(Clone, Copy, Default)]
struct Spot {
    low: u32,
    /// How far towards the next point, 0..1 in 15 bits.
    weight: i16,
}

struct Cube {
    size: usize,
    /// [b][g][r] in 15 bits, which is what a vector's rounding multiply takes. The fourth is how fast brightness goes up there as all three colours do, 4096 for as fast as it did.
    points: Vec<[i16; 4]>,
    spots: [Spot; LEVELS],
}

enum Tables {
    Levels(Box<[[u8; LEVELS]; 3]>),
    Cube(Box<Cube>),
}

/// A baked LUT made ready for pixels, up front so a swap doesn't have to wait for anything.
pub struct Graded {
    tables: Arc<Tables>,
}

fn to_16(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0 + 0.5) as u16
}

impl Graded {
    pub fn new(baked: &Baked) -> Graded {
        let tables = match baked {
            Baked::Table(t) => {
                let mut levels = Box::new([[0u8; LEVELS]; 3]);
                for (i, px) in t.as_chunks::<3>().0.iter().enumerate().take(LEVELS) {
                    for c in 0..3 {
                        // Through 16 bits like the pictures the shader reads
                        levels[c][i] = ((to_16(px[c]) as u32 * 255 + 32767) / 65535) as u8;
                    }
                }
                Tables::Levels(levels)
            }
            // A cube whose size doesn't match its points can't be walked safely; it grades nothing
            Baked::Cube { size, rgb } if *size < 2 || size.checked_pow(3).and_then(|n| n.checked_mul(3)) != Some(rgb.len()) => {
                log::warn!("A colour cube of size {size} with {} values was ignored", rgb.len());
                let mut levels = Box::new([[0u8; LEVELS]; 3]);
                for level in levels.iter_mut() {
                    *level = std::array::from_fn(|i| i as u8);
                }
                Tables::Levels(levels)
            }
            Baked::Cube { size, rgb } => {
                let point = |v: f32| (to_16(v) >> 1) as i16;
                let (n, colours) = (*size, rgb.as_chunks::<3>().0);
                let light = |i: usize| luma_of(colours[i][0].clamp(0.0, 1.0), colours[i][1].clamp(0.0, 1.0), colours[i][2].clamp(0.0, 1.0));
                let points = colours.iter().enumerate().map(|(i, p)| {
                    // From a step down the grey line to a step up it, where the cube has them
                    let place = [i % n, i / n % n, i / (n * n)];
                    let (up, down) = (place.iter().all(|c| c + 1 < n) as usize, place.iter().all(|c| *c > 0) as usize);
                    let step = 1 + n + n * n;
                    let rise = (light(i + up * step) - light(i - down * step)) * (n - 1) as f32 / (up + down).max(1) as f32;
                    // At a corner off the grey line there is no step either way
                    let rise = if up + down == 0 { 1.0 } else { rise.clamp(-7.9, 7.9) };
                    [point(p[0]), point(p[1]), point(p[2]), (rise * STEEP) as i16]
                }).collect();
                let mut spots = [Spot::default(); LEVELS];
                for (level, spot) in spots.iter_mut().enumerate() {
                    let at = level as f32 / 255.0 * (*size - 1) as f32;
                    let low = (at as usize).min(*size - 2);
                    *spot = Spot { low: low as u32, weight: ((at - low as f32) * 32767.0 + 0.5) as i16 };
                }
                Tables::Cube(Box::new(Cube { size: *size, points, spots }))
            }
        };
        Graded { tables: Arc::new(tables) }
    }

    fn grade(&self, r: &mut [u8], g: &mut [u8], b: &mut [u8]) {
        match &*self.tables {
            Tables::Levels(levels) => {
                table_row(&levels[0], r);
                table_row(&levels[1], g);
                table_row(&levels[2], b);
            }
            Tables::Cube(cube) => cube_row(cube, r, g, b, &mut vec![0; r.len()]),
        }
    }

    /// The planes graded by 2 x 2 blocks. Tables take each block's darkest and brightest pixel. The cube costs a lot more to look things up in, so a block with little
    /// between those is looked up once, in its middle, and its pixels follow how brightness goes there.
    fn planar(&self, planes: &mut Planes) {
        struct Scratch {
            r: Vec<u8>,
            g: Vec<u8>,
            b: Vec<u8>,
            busy: Vec<usize>,
            rise: Vec<i16>,
        }
        each_block_row_with(planes, |half| {
            let room = 3 * half;
            Scratch { r: vec![0; room], g: vec![0; room], b: vec![0; room], busy: Vec::with_capacity(half), rise: vec![0; room] }
        }, |_, blocks, s| {
            let n = blocks.r.len();
            let half = n / 2;
            let Tables::Cube(cube) = &*self.tables else {
                let (r, g, b) = (&mut s.r[..n], &mut s.g[..n], &mut s.b[..n]);
                to_bytes(&blocks.r, r);
                to_bytes(&blocks.g, g);
                to_bytes(&blocks.b, b);
                self.grade(r, g, b);
                from_bytes(r, &mut blocks.r);
                from_bytes(g, &mut blocks.g);
                from_bytes(b, &mut blocks.b);
                return;
            };
            let (dark, bright) = blocks.level.split_at(half);
            s.busy.clear();
            for i in 0..half {
                if bright[i] - dark[i] > ONE_LOOK {
                    s.busy.push(i);
                }
            }
            let nb = s.busy.len();
            // The middles, then the darkest of the busy blocks, then their brightest
            let looks = half + 2 * nb;
            for (c, out) in [&blocks.r, &blocks.g, &blocks.b].into_iter().zip([&mut s.r, &mut s.g, &mut s.b]) {
                middles(&c[..half], &c[half..], &mut out[..half]);
                for (k, &i) in s.busy.iter().enumerate() {
                    out[half + k] = byte(c[i] * 255.0);
                    out[half + nb + k] = byte(c[half + i] * 255.0);
                }
            }
            cube_row(cube, &mut s.r[..looks], &mut s.g[..looks], &mut s.b[..looks], &mut s.rise[..looks]);
            for (c, seen) in [&mut blocks.r, &mut blocks.g, &mut blocks.b].into_iter().zip([&s.r, &s.g, &s.b]) {
                around_middles(&seen[..half], &s.rise[..half], &blocks.luma, c);
                for (k, &i) in s.busy.iter().enumerate() {
                    c[i] = seen[half + k] as f32 * (1.0 / 255.0);
                    c[half + i] = seen[half + nb + k] as f32 * (1.0 / 255.0);
                }
            }
        });
    }

    fn packed(&self, data: &mut [u8], w: usize, red: usize) {
        const RUN: usize = 256;
        over_rows(data, w * 4, |_, line| {
            let (mut r, mut g, mut b) = ([0u8; RUN], [0u8; RUN], [0u8; RUN]);
            for run in line.chunks_mut(RUN * 4) {
                let n = run.len() / 4;
                for (i, px) in run.as_chunks::<4>().0.iter().enumerate() {
                    (r[i], g[i], b[i]) = (px[red], px[1], px[2 - red]);
                }
                self.grade(&mut r[..n], &mut g[..n], &mut b[..n]);
                for (i, px) in run.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    px[red] = r[i];
                    px[1] = g[i];
                    px[2 - red] = b[i];
                    px[3] = 255;
                }
            }
        });
    }
}

crate::avx2_too! {
    /// One 8-bit plane of a row through its table.
    fn table_row(table: &[u8; LEVELS], plane: &mut [u8]) {
        for v in plane {
            *v = table[*v as usize];
        }
    }
}

/// What a rise of 1 is in a point's fourth value.
const STEEP: f32 = 4096.0;

/// How many levels a block's darkest and brightest pixel can be apart to be looked up as one.
const ONE_LOOK: f32 = 24.0;

/// From a point's 15 bits to 8, rounded.
#[inline(always)]
fn down(v: i32) -> u8 {
    ((v * 255 + (1 << 14)) >> 15) as u8
}

/// A row of pixels through the cube, interpolated in three steps as the shader mixes them, and how fast brightness rises at each.
fn cube_row(cube: &Cube, r: &mut [u8], g: &mut [u8], b: &mut [u8], rise: &mut [i16]) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: the processor was just asked whether it has AVX2
        return unsafe { cube_row_wide(cube, r, g, b, rise) };
    }
    #[cfg(target_arch = "x86_64")]
    if crate::image::sse41_wanted() {
        // SAFETY: the processor was just asked whether it has SSE4.1
        return unsafe { cube_row_narrow(cube, r, g, b, rise) };
    }
    cube_row_plain(cube, r, g, b, rise);
}

fn cube_row_plain(cube: &Cube, r: &mut [u8], g: &mut [u8], b: &mut [u8], rise: &mut [i16]) {
    #[inline(always)]
    fn mix(a: [i16; 4], c: [i16; 4], weight: i16) -> [i16; 4] {
        std::array::from_fn(|i| a[i].wrapping_add(((c[i].wrapping_sub(a[i]) as i32 * weight as i32 + (1 << 14)) >> 15) as i16))
    }
    let n = cube.size;
    let (dg, db) = (n, n * n);
    for ((r, rise), (g, b)) in r.iter_mut().zip(rise).zip(g.iter_mut().zip(b.iter_mut())) {
        let (sr, sg, sb) = (cube.spots[*r as usize], cube.spots[*g as usize], cube.spots[*b as usize]);
        let at = sb.low as usize * db + sg.low as usize * dg + sr.low as usize;
        let c = &cube.points[at..at + db + dg + 2];
        let near = mix(mix(c[0], c[1], sr.weight), mix(c[dg], c[dg + 1], sr.weight), sg.weight);
        let high = mix(mix(c[db], c[db + 1], sr.weight), mix(c[db + dg], c[db + dg + 1], sr.weight), sg.weight);
        let out = mix(near, high, sb.weight);
        (*r, *g, *b, *rise) = (down(out[0] as i32), down(out[1] as i32), down(out[2] as i32), out[3]);
    }
}

/// Packs all 4 red pairs of a pixel into a single 256-bit AVX2 lerp and both green pairs into a single 128-bit lerp,
/// and computes the final 15-to-8-bit rounding multiply in SIMD (identical arithmetic to `cube_row_plain`).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn cube_row_wide(cube: &Cube, r: &mut [u8], g: &mut [u8], b: &mut [u8], rise: &mut [i16]) {
    use std::arch::x86_64::*;
    let n = cube.size;
    let (dg, db) = (n, n * n);
    let len = r.len().min(g.len()).min(b.len()).min(rise.len());
    let pts = cube.points.as_ptr();
    assert!(cube.points.len() >= n * n * n && cube.spots.iter().all(|s| (s.low as usize) + 2 <= n));
    let scale255 = _mm_set1_epi16(255);
    #[target_feature(enable = "avx2")]
    #[inline]
    unsafe fn one(pts: *const [i16; 4], dg: usize, db: usize, sr: Spot, sg: Spot, sb: Spot, scale255: __m128i) -> (u8, u8, u8, i16) {
        let at = sb.low as usize * db + sg.low as usize * dg + sr.low as usize;
        // SAFETY: all spot.low <= n - 2 and pts.len() >= n^3, so at + db + dg + 1 < pts.len()
        let (p0, p1, p2, p3) = unsafe {
            (
                _mm_loadu_si128(pts.add(at).cast()),
                _mm_loadu_si128(pts.add(at + dg).cast()),
                _mm_loadu_si128(pts.add(at + db).cast()),
                _mm_loadu_si128(pts.add(at + db + dg).cast()),
            )
        };
        let from = _mm256_set_m128i(_mm_unpacklo_epi64(p2, p3), _mm_unpacklo_epi64(p0, p1));
        let to = _mm256_set_m128i(_mm_unpackhi_epi64(p2, p3), _mm_unpackhi_epi64(p0, p1));
        let red = _mm256_add_epi16(from, _mm256_mulhrs_epi16(_mm256_sub_epi16(to, from), _mm256_set1_epi16(sr.weight)));
        let r_lo = _mm256_castsi256_si128(red);
        let r_hi = _mm256_extracti128_si256::<1>(red);
        let g_from = _mm_unpacklo_epi64(r_lo, r_hi);
        let g_to = _mm_unpackhi_epi64(r_lo, r_hi);
        let gb = _mm_add_epi16(g_from, _mm_mulhrs_epi16(_mm_sub_epi16(g_to, g_from), _mm_set1_epi16(sg.weight)));
        let high = _mm_unpackhi_epi64(gb, gb);
        let out = _mm_add_epi16(gb, _mm_mulhrs_epi16(_mm_sub_epi16(high, gb), _mm_set1_epi16(sb.weight)));
        // _mm_mulhrs_epi16(v, 255) == ((v * 255 + 16384) >> 15) for all v in 0..=32767
        let rgb = _mm_cvtsi128_si64(_mm_mulhrs_epi16(out, scale255)) as u64;
        let rise = _mm_extract_epi16::<3>(out) as i16;
        (rgb as u8, (rgb >> 16) as u8, (rgb >> 32) as u8, rise)
    }
    let spots = &cube.spots;
    let mut i = 0;
    while i + 2 <= len {
        // SAFETY: i + 1 < len <= all four slices; one() is called inside target_feature(avx2)
        unsafe {
            let (sr0, sg0, sb0) = (*spots.get_unchecked(*r.get_unchecked(i) as usize), *spots.get_unchecked(*g.get_unchecked(i) as usize), *spots.get_unchecked(*b.get_unchecked(i) as usize));
            let (sr1, sg1, sb1) = (*spots.get_unchecked(*r.get_unchecked(i + 1) as usize), *spots.get_unchecked(*g.get_unchecked(i + 1) as usize), *spots.get_unchecked(*b.get_unchecked(i + 1) as usize));
            let (r0, g0, b0, ri0) = one(pts, dg, db, sr0, sg0, sb0, scale255);
            let (r1, g1, b1, ri1) = one(pts, dg, db, sr1, sg1, sb1, scale255);
            *r.get_unchecked_mut(i) = r0;
            *g.get_unchecked_mut(i) = g0;
            *b.get_unchecked_mut(i) = b0;
            *rise.get_unchecked_mut(i) = ri0;
            *r.get_unchecked_mut(i + 1) = r1;
            *g.get_unchecked_mut(i + 1) = g1;
            *b.get_unchecked_mut(i + 1) = b1;
            *rise.get_unchecked_mut(i + 1) = ri1;
        }
        i += 2;
    }
    if i < len {
        // SAFETY: i < len
        unsafe {
            let (sr0, sg0, sb0) = (*spots.get_unchecked(*r.get_unchecked(i) as usize), *spots.get_unchecked(*g.get_unchecked(i) as usize), *spots.get_unchecked(*b.get_unchecked(i) as usize));
            let (r0, g0, b0, ri0) = one(pts, dg, db, sr0, sg0, sb0, scale255);
            *r.get_unchecked_mut(i) = r0;
            *g.get_unchecked_mut(i) = g0;
            *b.get_unchecked_mut(i) = b0;
            *rise.get_unchecked_mut(i) = ri0;
        }
    }
}

/// cube_row_wide on 128 bit lanes, for a processor with SSE4.1 but no AVX2: the same arithmetic, so the same bytes.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
fn cube_row_narrow(cube: &Cube, r: &mut [u8], g: &mut [u8], b: &mut [u8], rise: &mut [i16]) {
    use std::arch::x86_64::*;
    let n = cube.size;
    let (dg, db) = (n, n * n);
    let last = cube.points.len() - (db + dg + 2);
    for ((r, rise), (g, b)) in r.iter_mut().zip(rise).zip(g.iter_mut().zip(b.iter_mut())) {
        let (sr, sg, sb) = (cube.spots[*r as usize], cube.spots[*g as usize], cube.spots[*b as usize]);
        let at = (sb.low as usize * db + sg.low as usize * dg + sr.low as usize).min(last);
        // SAFETY: at is at most last, so each load's two points are inside points
        let pair = |i: usize| unsafe { _mm_loadu_si128(cube.points.as_ptr().add(i).cast()) };
        let weight = _mm_set1_epi16(sr.weight);
        let along_red = |v: __m128i| {
            let (from, to) = (_mm_unpacklo_epi64(v, v), _mm_unpackhi_epi64(v, v));
            _mm_add_epi16(from, _mm_mulhrs_epi16(_mm_sub_epi16(to, from), weight))
        };
        let lerp = |from: __m128i, to: __m128i, weight: i16| _mm_add_epi16(from, _mm_mulhrs_epi16(_mm_sub_epi16(to, from), _mm_set1_epi16(weight)));
        let near = lerp(along_red(pair(at)), along_red(pair(at + dg)), sg.weight);
        let high = lerp(along_red(pair(at + db)), along_red(pair(at + db + dg)), sg.weight);
        let out = _mm_cvtsi128_si64(lerp(near, high, sb.weight)) as u64;
        (*r, *g, *b, *rise) = (down((out & 0xffff) as i32), down((out >> 16 & 0xffff) as i32), down((out >> 32 & 0xffff) as i32), (out >> 48) as i16);
    }
}

crate::avx2_too! {
    fn to_bytes(from: &[f32], to: &mut [u8]) {
        for (t, f) in to.iter_mut().zip(from) {
            *t = byte(*f * 255.0);
        }
    }
}

crate::avx2_too! {
    fn from_bytes(from: &[u8], to: &mut [f32]) {
        for (t, f) in to.iter_mut().zip(from) {
            *t = *f as f32 * (1.0 / 255.0);
        }
    }
}

crate::avx2_too! {
    fn middles(dark: &[f32], bright: &[f32], out: &mut [u8]) {
        for (o, (a, b)) in out.iter_mut().zip(dark.iter().zip(bright)) {
            *o = byte((a + b) * 127.5);
        }
    }
}

crate::avx2_too! {
    /// A block's darkest and brightest pixel from its graded middle: as far to either side as they were, times the rise there. All three colours move alike, which is all brightness needs.
    fn around_middles(middle: &[u8], rise: &[i16], luma: &[f32], c: &mut [f32]) {
        let n = middle.len();
        let ((dark, bright), (low, high)) = (c[..2 * n].split_at_mut(n), luma[..2 * n].split_at(n));
        let rise = &rise[..n];
        for i in 0..n {
            let to = middle[i] as f32 * (1.0 / 255.0);
            let by = (high[i] - low[i]) * 0.5 * rise[i] as f32 * (1.0 / STEEP);
            dark[i] = to - by;
            bright[i] = to + by;
        }
    }
}

impl CpuStep for Graded {
    fn pixels_only(&self) -> bool {
        true
    }

    fn process(&mut self, frame: &mut Frame, _ctx: &dyn FrameContext) {
        let w = frame.width as usize;
        match frame.format {
            PixelFormat::I420 | PixelFormat::Nv12 => on_planes(frame, |planes| self.planar(planes)),
            PixelFormat::Rgba => self.packed(frame.data_mut(), w, 0),
            PixelFormat::Bgra => self.packed(frame.data_mut(), w, 2),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::colour::{bake, lattice};
    use crate::host::ColourStage;

    fn cube(f: impl Fn(f32) -> f32, per_channel: bool) -> Baked {
        let mut rgb = lattice(33);
        // Red leaks into blue, so a grade that keeps channels apart wouldn't pass by accident
        for px in rgb.as_chunks_mut::<3>().0 {
            let mixed = (px[0] * 0.2 + px[2] * 0.8).clamp(0.0, 1.0);
            *px = [f(px[0]), f(px[1]), if per_channel { f(px[2]) } else { f(mixed) }];
        }
        let table = per_channel.then(|| Arc::new((0..LEVELS).flat_map(|i| [f(i as f32 / 255.0); 3]).collect::<Vec<f32>>()));
        bake(&[&ColourStage::new(33, Arc::new(rgb), table)], None).unwrap()
    }

    fn noise(len: usize) -> Vec<u8> {
        let mut x = 7u32;
        (0..len).map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        }).collect()
    }

    struct Nothing;

    impl FrameContext for Nothing {
        fn source_id(&self) -> &str {
            ""
        }
        fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
            None
        }
        fn colour_preview(&self, frame: &Frame) -> Frame {
            frame.clone()
        }
    }

    #[test]
    fn pixels_come_out_as_the_lut_says() {
        for lut in [cube(|v| v * v, true), cube(|v| v.sqrt(), false)] {
            let graded = Graded::new(&lut);
            let px = noise(4096 * 3);
            let (mut r, mut g, mut b): (Vec<u8>, Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new(), Vec::new());
            for p in px.as_chunks::<3>().0 {
                r.push(p[0]);
                g.push(p[1]);
                b.push(p[2]);
            }
            graded.grade(&mut r, &mut g, &mut b);
            for (i, p) in px.as_chunks::<3>().0.iter().enumerate() {
                let want = lut.apply(*p);
                for (have, want) in [r[i], g[i], b[i]].into_iter().zip(want) {
                    assert!((have as i32 - want as i32).abs() <= 1, "{p:?}: {:?} and {want:?}", [r[i], g[i], b[i]]);
                }
            }
        }
    }

    #[test]
    fn a_cube_of_the_wrong_size_grades_nothing() {
        for (size, len) in [(33, 3 * 5), (1, 3), (0, 0), (usize::MAX, 3), (4, 3 * 64 + 3)] {
            let graded = Graded::new(&Baked::Cube { size, rgb: vec![0.5; len] });
            let px = noise(3000);
            let (mut r, mut g, mut b) = (px[..1000].to_vec(), px[1000..2000].to_vec(), px[2000..].to_vec());
            graded.grade(&mut r, &mut g, &mut b);
            assert!(r == px[..1000] && g == px[1000..2000] && b == px[2000..], "{size} {len}");
        }
    }

    #[test]
    fn the_vector_way_through_the_cube_gives_what_the_plain_way_does() {
        let Baked::Cube { .. } = cube(|v| v, false) else { panic!("a cube") };
        let graded = Graded::new(&cube(|v| v.sqrt(), false));
        let Tables::Cube(tables) = &*graded.tables else { panic!("a cube") };
        let px = noise(30_000);
        let (mut r, mut g, mut b) = (px[..10_000].to_vec(), px[10_000..20_000].to_vec(), px[20_000..].to_vec());
        let (mut r2, mut g2, mut b2) = (r.clone(), g.clone(), b.clone());
        let (mut rise, mut rise2) = (vec![0; r.len()], vec![0; r.len()]);
        cube_row(tables, &mut r, &mut g, &mut b, &mut rise);
        cube_row_plain(tables, &mut r2, &mut g2, &mut b2, &mut rise2);
        assert!(rise.iter().zip(&rise2).all(|(a, b)| a.abs_diff(*b) <= 2));
        for (a, b) in r.iter().chain(&g).chain(&b).zip(r2.iter().chain(&g2).chain(&b2)) {
            assert!((*a as i32 - *b as i32).abs() <= 1);
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn the_sse41_way_through_the_cube_gives_the_avx2_bytes() {
        if !std::arch::is_x86_feature_detected!("avx2") {
            return;
        }
        let graded = Graded::new(&cube(|v| v.sqrt(), false));
        let Tables::Cube(tables) = &*graded.tables else { panic!("a cube") };
        let px = noise(30_000);
        let (mut r, mut g, mut b) = (px[..10_000].to_vec(), px[10_000..20_000].to_vec(), px[20_000..].to_vec());
        let (mut r2, mut g2, mut b2) = (r.clone(), g.clone(), b.clone());
        let (mut rise, mut rise2) = (vec![0; r.len()], vec![0; r.len()]);
        // SAFETY: AVX2 was asked above, which brings SSE4.1
        unsafe {
            cube_row_wide(tables, &mut r, &mut g, &mut b, &mut rise);
            cube_row_narrow(tables, &mut r2, &mut g2, &mut b2, &mut rise2);
        }
        assert!(r == r2 && g == g2 && b == b2 && rise == rise2);
    }

    #[test]
    fn a_grade_that_changes_nothing_keeps_a_smooth_picture_as_it_is() {
        let lut = cube(|v| v, true);
        let (w, h) = (64usize, 36usize);
        let mut data: Vec<u8> = (0..h).flat_map(|y| (0..w).map(move |x| (40 + x * 2 + y) as u8)).collect();
        data.extend((0..2 * (w / 2) * (h / 2)).map(|_| 128));
        let mut frame = Frame::new(w as u32, h as u32, PixelFormat::I420, data.clone());
        Graded::new(&lut).process(&mut frame, &Nothing);
        assert!(frame.data.iter().zip(&data).all(|(a, b)| (*a as i32 - *b as i32).abs() <= 1));
    }

    #[test]
    fn every_format_and_an_odd_size_keep_their_shape() {
        let lut = cube(|v| 1.0 - v, false);
        for (w, h) in [(64u32, 36u32), (63, 35), (2, 2), (1, 1)] {
            for format in [PixelFormat::I420, PixelFormat::Nv12, PixelFormat::Rgba, PixelFormat::Bgra] {
                let mut frame = Frame::new(w, h, format, noise(format.size(w, h)));
                let (size, before) = (frame.data.len(), frame.data.clone());
                Graded::new(&lut).process(&mut frame, &Nothing);
                assert_eq!(frame.data.len(), size);
                assert!(*frame.data != *before, "{format:?} {w}x{h}");
            }
        }
    }

    #[test]
    fn a_picture_of_only_edges_is_graded_as_the_lut_says() {
        // Every block has black and white in it, so each is looked up at its darkest and its brightest
        let lut = cube(|v| v * v, false);
        let (w, h) = (64usize, 36usize);
        let mut data: Vec<u8> = (0..w * h).map(|i| if i % 2 == 0 { 60 } else { 200 }).collect();
        data.extend(vec![128; w * h / 2]);
        let mut frame = Frame::new(w as u32, h as u32, PixelFormat::I420, data);
        Graded::new(&lut).process(&mut frame, &Nothing);
        for (i, y) in [60u8, 200].into_iter().enumerate() {
            let grey = ((y as f32 - 16.0) * 255.0 / 219.0).round() as u8;
            let [r, g, b] = lut.apply([grey; 3]).map(f32::from);
            let want = 16.0 + luma_of(r, g, b) * 219.0 / 255.0;
            assert!((frame.data[i] as f32 - want).abs() <= 1.5, "{y}: {} and {want}", frame.data[i]);
        }
    }

    #[test]
    fn red_and_blue_swap_places_in_bgra() {
        let lut = cube(|v| v * 0.5, true);
        let mut rgba = Frame::new(1, 1, PixelFormat::Rgba, vec![200, 100, 50, 7]);
        let mut bgra = Frame::new(1, 1, PixelFormat::Bgra, vec![50, 100, 200, 7]);
        let mut graded = Graded::new(&lut);
        graded.process(&mut rgba, &Nothing);
        graded.process(&mut bgra, &Nothing);
        assert_eq!(rgba.data[..3], [100, 50, 25]);
        assert_eq!(bgra.data[..], [25, 50, 100, 255]);
    }

    #[test]
    #[ignore = "timing bench, run with --release -- --ignored --nocapture --test-threads 1"]
    fn bench_grade() {
        let lut = cube(|v| v.sqrt(), false);
        let mut graded = Graded::new(&lut);
        let (w, h) = (3840usize, 2160usize);
        let source = Frame::new(w as u32, h as u32, PixelFormat::I420, noise(w * h * 3 / 2));
        let best = (0..12).map(|_| {
            let mut f = Frame::new(w as u32, h as u32, PixelFormat::I420, source.data.to_vec());
            let t = std::time::Instant::now();
            graded.process(&mut f, &Nothing);
            std::hint::black_box(&f);
            t.elapsed().as_secs_f64() * 1000.0
        }).fold(f64::MAX, f64::min);
        println!("4K I420 grade: {best:.2} ms");
    }
}
