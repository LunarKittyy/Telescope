use super::*;
use crate::frame::PixelFormat;

/// A dark figure on a bright wall with waves of colour in it, as I420.
fn figure(w: usize, h: usize, shift: f32) -> Frame {
    let inside = |x: f32, y: f32| {
        let x = x - 0.5 - shift;
        (x * x * 40.0 + (y - 1.0) * (y - 1.0) * 4.0 < 1.0) || (x * x * 90.0 + (y - 0.35) * (y - 0.35) * 30.0 < 1.0)
    };
    let mut data = vec![128; PixelFormat::I420.size(w as u32, h as u32)];
    for (i, v) in data[..w * h].iter_mut().enumerate() {
        let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
        *v = if inside(x, y) { 60 } else { (185.0 + 20.0 * (x * 9.0).sin()) as u8 };
    }
    Frame::new(w as u32, h as u32, PixelFormat::I420, data)
}

/// A finder whose edges come from this mask instead of the model's.
fn fitted(frame: &Frame, mask: Vec<f32>, cut: &PersonCut) -> PersonFinder {
    drawn_from(frame, mask, cut, false)
}

fn drawn_from(frame: &Frame, mask: Vec<f32>, cut: &PersonCut, less: bool) -> PersonFinder {
    let mut finder = PersonFinder { grid: (WIDTH, HEIGHT), now: (small_yuv(frame, WIDTH, HEIGHT).unwrap(), Vec::new()), person: mask, ..PersonFinder::default() };
    finder.fit(cut, less);
    finder.sort_runs();
    finder
}

fn share(finder: &PersonFinder, frame: &Frame) -> Vec<u8> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    finder.share(Yuv { planes: frame.i420_planes().unwrap(), size: (w, h), chroma: (w.div_ceil(2), h.div_ceil(2)) })
}

/// Whether each of the model's pixels is on the figure, a little off as a model is.
fn rough_mask(frame: &Frame, off: usize) -> Vec<f32> {
    let small = small_yuv(frame, WIDTH, HEIGHT).unwrap();
    (0..PIXELS).map(|i| f32::from(u8::from(small[0][if i % WIDTH >= off { i - off } else { i }] < 110))).collect()
}

#[test]
fn the_edge_is_the_pictures_own_and_not_the_masks() {
    let frame = figure(1280, 720, 0.0);
    let finder = fitted(&frame, rough_mask(&frame, 1), &PersonCut::default());
    let share = share(&finder, &frame);
    // The mask is five pixels to the right of the figure here
    let wrong = share.iter().zip(frame.data.iter()).filter(|(s, y)| (**s > 127) != (**y < 110)).count();
    let on_edge = 2 * 720 * 5;
    assert!(wrong < on_edge / 8, "{wrong} pixels on the wrong side");
}

#[test]
fn with_less_work_the_edge_is_still_the_pictures_own() {
    let frame = figure(1280, 720, 0.0);
    let finder = drawn_from(&frame, rough_mask(&frame, 1), &PersonCut::default(), true);
    let wrong = share(&finder, &frame).iter().zip(frame.data.iter()).filter(|(s, y)| (**s > 127) != (**y < 110)).count();
    assert!(wrong < 2 * 720 * 5 / 4, "{wrong} pixels on the wrong side");
    assert!(finder.hairs.iter().all(|h| h[4] == 0.0), "no loose hairs then");
}

#[test]
fn a_mask_of_nobody_shows_nothing_and_one_of_everything_all() {
    let frame = figure(640, 360, 0.0);
    for (of, shown) in [(0.0, 0), (1.0, 255)] {
        let finder = fitted(&frame, vec![of; PIXELS], &PersonCut::default());
        assert!(share(&finder, &frame).iter().all(|&v| v == shown));
        assert!(finder.runs.iter().all(|r| r.len() == 1), "no pixel is worked out by itself");
        assert_eq!(finder.person().0[0], shown);
    }
}

#[test]
fn a_run_that_is_skipped_gives_what_working_it_out_gives() {
    let frame = figure(1278, 722, 0.03);
    let mut finder = fitted(&frame, rough_mask(&frame, 1), &PersonCut { soft: 0.3, pull_in: 1.5, ..PersonCut::default() });
    let quick = share(&finder, &frame);
    for runs in &mut finder.runs {
        *runs = vec![Run { from: 0, to: WIDTH + 1, holds: Holds::Edge }];
    }
    assert_eq!(quick, share(&finder, &frame));
}

#[test]
fn what_is_behind_goes_everywhere_but_over_the_person() {
    for (w, h) in [(1280, 720), (321, 181)] {
        let frame = figure(w, h, 0.0);
        let finder = fitted(&frame, rough_mask(&frame, 1), &PersonCut::default());
        let share = share(&finder, &frame);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let whole = vec![200; w * h];
        let small = [vec![200; 32 * 18], vec![200; 32 * 18], vec![200; 32 * 18]];
        let rooms = [[(); 3].map(|()| Behind::Whole(&whole)), [(0, (w, h)), (1, (cw, ch)), (2, (cw, ch))].map(|(i, size)| Behind::Small(Enlarged::new(&small[i], (32, 18), size)))];
        for room in &rooms {
            let mut out = frame.clone();
            finder.lay_behind(&mut out, room);
            for (i, (o, (own, s))) in out.data.iter().zip(frame.data.iter().zip(&share)).enumerate().take(w * h) {
                let (o, own, part) = (f32::from(*o), f32::from(*own), f32::from(*s) / 255.0);
                let want = own * part + 200.0 * (1.0 - part);
                // Half and half, the wall that was behind the figure goes, and at most to the figure's own 60
                let least = if *s == 0 || *s == 255 { want } else { want - (own - 60.0).max(0.0) - 2.0 };
                assert!(o <= want + 3.0 && o >= least - 1.0, "luma {i}: {o} instead of {least} to {want}");
            }
            // Chroma where all four of its luma pixels are one or the other
            for i in 0..cw * ch {
                let at = i / cw * 2 * w + i % cw * 2;
                if (i % cw * 2 + 3) < w && (i / cw * 2 + 3) < h && i % cw > 1 && i / cw > 1 {
                    let near: Vec<u8> = (0..36).map(|k| share[at - 2 * w - 2 + k / 6 * w + k % 6]).collect();
                    let want = if near.iter().all(|s| *s == 255) { frame.data[w * h + i] } else if near.iter().all(|s| *s == 0) { 200 } else { continue };
                    assert_eq!(out.data[w * h + i], want, "chroma {i}");
                }
            }
        }
    }
}

#[test]
fn any_size_of_picture_gets_a_share() {
    let mut finder = PersonFinder::default();
    for (w, h) in [(1920, 1080), (720, 1280), (200, 100), (2, 2), (101, 77)] {
        let frame = figure(w, h, 0.0);
        assert!(finder.find(&frame, &PersonCut::default(), 0));
        assert_eq!(share(&finder, &frame).len(), w * h);
        assert_eq!(finder.share_at(&frame, 31, 17).unwrap().len(), 31 * 17);
    }
    assert!(!finder.find(&Frame::new(0, 0, PixelFormat::I420, Vec::new()), &PersonCut::default(), 0));
}

#[test]
fn the_border_moves_in_by_as_much_as_asked() {
    let mask: Vec<f32> = (0..PIXELS).map(|i| f32::from(u8::from(i % WIDTH >= 100))).collect();
    let row = |by: f32| pulled_in(&mask, WIDTH, by)[50 * WIDTH + 98..][..8].to_vec();
    assert_eq!(row(0.0), [0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]);
    assert_eq!(row(3.0), [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    assert_eq!(row(2.5), [0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0]);
}

#[test]
fn a_still_picture_keeps_its_mask_and_a_moving_one_does_not() {
    let (still, moved) = (figure(640, 360, 0.0), figure(640, 360, 0.1));
    let after = |frame: &Frame| {
        let small = |frame, mask| (small_yuv(frame, WIDTH, HEIGHT).unwrap(), vec![mask; PIXELS]);
        let mut finder = PersonFinder { grid: (WIDTH, HEIGHT), now: small(frame, 0.0), last: small(&still, 1.0), ..PersonFinder::default() };
        let moved = finder.moved();
        finder.carry_over(&moved);
        // Where the figure's side was
        finder.now.1[100 * WIDTH + WIDTH / 2 - 30]
    };
    assert!((after(&still) - 0.6).abs() < 1e-6);
    assert_eq!(after(&moved), 0.0);
}

#[test]
fn the_model_looks_less_often_at_a_still_picture_and_with_effort_raised() {
    let looks = |shift: f32, effort: u8| {
        let mut finder = PersonFinder::default();
        (0..12u8).filter(|&i| {
            let mut frame = figure(640, 360, shift * f32::from(i));
            frame.time_ns = u64::from(i) * 33_333_333;
            assert!(finder.find(&frame, &PersonCut::default(), effort));
            finder.used == 0
        }).count()
    };
    assert_eq!((looks(0.01, 0), looks(0.01, 1), looks(0.01, 3)), (12, 6, 3));
    assert_eq!(looks(0.0005, 0), 6, "someone who hardly moves");
    assert_eq!(looks(0.0, 0), 3);
}

#[test]
fn turning_a_picture_and_turning_it_back_gives_the_same_one() {
    let (w, h) = (4, 3);
    let picture: Vec<u8> = (0..36).collect();
    assert_eq!(turned::<1>(picture[..12].to_vec(), (w, h), 1), [3, 7, 11, 2, 6, 10, 1, 5, 9, 0, 4, 8], "the right side is on top");
    for way in 0..4 {
        let there = if way % 2 == 1 { (h, w) } else { (w, h) };
        assert_eq!(turned::<3>(turned::<3>(picture.clone(), (w, h), way), there, (4 - way) % 4), picture, "{way}");
    }
}

/// What the ways up answer with, by quarter turns, and the ways the first runs take, a tenth of a second apart.
fn ways_taken(up: &mut WayUp, certain: [f32; 4], from: u64, runs: u64) -> Vec<u8> {
    (from..from + runs).map(|i| {
        let way = up.next(i * 100_000_000);
        up.heard(way, certain[usize::from(way)], i * 100_000_000);
        way
    }).collect()
}

#[test]
fn a_person_who_is_found_well_is_never_looked_at_another_way() {
    let mut up = WayUp::default();
    assert_eq!(ways_taken(&mut up, [0.95, 1.0, 1.0, 1.0], 0, 40), [0; 40]);
}

#[test]
fn someone_lying_down_is_stood_up_within_a_few_pictures_and_stays_so() {
    for lying in 1..4 {
        let mut certain = [0.5; 4];
        certain[lying] = 0.94;
        let mut up = WayUp::default();
        let taken = ways_taken(&mut up, certain, 0, 40);
        assert!(taken[6..].iter().all(|way| usize::from(*way) == lying), "{taken:?}");
        // They sit up again
        let taken = ways_taken(&mut up, [0.94, 0.5, 0.5, 0.5], 40, 40);
        assert!(taken[6..].iter().all(|way| *way == 0), "{taken:?}");
    }
}

#[test]
fn ways_up_that_are_no_better_are_only_tried_once_a_second() {
    let mut up = WayUp::default();
    let taken = ways_taken(&mut up, [0.8, 0.85, 0.85, 0.85], 0, 100);
    assert_eq!(up.way(), 0, "a little better isn't enough");
    let looks = taken.iter().filter(|way| **way != 0).count();
    assert!((12..=24).contains(&looks), "{looks} looks in ten seconds");
}

#[test]
fn with_nobody_there_the_pictures_own_way_up_is_back() {
    let mut up = WayUp { way: 1, certain: 0.95, ready: true, ..WayUp::default() };
    ways_taken(&mut up, [0.0; 4], 0, 10);
    assert_eq!(up.way(), 0);
}

#[test]
fn certainty_is_the_share_that_is_plainly_a_person() {
    let mask = |plain: usize, half: usize| (0..PIXELS).map(|i| if i < plain { 255 } else if i < plain + half { 100 } else { 0 }).collect::<Vec<u8>>();
    assert!(certainty(&mask(9000, 0)) > 0.98);
    assert!(certainty(&mask(9000, 9000)) < 0.75);
    assert_eq!(certainty(&mask(0, 9000)), 0.0);
    assert!(certainty(&mask(20, 0)) < 0.3, "a handful of pixels is nobody");
}

#[test]
fn nothing_away_from_the_masks_edge_is_shown_for_its_colour() {
    // A wall with fine bright stripes right up to the figure
    let mut frame = figure(1280, 720, 0.0);
    for (i, v) in frame.data_mut()[..1280 * 720].iter_mut().enumerate() {
        if *v > 100 && i % 1280 % 9 == 0 {
            *v = 20;
        }
    }
    let mask = rough_mask(&figure(1280, 720, 0.0), 0);
    let share = share(&fitted(&frame, mask.clone(), &PersonCut::default()), &frame);
    let near = [0; 3].iter().fold(mask, |near, _| range_near(&near, WIDTH).1);
    let shown = (0..1280 * 720).filter(|i| near[i / 1280 / 5 * WIDTH + i % 1280 / 5] == 0.0 && share[*i] > 0).count();
    assert_eq!(shown, 0);
}

/// A 1280 x 720 picture with each pixel's luma by its place, no colour in it.
fn drawn(luma: impl Fn(usize, usize) -> u8) -> Frame {
    let mut data = vec![128; PixelFormat::I420.size(1280, 720)];
    data[..1280 * 720].iter_mut().enumerate().for_each(|(i, v)| *v = luma(i % 1280, i / 1280));
    Frame::new(1280, 720, PixelFormat::I420, data)
}

/// A mask that is person from this column of the small picture on.
fn from_column(column: usize) -> Vec<f32> {
    (0..PIXELS).map(|i| f32::from(u8::from(i % WIDTH >= column))).collect()
}

#[test]
fn a_person_in_the_walls_own_colour_keeps_a_crisp_outline() {
    let frame = drawn(|_, _| 120);
    let share = share(&fitted(&frame, from_column(128), &PersonCut::default()), &frame);
    let row = &share[360 * 1280..][..1280];
    assert!(row[..636].iter().all(|v| *v == 0) && row[644..].iter().all(|v| *v == 255), "{:?}", &row[630..650]);
}

#[test]
fn the_edge_is_where_a_half_covered_pixel_of_the_mask_puts_it() {
    for covered in [0.3, 0.5, 0.7] {
        // Five pixels of the picture to one of the mask, and the figure begins this far into column 128
        let begins = 645 - (covered * 5.0) as usize;
        let frame = drawn(|x, _| if x >= begins { 60 } else { 190 });
        let mut mask = from_column(129);
        mask.iter_mut().skip(128).step_by(WIDTH).for_each(|m| *m = covered);
        let share = share(&fitted(&frame, mask, &PersonCut::default()), &frame);
        let row = &share[360 * 1280..][..1280];
        assert!(row[begins - 1] < 30 && row[begins] > 225, "{covered}: {:?}", &row[begins - 5..begins + 5]);
    }
}

#[test]
fn a_bright_strand_well_inside_never_lets_the_room_through() {
    // The strand has the wall's colour, eight pixels of the mask from the edge
    let frame = drawn(|x, _| if x < 640 || (680..684).contains(&x) { 190 } else { 60 });
    let share = share(&fitted(&frame, from_column(128), &PersonCut::default()), &frame);
    assert!(share.iter().enumerate().all(|(i, v)| i % 1280 < 650 || *v == 255));
}

#[test]
fn the_wall_does_not_come_along_in_a_half_covered_pixel() {
    let frame = drawn(|x, _| match x { 0..640 => 210, 640 => 130, _ => 50 });
    let finder = fitted(&frame, from_column(128), &PersonCut::default());
    let part = f32::from(share(&finder, &frame)[360 * 1280 + 640]) / 255.0;
    assert!((0.2..0.8).contains(&part), "{part}");
    for room in [20u8, 120, 230] {
        let (mut out, whole) = (frame.clone(), vec![room; 1280 * 720]);
        finder.lay_behind(&mut out, &[(); 3].map(|()| Behind::Whole(&whole)));
        let (got, laid_over) = (f32::from(out.data[360 * 1280 + 640]), 130.0 * part + f32::from(room) * (1.0 - part));
        assert!(got < laid_over - 10.0, "{got} is as bright as with the wall in it ({laid_over}), over {room}");
        assert!(got >= 50.0 * part + f32::from(room) * (1.0 - part) - 4.0, "{got} is darker than the figure over {room}");
        assert_eq!((out.data[360 * 1280 + 600], out.data[360 * 1280 + 700]), (room, 50));
    }
}

#[test]
fn a_loose_hair_stays_a_line_in_front_of_an_even_wall_only() {
    // A hair two pixels thick, 25 pixels out of the figure, with the wall even or striped behind it
    let picture = |stripes: usize| drawn(move |x, y| if x >= 640 || ((615..640).contains(&x) && (360..362).contains(&y)) { 40 } else if x / 6 % 2 < stripes { 150 } else { 190 });
    let shown = |frame: &Frame| {
        let share = share(&fitted(frame, from_column(128), &PersonCut::default()), frame);
        [360, 350, 370].map(|y: usize| share[y * 1280 + 620..][..12].iter().map(|v| u32::from(*v)).sum::<u32>() / 12)
    };
    let [hair, above, below] = shown(&picture(0));
    // Faint is enough: with a hair this dark the wall itself hardly counts as even any more
    assert!(hair > 80 && above == 0 && below == 0, "{hair} on the hair, {above} and {below} beside it");
    let [_, above, below] = shown(&picture(1));
    assert_eq!((above, below), (0, 0), "a striped wall is no hair");
}

#[test]
fn five_and_the_blocks_are_plain_means() {
    let of: Vec<f32> = (0..PIXELS).map(|i| ((i * 7919) % 13) as f32).collect();
    let at = |x: i32, y: i32| of[y.clamp(0, HEIGHT as i32 - 1) as usize * WIDTH + x.clamp(0, WIDTH as i32 - 1) as usize];
    let (around, blocks) = (five(&of, WIDTH), fourth(&of, WIDTH));
    for (x, y) in [(0, 0), (2, 70), (255, 143), (254, 1)] {
        let slow: f32 = (-2..=2).flat_map(|dy| (-2..=2).map(move |dx| (dx, dy))).map(|(dx, dy)| at(x + dx, y + dy)).sum::<f32>() / 25.0;
        assert!((around[y as usize * WIDTH + x as usize] - slow).abs() < 1e-3, "{x}, {y}");
    }
    let slow: f32 = (0..16).map(|k| at(8 + k % 4, 12 + k / 4)).sum::<f32>() / 16.0;
    assert!((blocks[3 * WIDTH / 4 + 2] - slow).abs() < 1e-3);
    // And scaled up again straight between the middles of the blocks, the outer ones reaching to the edge
    let up = scaled_up(&blocks, WIDTH, HEIGHT);
    for (x, y) in [(0, 0), (9, 13), (255, 143), (130, 1)] {
        let [(left, along), (top, down)] = [(x, WIDTH / 4), (y, HEIGHT / 4)].map(|(i, n)| {
            let at = ((i as f32 + 0.5) / 4.0 - 0.5).clamp(0.0, n as f32 - 1.0);
            (at as usize, at.fract())
        });
        let block = |x: usize, y: usize| blocks[y.min(HEIGHT / 4 - 1) * WIDTH / 4 + x.min(WIDTH / 4 - 1)];
        let across = |y: usize| block(left, y) * (1.0 - along) + block(left + 1, y) * along;
        let slow = across(top) * (1.0 - down) + across(top + 1) * down;
        assert!((up[y * WIDTH + x] - slow).abs() < 1e-3, "{x}, {y}");
    }
}

#[test]
fn nine_adds_up_nine_by_nine() {
    let of: Vec<f32> = (0..PIXELS).map(|i| ((i * 7919) % 13) as f32).collect();
    let at = |x: i32, y: i32, repeat: bool| {
        let (cx, cy) = (x.clamp(0, WIDTH as i32 - 1), y.clamp(0, HEIGHT as i32 - 1));
        if !repeat && (cx, cy) != (x, y) { 0.0 } else { of[cy as usize * WIDTH + cx as usize] }
    };
    let squares = nine(&of, Some(&of), WIDTH, 0.5, true);
    let slow: f32 = (-4..=4).flat_map(|dy| (-4..=4).map(move |dx| (dx, dy))).map(|(dx, dy)| at(255 + dx, 70 + dy, true).powi(2)).sum::<f32>() / 2.0;
    assert_eq!(squares[70 * WIDTH + 255], slow, "times itself, and halved");
    for repeat in [true, false] {
        let sums = nine(&of, None, WIDTH, 1.0, repeat);
        for (x, y) in [(0, 0), (2, 70), (128, 72), (255, 143), (254, 1)] {
            let slow: f32 = (-4..=4).flat_map(|dy| (-4..=4).map(move |dx| (dx, dy))).map(|(dx, dy)| at(x + dx, y + dy, repeat)).sum();
            assert_eq!(sums[y as usize * WIDTH + x as usize], slow, "{x}, {y}, {repeat}");
        }
    }
}

#[test]
#[ignore = "a lab run: TELESCOPE_PERSON_CLIP is a file of I420 frames, 1920x1080 or what TELESCOPE_PERSON_SIZE says, TELESCOPE_PERSON_OUT takes their cutouts"]
fn a_clip_cut_out() {
    let clip = std::fs::read(std::env::var("TELESCOPE_PERSON_CLIP").unwrap()).unwrap();
    let (w, h) = std::env::var("TELESCOPE_PERSON_SIZE").map_or((1920, 1080), |s| s.split_once('x').map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap())).unwrap());
    let (mut finder, mut out, mut took) = (PersonFinder::default(), Vec::new(), Vec::new());
    for (i, data) in clip.chunks_exact(PixelFormat::I420.size(w, h)).enumerate() {
        let mut frame = Frame::new(w, h, PixelFormat::I420, data.to_vec());
        frame.time_ns = i as u64 * 33_333_333;
        let start = std::time::Instant::now();
        assert!(finder.find(&frame, &PersonCut::default(), 0));
        let found = start.elapsed();
        out.extend(share(&finder, &frame));
        took.push((found, start.elapsed() - found));
    }
    std::fs::write(std::env::var("TELESCOPE_PERSON_OUT").unwrap(), out).unwrap();
    took.sort();
    println!("finding and laying out, median: {:?}", took[took.len() / 2]);
}
