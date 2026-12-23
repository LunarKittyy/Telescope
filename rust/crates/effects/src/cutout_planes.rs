//! Clones and the invisibility cloak on a YUV frame's own planes: both lay a picture taken before over part of the frame, so only the rows and pixels its mask
//! covers are touched, and the frame is never turned into RGB and back.

use crate::cpu::Rgb;
use crate::fun_effects::{fit, fit_gray, Clones, Look, PlateMask};
use crate::imgops::Gray;
use std::sync::Arc;
use telescope_core::avx2_too;
use telescope_core::blocks::{in_block_rows, on_planes, Planes};
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::image::rgb_to_420;

/// A picture taken before, as planes of the frame's size, kept until another is taken or the size changes.
#[derive(Default)]
pub struct Laid {
    /// What it was made from, held so its address can't be another's
    from: Option<(Source, usize, usize)>,
    planes: Vec<u8>,
    /// The clones' mask at the size of the colour planes
    mask: Option<Gray>,
}

enum Source {
    Room(Arc<Rgb>),
    Clones(Arc<Clones>),
}

impl Laid {
    /// The planes of `picture` at w x h, made when they aren't there yet. False when it's a different shape.
    fn ready(&mut self, source: Source, w: usize, h: usize) -> bool {
        let same = self.from.as_ref().is_some_and(|(held, hw, hh)| (*hw, *hh) == (w, h) && match (held, &source) {
            (Source::Room(a), Source::Room(b)) => Arc::ptr_eq(a, b),
            (Source::Clones(a), Source::Clones(b)) => Arc::ptr_eq(a, b),
            _ => false,
        });
        if same {
            return true;
        }
        self.from = None;
        let picture = match &source {
            Source::Room(room) => &**room,
            Source::Clones(clones) => &clones.picture,
        };
        let Some(fitted) = fit(Some(picture), w, h) else { return false };
        self.planes.resize(PixelFormat::I420.size(w as u32, h as u32), 0);
        rgb_to_420(&fitted.data, w, h, &mut self.planes, false);
        self.mask = match &source {
            Source::Clones(clones) => match fit_gray(&clones.mask, w, h) {
                Some(mask) => Some(mask.area(w.div_ceil(2), h.div_ceil(2))),
                None => return false,
            },
            Source::Room(_) => None,
        };
        self.from = Some((source, w, h));
        true
    }
}

/// The two effects on the frame's planes; `person` gives the vision download's mask at a size. None, with the frame untouched, for a frame that isn't YUV.
pub fn run(laid: &mut Laid, plate_mask: &mut PlateMask, frame: &mut Frame, look: &Look, person: &dyn Fn(&Frame, usize, usize) -> Option<Gray>) -> Option<()> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w < 4 || h < 4 || !matches!(frame.format, PixelFormat::I420 | PixelFormat::Nv12) || frame.data.len() < frame.format.size(frame.width, frame.height) {
        return None;
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mask = if look.effect == "cloak" {
        // With no room taken, or one of another shape, the frame goes on as it is
        let Some(room) = &look.plate else { return Some(()) };
        if !laid.ready(Source::Room(room.clone()), w, h) {
            return Some(());
        }
        match person(frame, cw, ch) {
            // the model's edge sits a little inside the person
            Some(m) => m.dilate(5),
            None => plate_mask.run_frame(frame, room, (cw, ch))?,
        }.soften_from(look.edges, 2)
    } else {
        let Some(clones) = &look.clones else { return Some(()) };
        if !laid.ready(Source::Clones(clones.clone()), w, h) {
            return Some(());
        }
        let mut mask = laid.mask.clone()?;
        let person = person(frame, cw, ch).or_else(|| plate_mask.run_frame(frame, look.plate.as_ref()?, (cw, ch)));
        if let Some(person) = person {
            // Whoever is there now stands in front of their clones
            behind(&person.soften_from(look.edges, 2).data, &mut mask.data);
        }
        mask
    };
    let top = &laid.planes;
    on_planes(frame, |planes| lay_over(planes, top, &mask));
    Some(())
}

avx2_too! {
    fn behind(front: &[u8], mask: &mut [u8]) {
        for (m, f) in mask.iter_mut().zip(front) {
            let v = *m as u16 * (255 - *f) as u16 + 128;
            *m = ((v + (v >> 8)) >> 8) as u8;
        }
    }
}

avx2_too! {
    /// top over a row where the mask is 255, and in between by it.
    fn blend_row(top: &[u8], mask: &[u8], row: &mut [u8]) {
        for ((o, t), m) in row.iter_mut().zip(top).zip(mask) {
            let v = *t as u16 * *m as u16 + *o as u16 * (255 - *m) as u16 + 128;
            *o = ((v + (v >> 8)) >> 8) as u8;
        }
    }
}

avx2_too! {
    /// A row of the mask stretched to twice its width between two of its rows, `near` counting three times. The rows have one value more at each end.
    fn doubled(near: &[u8], far: &[u8], mixed: &mut [u16], out: &mut [u8]) {
        for (o, (a, b)) in mixed.iter_mut().zip(near.iter().zip(far)) {
            *o = 3 * *a as u16 + *b as u16;
        }
        let out = out.as_chunks_mut::<2>().0;
        let n = out.len();
        let (left, here, right) = (&mixed[..n], &mixed[1..n + 1], &mixed[2..n + 2]);
        for x in 0..n {
            out[x] = [((3 * here[x] + left[x] + 8) >> 4) as u8, ((3 * here[x] + right[x] + 8) >> 4) as u8];
        }
    }
}

/// Lays `top` (I420, the picture's size) over the planes by a mask of the colour planes' size.
fn lay_over(p: &mut Planes, top: &[u8], mask: &Gray) {
    let (w, cw, ch) = (p.w, mask.w, mask.h);
    let (ty, tc) = top.split_at(w * p.h);
    let (tu, tv) = tc.split_at(cw * ch);
    // One value more at each end, the edge ones again
    let wide: Vec<u8> = mask.data.chunks_exact(cw).flat_map(|row| std::iter::once(row[0]).chain(row.iter().copied()).chain(std::iter::once(row[cw - 1]))).collect();
    let line = |j: usize| &wide[j.min(ch - 1) * (cw + 2)..][..cw + 2];
    let covered: Vec<bool> = (0..ch).map(|j| line(j).iter().any(|m| *m > 0)).collect();
    in_block_rows(p, |first, y, u, v| {
        let (mut mixed, mut row_mask) = (vec![0u16; cw + 2], vec![0u8; 2 * cw]);
        for (k, ((y, u), v)) in y.chunks_mut(2 * w).zip(u.chunks_mut(cw)).zip(v.chunks_mut(cw)).enumerate() {
            let j = first + k;
            let near = [j.saturating_sub(1), j, (j + 1).min(ch - 1)];
            if !near.iter().any(|j| covered[*j]) {
                continue;
            }
            for (i, row) in y.chunks_mut(w).enumerate() {
                doubled(line(j), line(if i == 0 { near[0] } else { near[2] }), &mut mixed, &mut row_mask);
                blend_row(&ty[(2 * j + i) * w..][..w], &row_mask, row);
            }
            blend_row(&tu[j * cw..][..cw], &mask.data[j * cw..][..cw], u);
            blend_row(&tv[j * cw..][..cw], &mask.data[j * cw..][..cw], v);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(w: usize, h: usize, y: u8, c: u8) -> Vec<u8> {
        let mut data = vec![y; w * h];
        data.extend(vec![c; 2 * w.div_ceil(2) * h.div_ceil(2)]);
        data
    }

    #[test]
    fn only_what_the_mask_covers_changes_at_any_size() {
        for (w, h) in [(64usize, 36usize), (63, 35), (5, 4)] {
            let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
            let mask = Gray { w: cw, h: ch, data: (0..cw * ch).map(|i| if i % cw < cw / 2 { 255 } else { 0 }).collect() };
            let mut frame = Frame::new(w as u32, h as u32, PixelFormat::Nv12, flat(w, h, 50, 100));
            on_planes(&mut frame, |p| lay_over(p, &flat(w, h, 200, 150), &mask));
            let row = &frame.data[w * (h / 2)..][..w];
            assert!(row[0] == 200 && row[w - 1] == 50 && row.is_sorted_by(|a, b| a >= b), "{w}x{h}: {row:?}");
            assert_eq!((frame.data[w * h], frame.data[w * h + 2 * cw - 1]), (150, 100));
        }
    }
}
