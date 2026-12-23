//! Turning and flipping a picture without touching a pixel's value: quarter turns, mirrors and flips are all one of eight ways to read the
//! same planes. A picture the decoder still has on the graphics card is only marked with how to read it (TurnedSurface), which the card then
//! does in the pass it makes anyway.

use crate::frame::{DecodedSurface, Frame, PixelFormat};
use crate::image::spare_bytes;
use std::sync::{Arc, OnceLock};

/// Which source pixel an output pixel shows: its place, swapped to (y, x) for a transpose, then counted from the source's right or bottom edge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Orientation {
    pub transpose: bool,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl Orientation {
    /// Clockwise by this many quarters.
    pub fn turned(quarters: u32) -> Orientation {
        let (transpose, flip_x, flip_y) = [(false, false, false), (true, false, true), (false, true, true), (true, true, false)][quarters as usize % 4];
        Orientation { transpose, flip_x, flip_y }
    }

    /// This, on a picture that is flipped left to right and/or top to bottom first.
    pub fn after_flips(self, horizontal: bool, vertical: bool) -> Orientation {
        Orientation { flip_x: self.flip_x != horizontal, flip_y: self.flip_y != vertical, ..self }
    }

    /// The size a w x h picture has when it's read this way.
    pub fn size(self, (w, h): (u32, u32)) -> (u32, u32) {
        if self.transpose { (h, w) } else { (w, h) }
    }

    /// As bits for a shader: 1 transpose, 2 flip x, 4 flip y.
    pub fn bits(self) -> u32 {
        self.transpose as u32 | (self.flip_x as u32) << 1 | (self.flip_y as u32) << 2
    }

    /// A copy of the frame read this way; the frame itself when that changes nothing.
    pub fn of(self, frame: &Frame) -> Frame {
        let mut out = frame.clone();
        self.apply(&mut out);
        out
    }

    /// Reads the frame this way from now on, its pixels in memory.
    pub fn apply(self, frame: &mut Frame) {
        if self == Orientation::default() {
            return;
        }
        if frame.surface().is_some() {
            *frame = frame.materialise();
        }
        let (w, h) = (frame.width as usize, frame.height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let format = frame.format;
        // Each plane's width, height and bytes a pixel, one after the other
        let planes: &[(usize, usize, usize)] = match format {
            PixelFormat::Rgba | PixelFormat::Bgra => &[(w, h, 4)],
            PixelFormat::I420 => &[(w, h, 1), (cw, ch, 1), (cw, ch, 1)],
            PixelFormat::Nv12 => &[(w, h, 1), (cw, ch, 2)],
        };
        if !self.transpose {
            let mut rest = frame.data_mut().as_mut_slice();
            for &(w, h, bpp) in planes {
                let (plane, after) = std::mem::take(&mut rest).split_at_mut(w * h * bpp);
                flip_plane(plane, w, h, bpp, self.flip_x, self.flip_y);
                rest = after;
            }
            return;
        }
        let mut data = spare_bytes(frame.data.len());
        let (mut from, mut to) = (&frame.data[..], &mut data[..]);
        for &(w, h, bpp) in planes {
            let (plane, after) = from.split_at(w * h * bpp);
            let (out, rest) = std::mem::take(&mut to).split_at_mut(w * h * bpp);
            match bpp {
                1 => transpose_bytes(plane, w, h, self.flip_x, self.flip_y, out),
                2 => transpose_blocks::<2>(plane, (0..w, 0..h), (w, h), self.flip_x, self.flip_y, out),
                _ => transpose_blocks::<4>(plane, (0..w, 0..h), (w, h), self.flip_x, self.flip_y, out),
            }
            (from, to) = (after, rest);
        }
        let mut out = Frame::new(frame.height, frame.width, format, data);
        out.take_stamps(frame);
        std::mem::replace(frame, out).recycle();
    }

    /// The frame read this way, its pixels left where they are when that is on the card.
    pub fn of_surface(self, frame: &Frame) -> Frame {
        let Some(surface) = frame.surface().filter(|_| self != Orientation::default()) else { return self.of(frame) };
        let (w, h) = self.size((frame.width, frame.height));
        let mut out = Frame::from_surface(w, h, frame.format, Arc::new(TurnedSurface { inner: surface.clone(), orientation: self, ram: OnceLock::new() }));
        out.take_stamps(frame);
        out
    }
}

/// A decoder's picture to be read turned: whoever draws it on the card reads `inner` that way, and in memory it's turned once when first needed.
#[derive(Debug)]
pub struct TurnedSurface {
    pub inner: Arc<dyn DecodedSurface>,
    pub orientation: Orientation,
    ram: OnceLock<Frame>,
}

impl DecodedSurface for TurnedSurface {
    fn ram(&self) -> &Frame {
        self.ram.get_or_init(|| self.orientation.of(self.inner.ram()))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn landed(&self) -> Option<&Frame> {
        self.ram.get()
    }
}

/// The decoder's own surface and how it is to be read.
pub fn unturned(surface: &Arc<dyn DecodedSurface>) -> (&Arc<dyn DecodedSurface>, Orientation) {
    surface.as_any().downcast_ref::<TurnedSurface>().map_or((surface, Orientation::default()), |t| (&t.inner, t.orientation))
}

/// Pixels along each side of the blocks a transpose works through: a block's source rows and destination columns both stay in the cache.
const BLOCK: usize = 64;

/// The part (xs, ys) of `plane` (w x h, `B` bytes a pixel) transposed into `out` (h x w), a pixel at a time.
fn transpose_blocks<const B: usize>(plane: &[u8], (xs, ys): (std::ops::Range<usize>, std::ops::Range<usize>), (w, h): (usize, usize), flip_x: bool, flip_y: bool, out: &mut [u8]) {
    for by in ys.clone().step_by(BLOCK) {
        for bx in xs.clone().step_by(BLOCK) {
            for y in by..(by + BLOCK).min(ys.end) {
                let row = &plane[y * w * B..(y + 1) * w * B];
                let column = if flip_y { h - 1 - y } else { y };
                for x in bx..(bx + BLOCK).min(xs.end) {
                    let to = (if flip_x { w - 1 - x } else { x } * h + column) * B;
                    out[to..to + B].copy_from_slice(&row[x * B..(x + 1) * B]);
                }
            }
        }
    }
}

/// A plane of single bytes transposed, 16 x 16 at a time where the processor can.
fn transpose_bytes(plane: &[u8], w: usize, h: usize, flip_x: bool, flip_y: bool, out: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    {
        const T: usize = 16;
        assert!(plane.len() >= w * h && out.len() >= w * h);
        let (tw, th) = (w / T * T, h / T * T);
        for by in (0..th).step_by(BLOCK) {
            for bx in (0..tw).step_by(BLOCK) {
                for y in (by..(by + BLOCK).min(th)).step_by(T) {
                    for x in (bx..(bx + BLOCK).min(tw)).step_by(T) {
                        // Read bottom up for a flip in y, written bottom up for one in x
                        let (row, down) = if flip_y { (y + T - 1, -(w as isize)) } else { (y, w as isize) };
                        let column = if flip_y { h - T - y } else { y };
                        let (line, step) = if flip_x { (w - 1 - x, -(h as isize)) } else { (x, h as isize) };
                        // SAFETY: the 16 x 16 pixels at (x, y) lie inside the w x h plane and theirs inside the h x w output (both checked above), in either direction
                        unsafe { transpose_tile(plane.as_ptr().add(row * w + x), down, out.as_mut_ptr().add(line * h + column), step) };
                    }
                }
            }
        }
        transpose_blocks::<1>(plane, (tw..w, 0..h), (w, h), flip_x, flip_y, out);
        transpose_blocks::<1>(plane, (0..tw, th..h), (w, h), flip_x, flip_y, out);
    }
    #[cfg(not(target_arch = "x86_64"))]
    transpose_blocks::<1>(plane, (0..w, 0..h), (w, h), flip_x, flip_y, out);
}

/// 16 rows of 16 bytes, `down` bytes apart, written as 16 columns whose rows are `step` bytes apart (SSE2, which every x86-64 has).
///
/// # Safety
/// The 16 rows from src and the 16 from dst, 16 bytes each, are inside what they point into.
#[cfg(target_arch = "x86_64")]
unsafe fn transpose_tile(src: *const u8, down: isize, dst: *mut u8, step: isize) {
    use std::arch::x86_64::*;
    // SAFETY: the caller's promise covers every load and store
    unsafe {
        let mut rows = [_mm_setzero_si128(); 16];
        for (i, row) in rows.iter_mut().enumerate() {
            *row = _mm_loadu_si128(src.offset(i as isize * down).cast());
        }
        // Four rounds of interleaving row i with row i + 8 transpose a 16 x 16 block. Plain loops, which the compiler unrolls: array::from_fn here was slower than going byte by byte
        for _ in 0..4 {
            let before = rows;
            for i in 0..8 {
                rows[2 * i] = _mm_unpacklo_epi8(before[i], before[i + 8]);
                rows[2 * i + 1] = _mm_unpackhi_epi8(before[i], before[i + 8]);
            }
        }
        for (i, row) in rows.into_iter().enumerate() {
            _mm_storeu_si128(dst.offset(i as isize * step).cast(), row);
        }
    }
}

/// `plane` (w x h, `bpp` bytes a pixel) flipped left to right and/or top to bottom, in place.
fn flip_plane(plane: &mut [u8], w: usize, h: usize, bpp: usize, horizontal: bool, vertical: bool) {
    let row = w * bpp;
    if horizontal && row > 0 {
        for line in plane.chunks_exact_mut(row) {
            if bpp == 1 {
                line.reverse();
            } else {
                for x in 0..w / 2 {
                    for b in 0..bpp {
                        line.swap(x * bpp + b, (w - 1 - x) * bpp + b);
                    }
                }
            }
        }
    }
    if vertical {
        for y in 0..h / 2 {
            let (top, bottom) = plane.split_at_mut((h - 1 - y) * row);
            top[y * row..(y + 1) * row].swap_with_slice(&mut bottom[..row]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> impl Iterator<Item = Orientation> {
        (0..8).map(|b| Orientation { transpose: b & 1 != 0, flip_x: b & 2 != 0, flip_y: b & 4 != 0 })
    }

    /// Every byte its own value for as long as they last, so one in the wrong place shows.
    fn frame(format: PixelFormat, w: u32, h: u32) -> Frame {
        Frame::new(w, h, format, (0..format.size(w, h)).map(|i| (i * 167 + i / 251) as u8).collect())
    }

    #[test]
    fn every_way_to_read_a_picture_puts_each_pixel_where_its_definition_says() {
        // Sizes with and without whole 16 x 16 and 64 x 64 blocks, odd ones too
        for (w, h) in [(160, 96), (150, 70), (37, 21), (16, 16), (15, 130), (2, 2), (1, 1)] {
            for format in [PixelFormat::I420, PixelFormat::Nv12, PixelFormat::Rgba] {
                let f = frame(format, w, h);
                let (cw, ch) = (w.div_ceil(2) as usize, h.div_ceil(2) as usize);
                let luma = (w as usize, h as usize, if format == PixelFormat::Rgba { 4 } else { 1 });
                let planes = match format {
                    PixelFormat::I420 => vec![luma, (cw, ch, 1), (cw, ch, 1)],
                    PixelFormat::Nv12 => vec![luma, (cw, ch, 2)],
                    _ => vec![luma],
                };
                for o in all() {
                    let got = o.of(&f);
                    assert_eq!((got.width, got.height), o.size((w, h)));
                    let mut at = 0;
                    for &(w, h, bpp) in &planes {
                        let (src, out) = (&f.data[at..][..w * h * bpp], &got.data[at..][..w * h * bpp]);
                        let (ow, oh) = if o.transpose { (h, w) } else { (w, h) };
                        for y in 0..oh {
                            for x in 0..ow {
                                let (mut sx, mut sy) = if o.transpose { (y, x) } else { (x, y) };
                                if o.flip_x { sx = w - 1 - sx }
                                if o.flip_y { sy = h - 1 - sy }
                                assert_eq!(out[(y * ow + x) * bpp..][..bpp], src[(sy * w + sx) * bpp..][..bpp], "{format:?} {w}x{h} {o:?} at {x},{y}");
                            }
                        }
                        at += w * h * bpp;
                    }
                }
            }
        }
    }

    #[test]
    fn four_quarters_are_none_and_flips_come_before_the_turn() {
        let f = frame(PixelFormat::I420, 34, 18);
        let quarter = Orientation::turned(1);
        assert_eq!((0..4).fold(f.clone(), |f, _| quarter.of(&f)).data, f.data);
        assert_eq!(quarter.of(&quarter.of(&f)).data, Orientation::turned(2).of(&f).data);
        let mirror = Orientation { flip_x: true, ..Default::default() };
        assert_eq!(quarter.after_flips(true, false).of(&f).data, quarter.of(&mirror.of(&f)).data);
    }

    #[test]
    fn a_picture_on_the_card_is_only_marked_and_turned_in_memory_once_someone_reads_it() {
        #[derive(Debug)]
        struct Card(Frame, std::sync::atomic::AtomicUsize);
        impl DecodedSurface for Card {
            fn ram(&self) -> &Frame {
                self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                &self.0
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }
        let f = frame(PixelFormat::I420, 32, 18);
        let card = Arc::new(Card(f.clone(), Default::default()));
        let mut there = Frame::from_surface(32, 18, PixelFormat::I420, card.clone());
        there.number = 7;
        let turned = Orientation::turned(3).of_surface(&there);
        assert_eq!((turned.width, turned.height, turned.number), (18, 32, 7));
        assert_eq!(card.1.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing read the pixels");
        assert_eq!(unturned(turned.surface().unwrap()).1, Orientation::turned(3));
        let read = turned.materialise();
        assert_eq!((read.data == Orientation::turned(3).of(&f).data, read.number), (true, 7));
        turned.materialise();
        assert_eq!(card.1.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
