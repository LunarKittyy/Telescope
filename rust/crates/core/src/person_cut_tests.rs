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

/// A finder whose lines come from this mask instead of the model's.
fn fitted(frame: &Frame, mask: Vec<f32>, cut: &PersonCut) -> PersonFinder {
    let mut finder = PersonFinder { now: (small_yuv(frame, WIDTH, HEIGHT).unwrap(), Vec::new()), person: pulled_in(&mask, cut.pull_in), ..PersonFinder::default() };
    finder.fit(cut);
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
    let finder = fitted(&frame, rough_mask(&frame, 2), &PersonCut::default());
    let share = share(&finder, &frame);
    // The mask is ten pixels to the right of the figure here
    let wrong = share.iter().zip(frame.data.iter()).filter(|(s, y)| (**s > 127) != (**y < 110)).count();
    let on_edge = 2 * 720 * 10;
    assert!(wrong < on_edge / 8, "{wrong} pixels on the wrong side");
}

#[test]
fn a_mask_of_nobody_shows_nothing_and_one_of_everything_all() {
    let frame = figure(640, 360, 0.0);
    for (of, shown) in [(0.0, 0), (1.0, 255)] {
        let finder = fitted(&frame, vec![of; PIXELS], &PersonCut::default());
        assert!(share(&finder, &frame).iter().all(|&v| v == shown));
        assert!(finder.runs.iter().all(|r| r.len() == 1), "no pixel is worked out by itself");
        assert_eq!(finder.person()[0], shown);
    }
}

#[test]
fn a_run_that_is_skipped_gives_what_working_it_out_gives() {
    let frame = figure(1278, 722, 0.03);
    let mut finder = fitted(&frame, rough_mask(&frame, 1), &PersonCut { soft: 0.3, pull_in: 1.5, ..PersonCut::default() });
    let quick = share(&finder, &frame);
    for runs in &mut finder.runs {
        *runs = vec![Run { from: 0, to: WIDTH + 1, all: None }];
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
                let want = (f32::from(*own) * f32::from(*s) + 200.0 * f32::from(255 - s)) / 255.0;
                assert!((f32::from(*o) - want).abs() <= 1.0, "luma {i}: {o} instead of {want}");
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
    let row = |by: f32| pulled_in(&mask, by)[50 * WIDTH + 98..][..8].to_vec();
    assert_eq!(row(0.0), [0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0]);
    assert_eq!(row(3.0), [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    assert_eq!(row(2.5), [0.0, 0.0, 0.0, 0.0, 0.5, 1.0, 1.0, 1.0]);
}

#[test]
fn a_still_picture_keeps_its_mask_and_a_moving_one_does_not() {
    let (still, moved) = (figure(640, 360, 0.0), figure(640, 360, 0.1));
    let after = |frame: &Frame| {
        let small = |frame, mask| (small_yuv(frame, WIDTH, HEIGHT).unwrap(), vec![mask; PIXELS]);
        let mut finder = PersonFinder { now: small(frame, 0.0), last: small(&still, 1.0), ..PersonFinder::default() };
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
fn nine_adds_up_nine_by_nine() {
    let of: Vec<f32> = (0..PIXELS).map(|i| ((i * 7919) % 13) as f32).collect();
    let at = |x: i32, y: i32, repeat: bool| {
        let (cx, cy) = (x.clamp(0, WIDTH as i32 - 1), y.clamp(0, HEIGHT as i32 - 1));
        if !repeat && (cx, cy) != (x, y) { 0.0 } else { of[cy as usize * WIDTH + cx as usize] }
    };
    for repeat in [true, false] {
        let sums = nine(&of, repeat);
        for (x, y) in [(0, 0), (2, 70), (128, 72), (255, 143), (254, 1)] {
            let slow: f32 = (-4..=4).flat_map(|dy| (-4..=4).map(move |dx| (dx, dy))).map(|(dx, dy)| at(x + dx, y + dy, repeat)).sum();
            assert_eq!(sums[y as usize * WIDTH + x as usize], slow, "{x}, {y}, {repeat}");
        }
    }
}

#[test]
#[ignore = "a lab run: TELESCOPE_PERSON_CLIP is a file of 1920 x 1080 I420 frames, TELESCOPE_PERSON_OUT takes their cutouts"]
fn a_clip_cut_out() {
    let clip = std::fs::read(std::env::var("TELESCOPE_PERSON_CLIP").unwrap()).unwrap();
    let (mut finder, mut out, mut took) = (PersonFinder::default(), Vec::new(), Vec::new());
    for (i, data) in clip.chunks_exact(PixelFormat::I420.size(1920, 1080)).enumerate() {
        let mut frame = Frame::new(1920, 1080, PixelFormat::I420, data.to_vec());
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
