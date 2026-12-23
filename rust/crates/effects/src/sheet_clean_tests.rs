use super::*;
use crate::imgops::resize_area;

/// A page in uneven light with lines of thin strokes, as I420.
fn page(w: usize, h: usize) -> Vec<u8> {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut data = vec![0u8; w * h + 2 * cw * ch];
    for (i, y) in data[..w * h].iter_mut().enumerate() {
        let (x, j) = (i % w, i / w);
        let light = 90.0 + 110.0 * x as f32 / w as f32 + 20.0 * (j as f32 / h as f32);
        let ink = j % 24 > 8 && (x * 7 + j / 24 * 13) % 11 < 3 && x % 90 > 12;
        *y = (light * if ink { 0.35 } else { 1.0 } + ((x * 31 + j * 17) % 5) as f32) as u8;
    }
    // A warm lamp on one side
    for i in 0..cw * ch {
        data[w * h + i] = 128 - (12 * (i % cw) / cw) as u8;
        data[w * h + cw * ch + i] = 128 + (9 * (i % cw) / cw) as u8;
    }
    data
}

fn cleaned(data: &[u8], w: usize, h: usize, rect: Rect, black_and_white: bool) -> Vec<u8> {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let mut data = data.to_vec();
    let (y, c) = data.split_at_mut(w * h);
    let (u, v) = c.split_at_mut(cw * ch);
    clean(&mut Planes { y, u, v, w, h }, rect, black_and_white);
    data
}

#[test]
fn black_and_white_is_the_mean_of_the_block_around_each_pixel_as_opencv_takes_it() {
    for (w, h) in [(1920usize, 1080usize), (643, 361)] {
        let data = page(w, h);
        let half = (bw_block(w, h) / 2) as i64;
        let got = cleaned(&data, w, h, (0, 0, w, h), true);
        // The slow way, for every seventh pixel
        let at = |x: i64, y: i64| data[y.clamp(0, h as i64 - 1) as usize * w + x.clamp(0, w as i64 - 1) as usize] as i64;
        let (mut wrong, mut looked) = (0, 0);
        for i in (0..w * h).step_by(997) {
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            let total: i64 = (-half..=half).flat_map(|b| (-half..=half).map(move |a| (a, b))).map(|(a, b)| at(x + a, y + b)).sum();
            let paper = data[i] as f64 > total as f64 / ((2 * half + 1) * (2 * half + 1)) as f64 - 10.3;
            wrong += usize::from(paper != (got[i] == 235));
            looked += 1;
        }
        assert!(wrong * 500 < looked, "{w}x{h}: {wrong} of {looked} pixels");
        assert!(got[..w * h].iter().all(|v| *v == 16 || *v == 235) && got[w * h..].iter().all(|c| *c == 128));
    }
}

#[test]
fn contrast_makes_shaded_paper_even_and_keeps_the_ink() {
    let (w, h) = (1282usize, 721usize);
    let data = page(w, h);
    let got = cleaned(&data, w, h, (0, 0, w, h), false);
    // The light of a cell is its paper's, ink taken out, so paper comes out near INK of white wherever it was
    let paper = |x: usize| (0..h).filter(|j| j % 24 < 8).map(|j| got[j * w + x] as f64).sum::<f64>() / (0..h).filter(|j| j % 24 < 8).count() as f64;
    let (dim, bright) = (paper(30), paper(w - 30));
    assert!((dim - bright).abs() < 6.0 && dim > 200.0, "{dim} and {bright}");
    let ink = (0..w * h).filter(|i| data[*i] < 80).map(|i| got[i] as f64).sum::<f64>() / (0..w * h).filter(|i| data[*i] < 80).count() as f64;
    assert!(ink < 110.0, "{ink}");
    // The lamp's colour goes with its light
    let c = &got[w * h..];
    assert!(c.iter().all(|v| v.abs_diff(128) <= 6), "{:?}", c.iter().map(|v| v.abs_diff(128)).max());
}

#[test]
fn around_the_sheet_is_paper_at_any_size() {
    for (w, h, rect) in [(200usize, 100usize, (50usize, 0usize, 100usize, 100usize)), (201, 101, (31, 0, 77, 101)), (64, 80, (0, 13, 64, 31)), (5, 5, (1, 1, 2, 2))] {
        for black_and_white in [false, true] {
            let got = cleaned(&page(w, h), w, h, rect, black_and_white);
            let (x, y, rw, rh) = rect;
            let outside = |i: &usize| !(x..x + rw).contains(&(i % w)) || !(y..y + rh).contains(&(i / w));
            assert!((0..w * h).filter(outside).all(|i| got[i] == 235), "{w}x{h}");
        }
    }
}

#[test]
fn shrinking_a_part_gives_the_mean_of_each_cell() {
    let (w, h) = (96usize, 64usize);
    let plane: Vec<u8> = (0..w * h).map(|i| (i * 37 % 251) as u8).collect();
    let want = resize_area(&plane, w, h, 1, 12, 8);
    let got = shrunk(&plane, w, (0, 0, w, h), (12, 8));
    assert!(got.iter().zip(&want).all(|(a, b)| (a - *b as f32).abs() <= 0.51));
}
