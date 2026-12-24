//! The finished picture as BT.709, for apps that read any camera that way whatever it says: OBS, and Chrome and Windows itself for a camera that doesn't say.
//! Everything before the camera is BT.601 (media/src/yuv.rs), so without this greens come out too dark and skin too pink there.
//! And the way back, for the one camera known to send BT.709 (OBS's).

use telescope_core::frame::{Frame, PixelFormat};

/// What U and V add to luma, then to U, then to V, out of 16384: one matrix undone and the other applied, video range on both sides.
type Weights = [(i16, i16); 3];
const TO_709: Weights = [(-1893, -3407), (16689, 1878), (1230, 16799)];
const TO_601: Weights = [(1627, 3141), (16218, -1813), (-1187, 16112)];

/// What a chroma sample's U and V (128 is none) add up to with these weights, with 6 fractional bits. In 16 bit lanes, the high half of a multiply.
#[inline(always)]
fn weigh(u: u8, v: u8, (a, b): (i16, i16)) -> i16 {
    let part = |x: u8, weight: i16| (((((x ^ 128) as i16) << 8) as i32 * weight as i32) >> 16) as i16;
    // Each part was rounded down, by half a step on average
    part(u, a) + part(v, b) + 1
}

/// A value with 6 fractional bits as a byte.
#[inline(always)]
fn byte(x: i16) -> u8 {
    ((x + 32) >> 6).clamp(0, 255) as u8
}

#[inline(always)]
fn convert(luma: &mut [u8], u: &mut [u8], v: &mut [u8], w: usize, cw: usize, [to_luma, to_blue, to_red]: Weights) {
    let mut lift = vec![0i16; cw];
    let mut spread = vec![0i16; w];
    for ((rows, us), vs) in luma.chunks_mut(2 * w).zip(u.chunks_exact_mut(cw)).zip(v.chunks_exact_mut(cw)) {
        for ((l, u), v) in lift.iter_mut().zip(us).zip(vs) {
            let (blue, red) = (weigh(*u, *v, to_blue), weigh(*u, *v, to_red));
            *l = weigh(*u, *v, to_luma);
            *u = byte((128 << 6) + blue);
            *v = byte((128 << 6) + red);
        }
        // An odd width's last sample has one pixel
        let (pairs, last) = spread.as_chunks_mut::<2>();
        pairs.iter_mut().zip(&lift).for_each(|(pair, l)| *pair = [*l; 2]);
        last.fill(lift[cw - 1]);
        for row in rows.chunks_exact_mut(w) {
            for (y, l) in row.iter_mut().zip(&spread) {
                *y = byte(((*y as i16) << 6) + l);
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
fn convert_avx2(luma: &mut [u8], u: &mut [u8], v: &mut [u8], w: usize, cw: usize, weights: Weights) {
    convert(luma, u, v, w, cw, weights);
}

/// An I420 frame's planes as BT.709 in `out`, which keeps its allocation from one frame to the next. Empty for any other format.
pub fn planes_into(frame: &Frame, out: &mut Vec<u8>) {
    weighed_into(frame, out, TO_709);
}

/// A BT.709 I420 frame as BT.601, like everything Telescope works on.
pub fn to_601(frame: &Frame) -> Frame {
    let mut out = Vec::with_capacity(frame.data.len());
    weighed_into(frame, &mut out, TO_601);
    Frame::new(frame.width, frame.height, PixelFormat::I420, out)
}

fn weighed_into(frame: &Frame, out: &mut Vec<u8>, weights: Weights) {
    out.clear();
    if frame.format != PixelFormat::I420 {
        return;
    }
    // A picture still where the card put it is read there, with no copy in between
    if !frame.surface().is_some_and(|there| there.read(&mut |bytes| out.extend_from_slice(bytes))) {
        let Some((y, u, v)) = frame.i420_planes() else { return };
        [y, u, v].into_iter().for_each(|plane| out.extend_from_slice(plane));
    }
    let (w, h) = (frame.width as usize, frame.height as usize);
    if w == 0 || h == 0 {
        return;
    }
    let cw = w.div_ceil(2);
    let (luma, chroma) = out.split_at_mut(w * h);
    let (u, v) = chroma.split_at_mut(cw * h.div_ceil(2));
    #[cfg(target_arch = "x86_64")]
    if telescope_core::image::avx2_wanted() {
        // SAFETY: the processor was just asked whether it has AVX2
        unsafe { convert_avx2(luma, u, v, w, cw, weights) };
        return;
    }
    convert(luma, u, v, w, cw, weights);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A colour as limited range Y, U, V with these weights of red and blue in luma.
    fn yuv(rgb: [f64; 3], (kr, kb): (f64, f64)) -> [f64; 3] {
        let [r, g, b] = rgb.map(|c| c / 255.0);
        let y = kr * r + (1.0 - kr - kb) * g + kb * b;
        [16.0 + 219.0 * y, 128.0 + 112.0 * (b - y) / (1.0 - kb), 128.0 + 112.0 * (r - y) / (1.0 - kr)]
    }

    const BT601: (f64, f64) = (0.299, 0.114);
    const BT709: (f64, f64) = (0.2126, 0.0722);

    fn flat(w: u32, h: u32, yuv: [f64; 3]) -> Frame {
        let chroma = (w.div_ceil(2) * h.div_ceil(2)) as usize;
        let data = [vec![yuv[0].round() as u8; (w * h) as usize], vec![yuv[1].round() as u8; chroma], vec![yuv[2].round() as u8; chroma]].concat();
        Frame::new(w, h, PixelFormat::I420, data)
    }

    #[test]
    fn every_colour_lands_where_bt709_has_it() {
        let mut out = Vec::new();
        for (w, h) in [(64, 2), (6, 5), (7, 3)] {
            for r in (0..=255).step_by(51) {
                for g in (0..=255).step_by(51) {
                    for b in (0..=255).step_by(51) {
                        let rgb = [r as f64, g as f64, b as f64];
                        planes_into(&flat(w, h, yuv(rgb, BT601)), &mut out);
                        let (luma, cw) = ((w * h) as usize, (w.div_ceil(2) * h.div_ceil(2)) as usize);
                        for (plane, want) in [&out[..luma], &out[luma..luma + cw], &out[luma + cw..]].into_iter().zip(yuv(rgb, BT709)) {
                            assert!(plane.iter().all(|&p| (p as f64 - want).abs() <= 1.3), "{rgb:?} at {w}x{h}: {plane:?}, not {want}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_bt709_picture_comes_back_as_bt601() {
        for rgb in [[0.0, 128.0, 0.0], [255.0, 0.0, 0.0], [0.0, 0.0, 255.0], [224.0, 172.0, 140.0], [255.0, 255.0, 255.0]] {
            let back = to_601(&flat(6, 5, yuv(rgb, BT709)));
            let (y, u, v) = back.i420_planes().unwrap();
            for (plane, want) in [y, u, v].into_iter().zip(yuv(rgb, BT601)) {
                assert!(plane.iter().all(|&p| (p as f64 - want).abs() <= 1.3), "{rgb:?}: {plane:?}, not {want}");
            }
        }
    }

    #[test]
    fn greys_stay_the_same_bytes() {
        let ramp = Frame::new(256, 2, PixelFormat::I420, [(0..=255).chain(0..=255).collect::<Vec<u8>>(), vec![128; 256]].concat());
        let mut out = vec![7; 3];
        planes_into(&ramp, &mut out);
        assert_eq!(out, *ramp.data);
    }

    #[test]
    #[ignore = "a timing, not a check"]
    fn cost() {
        for (w, h) in [(1920, 1080), (3840, 2160)] {
            let frame = flat(w, h, [120.0, 100.0, 160.0]);
            let mut out = Vec::new();
            let mut ms: Vec<f64> = (0..60).map(|_| { let t = std::time::Instant::now(); planes_into(&frame, &mut out); t.elapsed().as_secs_f64() * 1e3 }).collect();
            ms.sort_by(f64::total_cmp);
            println!("{w}x{h}: {:.2} ms", ms[30]);
        }
    }
}
