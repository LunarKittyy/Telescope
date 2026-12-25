use super::*;
use crate::person_cut::Area;

const SIZE: (usize, usize) = (480, 270);
const CELLS: usize = WIDTH * HEIGHT;

fn plain(level: u8) -> [Vec<u8>; 3] {
    [vec![level; SIZE.0 * SIZE.1], vec![128; SIZE.0 * SIZE.1], vec![128; SIZE.0 * SIZE.1]]
}

fn seen(level: u8) -> [Vec<u8>; 3] {
    [vec![level; CELLS], vec![128; CELLS], vec![128; CELLS]]
}

/// Someone in the left half of the picture.
fn someone() -> Vec<f32> {
    (0..CELLS).map(|i| f32::from(u8::from(i % WIDTH < WIDTH / 2))).collect()
}

const LEFT: usize = 72 * WIDTH + 40;
const RIGHT: usize = 72 * WIDTH + 200;

#[test]
fn a_room_is_known_after_a_few_pictures_and_only_where_nobody_is() {
    let (mut room, view) = (Room::default(), View::whole((1920, 1080)));
    assert!(room.against(&seen(100), view).is_none());
    for n in 1..=6 {
        room.learn(&plain(100), SIZE, view, &someone(), &[0.0; CELLS]);
        assert_eq!(room.against(&seen(100), view).unwrap()[RIGHT], [0.0, f32::from(u8::from(n == 6))], "after {n}");
    }
    let other = room.against(&seen(120), view).unwrap();
    assert_eq!(other[LEFT], [0.0, 0.0], "nobody saw what's behind them");
    assert!((other[RIGHT][0] - 20.0 * 8.0 / 255.0).abs() < 1e-3 && other[RIGHT][1] == 1.0, "{:?}", other[RIGHT]);
}

#[test]
fn what_moves_is_not_learnt() {
    let (mut room, view) = (Room::default(), View::whole((1920, 1080)));
    (0..20).for_each(|_| room.learn(&plain(100), SIZE, view, &[0.0; CELLS], &[40.0; CELLS]));
    assert_eq!(room.against(&seen(100), view).unwrap()[RIGHT], [0.0, 0.0]);
}

#[test]
fn a_light_that_changes_changes_what_is_behind_the_person_too_and_another_room_is_learnt_anew() {
    let (mut room, view) = (Room::default(), View::whole((1920, 1080)));
    (0..20).for_each(|_| room.learn(&plain(100), SIZE, view, &[0.0; CELLS], &[0.0; CELLS]));
    (0..12).for_each(|_| room.learn(&plain(110), SIZE, view, &someone(), &[0.0; CELLS]));
    let dimmed = room.against(&seen(110), view).unwrap();
    assert!(dimmed[LEFT][0] < 0.15 && dimmed[LEFT][1] == 1.0, "{:?}", dimmed[LEFT]);
    // Stripes where it was plain: not a matter of the light
    let mut striped = plain(100);
    striped[0].iter_mut().enumerate().for_each(|(i, v)| *v = if (i % SIZE.0 / 20).is_multiple_of(2) { 40 } else { 200 });
    room.learn(&striped, SIZE, view, &someone(), &[0.0; CELLS]);
    assert!(room.against(&seen(110), view).unwrap().iter().all(|cell| cell[1] == 0.0));
}

#[test]
fn only_what_the_view_shows_is_learnt() {
    let view = View { grid: (192, 192), at: Area { x: 0.5, y: 0.0, w: 0.5, h: 0.9 } };
    let mut room = Room::default();
    (0..8).for_each(|_| room.learn(&plain(100), SIZE, view, &[0.0; 192 * 192], &[0.0; 192 * 192]));
    let known = room.against(&seen(100), View::whole((1920, 1080))).unwrap();
    assert_eq!((known[LEFT][1], known[RIGHT][1], known[140 * WIDTH + 200][1]), (0.0, 1.0, 0.0));
}

#[test]
fn a_room_is_kept_at_a_quarter_or_less_of_the_picture() {
    assert_eq!([(1920, 1080), (1280, 720), (3840, 2160), (1080, 1920)].map(room_size), [(480, 270), (320, 180), (480, 270), (270, 480)]);
}
