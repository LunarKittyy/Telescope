//! A stream's picture as the packed pixels a sender shares: B, G, R, A per pixel, top row first. The alpha is a separate argument so the cut-out can fill it later.

use crate::convert::i420_to_bgra_into;
use telescope_core::frame::{Frame, PixelFormat};

/// The frame as BGRA into `out`, with `alpha` (one byte a pixel, the frame's size) in the fourth byte when given and opaque otherwise. False for a format this can't make.
pub fn bgra(frame: &Frame, alpha: Option<&[u8]>, out: &mut Vec<u8>) -> bool {
    let pixels = frame.width as usize * frame.height as usize;
    match frame.format {
        PixelFormat::I420 => i420_to_bgra_into(frame, out),
        PixelFormat::Bgra => {
            out.clear();
            out.extend_from_slice(&frame.data[..(pixels * 4).min(frame.data.len())]);
            out.resize(pixels * 4, 0);
        }
        PixelFormat::Rgba => {
            out.clear();
            out.extend_from_slice(&frame.data[..(pixels * 4).min(frame.data.len())]);
            out.resize(pixels * 4, 0);
            out.as_chunks_mut::<4>().0.iter_mut().for_each(|px| px.swap(0, 2));
        }
        _ => return false,
    }
    match alpha {
        Some(mask) if mask.len() == pixels => {
            out.as_chunks_mut::<4>().0.iter_mut().zip(mask).for_each(|(px, a)| px[3] = *a);
            own_colours(out.as_chunks_mut::<4>().0, frame.width as usize);
        }
        // The I420 conversion already left every alpha opaque
        _ if frame.format == PixelFormat::I420 => {}
        _ => out.as_chunks_mut::<4>().0.iter_mut().for_each(|px| px[3] = 255),
    }
    true
}

/// Gives the half see-through pixels the colour of the picture next to them: what they have is already mixed with the backdrop that was laid behind, which would shine in front of the one the program puts there.
fn own_colours(out: &mut [[u8; 4]], w: usize) {
    const REACH: usize = 2;
    let h = out.len() / w.max(1);
    // The rows above as they were, since they are changed by now
    let mut above: [Vec<[u8; 4]>; REACH] = Default::default();
    for y in 0..h {
        let own = out[y * w..][..w].to_vec();
        for x in own.iter().enumerate().filter(|(_, px)| !matches!(px[3], 0 | 255)).map(|(x, _)| x) {
            let across = x.saturating_sub(REACH)..(x + REACH + 1).min(w);
            let near = above.iter().flat_map(|row| row.get(across.clone())).chain([&own[across.clone()]])
                .chain((y + 1..(y + REACH + 1).min(h)).map(|row| &out[row * w..][across.clone()])).flatten();
            let (mut sum, mut all) = ([0u64; 3], 0);
            for px in near {
                // The more of a pixel is the picture's own, by far the more it counts
                let weight = u64::from(px[3]).pow(4);
                all += weight;
                sum.iter_mut().zip(px).for_each(|(s, v)| *s += u64::from(*v) * weight);
            }
            let px = &mut out[y * w + x];
            *px = [((sum[0] + all / 2) / all) as u8, ((sum[1] + all / 2) / all) as u8, ((sum[2] + all / 2) / all) as u8, px[3]];
        }
        above.rotate_left(1);
        above[REACH - 1] = own;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(format: PixelFormat, data: Vec<u8>) -> Frame {
        Frame::new(2, 2, format, data)
    }

    #[test]
    fn an_rgba_picture_swaps_red_and_blue_and_stays_opaque_without_a_mask() {
        let f = frame(PixelFormat::Rgba, [10u8, 20, 30, 0].repeat(4));
        let mut out = Vec::new();
        assert!(bgra(&f, None, &mut out));
        assert_eq!(out, [30u8, 20, 10, 255].repeat(4));
    }

    #[test]
    fn a_half_see_through_edge_goes_out_in_the_pictures_own_colour() {
        // The picture (200) up to column 6, one half pixel and then the backdrop (20), as Background leaves them
        let row: Vec<u8> = (0..12).flat_map(|x| [if x < 6 { 200u8 } else if x == 6 { 110 } else { 20 }; 4]).collect();
        let mask: Vec<u8> = (0..12).map(|x| if x < 6 { 255 } else if x == 6 { 128 } else { 0 }).collect();
        let f = Frame::new(12, 5, PixelFormat::Bgra, row.repeat(5));
        let mut out = Vec::new();
        assert!(bgra(&f, Some(&mask.repeat(5)), &mut out));
        for y in 0..5 {
            let at = |x: usize| out[(y * 12 + x) * 4..][..4].to_vec();
            assert_eq!((at(5), at(7)), (vec![200, 200, 200, 255], vec![20, 20, 20, 0]), "full and empty pixels stay as they are");
            let half = at(6);
            assert!(half[0] >= 194 && half[3] == 128, "row {y}: {half:?}");
        }
    }

    #[test]
    fn a_bgra_picture_keeps_its_colours_and_takes_the_mask_as_alpha() {
        let f = frame(PixelFormat::Bgra, [1u8, 2, 3, 255].repeat(4));
        let mut out = Vec::new();
        assert!(bgra(&f, Some(&[0, 64, 128, 255]), &mut out));
        assert_eq!(out, [1, 2, 3, 0, 1, 2, 3, 64, 1, 2, 3, 128, 1, 2, 3, 255]);
        // A mask of the wrong size is ignored, not read past its end
        assert!(bgra(&f, Some(&[0, 0]), &mut out));
        assert!(out.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
    }

    #[test]
    fn an_i420_picture_comes_out_top_row_first_in_blue_green_red_order() {
        // Full-range red-ish: Y 81, U 90, V 240 is red in limited range
        let mut data = vec![81u8; 4];
        data.extend([90, 240]);
        let f = frame(PixelFormat::I420, data);
        let mut out = Vec::new();
        assert!(bgra(&f, None, &mut out));
        assert_eq!(out.len(), 16);
        for px in out.as_chunks::<4>().0.iter() {
            assert!(px[2] > 200 && px[0] < 60 && px[3] == 255, "{px:?}");
        }
    }

    #[test]
    fn an_i420_picture_is_opaque_or_takes_the_mask_whatever_the_buffer_held() {
        let f = frame(PixelFormat::I420, [81, 81, 81, 81, 90, 240].to_vec());
        let mut out = vec![7u8; 16];
        assert!(bgra(&f, None, &mut out));
        assert!(out.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        assert!(bgra(&f, Some(&[0, 64, 128, 200]), &mut out));
        assert_eq!(out.as_chunks::<4>().0.iter().map(|px| px[3]).collect::<Vec<_>>(), [0, 64, 128, 200]);
    }

    #[test]
    fn a_format_it_cant_make_is_refused() {
        let f = frame(PixelFormat::Nv12, vec![0; 6]);
        assert!(!bgra(&f, None, &mut Vec::new()));
    }
}
