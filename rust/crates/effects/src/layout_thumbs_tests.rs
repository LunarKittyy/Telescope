use super::*;
use crate::composite::Tile;
use crate::shared::no_pictures;
use std::time::{Duration, Instant};

/// Each shape at the size where rounding to its pixels moves an edge the furthest.
const OUTPUTS: [(u32, u32); 4] = [(1280, 720), (960, 720), (720, 720), (720, 1280)];
/// The list's room for one at 100, 125 and 150 %, and an odd one.
const ROOMS: [(u32, u32); 4] = [(60, 34), (75, 43), (90, 51), (61, 33)];

fn tile(id: &str, x: f64, y: f64, w: f64, h: f64) -> Tile {
    Tile::boxed(id, id, x, y, w, h)
}

fn layouts() -> Vec<Layout> {
    let picture = |mut l: Layout| { l.background = "#ffffff".into(); l };
    vec![
        Layout::named("Side by side", vec![tile("a", 0.0, 0.25, 0.5, 0.5), tile("b", 0.5, 0.25, 0.5, 0.5)]),
        Layout::named("Small over big", vec![tile("a", 0.0, 0.0, 1.0, 1.0), Tile { radius: 60, border: 8, ..tile("b", 0.7013, 0.6571, 0.2719, 0.3099) }]),
        picture(Layout::named("Four", vec![tile("a", 0.011, 0.013, 0.47, 0.47), tile("b", 0.5071, 0.0317, 0.31, 0.4113), Tile { crop_l: 0.3, crop_t: 0.2, zoom: 2.0, ..tile("c", 0.03, 0.55, 0.2222, 0.3333) }, Tile { stretch: true, ..tile("d", 0.45, 0.6, 0.5171, 0.39) }])),
        Layout::named("Cut out", vec![tile("a", 0.0, 0.0, 1.0, 1.0), Tile { cut_out: true, ..tile("b", 0.35, 0.2, 0.6, 0.8) }]),
    ]
}

/// What goes out with these frames, at its own size.
fn sent(layout: &Layout, output: (u32, u32), tones: &[[u8; 3]]) -> Rgb {
    let mut compositor = Compositor::default();
    compositor.prepare(layout, output);
    let picture = compositor.render(&stand_ins(layout, tones), PixelFormat::Rgba).unwrap();
    Rgb { w: output.0 as usize, h: output.1 as usize, data: to_rgb(&picture).unwrap() }
}

/// How much of each of `from` pixels goes into pixel i of n, for those that do.
fn shares(from: usize, n: usize, i: usize) -> Vec<(usize, f64)> {
    let step = from as f64 / n as f64;
    let (a, b) = (i as f64 * step, (i + 1) as f64 * step);
    (a as usize..(b.ceil() as usize).min(from)).map(|x| (x, (((x + 1) as f64).min(b) - (x as f64).max(a)) / step)).collect()
}

/// One pixel of the picture shrunk to w x h by the exact share of every pixel (its green).
fn shrunk_at(picture: &Rgb, across: &[(usize, f64)], down: &[(usize, f64)]) -> f64 {
    down.iter().map(|(y, part)| part * across.iter().map(|(x, part)| part * f64::from(picture.data[(y * picture.w + x) * 3 + 1])).sum::<f64>()).sum()
}

/// Where a white box on black begins and ends along a line through its middle, to a part of a pixel.
fn ends(line: &[f64], middle: usize) -> (f64, f64) {
    let share = |v: &f64| v / 255.0;
    (middle as f64 - line[..middle].iter().map(share).sum::<f64>(), middle as f64 + line[middle..].iter().map(share).sum::<f64>())
}

/// The box alone, white on black.
fn alone(tile: &Tile) -> Layout {
    Layout { background: "#000000".into(), ..Layout::of(vec![Tile { radius: 0, border: 0, cut_out: false, ..tile.clone() }]) }
}

/// How far the box's four edges in the small picture are from where they are in `sent`, what goes out of it, in pixels of the small one.
fn edges_off(tile: &Tile, sent: &Rgb, size: (u32, u32)) -> f64 {
    let small = draw(&alone(tile), size, &[[255; 3]], &no_pictures()).unwrap();
    let small: Vec<f64> = small.data.as_chunks::<3>().0.iter().map(|p| f64::from(p[1])).collect();
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (cx, cy) = (((tile.x + tile.w / 2.0) * w as f64) as usize, ((tile.y + tile.h / 2.0) * h as f64) as usize);
    let (row, column) = (shares(sent.h, h, cy), shares(sent.w, w, cx));
    let real_row: Vec<f64> = (0..w).map(|x| shrunk_at(sent, &shares(sent.w, w, x), &row)).collect();
    let real_column: Vec<f64> = (0..h).map(|y| shrunk_at(sent, &column, &shares(sent.h, h, y))).collect();
    let small_column: Vec<f64> = (0..h).map(|y| small[y * w + cx]).collect();
    let off = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs().max((a.1 - b.1).abs());
    off(ends(&small[cy * w..(cy + 1) * w], cx), ends(&real_row, cx)).max(off(ends(&small_column, cy), ends(&real_column, cy)))
}

telescope_core::shares!(every_box_is_where_it_is_in_what_goes_out: a, b, c, d);

fn every_box_is_where_it_is_in_what_goes_out(share: telescope_core::testing::Share) {
    let mut worst: (f64, String) = (0.0, String::new());
    for output in share.of(OUTPUTS) {
        for layout in layouts() {
            for tile in &layout.tiles {
                // What goes out is the same whatever room the list has
                let full = sent(&alone(tile), output, &[[255; 3]]);
                for room in ROOMS {
                    let size = fit(room, output);
                    let off = edges_off(tile, &full, size);
                    if off > worst.0 {
                        worst = (off, format!("{} of {} at {output:?} in {size:?}", tile.source_id, layout.name));
                    }
                }
            }
        }
    }
    println!("the furthest edge is {:.3} px off: {}", worst.0, worst.1);
    assert!(worst.0 < 0.15, "{worst:?}");
}

#[test]
fn a_whole_picture_is_what_goes_out_made_small() {
    let mut worst: (f64, String) = (0.0, String::new());
    let mut thumbs = Thumbs::default();
    for output in OUTPUTS {
        for layout in layouts() {
            let (size, tones) = (fit((60, 34), output), thumbs.tones(&layout));
            let small = draw(&layout, size, &tones, &no_pictures()).unwrap();
            let sent = sent(&layout, output, &tones);
            let columns: Vec<_> = (0..size.0 as usize).map(|x| shares(sent.w, size.0 as usize, x)).collect();
            let rows = (0..size.1 as usize).map(|y| shares(sent.h, size.1 as usize, y));
            let real: Vec<f64> = rows.flat_map(|row| columns.iter().map(|column| shrunk_at(&sent, column, &row)).collect::<Vec<_>>()).collect();
            let off = small.data.as_chunks::<3>().0.iter().zip(&real).map(|(s, r)| (f64::from(s[1]) - r).abs());
            let mean = off.clone().sum::<f64>() / real.len() as f64;
            let most = off.fold(0.0, f64::max);
            println!("{} at {output:?}: {mean:.2} levels off on average, {most:.0} at most", layout.name);
            if mean > worst.0 {
                worst = (mean, format!("{} at {output:?}", layout.name));
            }
        }
    }
    assert!(worst.0 < 1.5, "{worst:?}");
}

#[test]
fn it_has_the_outputs_shape_and_a_tone_for_each_camera() {
    assert_eq!([(1920, 1080), (1440, 1080), (1080, 1080), (1080, 1920)].map(|o| fit((60, 34), o)), [(60, 34), (45, 34), (34, 34), (19, 34)]);
    let mut thumbs = Thumbs::default();
    let all = layouts();
    let four = thumbs.tones(&all[2]);
    assert!((0..4).all(|i| (0..i).all(|k| four[i] != four[k])));
    assert_eq!(thumbs.tones(&all[0])[1], four[1], "the same in every layout");
    // A fifth camera would have the first one's, which is taken here
    let fifth = thumbs.tones(&Layout::of(vec![tile("a", 0.0, 0.0, 0.5, 1.0), tile("e", 0.5, 0.0, 0.5, 1.0)]));
    assert_ne!(fifth[0], fifth[1]);
}

/// The sheet once everything on it is drawn.
fn finished(thumbs: &mut Thumbs, layouts: &[Layout], output: (u32, u32), reader: &PictureReader) -> Frame {
    let until = Instant::now() + Duration::from_secs(20);
    let mut last = thumbs.sheet(layouts, output, reader);
    while thumbs.shown.iter().any(|(_, there)| !there) {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(2));
        if thumbs.take_drawn() {
            last = thumbs.sheet(layouts, output, reader).or(last);
        }
    }
    last.expect("a sheet")
}

/// One layout's part of the sheet at 60 x 34.
fn row(sheet: &Frame, n: usize) -> &[u8] {
    &sheet.data[n * 60 * 34 * 4..][..60 * 34 * 4]
}

#[test]
fn the_sheet_is_only_made_again_for_a_change() {
    let (mut thumbs, reader, hd) = (Thumbs::default(), no_pictures(), (1920, 1080));
    let mut all = layouts();
    let first = thumbs.sheet(&all, hd, &reader).unwrap();
    assert_eq!((first.width, first.height), (60, 34 * 4));
    assert!(first.data.iter().all(|v| *v == 0), "they aren't waited for");
    let sheet = finished(&mut thumbs, &all, hd, &reader);
    assert!(sheet.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
    assert!(thumbs.sheet(&all, hd, &reader).is_none());
    all[0].name = "Renamed".into();
    assert!(thumbs.sheet(&all, hd, &reader).is_none(), "a name isn't in the picture");
    all.swap(0, 1);
    let swapped = thumbs.sheet(&all, hd, &reader).unwrap();
    assert!(row(&swapped, 0) == row(&sheet, 1) && row(&swapped, 1) == row(&sheet, 0));
    thumbs.show_again();
    assert!(thumbs.sheet(&all, hd, &reader).is_some_and(|s| s.data == swapped.data), "a new list has to be given it");
    assert_eq!(thumbs.sheet(&all, (1080, 1920), &reader).map(|s| (s.width, s.height)), Some((19, 34 * 4)));
}

#[test]
fn a_changed_layout_keeps_its_picture_until_the_new_one_is_there() {
    let (mut thumbs, reader, hd) = (Thumbs::default(), no_pictures(), (1920, 1080));
    let mut all = layouts();
    let before = finished(&mut thumbs, &all, hd, &reader);
    all[1].tiles[1].x = 0.1;
    let meanwhile = thumbs.sheet(&all, hd, &reader).unwrap();
    assert!(meanwhile.data == before.data);
    let after = finished(&mut thumbs, &all, hd, &reader);
    assert!(row(&after, 1) != row(&before, 1) && row(&after, 0) == row(&before, 0) && row(&after, 2) == row(&before, 2));
}

#[test]
fn a_background_picture_is_read_again_when_the_window_opens() {
    let level = Arc::new(std::sync::atomic::AtomicU8::new(200));
    let now = level.clone();
    let reader: PictureReader = Arc::new(move |path: &str| match path {
        "/green.jpg" => Ok(Frame::new(32, 18, PixelFormat::Rgba, [0, now.load(std::sync::atomic::Ordering::SeqCst), 0, 255].repeat(32 * 18))),
        _ => Err("gone".into()),
    });
    let mut thumbs = Thumbs::default();
    let with = |picture: &str| Layout { picture: picture.into(), background: "#400000".into(), ..Layout::of(vec![tile("a", 0.0, 0.0, 0.5, 1.0)]) };
    let all = [with("/green.jpg"), with("/gone.jpg")];
    let right = |f: &Frame, n: usize| row(f, n)[(17 * 60 + 50) * 4..][..3].to_vec();
    let sheet = finished(&mut thumbs, &all, (1920, 1080), &reader);
    assert_eq!((right(&sheet, 0), right(&sheet, 1)), (vec![0, 200, 0], vec![64, 0, 0]), "one that can't be opened has the colour, as in what goes out");
    level.store(100, std::sync::atomic::Ordering::SeqCst);
    thumbs.show_again();
    assert_eq!(right(&thumbs.sheet(&all, (1920, 1080), &reader).unwrap(), 0), [0, 200, 0], "nothing is empty meanwhile");
    assert_eq!(right(&finished(&mut thumbs, &all, (1920, 1080), &reader), 0), [0, 100, 0]);
}
