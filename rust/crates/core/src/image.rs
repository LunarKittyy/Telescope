//! The OpenCV operations more than one crate needs to match Python's pictures to the byte: INTER_AREA and INTER_LINEAR scaling,
//! grey, and frames as plain RGB. Moved here from effects, since the vision service shrinks frames the same way.

use crate::frame::{Frame, PixelFormat};
use crate::workers::each_part;
use std::cell::RefCell;

/// A function whose plain row loops are built three times, for AVX2, for SSE4.1 and as they are, and picked by what the processor has.
#[macro_export]
macro_rules! avx2_too {
    ($(#[$doc:meta])* $vis:vis fn $name:ident $(<const $n:ident: usize>)? ($($arg:ident: $ty:ty),* $(,)?) $(-> $ret:ty)? $body:block) => {
        $(#[$doc])*
        $vis fn $name $(<const $n: usize>)? ($($arg: $ty),*) $(-> $ret)? {
            #[inline(always)]
            fn plain $(<const $n: usize>)? ($($arg: $ty),*) $(-> $ret)? $body
            #[cfg(target_arch = "x86_64")]
            #[target_feature(enable = "avx2")]
            fn wide $(<const $n: usize>)? ($($arg: $ty),*) $(-> $ret)? {
                plain($($arg),*)
            }
            #[cfg(target_arch = "x86_64")]
            #[target_feature(enable = "sse4.1")]
            fn mid $(<const $n: usize>)? ($($arg: $ty),*) $(-> $ret)? {
                plain($($arg),*)
            }
            #[cfg(target_arch = "x86_64")]
            if $crate::image::avx2_wanted() {
                // SAFETY: the processor was just asked whether it has AVX2
                return unsafe { wide($($arg),*) };
            }
            #[cfg(target_arch = "x86_64")]
            if $crate::image::sse41_wanted() {
                // SAFETY: the processor was just asked whether it has SSE4.1
                return unsafe { mid($($arg),*) };
            }
            plain($($arg),*)
        }
    };
}

/// Which build of an avx2_too function runs here.
#[cfg(target_arch = "x86_64")]
#[doc(hidden)]
pub use telescope_person_net::cpu::{avx2_wanted, sse41_wanted};
#[cfg(any(test, feature = "scalar-switch"))]
#[doc(hidden)]
pub use telescope_person_net::cpu::scalar_switch;

/// Rounds to a byte. The cast saturates, so this clamps too, and x86-64's baseline has no round instruction: f32::round is a call
/// to libm for every colour of every pixel, which alone used up a 1080p frame's time.
#[inline(always)]
pub fn byte(v: f32) -> u8 {
    (v + 0.5) as u8
}

/// v to the nearest whole number with ties to even, as OpenCV's cvRound. x86-64's baseline has an instruction for it, though
/// f64::round_ties_even still calls libm there.
#[inline(always)]
pub fn rint(v: f64) -> i32 {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::{_mm_cvtsd_si32, _mm_set_sd};
        // SAFETY: SSE2 is part of x86-64, and nothing here changes MXCSR from its round-to-nearest default
        unsafe { _mm_cvtsd_si32(_mm_set_sd(v)) }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        v.round_ties_even() as i32
    }
}

/// The buffers lent to this thread's work, and what they may hold.
struct Lent {
    held: Vec<Vec<u8>>,
    /// How many buffers the work has asked for (a step's own pool keeps only that many).
    asked: usize,
    /// Set for a pipeline's shared pool: the most bytes it keeps between steps.
    cap: Option<usize>,
}

thread_local! {
    // None outside a lend, so nothing is left behind once the step is gone
    static SPARES: RefCell<Option<Lent>> = const { RefCell::new(None) };
}

/// How many buffers a step keeps, and the size below which one isn't worth keeping.
const SPARE_BUFFERS: usize = 12;
const SPARE_ABOVE: usize = 16 * 1024;
/// The most buffers a shared pool holds while a step works (the bytes cap decides what stays after).
const SHARED_BUFFERS: usize = 24;

/// Runs a frame's work with held's buffers to draw on (spare_bytes) and whatever it finishes with added to them (keep_bytes).
/// Only as many as the frame asked for stay, the biggest ones, so buffers nothing draws on don't pile up.
/// Inside a SparePool's scope the pipeline's pool is used instead and held is left as it is.
pub fn with_spares<R>(held: &mut Vec<Vec<u8>>, work: impl FnOnce() -> R) -> R {
    if SPARES.with_borrow(Option::is_some) {
        return work();
    }
    struct Back<'a>(&'a mut Vec<Vec<u8>>);
    impl Drop for Back<'_> {
        fn drop(&mut self) {
            let (mut kept, asked) = SPARES.with_borrow_mut(Option::take).map(|l| (l.held, l.asked)).unwrap_or_default();
            kept.sort_by_key(|b| std::cmp::Reverse(b.capacity()));
            kept.truncate(asked);
            *self.0 = kept;
        }
    }
    SPARES.with_borrow_mut(|s| *s = Some(Lent { held: std::mem::take(held), asked: 0, cap: None }));
    let _back = Back(held);
    work()
}

/// One pool of spare buffers for all the steps of a pipeline, which run one after another: the most it keeps is a number of bytes,
/// not of buffers, so the peak is what the biggest step needs and not the sum of every step's.
#[derive(Default)]
pub struct SparePool {
    held: Vec<Vec<u8>>,
    /// Whether any work asked for a buffer since `take_asked`.
    asked: bool,
}

impl SparePool {
    /// Runs one step's work drawing on this pool (with_spares inside it joins in), keeping at most `cap` bytes of buffers afterwards.
    pub fn scope<R>(&mut self, cap: usize, work: impl FnOnce() -> R) -> R {
        struct Back<'a>(&'a mut Vec<Vec<u8>>, usize, &'a mut bool);
        impl Drop for Back<'_> {
            fn drop(&mut self) {
                let Some(mut lent) = SPARES.with_borrow_mut(Option::take) else { return };
                *self.2 |= lent.asked > 0;
                lent.held.sort_by_key(|b| std::cmp::Reverse(b.capacity()));
                let mut total = 0;
                lent.held.retain(|b| {
                    let fits = total + b.capacity() <= self.1;
                    if fits {
                        total += b.capacity();
                    }
                    fits
                });
                *self.0 = lent.held;
            }
        }
        // Inside another lend the outer one carries on: taking over would lose its buffers
        if SPARES.with_borrow(Option::is_some) {
            return work();
        }
        SPARES.with_borrow_mut(|s| *s = Some(Lent { held: std::mem::take(&mut self.held), asked: 0, cap: Some(cap) }));
        let _back = Back(&mut self.held, cap, &mut self.asked);
        work()
    }

    /// Whether any work asked for a buffer since the last call.
    pub fn take_asked(&mut self) -> bool {
        std::mem::take(&mut self.asked)
    }

    /// Lets go of every buffer; whether there were any.
    pub fn clear(&mut self) -> bool {
        !std::mem::take(&mut self.held).is_empty()
    }

    /// Bytes held between steps.
    pub fn bytes(&self) -> usize {
        self.held.iter().map(Vec::capacity).sum()
    }
}

/// The smallest spare that holds len bytes, while a step is lending any.
fn spare_for(len: usize) -> Option<Vec<u8>> {
    SPARES.with_borrow_mut(|s| {
        let lent = s.as_mut()?;
        lent.asked += 1;
        let (i, _) = lent.held.iter().enumerate().filter(|(_, b)| b.capacity() >= len).min_by_key(|(_, b)| b.capacity())?;
        Some(lent.held.swap_remove(i))
    })
}

/// A buffer of len bytes for work that writes every one of them: what's in it is whatever was left there.
pub fn spare_bytes(len: usize) -> Vec<u8> {
    match spare_for(len) {
        Some(mut buffer) => {
            buffer.resize(len, 0);
            buffer
        }
        None => vec![0; len],
    }
}

/// An empty buffer with room for len bytes, for work that pushes every byte: nothing is cleared first, which a new 4K picture's zeroes would cost.
pub fn spare_room(len: usize) -> Vec<u8> {
    let mut buffer = spare_for(len).unwrap_or_default();
    buffer.clear();
    buffer.reserve_exact(len);
    buffer
}

/// Hands a finished buffer back for the frame's other work and the next frame, if a step is lending any.
pub fn keep_bytes(buffer: Vec<u8>) {
    if buffer.capacity() < SPARE_ABOVE {
        return;
    }
    // Nothing to do this late in a thread's life
    let _ = SPARES.try_with(|s| {
        let mut s = s.borrow_mut();
        let Some(lent) = s.as_mut() else { return };
        let limit = if lent.cap.is_some() { SHARED_BUFFERS } else { SPARE_BUFFERS };
        if lent.held.len() < limit {
            lent.held.push(buffer);
        } else if let Some(smallest) = lent.held.iter_mut().min_by_key(|b| b.capacity()).filter(|b| b.capacity() < buffer.capacity()) {
            *smallest = buffer;
        }
    });
}

/// How many pixels the 4:2:0 row loops take at a time, split into planes on the stack.
const PLANAR_RUN: usize = 64;

/// Rows at or above this are worth spreading over threads, on a picture of at least this many bytes.
const BANDED_ROWS: usize = 256;
const BANDED_BYTES: usize = 512 * 1024;
/// More bands than threads, so a helper the system holds back only delays a little of the frame.
const BANDS: usize = 8;

fn banded<T>(rows: usize, data: &[T]) -> bool {
    rows >= BANDED_ROWS && size_of_val(data) >= BANDED_BYTES
}

/// band(its first row's index, its rows) over all of data, spread over the workers when the picture or its input is big enough.
fn over_bands_work<T: Send>(data: &mut [T], row_len: usize, work_bytes: usize, band: impl Fn(usize, &mut [T]) + Sync) {
    let rows = data.len() / row_len.max(1);
    if rows < 32 || work_bytes < BANDED_BYTES / 2 {
        band(0, data);
        return;
    }
    let per_band = rows.div_ceil(BANDS);
    let mut parts: Vec<&mut [T]> = data.chunks_mut(per_band * row_len).collect();
    each_part(&mut parts, |b, part| band(b * per_band, part));
}

/// band(its first row's index, its rows) over all of data, in a few bands of rows spread over the workers when the picture is big.
/// For work that keeps what it found on one row for the next.
pub fn over_bands<T: Send>(data: &mut [T], row_len: usize, band: impl Fn(usize, &mut [T]) + Sync) {
    let rows = data.len() / row_len.max(1);
    if !banded(rows, data) {
        band(0, data);
        return;
    }
    let per_band = rows.div_ceil(BANDS);
    let mut parts: Vec<&mut [T]> = data.chunks_mut(per_band * row_len).collect();
    each_part(&mut parts, |b, part| band(b * per_band, part));
}

/// row(index, its elements) for every row of data, in a few bands of rows spread over the workers when the picture is big.
pub fn over_rows<T: Send>(data: &mut [T], row_len: usize, row: impl Fn(usize, &mut [T]) + Sync) {
    over_bands(data, row_len, |first, part| part.chunks_exact_mut(row_len.max(1)).enumerate().for_each(|(i, line)| row(first + i, line)));
}

/// byte() for a value that can't be NaN, which lets the rounding go a vector at a time.
#[inline(always)]
pub(crate) fn byte_of(v: f32) -> u8 {
    // Not clamp, which lets a NaN through
    #[allow(clippy::manual_clamp)]
    let v = (v + 0.5).max(0.0).min(255.5);
    // SAFETY: max and min drop a NaN, so v is a number from 0 to 255.5
    unsafe { v.to_int_unchecked::<i32>() as u8 }
}

avx2_too! {
    /// A run of luma with its chroma, one value a pixel, as R, G, B. Luma below `black` counts as that.
    fn run_to_rgb(y: &[u8], u: &[u8], v: &[u8], black: f32, out: &mut [u8]) {
        let (mut r, mut g, mut b) = ([0u8; PLANAR_RUN], [0u8; PLANAR_RUN], [0u8; PLANAR_RUN]);
        let n = y.len().min(PLANAR_RUN);
        let (y, u, v) = (&y[..n], &u[..n], &v[..n]);
        for i in 0..n {
            let c = (y[i] as f32 - 16.0).max(black) * 1.164_383;
            let (d, e) = (u[i] as f32 - 128.0, v[i] as f32 - 128.0);
            r[i] = byte_of(c + 1.596_027 * e);
            g[i] = byte_of(c - 0.391_762 * d - 0.812_968 * e);
            b[i] = byte_of(c + 2.017_232 * d);
        }
        for (o, (r, (g, b))) in out.as_chunks_mut::<3>().0.iter_mut().zip(r.iter().zip(g.iter().zip(&b))) {
            *o = [*r, *g, *b];
        }
    }
}

avx2_too! {
    /// Chroma samples `step` apart, each given to its two pixels.
    fn doubled(from: &[u8], step: usize, out: &mut [u8; PLANAR_RUN]) {
        if step == 1 {
            out.as_chunks_mut::<2>().0.iter_mut().zip(from).for_each(|(o, v)| *o = [*v, *v]);
        } else {
            out.as_chunks_mut::<2>().0.iter_mut().zip(from.iter().step_by(step)).for_each(|(o, v)| *o = [*v, *v]);
        }
    }
}

/// Reads a 4:2:0 frame into out as R, G, B, BT.601 video range. None when the frame is too short for its size. Luma under black counts as black when floored is set.
pub fn read_420(frame: &Frame, out: &mut [u8], floored: bool) -> Option<()> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    if frame.data.len() < w * h + 2 * cw * ch {
        return None;
    }
    let black = if floored { 0.0 } else { -16.0 };
    let (y, chroma) = frame.data.split_at(w * h);
    let (u, v, step) = if frame.format == PixelFormat::Nv12 { (chroma, &chroma[1..], 2) } else { (chroma, &chroma[cw * ch..], 1) };
    over_rows(out, w * 3, |row, line| {
        let (ys, us, vs) = (&y[row * w..][..w], &u[(row / 2) * cw * step..], &v[(row / 2) * cw * step..]);
        // The vector kernel takes the whole 32 pixel blocks (4096 pixels at most at a time, so NV12's chroma is split into a pair of small arrays), the loop below the rest
        let mut done = 0;
        let (mut cu, mut cv) = ([0u8; 2048], [0u8; 2048]);
        while w - done >= 32 {
            let n = (w - done).min(4096);
            let cells = done / 2..done / 2 + n.div_ceil(2);
            let (cu, cv): (&[u8], &[u8]) = if step == 1 {
                (&us[cells.clone()], &vs[cells])
            } else {
                for (i, c) in cells.enumerate() {
                    (cu[i], cv[i]) = (us[c * step], vs[c * step]);
                }
                (&cu, &cv)
            };
            let did = crate::yuv::row::<{ crate::yuv::RGB }>(&ys[done..done + n], cu, cv, floored, &mut line[done * 3..(done + n) * 3]);
            if did == 0 {
                break;
            }
            done += did;
        }
        let (mut each_u, mut each_v) = ([0u8; PLANAR_RUN], [0u8; PLANAR_RUN]);
        for (i, (ys, line)) in ys[done..].chunks(PLANAR_RUN).zip(line[done * 3..].chunks_mut(PLANAR_RUN * 3)).enumerate() {
            let cell = done / 2 * step + i * (PLANAR_RUN / 2) * step;
            doubled(&us[cell..], step, &mut each_u);
            doubled(&vs[cell..], step, &mut each_v);
            run_to_rgb(ys, &each_u, &each_v, black, line);
        }
    });
    Some(())
}

avx2_too! {
    /// B, G, R into R, G, B or back.
    fn swap_red_blue(from: &[u8], to: &mut [u8]) {
        for (o, p) in to.as_chunks_mut::<3>().0.iter_mut().zip(from.as_chunks::<3>().0) {
            *o = [p[2], p[1], p[0]];
        }
    }
}

/// Reads the BGR the frame came with into out, as R, G, B. False when it has none.
pub fn read_bgr(frame: &Frame, out: &mut [u8]) -> bool {
    let Some(bgr) = frame.bgr() else { return false };
    let w = frame.width as usize;
    over_rows(out, w * 3, |y, line| swap_red_blue(bgr.row(y, w), line));
    true
}

#[inline(always)]
fn split_rgb(px: &[u8], r: &mut [u8; PLANAR_RUN], g: &mut [u8; PLANAR_RUN], b: &mut [u8; PLANAR_RUN]) {
    for (i, p) in px.as_chunks::<3>().0.iter().take(PLANAR_RUN).enumerate() {
        r[i] = p[0];
        g[i] = p[1];
        b[i] = p[2];
    }
}

/// BT.601 limited in 8 fractional bits, small enough for 16-bit lanes.
#[inline(always)]
fn luma_run(r: &[u8], g: &[u8], b: &[u8], out: &mut [u8]) {
    for (o, ((r, g), b)) in out.iter_mut().zip(r.iter().zip(g).zip(b)) {
        let (r, g, b) = (*r as u16, *g as u16, *b as u16);
        *o = (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8;
    }
}

avx2_too! {
    /// Two rows of RGB to their luma and the chroma of their 2 x 2 cells; an odd last row comes with second empty.
    fn rows_420(first: &[u8], second: &[u8], luma: &mut [u8], u: &mut [u8], v: &mut [u8]) {
        let w = first.len() / 3;
        let (top, below) = luma.split_at_mut(w);
        let lower = if second.is_empty() { first } else { second };
        let even = w & !1;
        let (mut ra, mut ga, mut ba) = ([0u8; PLANAR_RUN], [0u8; PLANAR_RUN], [0u8; PLANAR_RUN]);
        let (mut rb, mut gb, mut bb) = ([0u8; PLANAR_RUN], [0u8; PLANAR_RUN], [0u8; PLANAR_RUN]);
        let (mut rc, mut gc, mut bc) = ([0i16; PLANAR_RUN / 2], [0i16; PLANAR_RUN / 2], [0i16; PLANAR_RUN / 2]);
        let mut at = 0;
        while at < even {
            let n = PLANAR_RUN.min(even - at);
            split_rgb(&first[at * 3..(at + n) * 3], &mut ra, &mut ga, &mut ba);
            split_rgb(&lower[at * 3..(at + n) * 3], &mut rb, &mut gb, &mut bb);
            luma_run(&ra[..n], &ga[..n], &ba[..n], &mut top[at..at + n]);
            if !second.is_empty() {
                luma_run(&rb[..n], &gb[..n], &bb[..n], &mut below[at..at + n]);
            }
            for (out, (a, b)) in [(&mut rc, (&ra, &rb)), (&mut gc, (&ga, &gb)), (&mut bc, (&ba, &bb))] {
                for (o, (a, b)) in out.iter_mut().zip(a.as_chunks::<2>().0.iter().zip(b.as_chunks::<2>().0)) {
                    *o = ((a[0] as u16 + a[1] as u16 + b[0] as u16 + b[1] as u16 + 2) >> 2) as i16;
                }
            }
            let cell = at / 2;
            for (o, (r, (g, b))) in u[cell..cell + n / 2].iter_mut().zip(rc.iter().zip(gc.iter().zip(&bc))) {
                *o = (((-38 * *r - 74 * *g + 112 * *b + 128) >> 8) + 128) as u8;
            }
            for (o, (r, (g, b))) in v[cell..cell + n / 2].iter_mut().zip(rc.iter().zip(gc.iter().zip(&bc))) {
                *o = (((112 * *r - 94 * *g - 18 * *b + 128) >> 8) + 128) as u8;
            }
            at += n;
        }
        if !w.is_multiple_of(2) {
            let last = (w - 1) * 3;
            let luma_of = |px: &[u8]| (((66 * px[0] as u16 + 129 * px[1] as u16 + 25 * px[2] as u16 + 128) >> 8) + 16) as u8;
            top[w - 1] = luma_of(&first[last..]);
            if !second.is_empty() {
                below[w - 1] = luma_of(&second[last..]);
            }
            let [r, g, b] = [0, 1, 2].map(|c| ((first[last + c] as u16 + lower[last + c] as u16 + 1) >> 1) as i16);
            u[w / 2] = (((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8;
            v[w / 2] = (((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8;
        }
    }
}

/// RGB (3 bytes a pixel, packed) as 4:2:0 in data: BT.601 limited, each chroma sample the average of its 2 x 2.
pub fn rgb_to_420(rgb: &[u8], w: usize, h: usize, data: &mut [u8], nv12: bool) {
    if w == 0 || h == 0 {
        return;
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let (luma, chroma) = data.split_at_mut(w * h);
    let per_band = if banded(h, rgb) { ch.div_ceil(BANDS) } else { ch };
    // NV12 goes through planes of its own: frames here are mostly I420
    let mut pair = if nv12 { spare_bytes(2 * cw * ch) } else { Vec::new() };
    let (mut us, mut vs) = if nv12 { pair.split_at_mut(cw * ch) } else { chroma.split_at_mut(cw * ch) };
    let mut parts = Vec::with_capacity(BANDS);
    let mut luma_left = &mut *luma;
    let mut first = 0;
    while first < ch {
        let cells = per_band.min(ch - first);
        let (y, rest) = luma_left.split_at_mut(w * (cells * 2).min(h - first * 2));
        luma_left = rest;
        let (u, urest) = us.split_at_mut(cells * cw);
        let (v, vrest) = vs.split_at_mut(cells * cw);
        (us, vs) = (urest, vrest);
        parts.push((first, y, u, v));
        first += cells;
    }
    each_part(&mut parts, |_, (first, y, u, v)| {
        for (i, ((lines, u), v)) in y.chunks_mut(2 * w).zip(u.chunks_exact_mut(cw)).zip(v.chunks_exact_mut(cw)).enumerate() {
            let at = (*first + i) * 2;
            let top = &rgb[at * w * 3..(at + 1) * w * 3];
            let lower: &[u8] = if at + 1 < h { &rgb[(at + 1) * w * 3..(at + 2) * w * 3] } else { &[] };
            rows_420(top, lower, lines, u, v);
        }
    });
    drop(parts);
    if nv12 {
        let (us, vs) = pair.split_at(cw * ch);
        for (cell, (u, v)) in chroma.as_chunks_mut::<2>().0.iter_mut().zip(us.iter().zip(vs)) {
            *cell = [*u, *v];
        }
        keep_bytes(pair);
    }
}

avx2_too! {
    /// One row of RGBA as R, G, B.
    fn drop_alpha_row(from: &[u8], to: &mut [u8]) {
        for (o, p) in to.as_chunks_mut::<3>().0.iter_mut().zip(from.as_chunks::<4>().0) {
            *o = [p[0], p[1], p[2]];
        }
    }
}

avx2_too! {
    /// One row of R, G, B as RGBA with alpha 255.
    fn add_alpha_row(from: &[u8], to: &mut [u8]) {
        for (o, p) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<3>().0) {
            *o = [p[0], p[1], p[2], 255];
        }
    }
}

/// RGBA rows `w` pixels wide as R, G, B into `rgb`, the picture's rows spread over the workers when it is big.
pub fn drop_alpha(rgba: &[u8], w: usize, rgb: &mut [u8]) {
    over_rows(rgb, w * 3, |y, line| drop_alpha_row(&rgba[y * w * 4..][..w * 4], line));
}

/// Drops alpha from strided RGBA rows (`stride` bytes apart, `w` pixels per row) into tightly packed RGB24 `rgb`.
pub fn drop_alpha_strided(rgba: &[u8], w: usize, stride: usize, rgb: &mut [u8]) {
    for (y, line) in rgb.chunks_exact_mut(w * 3).enumerate() {
        drop_alpha_row(&rgba[y * stride..][..w * 4], line);
    }
}

/// Interleaves equal-length U and V planes into NV12 UV bytes (`out.len() >= 2 * u.len()`).
pub fn interleave_uv(u: &[u8], v: &[u8], out: &mut [u8]) {
    let n = u.len().min(v.len()).min(out.len() / 2);
    #[cfg(target_arch = "x86_64")]
    let i = {
        use std::arch::x86_64::*;
        let mut i = 0;
        // SAFETY: SSE2 is baseline on x86_64; bounds checked by i + 16 <= n
        unsafe {
            while i + 16 <= n {
                let uu = _mm_loadu_si128(u.as_ptr().add(i).cast());
                let vv = _mm_loadu_si128(v.as_ptr().add(i).cast());
                _mm_storeu_si128(out.as_mut_ptr().add(2 * i).cast(), _mm_unpacklo_epi8(uu, vv));
                _mm_storeu_si128(out.as_mut_ptr().add(2 * i + 16).cast(), _mm_unpackhi_epi8(uu, vv));
                i += 16;
            }
        }
        i
    };
    #[cfg(not(target_arch = "x86_64"))]
    let i = 0;
    for (dst, (&a, &b)) in out[2 * i..2 * n].as_chunks_mut::<2>().0.iter_mut().zip(u[i..n].iter().zip(&v[i..n])) {
        *dst = [a, b];
    }
}

/// R, G, B rows `w` pixels wide as RGBA with alpha 255 into `rgba`.
pub fn add_alpha(rgb: &[u8], w: usize, rgba: &mut [u8]) {
    over_rows(rgba, w * 4, |y, line| add_alpha_row(&rgb[y * w * 3..][..w * 3], line));
}

/// The frame as 3 bytes a pixel (R, G, B). I420 is BT.601 video range with each chroma sample shared by its 2 x 2 pixels, as
/// OpenCV's YUV conversions read it. None for a format that isn't one of the picture formats.
pub fn frame_rgb(frame: &Frame) -> Option<Vec<u8>> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    let mut out = spare_bytes(w * h * 3);
    if read_bgr(frame, &mut out) {
        return Some(out);
    }
    match frame.format {
        PixelFormat::Rgba => out.as_chunks_mut::<3>().0.iter_mut().zip(frame.data.as_chunks::<4>().0).for_each(|(o, p)| *o = [p[0], p[1], p[2]]),
        PixelFormat::Bgra => out.as_chunks_mut::<3>().0.iter_mut().zip(frame.data.as_chunks::<4>().0).for_each(|(o, p)| *o = [p[2], p[1], p[0]]),
        PixelFormat::I420 | PixelFormat::Nv12 => read_420(frame, &mut out, true)?,
    }
    Some(out)
}

/// resize_area, except that where the planes don't divide into whole blocks (which is the slow way) and the picture is at least twice the size asked for, a linear step to twice that size comes first and an area step from there: it looks like one area step, at a fraction of the cost.
fn shrunk(src: &[u8], w: usize, h: usize, ch: usize, tw: usize, th: usize) -> Vec<u8> {
    if (w.is_multiple_of(tw) && h.is_multiple_of(th)) || w < 2 * tw || h < 2 * th {
        return resize_area(src, w, h, ch, tw, th);
    }
    let middle = resize_linear_fixed(src, w, h, ch, tw * 2, th * 2);
    let out = resize_area(&middle, tw * 2, th * 2, ch, tw, th);
    keep_bytes(middle);
    out
}

/// A small picture's colours from its planes: luma at w x h and each chroma plane at cw x ch (half of that, or the same), as run_to_rgb reads them (luma under black counts as that).
fn small_yuv_rgb(y: &[u8], u: &[u8], v: &[u8], (w, h): (usize, usize), (cw, ch): (usize, usize), black: f32) -> Vec<u8> {
    let mut out = spare_bytes(w * h * 3);
    if (cw, ch) == (w, h) {
        over_bands_work(&mut out, w * 3, w * h * 3, |first, part| {
            for (i, line) in part.chunks_exact_mut(w * 3).enumerate() {
                let off = (first + i) * w;
                for (c, o) in line.chunks_mut(PLANAR_RUN * 3).enumerate() {
                    let x = c * PLANAR_RUN;
                    let n = (w - x).min(PLANAR_RUN);
                    run_to_rgb(&y[off + x..off + x + n], &u[off + x..off + x + n], &v[off + x..off + x + n], black, o);
                }
            }
        });
        return out;
    }
    let columns: Vec<usize> = (0..w).map(|x| x * cw / w).collect();
    for (row, line) in out.chunks_exact_mut(w * 3).enumerate() {
        let at = (row * ch / h) * cw;
        for (x, o) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let c = (y[row * w + x] as f32 - 16.0).max(black) * 1.164_383;
            let (d, e) = (u[at + columns[x]] as f32 - 128.0, v[at + columns[x]] as f32 - 128.0);
            *o = [byte_of(c + 1.596_027 * e), byte_of(c - 0.391_762 * d - 0.812_968 * e), byte_of(c + 2.017_232 * d)];
        }
    }
    out
}

/// A YUV frame's planes shrunk to w x h, chroma to the same size. None for a frame in other colours.
fn small_planes(frame: &Frame, w: usize, h: usize) -> Option<[Vec<u8>; 3]> {
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    let (cw, ch) = (fw.div_ceil(2), fh.div_ceil(2));
    if !matches!(frame.format, PixelFormat::I420 | PixelFormat::Nv12) || frame.data.len() < fw * fh + 2 * cw * ch {
        return None;
    }
    let (luma, rest) = frame.data.split_at(fw * fh);
    let y = shrunk(luma, fw, fh, 1, w, h);
    // chroma shrunk to the colour picture's own size, so it isn't averaged down a second time
    if frame.format == PixelFormat::I420 {
        return Some([y, shrunk(&rest[..cw * ch], cw, ch, 1, w, h), shrunk(&rest[cw * ch..cw * ch * 2], cw, ch, 1, w, h)]);
    }
    let uv = shrunk(&rest[..cw * ch * 2], cw, ch, 2, w, h);
    let (u, v) = (uv.iter().step_by(2).copied().collect(), uv.iter().skip(1).step_by(2).copied().collect());
    keep_bytes(uv);
    Some([y, u, v])
}

/// The frame's Y, U and V (BT.601 limited) shrunk to w x h, chroma at the same size.
pub fn small_yuv(frame: &Frame, w: usize, h: usize) -> Option<[Vec<u8>; 3]> {
    if frame.width == 0 || frame.height == 0 || w == 0 || h == 0 {
        return None;
    }
    small_planes(frame, w, h).or_else(|| Some(yuv_of(&small_rgb(frame, w, h, false)?)))
}

/// Y, U and V planes of one size as R, G, B, with luma under black as it comes.
pub fn yuv_to_rgb([y, u, v]: &[Vec<u8>; 3], w: usize, h: usize) -> Vec<u8> {
    small_yuv_rgb(y, u, v, (w, h), (w, h), -16.0)
}

/// R, G, B as three planes of Y, U and V.
fn yuv_of(rgb: &[u8]) -> [Vec<u8>; 3] {
    let plane = |offset: f32, by: [f32; 3]| rgb.as_chunks::<3>().0.iter().map(|p| (offset + by[0] * f32::from(p[0]) + by[1] * f32::from(p[1]) + by[2] * f32::from(p[2]) + 0.5) as u8).collect();
    [plane(16.0, [0.256788, 0.504129, 0.097906]), plane(128.0, [-0.148223, -0.290993, 0.439216]), plane(128.0, [0.439216, -0.367788, -0.071427])]
}

/// The frame as R, G, B shrunk by area to w x h, with luma under black counting as black when `floored` (frame_rgb's way; Rgb::from_frame's isn't). The shrinking is done on the planes (or the RGBA) before the colours are worked out, so a big frame costs a read of its pixels and a small conversion, not a full-size picture; the colours can differ from converting first by a level or so. That goes for a frame with its decoder's BGR too: making that BGR at full size and shrinking its three channels costs several times what the planes do, so it's only used when there are no planes to shrink.
pub fn small_rgb(frame: &Frame, w: usize, h: usize, floored: bool) -> Option<Vec<u8>> {
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    if (w, h) == (fw, fh) {
        return frame_rgb(frame);
    }
    let d = &frame.data;
    if w > 0 && h > 0 {
        if let Some([y, u, v]) = small_planes(frame, w, h) {
            let out = small_yuv_rgb(&y, &u, &v, (w, h), (w, h), if floored { 0.0 } else { -16.0 });
            [y, u, v].into_iter().for_each(keep_bytes);
            return Some(out);
        }
        match frame.format {
            PixelFormat::Rgba | PixelFormat::Bgra if d.len() >= fw * fh * 4 => {
                let small = shrunk(&d[..fw * fh * 4], fw, fh, 4, w, h);
                let (r, b) = if frame.format == PixelFormat::Rgba { (0, 2) } else { (2, 0) };
                let mut out = spare_bytes(w * h * 3);
                out.as_chunks_mut::<3>().0.iter_mut().zip(small.as_chunks::<4>().0).for_each(|(o, p)| *o = [p[r], p[1], p[b]]);
                keep_bytes(small);
                return Some(out);
            }
            _ => {}
        }
    }
    if let Some(bgr) = frame.bgr().filter(|_| w > 0 && h > 0 && w <= fw && h <= fh) {
        // shrunk from the BGR as it is, by the same area average as before (a whole picture's copy only when its rows have padding), then red and blue swapped on the small one
        let rows;
        let whole = if bgr.stride == fw * 3 {
            bgr.data.get(bgr.start..bgr.start + fw * fh * 3)
        } else {
            rows = (0..fh).filter_map(|y| bgr.data.get(bgr.start + y * bgr.stride..)?.get(..fw * 3)).flatten().copied().collect::<Vec<u8>>();
            Some(&rows[..]).filter(|r| r.len() == fw * fh * 3)
        };
        if let Some(whole) = whole {
            let mut out = resize_area(whole, fw, fh, 3, w, h);
            out.as_chunks_mut::<3>().0.iter_mut().for_each(|p| p.swap(0, 2));
            return Some(out);
        }
    }
    let full = frame_rgb(frame)?;
    let out = resize_area(&full, fw, fh, 3, w, h);
    keep_bytes(full);
    Some(out)
}

/// A small R, G, B picture as three planes of one byte a pixel, BT.601 limited as rgb_to_420 makes them but with no halving of the chroma.
pub fn rgb_planes(rgb: &[u8]) -> [Vec<u8>; 3] {
    let n = rgb.len() / 3;
    let (mut y, mut u, mut v) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
    for p in rgb.as_chunks::<3>().0 {
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        y.push((((66 * r + 129 * g + 25 * b + 128) >> 8) + 16) as u8);
        u.push((((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128) as u8);
        v.push((((112 * r - 94 * g - 18 * b + 128) >> 8) + 128) as u8);
    }
    [y, u, v]
}

/// Three small planes (rgb_planes' of a sw x sh picture) scaled up bilinearly into `out`, the I420 bytes of a w x h picture; every byte of out is written. For a blur that is made small and shown big.
pub fn planes_up_to_420(planes: &[Vec<u8>; 3], (sw, sh): (usize, usize), out: &mut [u8], (w, h): (usize, usize)) {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let (y, chroma) = out.split_at_mut(w * h);
    let (u, v) = chroma.split_at_mut(cw * ch);
    resize_linear_into(&planes[0], sw, sh, 1, y, w, (0, 0, w, h));
    resize_linear_into(&planes[1], sw, sh, 1, u, cw, (0, 0, cw, ch));
    resize_linear_into(&planes[2], sw, sh, 1, v, cw, (0, 0, cw, ch));
}

/// The frame as a w x h I420 one of nothing but a few soft patches, in which nobody can be recognised; None for an empty one.
pub fn soft_patches(frame: &Frame, w: u32, h: u32) -> Option<Frame> {
    // At most sixteen a side, and never as many as the frame has pixels
    let patches = |side: u32| (side as usize / 16).clamp(1, 16);
    let small = (patches(frame.width), patches(frame.height));
    let planes = small_yuv(frame, small.0, small.1)?;
    let mut out = vec![0; PixelFormat::I420.size(w, h)];
    planes_up_to_420(&planes, small, &mut out, (w as usize, h as usize));
    Some(Frame::new(w, h, PixelFormat::I420, out))
}

/// The frame as grey (what grey_of makes of its R, G, B) shrunk by area to w x h, from the luma plane alone when the frame is YUV.
pub fn small_grey(frame: &Frame, w: usize, h: usize) -> Option<Vec<u8>> {
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    if matches!(frame.format, PixelFormat::I420 | PixelFormat::Nv12) && frame.data.len() >= fw * fh && w > 0 && h > 0 {
        let y = shrunk(&frame.data[..fw * fh], fw, fh, 1, w, h);
        // video range luma to the full range grey_of gives a neutral colour
        return Some(y.iter().map(|&v| byte((v as f32 - 16.0) * (255.0 / 219.0))).collect());
    }
    let rgb = small_rgb(frame, w, h, true)?;
    Some(rgb.as_chunks::<3>().0.iter().map(|p| grey_of(p[0], p[1], p[2])).collect())
}

/// The source cells each of `m` output cells covers along an axis of `n`, with their weights (OpenCV's area tables, in f64 and
/// stored as f32): used when both axes shrink by a ratio that isn't a whole number.
fn area_table(n: usize, m: usize, scale: f64) -> Vec<Vec<(usize, f32)>> {
    (0..m).map(|d| {
        let f1 = d as f64 * scale;
        let f2 = f1 + scale;
        let cell = scale.min(n as f64 - f1);
        let s2 = (f2.floor() as usize).min(n - 1);
        let s1 = (f1.ceil() as usize).min(s2);
        let mut row = Vec::new();
        if s1 as f64 - f1 > 1e-3 {
            row.push((s1 - 1, ((s1 as f64 - f1) / cell) as f32));
        }
        for s in s1..s2 {
            row.push((s, (1.0 / cell) as f32));
        }
        if f2 - s2 as f64 > 1e-3 {
            row.push((s2, ((f2 - s2 as f64).min(1.0).min(cell) / cell) as f32));
        }
        row
    }).collect()
}

/// One output cell of a two-tap blend: first source, second source, their weights out of 2048.
pub type Tap = (usize, usize, i32, i32);

/// A Tap as the row loops read it: small enough that a 4K row's stay in the fastest cache, the weights side by side.
#[derive(Clone, Copy)]
#[repr(C)]
struct Across {
    first: u32,
    second: u32,
    p: i16,
    q: i16,
}

/// Blends one row across into `into`, kept in the 15 bits OpenCV keeps it in. Inlined with a known ch so the channels don't loop.
#[inline(always)]
fn blend_across(row: &[u8], xs: &[Across], ch: usize, into: &mut [i16]) {
    for (o, t) in into.chunks_exact_mut(ch).zip(xs) {
        let (a, b) = (&row[t.first as usize * ch..][..ch], &row[t.second as usize * ch..][..ch]);
        for c in 0..ch {
            o[c] = ((a[c] as i32 * t.p as i32 + b[c] as i32 * t.q as i32) >> 4) as i16;
        }
    }
}

/// blend_across for 3 channels in one go per pixel: a pixel can't be vectorised over, its neighbours aren't next to it in the source.
#[cfg(target_arch = "x86_64")]
fn blend_across_rgb(row: &[u8], xs: &[Across], into: &mut [i16]) {
    use std::arch::x86_64::*;
    // A pixel is written as 4 lanes, so the last one goes the slow way
    let fast = xs.len().min(into.len() / 3).saturating_sub(1);
    // SAFETY: SSE2 is part of x86-64
    let zero = unsafe { _mm_setzero_si128() };
    let out = into.as_mut_ptr();
    let from = row.as_ptr();
    for (i, t) in xs[..fast].iter().enumerate() {
        // A pixel is read as 4 bytes, which the row's last one doesn't have; taps run in any order (mirrored ones backwards)
        if (t.first.max(t.second) as usize + 1) * 3 < row.len() {
            // SAFETY: the test above keeps 4 bytes from both taps inside row, and fast keeps 4 lanes from i * 3 inside into. SSE2 is part of x86-64
            unsafe {
                let a = _mm_cvtsi32_si128(from.add(t.first as usize * 3).cast::<i32>().read_unaligned());
                let b = _mm_cvtsi32_si128(from.add(t.second as usize * 3).cast::<i32>().read_unaligned());
                let pairs = _mm_unpacklo_epi16(_mm_unpacklo_epi8(a, zero), _mm_unpacklo_epi8(b, zero));
                let sums = _mm_madd_epi16(pairs, _mm_set1_epi32((t.p as u16 as i32) | ((t.q as i32) << 16)));
                let kept = _mm_srai_epi32::<4>(sums);
                _mm_storel_epi64(out.add(i * 3).cast(), _mm_packs_epi32(kept, kept));
            }
        } else {
            blend_across(row, std::slice::from_ref(t), 3, &mut into[i * 3..][..3]);
        }
    }
    blend_across(row, &xs[fast..], 3, &mut into[fast * 3..]);
}

#[cfg(not(target_arch = "x86_64"))]
fn blend_across_rgb(row: &[u8], xs: &[Across], into: &mut [i16]) {
    blend_across(row, xs, 3, into);
}

/// A small plane shown at another size a piece at a time, scaled as resize_linear_into scales it, for a picture that isn't needed everywhere.
pub struct Enlarged<'a> {
    src: &'a [u8],
    w: usize,
    first: Vec<u32>,
    second: Vec<u32>,
    p: Vec<i16>,
    q: Vec<i16>,
    ys: Vec<Tap>,
}

/// One thread's place in an Enlarged: rows next to each other share what was blended across.
pub struct EnlargedRows<'a> {
    of: &'a Enlarged<'a>,
    top: (usize, Vec<i16>),
    bottom: (usize, Vec<i16>),
    weights: (i16, i16),
}

impl<'a> Enlarged<'a> {
    pub fn new(src: &'a [u8], (w, h): (usize, usize), (w2, h2): (usize, usize)) -> Enlarged<'a> {
        assert!(w > 0 && h > 0 && src.len() >= w * h);
        let taps = linear_taps(w, w2, false);
        let last = (w - 1) as u32;
        let mut first = Vec::with_capacity(taps.len());
        let mut second = Vec::with_capacity(taps.len());
        let mut p = Vec::with_capacity(taps.len());
        let mut q = Vec::with_capacity(taps.len());
        for t in taps {
            first.push((t.0 as u32).min(last));
            second.push((t.1 as u32).min(last));
            p.push(t.2 as i16);
            q.push(t.3 as i16);
        }
        Enlarged { src, w, first, second, p, q, ys: linear_taps(h, h2, true) }
    }

    pub fn rows(&'a self) -> EnlargedRows<'a> {
        let none = || (usize::MAX, vec![0; self.first.len()]);
        EnlargedRows { of: self, top: none(), bottom: none(), weights: (0, 0) }
    }
}

/// Single-channel horizontal two-tap blend matching `blend_across(..., ch=1)` bit for bit.
fn blend_across_1(row: &[u8], first: &[u32], second: &[u32], p: &[i16], q: &[i16], into: &mut [i16]) {
    if row.is_empty() {
        return;
    }
    let n = into.len().min(first.len()).min(second.len()).min(p.len()).min(q.len());
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        let mut i = 0;
        // SAFETY: SSE2 is baseline on x86_64; callers clamp first and second to row.len() - 1
        unsafe {
            let zero = _mm_setzero_si128();
            let src = row.as_ptr();
            let dst = into.as_mut_ptr();
            while i + 8 <= n {
                let mut a_bytes = 0u64;
                let mut b_bytes = 0u64;
                for k in 0..8 {
                    let fa = *first.get_unchecked(i + k) as usize;
                    let fb = *second.get_unchecked(i + k) as usize;
                    a_bytes |= u64::from(*src.add(fa)) << (k * 8);
                    b_bytes |= u64::from(*src.add(fb)) << (k * 8);
                }
                let a16 = _mm_unpacklo_epi8(_mm_cvtsi64_si128(a_bytes as i64), zero);
                let b16 = _mm_unpacklo_epi8(_mm_cvtsi64_si128(b_bytes as i64), zero);
                let pv = _mm_loadu_si128(p.as_ptr().add(i).cast());
                let qv = _mm_loadu_si128(q.as_ptr().add(i).cast());
                let lo = _mm_srai_epi32::<4>(_mm_madd_epi16(_mm_unpacklo_epi16(a16, b16), _mm_unpacklo_epi16(pv, qv)));
                let hi = _mm_srai_epi32::<4>(_mm_madd_epi16(_mm_unpackhi_epi16(a16, b16), _mm_unpackhi_epi16(pv, qv)));
                _mm_storeu_si128(dst.add(i).cast(), _mm_packs_epi32(lo, hi));
                i += 8;
            }
        }
        for k in i..n {
            into[k] = ((row[first[k] as usize] as i32 * p[k] as i32 + row[second[k] as usize] as i32 * q[k] as i32) >> 4) as i16;
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    for k in 0..n {
        into[k] = ((row[first[k] as usize] as i32 * p[k] as i32 + row[second[k] as usize] as i32 * q[k] as i32) >> 4) as i16;
    }
}

impl EnlargedRows<'_> {
    /// Goes to row y; `write` gives pieces of it.
    pub fn go_to(&mut self, y: usize) {
        let (y0, y1, p, q) = self.of.ys[y];
        self.weights = (p as i16, q as i16);
        if self.bottom.0 == y0 {
            std::mem::swap(&mut self.top, &mut self.bottom);
        }
        for (row, y) in [(&mut self.top, y0), (&mut self.bottom, y1)] {
            if row.0 != y {
                blend_across_1(&self.of.src[y * self.of.w..][..self.of.w], &self.of.first, &self.of.second, &self.of.p, &self.of.q, &mut row.1);
                row.0 = y;
            }
        }
    }

    /// The row from pixel `from` on, as much as fits `out`.
    pub fn write(&self, from: usize, out: &mut [u8]) {
        blend_down(&self.top.1[from..], &self.bottom.1[from..], self.weights.0, self.weights.1, out);
    }
}

avx2_too! {
    /// Two rows blended across, blended down and rounded as OpenCV does it.
    fn blend_down(top: &[i16], bottom: &[i16], p: i16, q: i16, out: &mut [u8]) {
        for (o, (a, b)) in out.iter_mut().zip(top.iter().zip(bottom)) {
            let (a, b) = (((*a as i32 * p as i32) >> 16) as i16, ((*b as i32 * q as i32) >> 16) as i16);
            *o = ((a + b + 2) >> 2) as u8;
        }
    }
}

/// Re-rounds a row's last bytes (past the whole 16s and the 8 after them) in 22 bits as OpenCV's SSE tail does, not in the 15 of the vector path.
fn exact_tail(src: &[u8], pitch: usize, ch: usize, xs: &[Across], (y0, y1, p, q): Tap, out: &mut [u8]) {
    let n = xs.len() * ch;
    let vec16 = n / 16 * 16;
    let vec_end = if vec16 + 8 < n { vec16 + 8 } else { vec16 };
    for i in vec_end..n.min(out.len()) {
        let (t, c) = (&xs[i / ch], i % ch);
        let sum = |y: usize| {
            let row = &src[y * pitch..];
            row[t.first as usize * ch + c] as i64 * t.p as i64 + row[t.second as usize * ch + c] as i64 * t.q as i64
        };
        out[i] = ((p as i64 * sum(y0) + q as i64 * sum(y1) + (1 << 21)) >> 22).clamp(0, 255) as u8;
    }
}

/// OpenCV's fixed-point two-tap resize of a picture w wide with `ch` channels, row by row into dst, whose rows are `stride` long
/// and start `left` elements in. Rows stop at the end of ys or dst, whichever comes first; a band keeps the two rows it has blended.
/// Source rows are `pitch` bytes apart (more than w * ch for a part of a bigger picture); `tail` rounds each row's last bytes as exact_tail. A tap past the picture takes its edge pixel.
fn blended(src: &[u8], (w, h, ch, pitch): (usize, usize, usize, usize), xs: &[Tap], ys: &[Tap], dst: &mut [u8], stride: usize, left: usize, tail: bool) {
    if w == 0 || h == 0 || xs.is_empty() {
        return;
    }
    let rowlen = xs.len() * ch;
    let last = w - 1;
    let xs_across: Vec<Across> = if ch != 1 || tail {
        xs.iter().map(|t| Across { first: t.0.min(last) as u32, second: t.1.min(last) as u32, p: t.2 as i16, q: t.3 as i16 }).collect()
    } else {
        Vec::new()
    };
    let xs_across = &xs_across[..];
    let xs1: (Vec<u32>, Vec<u32>, Vec<i16>, Vec<i16>) = if ch == 1 {
        let mut first = Vec::with_capacity(xs.len());
        let mut second = Vec::with_capacity(xs.len());
        let mut p = Vec::with_capacity(xs.len());
        let mut q = Vec::with_capacity(xs.len());
        for t in xs {
            first.push(t.0.min(last) as u32);
            second.push(t.1.min(last) as u32);
            p.push(t.2 as i16);
            q.push(t.3 as i16);
        }
        (first, second, p, q)
    } else {
        (Vec::new(), Vec::new(), Vec::new(), Vec::new())
    };
    let across = |y: usize, into: &mut [i16]| {
        let row = &src[y * pitch..][..w * ch];
        match ch {
            1 => blend_across_1(row, &xs1.0, &xs1.1, &xs1.2, &xs1.3, into),
            3 => blend_across_rgb(row, xs_across, into),
            _ => blend_across(row, xs_across, ch, into),
        }
    };
    over_bands_work(dst, stride, src.len().max(dst.len()), |first, part| {
        let (mut top, mut bottom) = (vec![0i16; rowlen], vec![0i16; rowlen]);
        let (mut have_top, mut have_bottom) = (usize::MAX, usize::MAX);
        for (line, &(y0, y1, p, q)) in part.chunks_exact_mut(stride).zip(&ys[first.min(ys.len())..]) {
            let (y0, y1) = (y0.min(h - 1), y1.min(h - 1));
            if have_bottom == y0 {
                std::mem::swap(&mut top, &mut bottom);
                std::mem::swap(&mut have_top, &mut have_bottom);
            }
            if have_top != y0 {
                across(y0, &mut top);
                have_top = y0;
            }
            if have_bottom != y1 {
                across(y1, &mut bottom);
                have_bottom = y1;
            }
            blend_down(&top, &bottom, p as i16, q as i16, &mut line[left..]);
            if tail {
                exact_tail(src, pitch, ch, xs_across, (y0, y1, p, q), &mut line[left..]);
            }
        }
    });
}

avx2_too! {
    /// sums[i] gets row[i].
    pub fn add_row(row: &[u8], sums: &mut [u16]) {
        for (s, v) in sums.iter_mut().zip(row) {
            *s += *v as u16;
        }
    }
}

avx2_too! {
    fn three_of(from: &[u16], gap: usize, to: &mut [u16]) {
        let (a, b, c) = (&from[..from.len() - 2 * gap], &from[gap..from.len() - gap], &from[2 * gap..]);
        for (o, (a, (b, c))) in to.iter_mut().zip(a.iter().zip(b.iter().zip(c))) {
            *o = *a + *b + *c;
        }
    }
}

avx2_too! {
    fn two_of(from: &[u16], gap: usize, to: &mut [u16]) {
        for (o, (a, b)) in to.iter_mut().zip(from.iter().zip(&from[gap..])) {
            *o = *a + *b;
        }
    }
}

/// Leaves at each place of line the sum of the k values gap apart from there, the last (k - 1) * gap meaningless; k is made of 2s and 3s.
pub fn sum_runs(line: &mut [u16], spare: &mut [u16], k: usize, gap: usize) {
    let (mut left, mut gap) = (k, gap);
    while left > 1 {
        let by = if left.is_multiple_of(3) { 3 } else { 2 };
        if by == 3 {
            three_of(line, gap, spare);
        } else {
            two_of(line, gap, spare);
        }
        let done = line.len() - (by - 1) * gap;
        line[..done].copy_from_slice(&spare[..done]);
        left /= by;
        gap *= by;
    }
}

/// Adds each block of kx pixels of a source row into its output cell's sums. Inlined with a known ch so the channels don't loop.
#[inline(always)]
fn add_blocks(row: &[u8], kx: usize, ch: usize, sums: &mut [u32]) {
    for (s, block) in sums.chunks_exact_mut(ch).zip(row.chunks_exact(kx * ch)) {
        for px in block.chunks_exact(ch) {
            for c in 0..ch {
                s[c] += px[c] as u32;
            }
        }
    }
}

/// Whether k can go through sum_runs.
fn only_twos_and_threes(mut k: usize) -> bool {
    while k.is_multiple_of(2) {
        k /= 2;
    }
    while k.is_multiple_of(3) {
        k /= 3;
    }
    k == 1
}

/// The two taps of OpenCV's area-mode bilinear along an axis: (first source, second source, their weights out of 2048).
fn area_taps(n: usize, m: usize, inv: f64, scale: f64, horizontal: bool) -> Vec<Tap> {
    (0..m).map(|d| {
        let d = d as f64;
        let s = (d * scale).floor() as i64;
        let f = ((d + 1.0) - (s as f64 + 1.0) * inv) as f32;
        let mut f = if f <= 0.0 { 0.0 } else { f - f.floor() };
        if horizontal && s >= n as i64 - 1 {
            f = 0.0;
        }
        let (p, q) = ((1.0f32 - f) * 2048.0f32, f * 2048.0f32);
        ((s.clamp(0, n as i64 - 1)) as usize, ((s + 1).clamp(0, n as i64 - 1)) as usize, rint(p as f64), rint(q as f64))
    }).collect()
}

/// What a sum of kx x ky pixels averages to, rounded as OpenCV does; made once for each block size, as it costs more than shrinking a small picture.
fn block_table(kx: usize, ky: usize) -> std::sync::Arc<Vec<u8>> {
    static MADE: std::sync::Mutex<Vec<((usize, usize), std::sync::Arc<Vec<u8>>)>> = std::sync::Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, table)) = made.iter().find(|(k, _)| *k == (kx, ky)) {
        return table.clone();
    }
    let recip = 1.0f32 / (kx * ky) as f32;
    let table: Vec<u8> = (0..=255 * (kx * ky) as u32).map(|sum| if kx == 2 && ky == 2 { ((sum + 2) >> 2) as u8 } else { rint((sum as f32 * recip) as f64).clamp(0, 255) as u8 }).collect();
    let table = std::sync::Arc::new(table);
    // a handful of sizes is all there ever is
    if made.len() >= 32 {
        made.remove(0);
    }
    made.push(((kx, ky), table.clone()));
    table
}

/// cv2.resize(INTER_AREA) of an 8-bit picture with `ch` channels, whatever the sizes (OpenCV 4.13): an exact copy at the same size,
/// the area average when both sides shrink, and for anything else (growing, or one side each way) a fixed-point two-tap blend.
pub fn resize_area(src: &[u8], w: usize, h: usize, ch: usize, w2: usize, h2: usize) -> Vec<u8> {
    if (w2, h2) == (w, h) {
        return src.to_vec();
    }
    let (ix, iy) = (w2 as f64 / w as f64, h2 as f64 / h as f64);
    let (sx, sy) = (1.0 / ix, 1.0 / iy);
    let mut out = spare_bytes(w2 * h2 * ch);
    if sx >= 1.0 && sy >= 1.0 {
        let (kx, ky) = (sx.round_ties_even() as usize, sy.round_ties_even() as usize);
        if (sx - kx as f64).abs() < f64::EPSILON && (sy - ky as f64).abs() < f64::EPSILON && w == w2 * kx && h == h2 * ky {
            if ch == 1 && kx == 2 && ky == 2 {
                halve_2x2_into(src, w, 1, (0, 0, w, h), &mut out, (w2, 0));
                return out;
            }
            if ch == 1 && kx == 4 && ky == 4 {
                quarter_4x4_into(src, w, h, &mut out, w2);
                return out;
            }
            // whole blocks: integer sums, and a table so the rounding isn't a call per byte
            let table = block_table(kx, ky);
            let rowlen = w2 * ch;
            let table = &table;
            // Everything fits 16 bits for the block sizes used, which lets rows add up a vector at a time
            let work = src.len().max(out.len());
            if kx * ky * 255 <= u16::MAX as usize && (ch == 1 || only_twos_and_threes(kx)) {
                let width = w2 * kx * ch;
                over_bands_work(&mut out, rowlen, work, |first, part| {
                    let mut line = vec![0u16; width];
                    let mut spare = if ch == 1 { Vec::new() } else { vec![0u16; width] };
                    for (i, row) in part.chunks_exact_mut(rowlen).enumerate() {
                        line.fill(0);
                        for j in 0..ky {
                            add_row(&src[((first + i) * ky + j) * w * ch..][..width], &mut line);
                        }
                        if ch == 1 {
                            match kx {
                                2 => row.iter_mut().zip(line.as_chunks::<2>().0).for_each(|(o, s)| *o = table[(s[0] + s[1]) as usize]),
                                3 => row.iter_mut().zip(line.as_chunks::<3>().0).for_each(|(o, s)| *o = table[(s[0] + s[1] + s[2]) as usize]),
                                4 => row.iter_mut().zip(line.as_chunks::<4>().0).for_each(|(o, s)| *o = table[(s[0] + s[1] + s[2] + s[3]) as usize]),
                                6 => row.iter_mut().zip(line.as_chunks::<6>().0).for_each(|(o, s)| *o = table[(s[0] + s[1] + s[2] + s[3] + s[4] + s[5]) as usize]),
                                _ => row.iter_mut().zip(line.chunks_exact(kx)).for_each(|(o, s)| *o = table[s.iter().map(|&v| v as usize).sum::<usize>()]),
                            }
                            continue;
                        }
                        sum_runs(&mut line, &mut spare, kx, ch);
                        match ch {
                            3 => row.as_chunks_mut::<3>().0.iter_mut().zip(line.chunks_exact(kx * 3)).for_each(|(o, s)| *o = [table[s[0] as usize], table[s[1] as usize], table[s[2] as usize]]),
                            _ => row.chunks_exact_mut(ch).zip(line.chunks_exact(kx * ch)).for_each(|(o, s)| o.iter_mut().zip(s).for_each(|(o, s)| *o = table[*s as usize])),
                        }
                    }
                });
                return out;
            }
            if ky * 255 <= u16::MAX as usize && ch == 1 {
                let width = w2 * kx;
                over_bands_work(&mut out, rowlen, work, |first, part| {
                    let mut line = vec![0u16; width];
                    for (i, row) in part.chunks_exact_mut(rowlen).enumerate() {
                        line.fill(0);
                        for j in 0..ky {
                            add_row(&src[((first + i) * ky + j) * w..][..width], &mut line);
                        }
                        row.iter_mut().zip(line.chunks_exact(kx)).for_each(|(o, s)| *o = table[s.iter().map(|&v| v as u32).sum::<u32>() as usize]);
                    }
                });
                return out;
            }
            over_bands_work(&mut out, rowlen, work, |first, part| {
                let mut sums = vec![0u32; rowlen];
                for (i, line) in part.chunks_exact_mut(rowlen).enumerate() {
                    sums.fill(0);
                    for j in 0..ky {
                        let row = &src[((first + i) * ky + j) * w * ch..][..w2 * kx * ch];
                        match ch {
                            1 => add_blocks(row, kx, 1, &mut sums),
                            3 => add_blocks(row, kx, 3, &mut sums),
                            _ => add_blocks(row, kx, ch, &mut sums),
                        }
                    }
                    line.iter_mut().zip(&sums).for_each(|(o, s)| *o = table[*s as usize]);
                }
            });
        } else {
            // every multiply and add rounded to f32 on its own, as OpenCV does them
            let (tx, ty) = (area_table(w, w2, sx), area_table(h, h2, sy));
            let mut across = vec![0f32; h * w2 * ch];
            over_rows(&mut across, w2 * ch, |y, line| {
                for (cell, row) in line.chunks_exact_mut(ch).zip(&tx) {
                    for (c, o) in cell.iter_mut().enumerate() {
                        let mut acc = 0f32;
                        for &(x, alpha) in row {
                            acc += src[(y * w + x) * ch + c] as f32 * alpha;
                        }
                        *o = acc;
                    }
                }
            });
            over_rows(&mut out, w2 * ch, |dy, line| {
                for (i, o) in line.iter_mut().enumerate() {
                    let mut acc = 0f32;
                    for &(y, beta) in &ty[dy] {
                        acc += across[y * w2 * ch + i] * beta;
                    }
                    *o = rint(acc as f64).clamp(0, 255) as u8;
                }
            });
        }
        return out;
    }
    let (xs, ys) = (area_taps(w, w2, ix, sx, true), area_taps(h, h2, iy, sy, false));
    blended(src, (w, h, ch, w * ch), &xs, &ys, &mut out, w2 * ch, 0, false);
    out
}

/// The two taps of OpenCV's INTER_LINEAR along an axis for 8-bit pictures: (first source, second source, their weights out of 2048).
/// Across, a tap past either edge takes the edge pixel whole; down, the weights stay and only the rows are clamped, as OpenCV does.
/// Public so the graphics card can blend with the same taps (resize_linear_into's sums, done there).
pub fn linear_taps(n: usize, m: usize, vertical: bool) -> Vec<Tap> {
    let scale = n as f64 / m as f64;
    let last = n as i64 - 1;
    (0..m).map(|d| {
        let mut f = ((d as f64 + 0.5) * scale - 0.5) as f32;
        let mut s = f.floor() as i64;
        f -= s as f32;
        if !vertical && s < 0 {
            f = 0.0;
            s = 0;
        }
        if !vertical && s >= last {
            f = 0.0;
            s = last;
        }
        let (p, q) = ((1.0f32 - f) * 2048.0f32, f * 2048.0f32);
        (s.clamp(0, last) as usize, (s + 1).clamp(0, last) as usize, rint(p as f64), rint(q as f64))
    }).collect()
}

/// cv2.resize(INTER_LINEAR) of an 8-bit picture with `ch` channels the way OpenCV does it: weights in 11 bits and whole-number sums,
/// so the result matches its bytes (the float `linear` above can be a level off).
pub fn resize_linear_fixed(src: &[u8], w: usize, h: usize, ch: usize, w2: usize, h2: usize) -> Vec<u8> {
    if (w2, h2) == (w, h) {
        return src.to_vec();
    }
    let mut out = spare_bytes(w2 * h2 * ch);
    resize_linear_into(src, w, h, ch, &mut out, w2 * ch, (0, 0, w2, h2));
    out
}

/// Where a w x h picture goes in a width x height one when it's scaled to fit with its shape kept: the (x, y, w, h) box of its
/// luma, centred, the rest left for bars. The virtual camera fits frames this way, on the CPU or on the graphics card.
pub fn fit_box(w: u32, h: u32, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let scale = (width as f64 / w as f64).min(height as f64 / h as f64);
    let (nw, nh) = ((w as f64 * scale) as u32, (h as f64 * scale) as u32);
    ((width - nw.min(width)) / 2, (height - nh.min(height)) / 2, nw, nh)
}

/// frame scaled to fit width x height, keeping its shape, with black bars as needed (the same frame if it fits).
/// Black in the camera's video range is Y 16, as Python's bars come out.
pub fn fit_frame(frame: &Frame, width: u32, height: u32) -> Frame {
    if (frame.width, frame.height) == (width, height) || frame.format != PixelFormat::I420 {
        return frame.clone();
    }
    let (x, y, nw, nh) = fit_box(frame.width, frame.height, width, height);
    let mut out = vec![0u8; PixelFormat::I420.size(width, height)];
    let (sy, su, sv) = frame.i420_planes().unwrap();
    let (cw, ch) = (width.div_ceil(2) as usize, height.div_ceil(2) as usize);
    let (oy, rest) = out.split_at_mut((width * height) as usize);
    let (ou, ov) = rest.split_at_mut(cw * ch);
    oy.fill(16);
    ou.fill(128);
    ov.fill(128);
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    fit_plane(sy, (fw, fh), oy, width as usize, (x as usize, y as usize, nw as usize, nh as usize));
    let (fcw, fch) = (fw.div_ceil(2), fh.div_ceil(2));
    let chroma = ((x / 2) as usize, (y / 2) as usize, nw.div_ceil(2) as usize, nh.div_ceil(2) as usize);
    fit_plane(su, (fcw, fch), ou, cw, chroma);
    fit_plane(sv, (fcw, fch), ov, cw, chroma);
    let mut fitted = Frame::new(width, height, PixelFormat::I420, out);
    fitted.number = frame.number;
    fitted.time_ns = frame.time_ns;
    fitted.capture_ns = frame.capture_ns;
    fitted.phone_share = frame.phone_share;
    fitted.phone_lens = frame.phone_lens.clone();
    fitted.phone_drew = frame.phone_drew;
    fitted
}

/// How many samples a side each pixel of a plane shrunk from `from` to `to` averages: 1 up to half size, where a two-tap blend still reaches every
/// pixel, and enough to skip none past it. The graphics card's fit uses the same.
pub fn fit_samples(from: (usize, usize), to: (usize, usize)) -> usize {
    let times = |n: usize, m: usize| (n * 10 + m) / (m * 10).max(1);
    if from.0 <= 2 * to.0 || from.1 <= 2 * to.1 { 1 } else { times(from.0, to.0).min(times(from.1, to.1)).max(1) }
}

/// One plane scaled into the (x, y, w, h) box of dst: blended to a whole multiple of the box and averaged down when it shrinks past half.
fn fit_plane(src: &[u8], (w, h): (usize, usize), dst: &mut [u8], stride: usize, (x, y, w2, h2): (usize, usize, usize, usize)) {
    let k = fit_samples((w, h), (w2, h2));
    if k == 1 || w2 == 0 || h2 == 0 {
        return resize_linear_into(src, w, h, 1, dst, stride, (x, y, w2, h2));
    }
    let blended = ((w2 * k, h2 * k) != (w, h)).then(|| resize_linear_fixed(src, w, h, 1, w2 * k, h2 * k));
    let small = resize_area(blended.as_deref().unwrap_or(&src[..w * h]), w2 * k, h2 * k, 1, w2, h2);
    resize_linear_into(&small, w2, h2, 1, dst, stride, (x, y, w2, h2));
}

/// resize_linear_fixed into the (x, y, w, h) box of dst, whose rows are `stride` bytes long; what falls outside dst is left off.
pub fn resize_linear_into(src: &[u8], w: usize, h: usize, ch: usize, dst: &mut [u8], stride: usize, (x, y, w2, h2): (usize, usize, usize, usize)) {
    if w == 0 || h == 0 || w2 == 0 || h2 == 0 || stride == 0 {
        return;
    }
    let (left, top) = ((x * ch).min(stride), (y * stride).min(dst.len()));
    let dst = &mut dst[top..];
    if (w2, h2) == (w, h) {
        for (line, row) in dst.chunks_exact_mut(stride).zip(src.chunks_exact(w * ch)) {
            let keep = row.len().min(stride - left);
            line[left..][..keep].copy_from_slice(&row[..keep]);
        }
    } else {
        blended(src, (w, h, ch, w * ch), &linear_taps(w, w2, false), &linear_taps(h, h2, true), dst, stride, left, false);
    }
}

/// A picture of `xs.len()` x `ys.len()` pixels, each blended from the two source columns of its x tap and the two rows of its y tap
/// as resize_linear_fixed does it, for a view that picks its own sample points (a crop that isn't whole pixels).
pub fn resample_linear(src: &[u8], w: usize, h: usize, ch: usize, xs: &[Tap], ys: &[Tap]) -> Vec<u8> {
    let mut out = spare_bytes(xs.len() * ys.len() * ch);
    if w > 0 && h > 0 && !xs.is_empty() && !ys.is_empty() && src.len() >= w * h * ch {
        blended(src, (w, h, ch, w * ch), xs, ys, &mut out, xs.len() * ch, 0, false);
    }
    out
}

/// One output row of halve_2x2 from the two source rows it averages: each byte the rounded mean of a 2 x 2 block, ch bytes a pixel.
fn halve_row_plain(r0: &[u8], r1: &[u8], out: &mut [u8], ch: usize) {
    for (x, o) in out.iter_mut().enumerate() {
        let (px, c) = (x / ch, x % ch);
        let a = 2 * px * ch + c;
        let sum = r0[a] as u32 + r0[a + ch] as u32 + r1[a] as u32 + r1[a + ch] as u32;
        *o = ((sum + 2) >> 2) as u8;
    }
}

/// halve_row_plain 16 bytes at a time for one and four-byte pixels, in u16 sums with the rounding added once, so the bytes are the same.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn halve_row_wide(r0: &[u8], r1: &[u8], out: &mut [u8], ch: usize) {
    use std::arch::x86_64::*;
    let done = match ch {
        1 => out.len() / 16 * 16,
        4 => out.len() / 16 * 16,
        _ => 0,
    };
    // A row shorter than the loads below count on stops here
    let (r0, r1) = (&r0[..2 * out.len()], &r1[..2 * out.len()]);
    for i in (0..done).step_by(16) {
        // SAFETY: AVX2 is enabled here, and i + 16 <= out.len(), half the rows' length, so the 32 bytes read from 2 * i and the 16 written are inside
        unsafe {
            let a = _mm256_loadu_si256(r0.as_ptr().add(2 * i).cast());
            let b = _mm256_loadu_si256(r1.as_ptr().add(2 * i).cast());
            let sums = if ch == 1 {
                let ones = _mm256_set1_epi8(1);
                _mm256_add_epi16(_mm256_maddubs_epi16(a, ones), _mm256_maddubs_epi16(b, ones))
            } else {
                let zero = _mm256_setzero_si256();
                let lo = _mm256_add_epi16(_mm256_unpacklo_epi8(a, zero), _mm256_unpacklo_epi8(b, zero));
                let hi = _mm256_add_epi16(_mm256_unpackhi_epi8(a, zero), _mm256_unpackhi_epi8(b, zero));
                let lo = _mm256_add_epi16(lo, _mm256_srli_si256::<8>(lo));
                let hi = _mm256_add_epi16(hi, _mm256_srli_si256::<8>(hi));
                _mm256_unpacklo_epi64(lo, hi)
            };
            let mean = _mm256_srli_epi16::<2>(_mm256_add_epi16(sums, _mm256_set1_epi16(2)));
            let packed = _mm256_permute4x64_epi64::<0b1000>(_mm256_packus_epi16(mean, mean));
            _mm_storeu_si128(out.as_mut_ptr().add(i).cast(), _mm256_castsi256_si128(packed));
        }
    }
    halve_row_plain(&r0[2 * done..], &r1[2 * done..], &mut out[done..], ch);
}

/// cv2.resize to exactly half (INTER_AREA) of the (x0, y0, w, h) box of a picture whose rows are `pitch` pixels: each pixel (a + b + c + d + 2) >> 2 of a 2 x 2 block, an odd last row or column left out.
pub fn halve_2x2(src: &[u8], pitch: usize, ch: usize, (x0, y0, w, h): (usize, usize, usize, usize)) -> Vec<u8> {
    let rowlen = w / 2 * ch;
    let mut out = spare_bytes(rowlen * (h / 2));
    halve_2x2_into(src, pitch, ch, (x0, y0, w, h), &mut out, (rowlen, 0));
    out
}

/// One output row of 4x4 single-channel area shrink with exact ties-to-even rounding matching `block_table(4, 4)`.
fn quarter_row_plain(r0: &[u8], r1: &[u8], r2: &[u8], r3: &[u8], out: &mut [u8]) {
    for (x, o) in out.iter_mut().enumerate() {
        let a = x * 4;
        let sum = r0[a] as u32 + r0[a + 1] as u32 + r0[a + 2] as u32 + r0[a + 3] as u32
            + r1[a] as u32 + r1[a + 1] as u32 + r1[a + 2] as u32 + r1[a + 3] as u32
            + r2[a] as u32 + r2[a + 1] as u32 + r2[a + 2] as u32 + r2[a + 3] as u32
            + r3[a] as u32 + r3[a + 1] as u32 + r3[a + 2] as u32 + r3[a + 3] as u32;
        *o = ((sum + 7 + ((sum >> 4) & 1)) >> 4) as u8;
    }
}

/// 16 output bytes at a time for single-channel 4x4 area shrink, bit-for-bit identical to `quarter_row_plain`.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn quarter_row_wide(r0: &[u8], r1: &[u8], r2: &[u8], r3: &[u8], out: &mut [u8]) {
    use std::arch::x86_64::*;
    let done = out.len() / 16 * 16;
    let need = 4 * out.len();
    let (r0, r1, r2, r3) = (&r0[..need], &r1[..need], &r2[..need], &r3[..need]);
    // SAFETY: AVX2 is enabled here; for each i in 0..done (step 16), 4*i + 64 <= 4*out.len() = need and i + 16 <= out.len()
    unsafe {
        let ones8 = _mm256_set1_epi8(1);
        let ones16 = _mm256_set1_epi16(1);
        let sevens = _mm256_set1_epi32(7);
        let ones32 = _mm256_set1_epi32(1);
        for i in (0..done).step_by(16) {
            let block = |off: usize| {
                let s01 = _mm256_add_epi16(
                    _mm256_maddubs_epi16(_mm256_loadu_si256(r0.as_ptr().add(off).cast()), ones8),
                    _mm256_maddubs_epi16(_mm256_loadu_si256(r1.as_ptr().add(off).cast()), ones8),
                );
                let s23 = _mm256_add_epi16(
                    _mm256_maddubs_epi16(_mm256_loadu_si256(r2.as_ptr().add(off).cast()), ones8),
                    _mm256_maddubs_epi16(_mm256_loadu_si256(r3.as_ptr().add(off).cast()), ones8),
                );
                let sum = _mm256_madd_epi16(_mm256_add_epi16(s01, s23), ones16);
                let lsb = _mm256_and_si256(_mm256_srli_epi32::<4>(sum), ones32);
                _mm256_srli_epi32::<4>(_mm256_add_epi32(_mm256_add_epi32(sum, sevens), lsb))
            };
            let avg0 = block(4 * i);
            let avg1 = block(4 * i + 32);
            let p16 = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packs_epi32(avg0, avg1));
            let packed = _mm_packus_epi16(_mm256_castsi256_si128(p16), _mm256_extracti128_si256::<1>(p16));
            _mm_storeu_si128(out.as_mut_ptr().add(i).cast(), packed);
        }
    }
    quarter_row_plain(&r0[4 * done..], &r1[4 * done..], &r2[4 * done..], &r3[4 * done..], &mut out[done..]);
}

/// Single-channel 4x4 area shrink of `src` (`w x h`) into `out` (`w2 x (h / 4)`), matching `block_table(4, 4)` bit for bit.
fn quarter_4x4_into(src: &[u8], w: usize, h: usize, out: &mut [u8], w2: usize) {
    if w2 == 0 || h < 4 {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    let wide = avx2_wanted();
    let work = src.len().max(out.len());
    over_bands_work(out, w2, work, |first, part| {
        for (i, line) in part.chunks_exact_mut(w2).enumerate().take((h / 4).saturating_sub(first)) {
            let y0 = 4 * (first + i);
            let r0 = &src[y0 * w..][..w2 * 4];
            let r1 = &src[(y0 + 1) * w..][..w2 * 4];
            let r2 = &src[(y0 + 2) * w..][..w2 * 4];
            let r3 = &src[(y0 + 3) * w..][..w2 * 4];
            #[cfg(target_arch = "x86_64")]
            if wide {
                // SAFETY: the processor was just asked whether it has AVX2
                unsafe { quarter_row_wide(r0, r1, r2, r3, line) };
                continue;
            }
            quarter_row_plain(r0, r1, r2, r3, line);
        }
    });
}

/// halve_2x2 into complete destination rows of (stride, left) bytes, leaving the rest of each row alone.
pub fn halve_2x2_into(src: &[u8], pitch: usize, ch: usize, (x0, y0, w, h): (usize, usize, usize, usize), out: &mut [u8], (stride, left): (usize, usize)) {
    let rowlen = w / 2 * ch;
    if rowlen == 0 {
        return;
    }
    #[cfg(target_arch = "x86_64")]
    let wide = avx2_wanted();
    over_bands(out, stride, |first, part| {
        for (i, line) in part.chunks_exact_mut(stride).enumerate().take((h / 2).saturating_sub(first)) {
            let line = &mut line[left..left + rowlen];
            let at = |dy: usize| ((y0 + 2 * (first + i) + dy) * pitch + x0) * ch;
            let (r0, r1) = (&src[at(0)..][..2 * rowlen], &src[at(1)..][..2 * rowlen]);
            #[cfg(target_arch = "x86_64")]
            if wide {
                // SAFETY: the processor was asked whether it has AVX2
                unsafe { halve_row_wide(r0, r1, line, ch) };
                continue;
            }
            halve_row_plain(r0, r1, line, ch);
        }
    });
}

/// resample_linear on the (x0, y0, w, h) box of a picture whose rows are `pitch` pixels, taps counted from the box's corner, with each row's tail rounded as exact_tail.
pub fn resample_box(src: &[u8], pitch: usize, ch: usize, (x0, y0, w, h): (usize, usize, usize, usize), xs: &[Tap], ys: &[Tap]) -> Vec<u8> {
    let mut out = spare_bytes(xs.len() * ys.len() * ch);
    resample_box_into(src, (pitch, ch), (x0, y0, w, h), xs, ys, &mut out, (xs.len() * ch, 0));
    out
}

/// resample_box into complete destination rows of (stride, left) bytes, preserving its row-tail rounding and surrounding pixels.
pub fn resample_box_into(src: &[u8], (pitch, ch): (usize, usize), (x0, y0, w, h): (usize, usize, usize, usize), xs: &[Tap], ys: &[Tap], out: &mut [u8], (stride, left): (usize, usize)) {
    if w > 0 && h > 0 && !xs.is_empty() && !ys.is_empty() {
        let from = &src[(y0 * pitch + x0) * ch..];
        blended(from, (w, h, ch, pitch * ch), xs, ys, out, stride, left, true);
    }
}

/// One pixel's cv2.cvtColor(RGB2GRAY) / BGR2GRAY: OpenCV 4.13's 15-bit weights 9798, 19235 and 3735, rounded by the shift.
pub fn grey_of(r: u8, g: u8, b: u8) -> u8 {
    ((r as u32 * 9798 + g as u32 * 19235 + b as u32 * 3735 + (1 << 14)) >> 15) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer of len bytes that ends where a page that can't be read begins, so reading past it crashes. Never unmapped.
    #[cfg(target_os = "linux")]
    fn against_a_wall(len: usize) -> &'static mut [u8] {
        // SAFETY: a fresh private mapping of two pages, the second made unreadable; the slice is the end of the first
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE) as usize;
            assert!(len <= page);
            let at = libc::mmap(std::ptr::null_mut(), 2 * page, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, -1, 0);
            assert_ne!(at, libc::MAP_FAILED);
            assert_eq!(libc::mprotect(at.byte_add(page), page, libc::PROT_NONE), 0);
            std::slice::from_raw_parts_mut(at.cast::<u8>().add(page - len), len)
        }
    }

    #[test]
    fn soft_patches_leave_the_colours_and_no_edge_at_any_size_and_format() {
        for (w, h) in [(1280u32, 720u32), (722, 1281), (3840, 2160), (40, 20), (2, 2)] {
            let stripes: Vec<u8> = (0..w * h).flat_map(|i| if i % w < w / 2 { [200, 40, 40, 255] } else { [40, 40, 200, 255] }).collect();
            let rgb = Frame::new(w, h, PixelFormat::Rgba, stripes);
            let out = soft_patches(&rgb, 640, 360).unwrap();
            assert_eq!((out.width, out.height, out.format), (640, 360, PixelFormat::I420));
            let row = &out.data[..640];
            assert!(row.windows(2).all(|y| y[0].abs_diff(y[1]) < 4), "{w}x{h}");
            assert!(out.data[..640 * 360].iter().all(|y| *y > 40), "{w}x{h} went dark");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mirrored_taps_at_the_right_edge_stay_inside_the_picture() {
        let (w, h) = (64usize, 2usize);
        let src = against_a_wall(w * h * 3);
        src.iter_mut().enumerate().for_each(|(i, v)| *v = (i * 7 % 251) as u8);
        let xs: Vec<Tap> = (0..w).rev().map(|x| (x, (x + 1).min(w - 1), 1024, 1024)).collect();
        let got = resample_linear(src, w, h, 3, &xs, &[(h - 1, h - 1, 2048, 0)]);
        let row = &src[(h - 1) * w * 3..];
        let want: Vec<u8> = xs.iter().flat_map(|t| (0..3).map(move |c| (row[t.0 * 3 + c] as u16 + row[t.1 * 3 + c] as u16).div_ceil(2) as u8)).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn taps_past_the_picture_take_its_edge_pixel() {
        for ch in [1usize, 3, 4] {
            let (w, h) = (4usize, 2usize);
            let src: Vec<u8> = (0..w * h * ch).map(|i| (i * 11 + 5) as u8).collect();
            let far = [(1000, 0, 2048, 0), (0, 1000, 0, 2048), (3, 4, 1024, 1024)];
            let near = [(3, 0, 2048, 0), (0, 3, 0, 2048), (3, 3, 1024, 1024)];
            let (far_y, near_y) = ([(0, 9, 0, 2048), (9, 0, 2048, 0)], [(0, 1, 0, 2048), (1, 0, 2048, 0)]);
            let want = resample_linear(&src, w, h, ch, &near, &near_y);
            assert_eq!(resample_linear(&src, w, h, ch, &far, &far_y), want, "{ch} channels");
            assert_eq!(resample_box(&src, w, ch, (0, 0, w, h), &far, &far_y), resample_box(&src, w, ch, (0, 0, w, h), &near, &near_y), "{ch} channels, box");
        }
    }

    #[test]
    fn the_alpha_comes_off_and_goes_back_on_in_any_size_of_picture() {
        // Tall enough to be spread over the workers, with a width that isn't a multiple of anything
        for (w, h) in [(1usize, 1usize), (7, 3), (101, 600), (640, 480)] {
            let rgba: Vec<u8> = (0..w * h * 4).map(|i| (i * 31 % 251) as u8).collect();
            let mut rgb = vec![0; w * h * 3];
            drop_alpha(&rgba, w, &mut rgb);
            let want: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
            assert_eq!(rgb, want, "{w}x{h}");
            let mut back = vec![0; w * h * 4];
            add_alpha(&rgb, w, &mut back);
            let want: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
            assert_eq!(back, want, "{w}x{h}");
        }
    }

    #[test]
    fn byte_rounds_and_clamps_as_round_and_clamp_do() {
        for i in -4000..4000 {
            let v = i as f32 / 8.0 + 0.03;
            assert_eq!(byte(v), v.round().clamp(0.0, 255.0) as u8, "{v}");
        }
    }

    #[test]
    fn rint_rounds_ties_to_even() {
        for i in -4000..4000 {
            let v = i as f64 / 8.0;
            assert_eq!(rint(v), v.round_ties_even() as i32, "{v}");
        }
        assert_eq!((rint(0.5), rint(1.5), rint(2.5), rint(-0.5), rint(-1.5)), (0, 2, 2, 0, -2));
    }

    #[test]
    fn over_rows_visits_every_row_once_with_its_own_index() {
        for rows in [1, 255, 256, 257, 1081, 100_000] {
            let mut data = vec![0usize; rows * 3];
            over_rows(&mut data, 3, |row, line| line.iter_mut().for_each(|v| *v += row + 1));
            assert_eq!(data, (0..rows).flat_map(|r| [r + 1; 3]).collect::<Vec<_>>(), "{rows}");
        }
    }

    #[test]
    fn over_bands_hands_out_every_row_once_with_its_place() {
        for rows in [1, 255, 256, 257, 1081, 100_000] {
            let mut data = vec![0usize; rows * 3];
            over_bands(&mut data, 3, |first, part| part.as_chunks_mut::<3>().0.iter_mut().enumerate().for_each(|(i, line)| line.iter_mut().for_each(|v| *v += first + i + 1)));
            assert_eq!(data, (0..rows).flat_map(|r| [r + 1; 3]).collect::<Vec<_>>(), "{rows}");
        }
    }

    #[test]
    fn frame_rgb_takes_the_decoders_bgr_when_the_frame_has_it() {
        let bgr = crate::frame::Bgr { data: vec![0, 1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 9, 10, 11, 12, 0, 0], start: 1, stride: 8 };
        let plain = picture(2, 2, PixelFormat::I420);
        let frame = plain.clone().with_bgr(std::sync::Arc::new(bgr));
        assert_eq!(frame_rgb(&frame).unwrap(), [3, 2, 1, 6, 5, 4, 9, 8, 7, 12, 11, 10]);
        assert_ne!(frame_rgb(&plain), frame_rgb(&frame));
    }

    #[test]
    fn a_step_gets_back_the_buffers_it_finished_with() {
        let mut held = Vec::new();
        let at = with_spares(&mut held, || {
            let buffer = spare_bytes(SPARE_ABOVE);
            let at = buffer.as_ptr();
            keep_bytes(buffer);
            let again = spare_bytes(SPARE_ABOVE / 2);
            assert_eq!(again.as_ptr(), at, "reused in the same frame");
            assert_eq!(again.len(), SPARE_ABOVE / 2);
            keep_bytes(again);
            at
        });
        assert_eq!(held.len(), 1);
        with_spares(&mut held, || {
            let buffer = spare_bytes(SPARE_ABOVE);
            assert_eq!(buffer.as_ptr(), at, "and in the next");
        });
        assert!(held.is_empty());
    }

    #[test]
    fn nothing_is_kept_outside_a_step_or_past_its_limit() {
        keep_bytes(vec![0; SPARE_ABOVE]);
        let mut held = Vec::new();
        with_spares(&mut held, || {});
        assert!(held.is_empty());

        with_spares(&mut held, || {
            (0..SPARE_BUFFERS + 3).for_each(|_| drop(spare_bytes(1)));
            keep_bytes(vec![0; SPARE_ABOVE - 1]);
            (0..SPARE_BUFFERS + 3).for_each(|_| keep_bytes(vec![0; SPARE_ABOVE]));
            keep_bytes(vec![0; SPARE_ABOVE * 2]);
        });
        assert_eq!(held.len(), SPARE_BUFFERS);
        assert_eq!(held.iter().filter(|b| b.capacity() >= SPARE_ABOVE * 2).count(), 1, "a bigger one replaces the smallest");
    }

    #[test]
    fn only_what_a_frame_asked_for_stays() {
        let mut held = vec![vec![0; SPARE_ABOVE * 2], vec![0; SPARE_ABOVE * 3]];
        with_spares(&mut held, || {
            let big = spare_bytes(SPARE_ABOVE * 3);
            (0..4).for_each(|_| keep_bytes(vec![0; SPARE_ABOVE]));
            keep_bytes(big);
        });
        assert_eq!(held.iter().map(Vec::capacity).collect::<Vec<_>>(), [SPARE_ABOVE * 3], "one asked for, so the biggest stays");
    }

    #[test]
    fn a_step_that_panics_lets_go_of_the_spares() {
        let mut held = Vec::new();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| with_spares(&mut held, || {
            keep_bytes(spare_bytes(SPARE_ABOVE));
            panic!("broken")
        })));
        assert_eq!(held.len(), 1);
        assert!(SPARES.with_borrow(Option::is_none), "the thread isn't lent anything any more");
    }

    // What cv2.resize(.., INTER_LINEAR) and INTER_AREA make of a 6 x 4 picture of random bytes
    const GREY_6X4: [u8; 24] = [139, 74, 229, 241, 169, 65, 6, 160, 149, 106, 38, 175, 188, 205, 175, 229, 98, 249, 10, 148, 95, 86, 147, 198];

    fn pseudo(len: usize, seed: u64) -> Vec<u8> {
        let mut s = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (0..len).map(|_| {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (s >> 33) as u8
        }).collect()
    }

    #[test]
    fn halving_is_the_rounded_mean_of_each_block_in_any_box_and_size() {
        // odd sizes and edges, boxes inside bigger pictures, one-byte, three and four-byte pixels, and one big enough to be banded
        let sizes = [(2, 2), (3, 3), (5, 4), (17, 9), (31, 33), (64, 2), (100, 51), (127, 130)];
        for ch in [1usize, 2, 3, 4] {
            for (i, (w, h)) in sizes.into_iter().chain([(if ch == 1 { 3600 } else { 1800 }, 600)]).enumerate() {
                let (pitch, x0, y0) = (w + 5, 3, 1);
                let data = pseudo((pitch + 1) * (h + 3) * ch, (i * 7 + ch) as u64);
                let got = halve_2x2(&data, pitch, ch, (x0, y0, w, h));
                let (w2, h2) = (w / 2, h / 2);
                assert_eq!(got.len(), w2 * h2 * ch, "{ch} channels {w}x{h}");
                for y in 0..h2 {
                    for x in 0..w2 {
                        for c in 0..ch {
                            let at = |dx: usize, dy: usize| data[((y0 + 2 * y + dy) * pitch + x0 + 2 * x + dx) * ch + c] as u32;
                            let want = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) >> 2) as u8;
                            assert_eq!(got[(y * w2 + x) * ch + c], want, "{ch} channels {w}x{h} at {x},{y},{c}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_plain_loops_halve_and_resample_to_the_same_bytes_as_the_avx2_ones() {
        let mut seed = 5u64;
        let mut next = |m: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as usize % m
        };
        // one-pixel wide, tall and both, then random sizes, some big enough to be banded
        let mut sizes = vec![(1usize, 1usize), (1, 2), (2, 1), (1, 9), (9, 1), (1, 700), (700, 1), (2, 700), (3, 3), (1800, 600)];
        sizes.extend((0..40).map(|_| (1 + next(130), 1 + next(130))));
        for ch in [1usize, 3, 4] {
            for (i, &(w, h)) in sizes.iter().enumerate() {
                let (pitch, x0, y0) = (w + 4, 2, 1);
                let data = pseudo((pitch + 1) * (h + 3) * ch, (i * 13 + ch) as u64);
                let case = format!("{ch} channels {w}x{h}");
                let (wide, plain) = (halve_2x2(&data, pitch, ch, (x0, y0, w, h)), scalar_switch::plain(|| halve_2x2(&data, pitch, ch, (x0, y0, w, h))));
                assert!(wide == plain, "halving {case}");
                let (w2, h2) = (1 + next(2 * w + 2), 1 + next(2 * h + 2));
                let (xs, ys) = (linear_taps(w, w2, false), linear_taps(h, h2, true));
                let (wide, plain) = (resample_box(&data, pitch, ch, (x0, y0, w, h), &xs, &ys), scalar_switch::plain(|| resample_box(&data, pitch, ch, (x0, y0, w, h), &xs, &ys)));
                assert!(wide == plain, "resampling {case} to {w2}x{h2}");
            }
        }
    }

    #[test]
    fn halving_twice_is_not_one_mean_of_sixteen_but_the_mean_of_the_means() {
        // 1 1 / 1 2 averages to 1 (5 + 2 >> 2), and four of those with a 2 are the case where the two ways part
        let data = [1u8, 1, 1, 1, 1, 2, 1, 2, 1, 1, 1, 2, 2, 2, 2, 2];
        let once = halve_2x2(&data, 4, 1, (0, 0, 4, 4));
        let twice = halve_2x2(&once, 2, 1, (0, 0, 2, 2));
        let sum: u32 = data.iter().map(|&v| v as u32).sum();
        assert_eq!(once, [1, 1, 2, 2]);
        assert_eq!(twice, [(1 + 1 + 2 + 2 + 2) as u8 >> 2]);
        assert_eq!(((sum + 8) >> 4) as u8, 1);
        assert_ne!(twice[0], ((sum + 8) >> 4) as u8);
    }

    #[test]
    fn linear_matches_cv2_on_all_sizes() {
        assert_eq!(resize_linear_fixed(&GREY_6X4, 6, 4, 1, 4, 3), [110, 184, 201, 99, 118, 167, 143, 176, 69, 120, 117, 189]);
        assert_eq!(resize_linear_fixed(&GREY_6X4, 6, 4, 1, 9, 6), [139, 106, 100, 203, 235, 229, 181, 117, 65, 73, 95, 129, 177, 181, 162, 115, 112, 120, 36, 102, 165, 155, 140, 113, 61, 118, 187, 157, 178, 193, 175, 189, 188, 108, 162, 237, 99, 138, 170, 142, 146, 152, 128, 173, 224, 10, 79, 139, 104, 90, 96, 137, 172, 198]);
        assert_eq!(resize_linear_fixed(&GREY_6X4, 2, 12, 1, 3, 5), [202, 196, 191, 20, 87, 154, 113, 152, 190, 106, 176, 247, 111, 115, 119]);
    }

    #[test]
    fn half_size_linear_comes_out_as_the_area_average_as_in_cv2() {
        assert_eq!(resize_linear_fixed(&GREY_6X4, 6, 4, 1, 3, 2), [95, 181, 112, 138, 146, 173]);
        let noise: Vec<u8> = (0..64 * 64usize).map(|i| (i * i * 31 % 251) as u8).collect();
        assert_eq!(resize_linear_fixed(&noise, 64, 64, 1, 32, 32), resize_area(&noise, 64, 64, 1, 32, 32));
        assert_eq!(resize_linear_fixed(&GREY_6X4, 3, 8, 1, 3, 4)[..3], [190, 122, 147]);
    }

    #[test]
    fn area_matches_cv2_on_all_three_paths() {
        assert_eq!(resize_area(&GREY_6X4, 6, 4, 1, 2, 2), [126, 132, 137, 168]);
        assert_eq!(resize_area(&GREY_6X4, 6, 4, 1, 4, 3), [102, 171, 184, 107, 126, 169, 134, 164, 90, 131, 126, 185]);
        assert_eq!(resize_area(&GREY_6X4, 6, 4, 1, 8, 3), [106, 99, 133, 209, 207, 160, 121, 93, 97, 154, 175, 162, 168, 101, 116, 212, 55, 126, 146, 115, 122, 130, 160, 211]);
        assert_eq!(resize_area(&GREY_6X4, 2, 4, 3, 1, 2), [123, 110, 155, 128, 150, 179]);
    }

    #[test]
    fn three_channels_scale_like_each_channel_alone() {
        for (w2, h2) in [(4, 3), (9, 6), (3, 2), (2, 2)] {
            let (w, h) = (6, 4);
            let colour: Vec<u8> = GREY_6X4.iter().flat_map(|&v| [v, v.wrapping_mul(3), 255 - v]).collect();
            let one: Vec<Vec<u8>> = (0..3).map(|c| colour.iter().skip(c).step_by(3).copied().collect()).collect();
            let want: Vec<u8> = (0..w2 * h2).flat_map(|i| {
                let at = |c: usize| resize_linear_fixed(&one[c], w, h, 1, w2, h2)[i];
                [at(0), at(1), at(2)]
            }).collect();
            assert_eq!(resize_linear_fixed(&colour, w, h, 3, w2, h2), want, "{w2}x{h2}");
        }
    }

    #[test]
    fn a_tall_picture_scales_the_same_across_its_bands() {
        let (w, h, w2, h2) = (640usize, 300usize, 960usize, 601usize);
        let src: Vec<u8> = (0..w * h).map(|i| (i * i % 253) as u8).collect();
        let (xs, ys) = (linear_taps(w, w2, false), linear_taps(h, h2, true));
        let mut want = vec![0u8; w2 * h2];
        for (dy, &(y0, y1, p, q)) in ys.iter().enumerate() {
            for (dx, &(x0, x1, r, s)) in xs.iter().enumerate() {
                let across = |y: usize| (src[y * w + x0] as i32 * r + src[y * w + x1] as i32 * s) >> 4;
                want[dy * w2 + dx] = ((((across(y0) * p) >> 16) + ((across(y1) * q) >> 16) + 2) >> 2) as u8;
            }
        }
        assert_eq!(resize_linear_fixed(&src, w, h, 1, w2, h2), want);
    }

    #[test]
    fn a_box_is_filled_and_nothing_else_is_touched() {
        let want = resize_linear_fixed(&GREY_6X4, 6, 4, 1, 4, 3);
        let mut dst = vec![7u8; 8 * 5];
        resize_linear_into(&GREY_6X4, 6, 4, 1, &mut dst, 8, (2, 1, 4, 3));
        for y in 0..5 {
            for x in 0..8 {
                let inside = (2..6).contains(&x) && (1..4).contains(&y);
                assert_eq!(dst[y * 8 + x], if inside { want[(y - 1) * 4 + x - 2] } else { 7 }, "{x},{y}");
            }
        }
        // A box past the plane's edge loses what doesn't fit, whichever way it got its pixels
        for (w2, h2) in [(4, 3), (3, 2), (6, 4)] {
            let mut small = vec![7u8; 4 * 2];
            resize_linear_into(&GREY_6X4, 6, 4, 1, &mut small, 4, (2, 1, w2, h2));
            let want = resize_linear_fixed(&GREY_6X4, 6, 4, 1, w2, h2);
            assert_eq!(small[..6], [7; 6], "{w2}x{h2}");
            assert_eq!(small[6..], want[..2], "{w2}x{h2}");
        }
    }

    // Odd sizes for the rounded up chroma, tall enough for bands in a_big_frame_reads_the_same_as_pixel_by_pixel
    fn picture(w: usize, h: usize, format: PixelFormat) -> Frame {
        let data = (0..format.size(w as u32, h as u32)).map(|i| (i * 7 % 251) as u8).collect();
        Frame::new(w as u32, h as u32, format, data)
    }

    #[test]
    fn a_big_frame_reads_the_same_as_pixel_by_pixel() {
        let (w, h) = (1001usize, 301usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let pixel = |y: u8, u: u8, v: u8| {
            let c = (y as f32 - 16.0).max(0.0) * 1.164_383;
            let (du, dv) = (u as f32 - 128.0, v as f32 - 128.0);
            [byte(c + 1.596_027 * dv), byte(c - 0.391_762 * du - 0.812_968 * dv), byte(c + 2.017_232 * du)]
        };
        for format in [PixelFormat::I420, PixelFormat::Nv12] {
            let frame = picture(w, h, format);
            let out = frame_rgb(&frame).unwrap();
            for (y, x) in [(0, 0), (150, 1000), (149, 3), (300, 17), (300, 1000), (7, 63), (7, 64), (7, 65)] {
                let cell = (y / 2) * cw + x / 2;
                let chroma = &frame.data[w * h..];
                let (u, v) = if format == PixelFormat::Nv12 { (chroma[cell * 2], chroma[cell * 2 + 1]) } else { (chroma[cell], chroma[cw * ch + cell]) };
                assert_eq!(out[(y * w + x) * 3..][..3], pixel(frame.data[y * w + x], u, v), "{format:?} {x},{y}");
            }
        }
    }

    /// BT.601 limited of one pixel in floats, what the row loops round.
    fn exact_yuv(p: &[u8]) -> [f32; 3] {
        let (r, g, b) = (p[0] as f32, p[1] as f32, p[2] as f32);
        [16.0 + 0.256788 * r + 0.504129 * g + 0.097906 * b, 128.0 - 0.148223 * r - 0.290993 * g + 0.439216 * b, 128.0 + 0.439216 * r - 0.367788 * g - 0.071427 * b]
    }

    #[test]
    fn rgb_lands_in_the_right_places_of_both_formats_at_any_size() {
        for (w, h) in [(33usize, 301usize), (34, 300), (6, 4), (5, 3), (1, 1), (2, 1), (1, 2), (65, 2), (127, 5), (640, 481)] {
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let rgb: Vec<u8> = (0..w * h * 3).map(|i| ((i * i / 7 + i) % 256) as u8).collect();
            for nv12 in [false, true] {
                let format = if nv12 { PixelFormat::Nv12 } else { PixelFormat::I420 };
                let mut data = vec![0; format.size(w as u32, h as u32)];
                rgb_to_420(&rgb, w, h, &mut data, nv12);
                for y in 0..h {
                    for x in 0..w {
                        let want = exact_yuv(&rgb[(y * w + x) * 3..][..3])[0];
                        assert!((data[y * w + x] as f32 - want).abs() <= 1.5, "{w}x{h} {x},{y}");
                    }
                }
                for cy in 0..ch {
                    for cx in 0..cw {
                        let cell = cy * cw + cx;
                        let got = if nv12 { [data[w * h + cell * 2], data[w * h + cell * 2 + 1]] } else { [data[w * h + cell], data[w * h + cw * ch + cell]] };
                        // A cell's average, the far edges repeated
                        let at = |dx: usize, dy: usize| exact_yuv(&rgb[(((cy * 2 + dy).min(h - 1)) * w + (cx * 2 + dx).min(w - 1)) * 3..][..3]);
                        let mean = |c: usize| [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|&(x, y)| at(x, y)[c]).sum::<f32>() / 4.0;
                        assert!((got[0] as f32 - mean(1)).abs() <= 2.5 && (got[1] as f32 - mean(2)).abs() <= 2.5, "{w}x{h} {cx},{cy}: {got:?} against {} {}", mean(1), mean(2));
                    }
                }
            }
        }
    }

    #[test]
    fn black_and_white_land_at_the_ends_of_video_range() {
        let (mut data, grey) = (vec![0; 6], [255u8, 255, 255].repeat(4));
        rgb_to_420(&grey, 2, 2, &mut data, false);
        assert_eq!(data, [235, 235, 235, 235, 128, 128]);
        rgb_to_420(&[0; 12], 2, 2, &mut data, false);
        assert_eq!(data, [16, 16, 16, 16, 128, 128]);
    }

    #[test]
    fn runs_sum_what_they_say() {
        for k in [2, 3, 4, 6, 8, 9] {
            for gap in [1, 3] {
                let values: Vec<u16> = (0..64).map(|i| i * i % 37).collect();
                let (mut line, mut spare) = (values.clone(), vec![0; 64]);
                sum_runs(&mut line, &mut spare, k, gap);
                for i in 0..64 - (k - 1) * gap {
                    assert_eq!(line[i], (0..k).map(|j| values[i + j * gap]).sum::<u16>(), "{k} {gap} {i}");
                }
            }
        }
    }

    #[test]
    fn swapping_red_and_blue_takes_every_pixel() {
        for w in [1, 2, 31, 32, 33, 100] {
            let bgr: Vec<u8> = (0..w * 3).map(|i| i as u8).collect();
            let mut rgb = vec![0; w * 3];
            swap_red_blue(&bgr, &mut rgb);
            assert_eq!(rgb, (0..w).flat_map(|x| [x * 3 + 2, x * 3 + 1, x * 3].map(|v| v as u8)).collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_shared_pool_keeps_bytes_not_buffers_and_steps_with_their_own_join_in() {
        let mut pool = SparePool::default();
        pool.scope(250_000, || {
            let mut mine = Vec::new();
            with_spares(&mut mine, || (0..6).map(|_| spare_bytes(100_000)).collect::<Vec<_>>().into_iter().for_each(keep_bytes));
            assert!(mine.is_empty(), "the step's own pool isn't used inside");
        });
        assert_eq!(pool.bytes(), 200_000, "two of the six fit under the cap");
        pool.scope(50_000, || ());
        assert_eq!(pool.bytes(), 0);
    }

    /// A smooth picture in YUV (a gradient with a soft bump), the kind a camera makes, unlike noise.
    fn smooth(w: usize, h: usize, format: PixelFormat) -> Frame {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let mut data = Vec::new();
        data.extend((0..w * h).map(|i| (90 + (i % w) * 80 / w + (i / w) * 20 / h) as u8));
        if format == PixelFormat::Nv12 {
            data.extend((0..cw * ch).flat_map(|i| [(118 + (i % cw) * 20 / cw) as u8, (138 - (i / cw) * 20 / ch) as u8]));
        } else {
            data.extend((0..cw * ch).map(|i| (118 + (i % cw) * 20 / cw) as u8));
            data.extend((0..cw * ch).map(|i| (138 - (i / cw) * 20 / ch) as u8));
        }
        Frame::new(w as u32, h as u32, format, data)
    }

    #[test]
    fn odd_sizes_read_each_chroma_sample_for_its_own_pixels_and_write_it_from_them() {
        let noise = |n: usize, seed: u32| -> Vec<u8> { let mut x = seed; (0..n).map(|_| { x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223); (x >> 24) as u8 }).collect() };
        for (w, h) in [(853usize, 479usize), (33, 17), (1, 1), (31, 3), (65, 2), (2, 65)] {
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let data = noise(w * h + 2 * cw * ch, (w * h) as u32);
            for format in [PixelFormat::I420, PixelFormat::Nv12] {
                let mut bytes = data.clone();
                if format == PixelFormat::Nv12 {
                    let (us, vs) = (&data[w * h..w * h + cw * ch], &data[w * h + cw * ch..]);
                    for i in 0..cw * ch {
                        bytes[w * h + i * 2] = us[i];
                        bytes[w * h + i * 2 + 1] = vs[i];
                    }
                }
                let got = frame_rgb(&Frame::new(w as u32, h as u32, format, bytes)).unwrap();
                for y in 0..h {
                    for x in 0..w {
                        let (c, d, e) = ((data[y * w + x] as f32 - 16.0).max(0.0) * 1.164_383, data[w * h + (y / 2) * cw + x / 2] as f32 - 128.0, data[w * h + cw * ch + (y / 2) * cw + x / 2] as f32 - 128.0);
                        let want = [byte(c + 1.596_027 * e), byte(c - 0.391_762 * d - 0.812_968 * e), byte(c + 2.017_232 * d)];
                        for k in 0..3 {
                            assert!(got[(y * w + x) * 3 + k].abs_diff(want[k]) <= 1, "{format:?} {w}x{h} at {x},{y}");
                        }
                    }
                }
            }
            // The other way: each chroma sample is of the pixels it covers (an odd last column or row only of what's there)
            let rgb = noise(w * h * 3, 5);
            let mut planes = vec![0u8; w * h + 2 * cw * ch];
            rgb_to_420(&rgb, w, h, &mut planes, false);
            for cy in 0..ch {
                for cx in 0..cw {
                    let cell: Vec<usize> = [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|(dx, dy)| ((cy * 2 + dy).min(h - 1), (cx * 2 + dx).min(w - 1))).map(|(y, x)| y * w + x).collect();
                    let mean = |k: usize| cell.iter().map(|&i| rgb[i * 3 + k] as f32).sum::<f32>() / 4.0;
                    let (r, g, b) = (mean(0), mean(1), mean(2));
                    let u = 128.0 - 0.148_223 * r - 0.290_993 * g + 0.439_216 * b;
                    let v = 128.0 + 0.439_216 * r - 0.367_788 * g - 0.071_427 * b;
                    assert!(planes[w * h + cy * cw + cx].abs_diff(byte(u)) <= 1, "u at {cx},{cy} of {w}x{h}");
                    assert!(planes[w * h + cw * ch + cy * cw + cx].abs_diff(byte(v)) <= 1, "v at {cx},{cy} of {w}x{h}");
                }
            }
        }
    }

    #[test]
    fn a_small_picture_from_the_planes_is_the_shrunk_full_one_to_a_few_levels() {
        for format in [PixelFormat::I420, PixelFormat::Nv12] {
            // the most levels off each size measures, the sizes that don't divide a little further
            for (w, h, tw, th, limit) in [(640usize, 360usize, 64usize, 36usize, 2u8), (641, 361, 64, 36, 3), (1920, 1080, 256, 144, 3), (1920, 1080, 240, 135, 2), (100, 80, 50, 40, 1)] {
                let frame = smooth(w, h, format);
                let want = resize_area(&frame_rgb(&frame).unwrap(), w, h, 3, tw, th);
                let got = small_rgb(&frame, tw, th, true).unwrap();
                assert_eq!(got.len(), tw * th * 3);
                let worst = got.iter().zip(&want).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                assert!(worst <= limit, "{format:?} {w}x{h} to {tw}x{th}: {worst} levels off");
            }
        }
    }

    #[test]
    fn a_small_picture_from_rgba_is_the_shrunk_full_one() {
        let rgba = picture(64, 48, PixelFormat::Rgba);
        let want = resize_area(&frame_rgb(&rgba).unwrap(), 64, 48, 3, 16, 12);
        assert_eq!(small_rgb(&rgba, 16, 12, true).unwrap().len(), want.len());
        // area averages commute with dropping the alpha, so the bytes are the same
        assert_eq!(small_rgb(&rgba, 16, 12, true).unwrap(), want);
    }

    #[test]
    fn a_small_picture_of_yuv_comes_from_its_planes_and_leaves_the_decoders_bgr_unmade() {
        let plain = smooth(64, 48, PixelFormat::I420);
        let made = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = made.clone();
        let lazy = crate::frame::LazyBgr::new(move || {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            crate::frame::Bgr { data: vec![7; 64 * 48 * 3], start: 0, stride: 64 * 3 }
        });
        let frame = plain.clone().with_lazy_bgr(std::sync::Arc::new(lazy));
        assert_eq!(small_rgb(&frame, 16, 12, true), small_rgb(&plain, 16, 12, true));
        assert_eq!(small_rgb(&frame, 16, 12, false), small_rgb(&plain, 16, 12, false));
        assert_eq!(small_grey(&frame, 16, 12), small_grey(&plain, 16, 12));
        assert!(!made.load(std::sync::atomic::Ordering::SeqCst), "a small picture made the full-size BGR");
    }

    #[test]
    #[ignore = "timing bench, run with --release -- --ignored --nocapture --test-threads 1"]
    fn bench_small_picture_from_bgr() {
        for (w, h, tw, th) in [(1920usize, 1080usize, 256usize, 144usize), (3840, 2160, 256, 144), (1920, 1080, 480, 270), (3840, 2160, 960, 540)] {
            let data = (0..w * h * 3).map(|i| (i * 7 % 251) as u8).collect();
            let frame = smooth(w, h, PixelFormat::I420).with_bgr(std::sync::Arc::new(crate::frame::Bgr { data, start: 0, stride: w * 3 }));
            let time = |f: &dyn Fn()| {
                f();
                (0..30).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1000.0 }).fold(f64::MAX, f64::min)
            };
            let old = time(&|| { let full = frame_rgb(&frame).unwrap(); keep_bytes(resize_area(&full, w, h, 3, tw, th)); keep_bytes(full); });
            let new = time(&|| keep_bytes(small_rgb(&frame, tw, th, true).unwrap()));
            println!("bgr {w}x{h} to {tw}x{th}: old {old:.2} ms, new {new:.2} ms");
        }
    }

    #[test]
    fn one_plane_shrinks_by_area_exactly_like_the_same_plane_as_three_channels() {
        // Block sizes that take each way a single plane is added up: small, odd, wide and tall blocks
        for (kx, ky) in [(2usize, 2usize), (3, 3), (4, 4), (5, 5), (7, 3), (6, 2), (8, 8), (16, 16), (30, 10), (40, 8), (3, 90), (2, 300)] {
            let (w2, h2) = (11usize, 40usize.max(64 / ky));
            let (w, h) = (w2 * kx, h2 * ky);
            let plane: Vec<u8> = (0..w * h).map(|i| ((i * 7919 + i / w * 31) % 256) as u8).collect();
            let rgb: Vec<u8> = plane.iter().flat_map(|&v| [v, v, v]).collect();
            let (one, three) = (resize_area(&plane, w, h, 1, w2, h2), resize_area(&rgb, w, h, 3, w2, h2));
            assert!(one.iter().zip(three.as_chunks::<3>().0).all(|(&a, p)| p[0] == a), "{kx}x{ky} blocks");
        }
    }

    #[test]
    fn chroma_is_not_averaged_down_twice() {
        // colour in pairs of columns: halving the chroma again would smear them to grey at 640x360
        let (w, h) = (1280usize, 720usize);
        let (cw, ch) = (w / 2, h / 2);
        let mut data = vec![128u8; w * h];
        data.extend((0..cw * ch).map(|i| if i % cw / 2 % 2 == 0 { 60 } else { 200 }));
        data.extend(std::iter::repeat_n(128u8, cw * ch));
        let frame = Frame::new(w as u32, h as u32, PixelFormat::I420, data);
        let got = small_rgb(&frame, 640, 360, true).unwrap();
        let want = resize_area(&frame_rgb(&frame).unwrap(), w, h, 3, 640, 360);
        let worst = got.iter().zip(&want).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 1, "{worst} levels off");
        assert!(got[2].abs_diff(got[8]) > 20, "the neighbouring columns keep their colours");
    }

    #[test]
    fn a_small_grey_picture_is_what_grey_of_makes_of_the_small_colours() {
        for (w, h, tw, th) in [(640usize, 360usize, 160usize, 90usize), (1920, 1080, 160, 90)] {
            let frame = smooth(w, h, PixelFormat::I420);
            let rgb = small_rgb(&frame, tw, th, true).unwrap();
            let want: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|p| grey_of(p[0], p[1], p[2])).collect();
            let got = small_grey(&frame, tw, th).unwrap();
            let worst = got.iter().zip(&want).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= 3, "{w}x{h}: {worst} levels off");
        }
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn the_plain_loops_stay_on_the_thread_that_asked_for_them() {
        let here = std::thread::current().id();
        scalar_switch::plain(|| {
            assert!(!avx2_wanted() && !sse41_wanted());
            let other = std::thread::spawn(|| (avx2_wanted(), sse41_wanted())).join().unwrap();
            assert_eq!(other, (std::arch::is_x86_feature_detected!("avx2"), std::arch::is_x86_feature_detected!("sse4.1")));
            // The workers know nothing of the switch, so none of this thread's parts may go to them
            crate::workers::each_part(&mut [(); 64], |_, _| assert_eq!(std::thread::current().id(), here));
        });
        assert_eq!(avx2_wanted(), std::arch::is_x86_feature_detected!("avx2"));
    }

    #[test]
    fn a_frame_fitted_past_half_its_size_averages_every_pixel() {
        // One bright column in three: a third of the light, wherever the columns fall
        let (w, h) = (1920u32, 1080u32);
        for at in 0..3 {
            let mut data: Vec<u8> = (0..w * h).map(|i| if i % w % 3 == at { 220 } else { 40 }).collect();
            data.resize(PixelFormat::I420.size(w, h), 128);
            let small = fit_frame(&Frame::new(w, h, PixelFormat::I420, data), 640, 360);
            assert!(small.data[..640 * 360].iter().all(|&y| y == 100), "bright column {at}: {:?}", &small.data[..4]);
        }
    }

    #[test]
    fn quarter_4x4_matches_block_table_for_every_sum_and_width() {
        let table = block_table(4, 4);
        for sum in 0..=255u32 * 16 {
            let fast = ((sum + 7 + ((sum >> 4) & 1)) >> 4) as u8;
            assert_eq!(fast, table[sum as usize], "sum {sum}");
        }
        for (w2, h2) in [(1usize, 1usize), (15, 3), (16, 4), (37, 5), (480, 270)] {
            let (w, h) = (w2 * 4, h2 * 4);
            let src: Vec<u8> = (0..w * h).map(|i| ((i * 7919 + i / w * 131 + 17) % 256) as u8).collect();
            let got = resize_area(&src, w, h, 1, w2, h2);
            let plain = scalar_switch::plain(|| resize_area(&src, w, h, 1, w2, h2));
            assert_eq!(got, plain, "avx2 vs plain {w2}x{h2}");
            for y in 0..h2 {
                for x in 0..w2 {
                    let mut sum = 0usize;
                    for dy in 0..4 {
                        for dx in 0..4 {
                            sum += src[(y * 4 + dy) * w + x * 4 + dx] as usize;
                        }
                    }
                    assert_eq!(got[y * w2 + x], table[sum], "({x},{y}) in {w2}x{h2}");
                }
            }
        }
    }
}
