use super::*;
use crate::frame::PixelFormat;

const PIXELS: usize = WIDTH * HEIGHT;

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
    let mut finder = PersonFinder { now: (small_yuv(frame, WIDTH, HEIGHT).unwrap(), Vec::new()), person: mask, ..PersonFinder::default() };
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
fn a_still_picture_is_cut_out_anew_when_the_view_changes() {
    let (mut finder, frame) = (PersonFinder::default(), figure(1920, 1080, 0.0));
    (0..3).for_each(|_| assert!(finder.find(&frame, &PersonCut::default(), 0)));
    let other = View { grid: (192, 192), at: area(0.25, 0.0, 0.5, 192.0 / 216.0) };
    assert_ne!(finder.view, Some(other));
    finder.closer.view = Some(other);
    assert!(finder.find(&frame, &PersonCut::default(), 0));
    assert_eq!((finder.view, finder.edges.len()), (Some(other), 192 * 192));
    assert_eq!(share(&finder, &frame).len(), 1920 * 1080);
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
fn the_model_is_told_its_last_answer_what_moved_and_where_the_room_is_not_itself() {
    let (still, moved) = (figure(640, 360, 0.0), figure(640, 360, 0.1));
    let small = |frame, mask| (small_yuv(frame, WIDTH, HEIGHT).unwrap(), vec![mask; PIXELS]);
    let view = View::whole((640, 360));
    let mut finder = PersonFinder { now: small(&moved, 0.0), last: small(&still, 1.0), view: Some(view), ..PersonFinder::default() };
    // Where the figure's side was, and a corner
    let (side, corner) = (100 * WIDTH + WIDTH / 2 - 30, 0);
    assert_eq!(finder.aware(None)[side], [0.0; 4], "nothing is known of a first picture");
    let changed = finder.changed(&finder.last.0);
    let aware = finder.aware(Some(&changed));
    assert_eq!((aware[side][..3].to_vec(), aware[corner]), (vec![1.0, 0.0, 0.0], [1.0, 0.0, 0.0, 0.0]));
    assert!(aware[side][3] > 0.5, "{:?}", aware[side]);
    let room = small_yuv(&still, 160, 90).unwrap();
    (0..8).for_each(|_| finder.room.learn(&room, (160, 90), view, &[0.0; PIXELS], &[0.0; PIXELS]));
    let aware = finder.aware(Some(&changed));
    assert!(aware[side][1] > 0.5 && aware[side][2] == 1.0, "{:?}", aware[side]);
    assert!(aware[corner][1] < 0.1 && aware[corner][2] == 1.0, "{:?}", aware[corner]);
}

crate::shares!(the_model_looks_less_often_at_a_still_picture_and_with_effort_raised: a, b, c, d, e);

fn the_model_looks_less_often_at_a_still_picture_and_with_effort_raised(share: crate::testing::Share) {
    let looks = |shift: f32, effort: u8| {
        let mut finder = PersonFinder::default();
        (0..8u8).filter(|&i| {
            let mut frame = figure(640, 360, shift * f32::from(i));
            frame.time_ns = u64::from(i) * 33_333_333;
            assert!(finder.find(&frame, &PersonCut::default(), effort));
            finder.used == 0
        }).count()
    };
    // The fourth is someone who hardly moves, the last one nobody
    for (shift, effort, times) in share.of([(0.01, 0, 8), (0.01, 1, 4), (0.01, 3, 2), (0.0005, 0, 4), (0.0, 0, 2)]) {
        assert_eq!(looks(shift, effort), times, "{shift} a frame, effort {effort}");
    }
}

#[test]
fn turning_a_picture_and_turning_it_back_gives_the_same_one() {
    let (w, h) = (4, 3);
    let picture: Vec<u8> = (0..36).collect();
    assert_eq!(turned::<1, u8>(picture[..12].to_vec(), (w, h), 1), [3, 7, 11, 2, 6, 10, 1, 5, 9, 0, 4, 8], "the right side is on top");
    for way in 0..4 {
        let there = if way % 2 == 1 { (h, w) } else { (w, h) };
        assert_eq!(turned::<3, u8>(turned::<3, u8>(picture.clone(), (w, h), way), there, (4 - way) % 4), picture, "{way}");
    }
}

/// The ways the next runs take, a tenth of a second apart, when the ways up answer with this and a second look backs only one of them.
fn ways_taken(up: &mut WayUp, certain: [f32; 4], right: u8, from: u64, runs: u64) -> Vec<u8> {
    (from..from + runs).map(|i| {
        let now = i * 100_000_000;
        if let Some(claim) = up.claim() {
            up.judged(WaySaid { claimed: Some(claim.way), agrees: claim.way == right, certain: 1.0 }, now);
        }
        let way = up.next(now, false);
        up.heard(way, certain[usize::from(way)], Some(Area::WHOLE), now);
        way
    }).collect()
}

#[test]
fn a_person_who_is_found_well_is_never_looked_at_another_way() {
    let mut up = WayUp::default();
    assert_eq!(ways_taken(&mut up, [0.95, 1.0, 1.0, 1.0], 1, 0, 40), [0; 40]);
}

#[test]
fn someone_lying_down_is_stood_up_within_a_few_pictures_and_stays_so() {
    for lying in 1..4 {
        let mut certain = [0.5; 4];
        certain[lying] = 0.94;
        let mut up = WayUp::default();
        let taken = ways_taken(&mut up, certain, lying as u8, 0, 40);
        assert!(taken[6..].iter().all(|way| usize::from(*way) == lying), "{taken:?}");
        // They sit up again, which takes no second look
        let taken = ways_taken(&mut up, [0.94, 0.5, 0.5, 0.5], 9, 40, 40);
        assert!(taken[6..].iter().all(|way| *way == 0), "{taken:?}");
    }
}

#[test]
fn ways_up_that_are_no_better_or_that_no_second_look_backs_are_only_tried_once_a_second() {
    for others in [0.75, 0.95] {
        let mut up = WayUp::default();
        let taken = ways_taken(&mut up, [0.7, others, others, others], 9, 0, 100);
        assert_eq!(up.way(), 0, "{others}");
        let looks = taken.iter().filter(|way| **way != 0).count();
        assert!((12..=24).contains(&looks), "{looks} looks in ten seconds");
    }
}

#[test]
fn a_turn_waits_for_its_own_second_look_and_is_tried_no_further_meanwhile() {
    let mut up = WayUp { certain: 0.5, ready: true, ..WayUp::default() };
    assert!(!up.heard(1, 0.9, None, 0) && up.claim().is_none(), "nobody is anywhere");
    assert!(!up.heard(1, 0.9, Some(Area::WHOLE), 0));
    up.heard(0, 0.5, None, 0);
    assert_eq!((up.way(), up.next(0, false), up.claim().unwrap().way), (0, 0, 1));
    assert!(!up.judged(WaySaid { claimed: Some(3), agrees: true, certain: 1.0 }, 0) && !up.judged(WaySaid { claimed: None, agrees: true, certain: 1.0 }, 0));
    assert!(up.judged(WaySaid { claimed: Some(1), agrees: true, certain: 1.0 }, 0));
    assert_eq!((up.way(), up.claim()), (1, None));
}

#[test]
fn an_outdated_answer_is_renewed_before_another_way_up_is_tried_once_all_were_tried() {
    let mut up = WayUp::default();
    assert!(up.heard(0, 0.7, None, 0));
    assert_eq!(up.next(1, true), 1, "nobody knows yet that this one is right");
    up.rested = Some(0);
    let later = 5 * REST_NS;
    assert!(up.heard(0, 0.7, None, later));
    assert_eq!((up.next(later + 1, false), up.next(later + 1, true)), (1, 0));
    assert!(up.heard(0, 0.1, None, later + 1));
    assert_eq!((up.next(later + 1, true), up.next(later + REST_NS, true)), (0, 1), "poor for a second");
}

#[test]
fn while_behind_someone_who_moved_gets_a_new_answer_and_no_turned_look() {
    for (shift, effort, tried) in [(0.0, 3, true), (0.3, 3, false), (0.3, 0, true)] {
        let mut finder = PersonFinder::default();
        let at = |finder: &mut PersonFinder, n: u64, shift: f32| {
            let mut frame = figure(1280, 720, shift);
            frame.time_ns = n * 33_000_000;
            assert!(finder.find(&frame, &PersonCut::default(), effort));
        };
        at(&mut finder, 0, 0.0);
        // Not certain enough to leave the other ways alone, but of use
        (finder.way_up.certain, finder.way_up.good) = (0.7, Some(0));
        finder.way_up.rested = Some(u64::MAX);
        (1..=u64::from(effort)).for_each(|n| at(&mut finder, n, 0.0));
        // The still picture's answer may have been kept until here
        finder.used = 10;
        at(&mut finder, u64::from(effort) + 1, shift);
        assert_eq!(!finder.way_up.ready, tried, "moved by {shift} at effort {effort}");
    }
}

#[test]
fn a_new_answer_counts_where_it_moved_or_two_in_a_row_agree() {
    let mut new = [250, 250, 250, 120];
    hold_back(&mut new, &[0; 4], &[0, 220, 0, 100], &[0.0, 0.0, STILL, 0.0]);
    assert_eq!(new, [0, 250, 250, 120]);
}

#[test]
fn while_behind_one_answer_alone_changes_nothing_that_stands_still() {
    for (shift, effort, at_once) in [(0.0, 2, false), (0.0, 0, true), (0.1, 2, true)] {
        let mut finder = PersonFinder::default();
        // On the figure, and only once it moved
        let spot = 120 * WIDTH + WIDTH / 2 + if shift > 0.0 { 50 } else { 0 };
        let mut shown = |n: u64, shift: f32, missed: bool| {
            // Small, so the view stays the whole picture
            let mut frame = figure(640, 360, shift);
            frame.time_ns = n * 33_000_000;
            // Due for a look, and not at another way up
            (finder.used, finder.way_up.ready) = (10, false);
            if missed {
                for i in (0..9).flat_map(|row| (0..9).map(move |x| spot + row * WIDTH + x)) {
                    (finder.sure[i], finder.answered.1[i]) = (0, 0);
                }
            }
            assert!(finder.find(&frame, &PersonCut::default(), effort));
            finder.sure[spot] > 178
        };
        shown(0, 0.0, false);
        // The last answer had a hole there
        assert_eq!(shown(1, shift, true), at_once, "moved by {shift} at effort {effort}");
        assert!(shown(2, shift, false), "the second one says so too, moved by {shift} at effort {effort}");
    }
}

#[test]
fn a_model_that_is_sure_of_itself_is_still_tried_another_way_when_a_second_look_is_not() {
    let mut up = WayUp { certain: 0.95, ready: true, ..WayUp::default() };
    assert_eq!(up.next(0, false), 0);
    up.judged(WaySaid { claimed: None, agrees: true, certain: 0.4 }, 0);
    assert_eq!(up.next(0, false), 1);
    up.heard(2, 0.9, Some(Area::WHOLE), 0);
    assert_eq!(up.claim().map(|claim| claim.way), Some(2));
}

#[test]
fn a_turn_goes_back_when_two_second_looks_in_a_row_say_upright() {
    let mut up = WayUp { way: 1, certain: 0.95, ready: true, ..WayUp::default() };
    let back = [false, true, false, false].map(|agrees| up.judged(WaySaid { claimed: None, agrees, certain: 1.0 }, 0));
    assert_eq!((back, up.way()), ([false, false, false, true], 0));
}

#[test]
fn with_nobody_there_the_pictures_own_way_up_is_back() {
    let mut up = WayUp { way: 1, certain: 0.95, ready: true, ..WayUp::default() };
    ways_taken(&mut up, [0.0; 4], 9, 0, 10);
    assert_eq!(up.way(), 0);
}

#[test]
fn certainty_is_the_share_that_is_plainly_a_person() {
    let mask = |plain: usize, half: usize| (0..PIXELS).map(|i| if i < plain { 255 } else if i < plain + half { 100 } else { 0 }).collect::<Vec<u8>>();
    let certainty = |mask: &[u8]| certainty(mask, WIDTH);
    let below = |mut mask: Vec<u8>| {
        mask.reverse();
        mask
    };
    assert!(certainty(&below(mask(9000, 0))) > 0.98);
    assert!(certainty(&below(mask(9000, 9000))) < 0.75);
    assert_eq!(certainty(&below(mask(0, 9000))), 0.0);
    assert!(certainty(&below(mask(20, 0))) < 0.3, "a handful of pixels is nobody");
}

#[test]
fn someone_who_comes_in_from_a_side_may_be_lying() {
    let person = |across: Range<usize>, down: Range<usize>| (0..PIXELS).map(|i| if across.contains(&(i % WIDTH)) && down.contains(&(i / WIDTH)) { 255 } else { 0 }).collect::<Vec<u8>>();
    // Head and shoulders from below, the same from the left and from above, and someone close whose arm leaves the picture
    assert!(certainty(&person(80..180, 40..HEIGHT), WIDTH) > FINE + 0.1);
    assert!(certainty(&person(0..180, 40..120), WIDTH) < FINE);
    assert!(certainty(&person(80..180, 0..100), WIDTH) < FINE);
    assert!(certainty(&person(0..180, 90..HEIGHT), WIDTH) > FINE + 0.1);
    // Half a guess at the side is no worse than nobody, or looking another way up at nothing would win
    let guess: Vec<u8> = person(0..20, 40..80).iter().map(|v| v / 255 * 150).collect();
    assert_eq!(certainty(&guess, WIDTH), 0.0);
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

const HD: (u32, u32) = (1920, 1080);

fn area(x: f32, y: f32, w: f32, h: f32) -> Area {
    Area { x, y, w, h }
}

#[test]
fn a_view_has_the_whole_person_in_it_and_every_pixel_is_as_wide_as_high() {
    for size in [HD, (1280, 720), (1080, 1920), (1920, 1088), (1440, 1080)] {
        for i in 0..200 {
            let r = |k: usize| ((i * 7919 + k * 104_729) % 1000) as f32 / 1000.0;
            let (w, h) = (0.05 + 0.9 * r(1), 0.1 + 0.85 * r(2));
            let person = area(r(3) * (1.0 - w), r(4) * (1.0 - h), w, h);
            let view = View::around(person, size);
            assert!(view.at.x >= 0.0 && view.at.y >= 0.0 && view.at.x + view.at.w <= 1.0001 && view.at.y + view.at.h <= 1.0001, "{view:?}");
            let (both, at) = (view.at.with(person), view.at);
            assert!(both.w - at.w < 1e-4 && both.h - at.h < 1e-4, "{person:?} isn't all in {view:?}");
            if view.at != Area::WHOLE {
                let (across, down) = (view.at.w * size.0 as f32 / view.grid.0 as f32, view.at.h * size.1 as f32 / view.grid.1 as f32);
                assert!((across / down - 1.0).abs() < 0.06, "{across} by {down} in {view:?}");
                assert!(across <= size.0 as f32 / grid(size.0 as usize, size.1 as usize).0 as f32 * 0.78);
            }
        }
    }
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
fn someone_who_fills_the_picture_is_seen_whole_and_one_in_a_column_larger() {
    assert_eq!(View::around(area(0.05, 0.05, 0.9, 0.95), HD).at, Area::WHOLE);
    let view = View::around(area(0.4, 0.1, 0.25, 0.9), HD);
    assert!(view.grid.1 >= view.grid.0 && view.at.w < 0.65, "{view:?}");
}

#[test]
fn the_view_stays_while_the_person_is_well_inside_and_follows_when_not() {
    let mut closer = Closer::default();
    let person = |x: f32| Some(area(x, 0.2, 0.25, 0.8));
    closer.seen(person(0.4), None, true, HD, 0);
    let first = closer.view(HD);
    assert_ne!(first.at, Area::WHOLE);
    for i in 0..20 {
        closer.seen(person(0.4 + 0.02 * (i as f32).sin()), None, true, HD, i);
        assert_eq!(closer.view(HD), first);
    }
    closer.seen(person(0.55), None, true, HD, 30);
    assert_ne!(closer.view(HD), first);
    closer.seen(None, None, true, HD, 31);
    assert_eq!(closer.view(HD).at, Area::WHOLE, "nobody there: look everywhere");
}

#[test]
fn a_small_cameras_room_is_learnt_too() {
    let mut finder = PersonFinder::default();
    let still = figure(640, 360, 0.0);
    for n in 0..60 {
        let mut frame = still.clone();
        frame.time_ns = n * 33_000_000;
        assert!(finder.find(&frame, &PersonCut::default(), 0));
    }
    let known = finder.room.against(&finder.now.0, View::whole((640, 360))).expect("a room");
    assert!(known[72 * WIDTH + 20][1] > 0.99, "the wall beside them is known");
}

#[test]
fn someone_who_comes_in_is_found_within_half_a_second() {
    let mut closer = Closer::default();
    closer.seen(Some(area(0.1, 0.3, 0.2, 0.7)), None, true, HD, 0);
    let asked: Vec<u64> = (1..=60).map(|i| i * 33_000_000).filter(|at| closer.whole_too(*at)).collect();
    assert_eq!(asked.len(), 3, "twice a second and not more: {asked:?}");
    closer.seen(Some(area(0.1, 0.3, 0.2, 0.7)), Some(area(0.1, 0.3, 0.8, 0.7)), true, HD, asked[0]);
    assert!(closer.view(HD).at.with(area(0.1, 0.3, 0.8, 0.7)) == closer.view(HD).at);
}

#[test]
fn a_mask_moved_to_another_view_stays_where_it_was_in_the_picture() {
    let whole = View::whole(HD);
    let close = View::around(area(0.4, 0.3, 0.2, 0.7), HD);
    // A ramp across and down is the same ramp seen from closer
    let ramp = |view: View| -> Plane { (0..view.grid.0 * view.grid.1).map(|i| {
        let (x, y) = ((i % view.grid.0) as f32 + 0.5, (i / view.grid.0) as f32 + 0.5);
        0.7 * (view.at.x + x / view.grid.0 as f32 * view.at.w) + 0.3 * (view.at.y + y / view.grid.1 as f32 * view.at.h)
    }).collect() };
    let off = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(off(&moved_to(&ramp(whole), whole, close), &ramp(close)) < 0.003);
    let back = moved_to(&ramp(close), close, whole);
    assert_eq!(back[0], 0.0, "nobody where it didn't look");
}

#[test]
fn a_person_seen_closer_is_where_they_were() {
    let frame = figure(1920, 1080, 0.0);
    let (mut close, mut whole) = (PersonFinder::default(), PersonFinder::default());
    for (finder, view) in [(&mut close, View::around(area(0.35, 0.2, 0.3, 0.8), HD)), (&mut whole, View::whole(HD))] {
        let small = seen_in(&(small_yuv(&frame, 480, 270).unwrap(), (480, 270)), view);
        finder.person = small[0].iter().map(|v| f32::from(u8::from(*v < 110))).collect();
        (finder.now, finder.view) = ((small, Vec::new()), Some(view));
        finder.fit(&PersonCut::default(), false);
        finder.sort_runs();
    }
    let (a, b) = (share(&close, &frame), share(&whole, &frame));
    let off = a.iter().zip(&b).filter(|(a, b)| a.abs_diff(**b) > 60).count();
    assert!(off < 1920 * 1080 / 500, "{off} pixels differ");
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
fn only_a_small_hole_with_person_all_around_it_is_filled_again() {
    const W: usize = 32;
    let first: Vec<f32> = (0..W * 24).map(|i| if i % W < 28 { 0.9 } else { 0.1 }).collect();
    // A highlight's hole, one that is too big for a highlight, and a bay that is open to the room
    let taken = [(4..8, 4..7), (4..18, 11..22), (22..28, 4..7)];
    let mut mask = first.clone();
    for (across, down) in taken.clone() {
        down.for_each(|y| mask[y * W..][across.clone()].fill(0.0));
    }
    let left = mask.clone();
    mended(&mut mask, &first, W);
    assert!((4..7).all(|y| mask[y * W + 4..y * W + 8].iter().all(|v| *v == 0.9)));
    assert!(mask[16 * W + 11] == 0.0 && (4..7).all(|y| mask[y * W + 22..y * W + 28].iter().all(|v| *v < 0.2)));
    assert!((0..W * 24).all(|i| mask[i] >= left[i] && (first[i] > 0.5 || mask[i] == first[i])), "nothing is taken and no room comes in");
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
fn a_finder_that_was_busy_with_another_picture_draws_the_same_edges_as_a_new_one() {
    let bits = |f: &PersonFinder| (f.person.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), f.edges.iter().flatten().map(|v| v.to_bits()).collect::<Vec<_>>(),
        f.colours.iter().flatten().flatten().map(|v| v.to_bits()).collect::<Vec<_>>());
    let fit = |finder: &mut PersonFinder, grid: (usize, usize), shift: f32, cut: &PersonCut, less: bool| {
        // Noise all over the scratch shows up wherever something is left of the picture before
        let now = small_yuv(&figure(grid.0 * 4, grid.1 * 4, shift), grid.0, grid.1).unwrap();
        finder.person = now[0].iter().enumerate().map(|(i, y)| if i % 97 == 0 { 0.6 } else { f32::from(u8::from(*y < 110)) }).collect();
        (finder.now, finder.view) = ((now, Vec::new()), Some(View { grid, at: Area::WHOLE }));
        finder.fit(cut, less);
    };
    let soft = PersonCut { soft: 0.5, pull_in: 1.5, ..PersonCut::default() };
    let mut used = PersonFinder::default();
    // Landscape and portrait have as many pixels, so the scratch keeps its size and what is in it
    for (grid, shift, cut, less) in [((256, 144), 0.1, soft, false), ((144, 256), -0.2, PersonCut::default(), false), ((144, 256), 0.0, soft, true), ((192, 192), 0.2, soft, false),
        ((256, 144), 0.0, PersonCut::default(), true), ((256, 144), 0.3, PersonCut { pull_in: 0.0, ..soft }, false)] {
        let mut fresh = PersonFinder::default();
        fit(&mut used, grid, shift, &cut, less);
        fit(&mut fresh, grid, shift, &cut, less);
        assert!(bits(&used) == bits(&fresh), "{grid:?}, less {less}");
    }
}

#[test]
fn nine_avx2_matches_plain_bit_for_bit() {
    for &(w, h) in &[(256usize, 144usize), (192, 192), (144, 256), (37, 29)] {
        let n = w * h;
        let a: Vec<f32> = (0..n).map(|i| ((i * 7919 + 13) % 251) as f32 / 255.0).collect();
        let b: Vec<f32> = (0..n).map(|i| ((i * 104_729 + 7) % 199) as f32 / 255.0).collect();
        for repeat in [true, false] {
            for with_b in [false, true] {
                let times = with_b.then_some(b.as_slice());
                let fast = nine(&a, times, w, 1.0 / 81.0, repeat);
                let plain = crate::image::scalar_switch::plain(|| nine(&a, times, w, 1.0 / 81.0, repeat));
                assert!(
                    fast.iter().zip(&plain).all(|(x, y)| x.to_bits() == y.to_bits()),
                    "mismatch for {w}x{h} repeat={repeat} with_b={with_b}"
                );
            }
        }
    }
}

#[test]
#[ignore = "a lab run: TELESCOPE_PERSON_CLIP is a file of I420 frames, 1920x1080 or what TELESCOPE_PERSON_SIZE says, TELESCOPE_PERSON_OUT takes their cutouts, or the frames laid over the one in TELESCOPE_PERSON_ROOM"]
fn a_clip_cut_out() {
    let clip = std::fs::read(std::env::var("TELESCOPE_PERSON_CLIP").unwrap()).unwrap();
    let (w, h) = std::env::var("TELESCOPE_PERSON_SIZE").map_or((1920, 1080), |s| s.split_once('x').map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap())).unwrap());
    let room = std::env::var("TELESCOPE_PERSON_ROOM").ok().map(|p| std::fs::read(p).unwrap());
    let (mut finder, mut out, mut took) = (PersonFinder::default(), Vec::new(), Vec::new());
    for (i, data) in clip.chunks_exact(PixelFormat::I420.size(w, h)).enumerate() {
        let mut frame = Frame::new(w, h, PixelFormat::I420, data.to_vec());
        frame.time_ns = i as u64 * 33_333_333;
        let start = std::time::Instant::now();
        assert!(finder.find(&frame, &PersonCut::default(), 0));
        let found = start.elapsed();
        match &room {
            None => out.extend(share(&finder, &frame)),
            Some(room) => {
                let (luma, chroma) = room.split_at(w as usize * h as usize);
                let (blue, red) = chroma.split_at(chroma.len() / 2);
                finder.lay_behind(&mut frame, &[luma, blue, red].map(Behind::Whole));
                out.extend(&frame.data[..]);
            }
        }
        took.push((found, start.elapsed() - found));
    }
    std::fs::write(std::env::var("TELESCOPE_PERSON_OUT").unwrap(), out).unwrap();
    took.sort();
    println!("finding and laying out, median: {:?}", took[took.len() / 2]);
}

/// A finder that has looked at the figure for a few pictures, with somebody everywhere in its last answer, and the seconds it ended at.
fn sure_of_everything(frame: &mut Frame) -> (PersonFinder, f32) {
    let mut finder = PersonFinder::default();
    for n in 0..4u64 {
        frame.time_ns = 1_000_000_000 + n * 33_333_333;
        finder.find(frame, &PersonCut::default(), 0);
    }
    let whole = View::whole((1920, 1080));
    (finder.view, finder.now.0) = (Some(whole), seen_in(finder.quarter.as_ref().unwrap(), whole));
    (finder.now.1, finder.sure) = (vec![1.0; PIXELS], vec![255; PIXELS]);
    finder.second.rest();
    (finder, 0.1)
}

/// What a second look says that lets the left half of the picture go.
fn left_half_goes(at: f32) -> Said {
    Said { at, nobody: false, gone: Some((0..480 * 270).map(|i| u8::from(i % 480 < 240)).collect()) }
}

#[test]
fn what_a_second_look_lets_go_of_leaves_the_last_answer_and_is_known_as_room() {
    let mut frame = figure(1920, 1080, 0.0);
    let (mut finder, at) = sure_of_everything(&mut frame);
    let (left, right) = (72 * WIDTH + 40, 72 * WIDTH + 200);
    finder.room.forget();
    finder.room.learn(&seen_in(finder.quarter.as_ref().unwrap(), View { grid: (480, 270), at: Area::WHOLE }), (480, 270), View::whole((1920, 1080)), &[1.0; PIXELS], &[0.0; PIXELS]);
    finder.second.has_said(left_half_goes(at));
    finder.let_go((1920, 1080));
    assert_eq!((finder.now.1[left], finder.sure[left], finder.now.1[right], finder.sure[right]), (0.0, 0, 1.0, 255));
    let known = finder.room.against(&finder.now.0, View::whole((1920, 1080))).unwrap();
    assert_eq!((known[left][1], known[right][1]), (1.0, 0.0));
}

#[test]
fn a_late_answer_only_counts_where_nothing_moved_since_and_for_the_same_picture() {
    let mut frame = figure(1920, 1080, 0.0);
    let (mut finder, at) = sure_of_everything(&mut frame);
    // It looked before the picture's first cells came to rest
    finder.second.has_said(left_half_goes(-1.0));
    finder.let_go((1920, 1080));
    assert!(finder.sure.iter().all(|s| *s == 255), "everything moved since");
    finder.second.has_said(left_half_goes(at));
    finder.let_go((1280, 720));
    assert!(finder.sure.iter().all(|s| *s == 255), "the camera's pictures have another size");
}

#[test]
fn nobody_is_shown_while_nobody_is_there_until_something_moves() {
    let mut frame = figure(1920, 1080, 0.0);
    let (mut finder, at) = sure_of_everything(&mut frame);
    finder.second.has_said(Said { at, nobody: true, gone: None });
    let shown = |finder: &mut PersonFinder, frame: &mut Frame, n: u64| {
        frame.time_ns = 1_000_000_000 + n * 33_333_333;
        finder.find(frame, &PersonCut::default(), 0);
        finder.now.1.iter().filter(|m| **m > 0.5).count()
    };
    assert_eq!([4, 5, 6].map(|n| shown(&mut finder, &mut frame, n)), [0; 3]);
    let mut moved = figure(1920, 1080, 0.1);
    assert!(shown(&mut finder, &mut moved, 7) > 1000, "at once");
}

#[test]
fn a_turn_the_second_look_backs_is_the_way_up_of_the_very_next_picture_and_starts_anew() {
    let mut frame = figure(1920, 1080, 0.0);
    let (mut finder, _) = sure_of_everything(&mut frame);
    finder.nobody = true;
    finder.way_up = WayUp { certain: 0.5, ready: true, ..WayUp::default() };
    finder.way_up.heard(2, 1.0, Some(Area::WHOLE), 0);
    finder.second.has_said_of_the_way(WaySaid { claimed: Some(2), agrees: true, certain: 1.0 });
    frame.time_ns = 1_133_333_333;
    finder.find(&frame, &PersonCut::default(), 0);
    assert_eq!((finder.way_up.way(), finder.nobody, finder.view), (2, false, Some(View::whole((1920, 1080)))));
    assert_eq!(finder.second.time(frame.time_ns, true), 0.0, "the second looks begin again with it");
}

#[test]
fn a_view_only_comes_closer_to_someone_who_is_surely_the_right_way_up() {
    let mut closer = Closer::default();
    let person = Some(area(0.4, 0.3, 0.2, 0.7));
    closer.seen(person, None, false, HD, 0);
    assert_eq!(closer.view(HD), View::whole(HD));
    closer.seen(person, None, true, HD, 1);
    let close = closer.view(HD);
    closer.seen(person, None, false, HD, 2);
    assert!(close != View::whole(HD) && closer.view(HD) == close, "and stays there");
}
