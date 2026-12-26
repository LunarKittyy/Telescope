use super::*;

/// A phone's stream at 30 pictures a second that has everything it needs.
fn work(id: &str) -> Work {
    Work { source_id: id.into(), seconds: 60, target_fps: 30.0, arrived_fps: 30.0, mbps: 8.0, decoder: 0.1, steps: 0.2, camera: 0.05, phone: Some(PhoneSide { made_fps: Some(30.0), ..PhoneSide::default() }), ..Work::default() }
}

fn on_wifi(id: &str, speed: f32, mbps: f32) -> Work {
    Work { mbps, network: true, phone: Some(PhoneSide { wifi_mbps: Some(speed), wifi_band: Some("5".into()), made_fps: Some(30.0), lowered_fps: None }), ..work(id) }
}

/// The load after this many seconds of the same work.
fn after(meter: &mut Meter, seconds: usize, works: &[Work]) -> Load {
    (0..seconds).map(|_| meter.next(works, AppWork::default())).last().flatten().expect("a load")
}

fn part(load: &Load, part: Part) -> Option<u32> {
    load.parts.iter().find(|p| p.part == part).map(|p| p.percent)
}

#[test]
fn nothing_is_said_before_a_stream_has_settled_or_after_the_last_one_ended() {
    let mut m = Meter::default();
    assert_eq!(m.next(&[], AppWork::default()), None);
    assert_eq!(m.next(&[Work { seconds: 1, ..work("a") }], AppWork::default()), None);
    assert!(m.next(&[work("a")], AppWork::default()).is_some());
    assert_eq!(m.next(&[], AppWork::default()), None);
}

#[test]
fn the_fullest_part_is_the_load() {
    let load = after(&mut Meter::default(), 5, &[on_wifi("a", 100.0, 30.0)]);
    assert_eq!((load.percent, load.limit), (60, Part::Connection), "30 of the 50 a link of 100 carries: {load:?}");
    assert_eq!(part(&load, Part::Processor), Some(20));
    let parts: Vec<u32> = load.parts.iter().map(|p| p.percent).collect();
    assert!(parts.is_sorted_by(|a, b| a >= b));
}

#[test]
fn what_cannot_be_measured_is_left_out() {
    let load = after(&mut Meter::default(), 5, &[work("a")]);
    assert_eq!(load.parts.iter().map(|p| p.part).collect::<Vec<_>>(), [Part::Processor], "no Wi-Fi speed, no card and no memory reading");
}

#[test]
fn phones_on_one_wifi_share_it_and_other_bands_have_their_own() {
    let both = after(&mut Meter::default(), 5, &[on_wifi("a", 100.0, 10.0), on_wifi("b", 50.0, 10.0)]);
    assert_eq!(part(&both, Part::Connection), Some(60));
    let mut other = on_wifi("b", 50.0, 10.0);
    other.phone.as_mut().unwrap().wifi_band = Some("2.4".into());
    let apart = after(&mut Meter::default(), 5, &[on_wifi("a", 100.0, 10.0), other]);
    assert_eq!(part(&apart, Part::Connection), Some(40));
}

#[test]
fn a_thread_with_no_time_left_is_full_but_only_missing_pictures_pass_100() {
    let mut full = work("a");
    full.steps = 1.4;
    assert_eq!(after(&mut Meter::default(), 5, &[full.clone()]).percent, 100);
    full.shed_fps = 10.0;
    let load = after(&mut Meter::default(), 20, &[full]);
    assert!((147..=150).contains(&load.percent) && load.limit == Part::Processor, "two of three pictures made it: {load:?}");
}

#[test]
fn a_thread_that_waits_for_the_card_fills_the_card() {
    let load = after(&mut Meter::default(), 5, &[Work { steps: 0.7, on_card: 0.8, ..work("a") }]);
    assert_eq!((load.percent, load.limit), (70, Part::Card));
}

#[test]
fn a_big_picture_needs_room_too() {
    let load = after(&mut Meter::default(), 5, &[Work { biggest_mbit: 2.0, ..on_wifi("a", 100.0, 8.0) }]);
    assert_eq!((load.percent, load.limit), (60, Part::Connection), "2 of the 3.3 megabits that get through in the time of two pictures");
}

#[test]
fn a_dark_room_is_not_a_slow_connection() {
    let mut dark = work("a");
    dark.arrived_fps = 15.0;
    dark.phone.as_mut().unwrap().made_fps = Some(15.0);
    assert!(after(&mut Meter::default(), 10, &[dark.clone()]).percent < 50);
    // The pictures get fewer first and the phone says why at its next answer
    let mut m = Meter::default();
    after(&mut m, 10, &[Work { phone_fresh: true, ..work("a") }]);
    assert!(after(&mut m, 14, &[Work { arrived_fps: 15.0, ..work("a") }]).percent < 50);
    dark.phone_fresh = true;
    assert!(after(&mut m, 1, &[dark]).percent < 50);
}

#[test]
fn a_connection_that_loses_pictures_is_over_100_and_remembered() {
    let mut m = Meter::default();
    let slow = Work { arrived_fps: 20.0, mbps: 20.0, phone_fresh: true, ..on_wifi("a", 100.0, 20.0) };
    let load = after(&mut m, 20, &[slow]);
    assert!((147..=150).contains(&load.percent) && load.limit == Part::Connection, "{load:?}");
    // Lighter video gets through, close to what turned out to be the limit rather than to half the link
    let load = after(&mut m, 25, &[on_wifi("a", 100.0, 16.0)]);
    assert!((60..=85).contains(&load.percent), "{load:?}");
}

#[test]
fn one_hitch_says_nothing() {
    let mut m = Meter::default();
    after(&mut m, 5, &[work("a")]);
    assert!(after(&mut m, 1, &[Work { shed_fps: 9.0, paused: 0.3, ..work("a") }]).percent < 100);
    assert!(after(&mut m, 5, &[work("a")]).percent < 100);
}

#[test]
fn it_rises_fast_falls_slowly_and_stands_still_in_between() {
    let mut m = Meter::default();
    let at = |steps: f32| Work { steps, ..work("a") };
    after(&mut m, 10, &[at(0.2)]);
    let up: Vec<u32> = (0..12).map(|_| after(&mut m, 1, &[at(0.9)]).percent).collect();
    assert!(up[7] >= 80, "{up:?}");
    let down = after(&mut m, 8, &[at(0.2)]).percent;
    assert!((40..88).contains(&down), "{down}");
    after(&mut m, 60, &[at(0.4)]);
    let still: std::collections::BTreeSet<u32> = (0..40).map(|i| after(&mut m, 1, &[at(if i % 2 == 0 { 0.39 } else { 0.415 })]).percent).collect();
    assert_eq!(still.len(), 1, "{still:?}");
}

#[test]
fn memory_counts_what_telescope_has_against_what_it_could_get() {
    let mut m = Meter::default();
    let load = (0..5).map(|_| m.next(&[work("a")], AppWork { processor: None, memory_mb: Some(200.0), memory_available_mb: Some(50.0) })).last().flatten().unwrap();
    assert_eq!((load.percent, load.limit), (80, Part::Memory));
}

#[test]
fn a_phone_that_is_away_has_no_load() {
    let mut m = Meter::default();
    let gone = Work { away: true, arrived_fps: 0.0, paused: 1.0, ..work("b") };
    after(&mut m, 5, &[work("a"), work("b")]);
    let load = after(&mut m, 10, &[work("a"), gone.clone()]);
    assert_eq!((load.percent, part(&load, Part::Connection)), (20, None), "{load:?}");
    assert_eq!(m.next(&[gone], AppWork::default()), None);
}
