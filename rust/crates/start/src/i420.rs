//! A camera's I420 frame to a [`Picture`] and back, in BT.601 video range as the app's other conversions are (`outputs::convert`).

use super::bands::{each, over_bands, rows_each};
use super::Picture;

/// How many bits of a number are behind its point.
const POINT: i32 = 14;

const fn part(share: f64) -> i32 {
    (share * (1 << POINT) as f64 + 0.5) as i32
}

fn byte(v: i32) -> u8 {
    ((v + (1 << (POINT - 1))) >> POINT).clamp(0, 255) as u8
}

/// The planes' lengths of a frame of this size: luma, and each of the two chroma planes.
fn planes(w: usize, h: usize) -> (usize, usize) {
    (w * h, w.div_ceil(2) * h.div_ceil(2))
}

/// The frame's planes one after another as a picture; false for data that isn't a frame of this size.
pub fn read(data: &[u8], (w, h): (u32, u32), picture: &mut Picture) -> bool {
    let (width, high) = (w as usize, h as usize);
    let (luma, chroma) = planes(width, high);
    if luma == 0 || data.len() < luma + 2 * chroma {
        return false;
    }
    (picture.width, picture.height) = (w, h);
    picture.data.resize(luma * 4, 255);
    let (ys, rest) = data.split_at(luma);
    let (us, vs) = rest.split_at(chroma);
    let half = width.div_ceil(2);
    over_bands(&mut picture.data, width * 4, |first, rows| {
        for (n, row) in rows.chunks_exact_mut(width * 4).enumerate() {
            let at = first + n;
            let (y, u, v) = (&ys[at * width..][..width], &us[at / 2 * half..][..half], &vs[at / 2 * half..][..half]);
            for (((out, y), u), v) in row.chunks_mut(8).zip(y.chunks(2)).zip(u).zip(v) {
                let (u, v) = (*u as i32 - 128, *v as i32 - 128);
                let (red, green, blue) = (part(1.596) * v, part(0.392) * u + part(0.813) * v, part(2.017) * u);
                for (out, y) in out.as_chunks_mut::<4>().0.iter_mut().zip(y) {
                    let y = (*y as i32 - 16) * part(1.164);
                    *out = [byte(y + red), byte(y - green), byte(y + blue), 255];
                }
            }
        }
    });
    true
}

/// The picture as a frame's three planes, one after another.
pub fn write(picture: &Picture) -> Vec<u8> {
    let (w, h) = (picture.width as usize, picture.height as usize);
    let (luma, chroma) = planes(w, h);
    let mut data = vec![0; luma + 2 * chroma];
    if luma == 0 {
        return data;
    }
    let (ys, rest) = data.split_at_mut(luma);
    let (us, vs) = rest.split_at_mut(chroma);
    let (half, pairs) = (w.div_ceil(2), rows_each(h.div_ceil(2), luma));
    let bands = ys.chunks_mut(2 * pairs * w).zip(us.chunks_mut(pairs * half)).zip(vs.chunks_mut(pairs * half)).enumerate().collect();
    each(bands, |(n, ((ys, us), vs))| {
        for (i, ((ys, us), vs)) in ys.chunks_mut(2 * w).zip(us.chunks_mut(half)).zip(vs.chunks_mut(half)).enumerate() {
            let top = 2 * (n * pairs + i);
            let row = |y: usize| &picture.data[y * w * 4..][..w * 4].as_chunks::<4>().0[..w];
            for (y, out) in ys.chunks_mut(w).enumerate() {
                for (out, px) in out.iter_mut().zip(row(top + y)) {
                    let [r, g, b] = [px[0], px[1], px[2]].map(i32::from);
                    *out = byte((16 << POINT) + part(0.257) * r + part(0.504) * g + part(0.098) * b);
                }
            }
            let (above, below) = (row(top), row((top + 1).min(h - 1)));
            for (x, (u, v)) in us.iter_mut().zip(vs).enumerate() {
                let (a, b) = (2 * x, (2 * x + 1).min(w - 1));
                let [r, g, b] = std::array::from_fn(|c| [above[a][c], above[b][c], below[a][c], below[b][c]].map(i32::from).iter().sum::<i32>());
                *u = byte((128 << POINT) + (part(0.439) * b - part(0.148) * r - part(0.291) * g) / 4);
                *v = byte((128 << POINT) + (part(0.439) * r - part(0.368) * g - part(0.071) * b) / 4);
            }
        }
    });
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_and_the_picture_of_it_are_the_same() {
        for (w, h) in [(64, 36), (63, 35), (1280, 720)] {
            let (luma, chroma) = planes(w, h);
            // Softly changing, and nothing past black or white
            let mut data: Vec<u8> = (0..luma).map(|i| 60 + (i % w * 90 / w) as u8 + (i / w * 30 / h) as u8).collect();
            data.extend((0..2 * chroma).map(|i| 112 + (i % 32) as u8));
            let mut picture = Picture::default();
            assert!(read(&data, (w as u32, h as u32), &mut picture));
            let back = write(&picture);
            assert_eq!(back.len(), data.len());
            let off = back[..luma].iter().zip(&data).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(off <= Some(1), "{w} x {h}: luma is off by {off:?}");
        }
    }

    #[test]
    fn known_colours_come_out_as_they_should() {
        for (rgb, yuv) in [([0, 0, 0], [16, 128, 128]), ([255, 255, 255], [235, 128, 128]), ([255, 0, 0], [82, 90, 240]), ([0, 0, 255], [41, 240, 110])] {
            let picture = Picture { width: 2, height: 2, data: [rgb[0], rgb[1], rgb[2], 255].repeat(4) };
            let frame = write(&picture);
            assert_eq!([frame[0], frame[4], frame[5]], yuv, "{rgb:?}");
            let mut seen = Picture::default();
            assert!(read(&frame, (2, 2), &mut seen));
            assert!(seen.data[..3].iter().zip(rgb).all(|(a, b)| a.abs_diff(b) <= 2), "{rgb:?} came back as {:?}", &seen.data[..3]);
        }
    }

    #[test]
    fn data_too_short_for_its_size_is_no_picture() {
        assert!(!read(&[0; 100], (64, 36), &mut Picture::default()));
        assert!(!read(&[], (0, 0), &mut Picture::default()));
    }
}
