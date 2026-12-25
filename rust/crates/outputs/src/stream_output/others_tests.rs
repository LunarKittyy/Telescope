//! Several phones next to each other on a computer and a network that carry so much, with a clock of their own.

use super::pace::Level;
use super::*;
use telescope_core::event::Event;
use telescope_core::stats::{Route, Snapshot, SourceSeries, SourceSnapshot};
use telescope_core::testing::FakeHost;

const S: u64 = 1_000_000_000;
const SIZES: [(u32, u32); 4] = [(1920, 1080), (1280, 720), (960, 540), (640, 360)];
const FULL: Level = Level { size: (1920, 1080), fps: 30 };
const LOWEST: Level = Level { size: (640, 360), fps: 15 };

struct Room {
    p: StreamOutputPlugin,
    host: FakeHost,
    /// Each phone's id, what it is sent, whether an app reads its camera and how many pictures of 30 it makes.
    phones: Vec<(&'static str, Level, Option<bool>, f64)>,
    /// How many phones at 1080p30 the computer and the network carry.
    computer: f64,
    network: f64,
    route: Route,
    now: u64,
    read: usize,
    /// (second, phone, what it was sent)
    changes: Vec<(u64, &'static str, Level)>,
}

impl Room {
    /// Phones a, b, ... with an app on the first one's camera, which the panels show.
    fn of(count: usize) -> Room {
        let list: Vec<Value> = SIZES.iter().map(|(w, h)| json!({"width": w, "height": h})).collect();
        let state = json!({"codec": "h264", "codecs": ["h264"], "stream_width": 1920, "stream_height": 1080, "cameras": [{"id": "0", "current": true, "maxFps": 60, "supportedSizes": list, "h264Sizes": list}]});
        let mut host = FakeHost::new();
        (host.focused, host.phone_state) = (Some("a".into()), Some(state.clone()));
        let mut p = StreamOutputPlugin::new(true);
        p.set_config(&json!({"resolution": "1920 x 1080", "fps": 30})).unwrap();
        p.on_stream_start(&mut host, &StreamInfo { source_id: "a".into(), url: "url".into(), session: 1 });
        p.on_phone_state(&mut host, &state);
        host.calls.clear();
        let phones = ["a", "b", "c", "d"][..count].iter().map(|id| (*id, FULL, Some(*id == "a"), 30.0)).collect();
        Room { p, host, phones, computer: 9.0, network: 9.0, route: Route::Network, now: S, read: 0, changes: Vec::new() }
    }

    fn at(&self, id: &str) -> Level {
        self.phones.iter().find(|p| p.0 == id).unwrap().1
    }

    fn second(&mut self) {
        self.now += S;
        let asked: f64 = self.phones.iter().map(|p| p.1.cost()).sum::<f64>() / FULL.cost();
        let (arrives, load) = ((self.network / asked).min(1.0), asked / self.computer);
        let sources = self.phones.iter().enumerate().map(|(i, (id, level, read, makes))| {
            let received = (level.fps as f64 * arrives).min(*makes);
            let got = (received / load.max(1.0)) as f32;
            let busy = if load > 1.0 { 1.0 } else { level.cost() / FULL.cost() / self.computer };
            let series = SourceSeries { received_fps: vec![received as f32; 5], decoded_fps: vec![got; 5], delivered_fps: vec![if *read == Some(false) { 1.0 } else { got }; 5], decoder_busy: vec![busy as f32; 5], ..Default::default() };
            let mut source = SourceSnapshot { source_id: id.to_string(), slot: i as u32, target_fps: level.fps, camera_read: *read, series, ..Default::default() };
            source.link.route = self.route;
            source
        }).collect();
        self.p.on_stats(&mut self.host, &Snapshot { sources, ..Default::default() }, self.now);
        self.hear();
    }

    /// The phones do what they were asked.
    fn hear(&mut self) {
        for call in self.host.calls.split_off(self.read) {
            if let Some(id) = call.strip_prefix("request_phone_state Some(\"").and_then(|c| c.strip_suffix("\")")) {
                let makes = self.phones.iter().find(|p| p.0 == id).unwrap().3;
                self.p.on_event(&mut self.host, &Event::PhonePolled { source_id: id.into(), session: 1, shown: false, state: json!({"camera_fps": makes}) });
            }
            let Some((id, body)) = call.strip_prefix("phone_control Some(\"").and_then(|c| c.split_once("\") ")) else { continue };
            let body: Value = serde_json::from_str(body).unwrap();
            let phone = self.phones.iter_mut().find(|p| p.0 == id).unwrap();
            let before = phone.1;
            match body["action"].as_str() {
                Some("resolution") => phone.1.size = (body["width"].as_u64().unwrap() as u32, body["height"].as_u64().unwrap() as u32),
                Some("fps_target") => phone.1.fps = body["value"].as_u64().unwrap() as u32,
                _ => {}
            }
            if phone.1 != before {
                match self.changes.last_mut().filter(|c| c.0 == self.now / S && c.1 == phone.0) {
                    Some(same) => same.2 = phone.1,
                    None => self.changes.push((self.now / S, phone.0, phone.1)),
                }
            }
        }
        self.read = self.host.calls.len();
    }

    fn run(&mut self, seconds: u64) {
        (0..seconds).for_each(|_| self.second());
    }

    /// The phones said to be lighter for the main one's sake.
    fn told(&self) -> Vec<&str> {
        let mut told = std::collections::BTreeSet::new();
        for e in &self.host.events {
            if let Event::CameraSizeTrimmed { source_id, trimmed, for_main, .. } = e {
                if *trimmed && *for_main { told.insert(source_id.as_str()); } else { told.remove(source_id.as_str()); }
            }
        }
        told.into_iter().collect()
    }
}

#[test]
fn a_computer_that_carries_two_of_four_keeps_the_main_camera_as_it_is() {
    let mut room = Room::of(4);
    room.computer = 2.0;
    room.run(45);
    assert_eq!(room.at("a"), FULL);
    assert!(room.changes.iter().all(|c| c.1 != "a" && c.2 == LOWEST), "{:?}", room.changes);
    assert!(room.changes.last().unwrap().0 < 40, "{:?}", room.changes);
    assert!(room.changes.windows(2).all(|w| w[0].0 < w[1].0), "never two at once: {:?}", room.changes);
    assert_eq!(room.told().len(), room.changes.len());
    assert!(!room.host.events.iter().any(|e| matches!(e, Event::StreamSizeTrimmed { trimmed: true, .. })));
}

#[test]
fn a_network_that_is_too_full_makes_the_others_lighter_and_never_the_main_one() {
    let mut room = Room::of(4);
    room.network = 0.5;
    room.run(300);
    assert!(room.changes.iter().all(|c| c.1 != "a"), "{:?}", room.changes);
    assert!(["b", "c", "d"].iter().all(|id| room.at(id) == LOWEST), "{:?}", room.changes);
    // Over the cable the network isn't it, and one phone alone is left to its banner
    let mut cable = Room::of(4);
    (cable.network, cable.route) = (0.5, Route::Usb);
    cable.run(120);
    let mut alone = Room::of(1);
    alone.network = 0.5;
    alone.run(120);
    assert!(cable.changes.is_empty() && alone.changes.is_empty());
}

#[test]
fn a_phone_in_the_dark_makes_fewer_pictures_and_that_is_not_the_network() {
    let mut room = Room::of(3);
    room.phones.iter_mut().for_each(|p| p.3 = 20.0);
    room.run(120);
    assert_eq!(room.changes, []);
}

#[test]
fn the_main_one_comes_last_and_only_for_the_computer() {
    let mut room = Room::of(3);
    room.computer = 1.35;
    room.run(45);
    assert!(room.changes.iter().all(|c| c.1 != "a"), "the others were enough: {:?}", room.changes);
    room.computer = 0.6;
    room.run(90);
    assert_eq!((room.at("b"), room.at("c")), (LOWEST, LOWEST));
    assert!(room.at("a").size.1 < 1080, "{:?}", room.changes);
    let first = room.changes.iter().position(|c| c.1 == "a").unwrap();
    assert!(first >= 2, "{:?}", room.changes);
    assert!(room.host.events.iter().any(|e| matches!(e, Event::StreamSizeTrimmed { trimmed: true, slow: true, .. })));
}

#[test]
fn they_come_back_one_by_one_when_there_is_room_and_dont_swing() {
    let mut room = Room::of(4);
    room.computer = 2.0;
    room.run(60);
    room.computer = 9.0;
    room.run(180);
    assert!(room.phones.iter().all(|p| p.1 == FULL), "{:?}", room.changes);
    assert!(room.told().is_empty());
    // Ten minutes of a load that comes and goes every half minute
    let before = room.changes.len();
    for i in 0..20 {
        room.computer = if i % 2 == 0 { 1.5 } else { 9.0 };
        room.run(30);
    }
    let changes = &room.changes[before..];
    assert!(changes.len() <= 30 && changes.iter().all(|c| c.1 != "a"), "{}: {changes:?}", changes.len());
}

#[test]
fn a_network_that_stays_full_is_tried_less_and_less() {
    let mut room = Room::of(3);
    room.network = 1.5;
    room.run(60);
    let before = room.changes.len();
    room.run(3600);
    assert!(room.changes.len() - before <= 14, "{:?}", room.changes);
}

#[test]
fn a_phone_that_takes_a_photo_waits_and_a_hold_brings_every_pick_back() {
    let mut room = Room::of(3);
    (room.host.still_busy, room.host.still_only_for) = (true, Some("c".into()));
    room.computer = 1.2;
    room.run(60);
    assert_eq!((room.at("c"), room.at("b")), (FULL, LOWEST));
    room.host.still_busy = false;
    room.run(2);
    assert_eq!(room.at("c"), LOWEST);
    room.p.on_event(&mut room.host, &Event::StreamSizeHeld { on: true });
    room.run(5);
    assert!(room.phones.iter().all(|p| p.1 == FULL), "{:?}", room.changes);
    room.run(60);
    assert!(room.phones.iter().all(|p| p.1 == FULL), "held: {:?}", room.changes);
}

#[test]
fn small_tiles_go_to_the_size_they_need_before_anything_is_lost() {
    let mut room = Room::of(3);
    let shares = [("a".to_string(), 1.0), ("b".to_string(), 0.3), ("c".to_string(), 0.5)].into();
    room.p.on_event(&mut room.host, &Event::PicturesUsed { owner: "composite".into(), into: "a".into(), shares });
    room.computer = 2.0;
    room.run(45);
    assert_eq!((room.at("a"), room.at("b"), room.at("c")), (FULL, Level { size: (640, 360), fps: 30 }, Level { size: (960, 540), fps: 30 }));
}

#[test]
fn four_alike_in_a_grid_each_go_to_what_their_tile_needs() {
    let mut room = Room::of(4);
    let shares = ["a", "b", "c", "d"].map(|id| (id.to_string(), 0.5)).into();
    room.p.on_event(&mut room.host, &Event::PicturesUsed { owner: "composite".into(), into: "a".into(), shares });
    room.phones[0].2 = Some(true);
    room.computer = 2.4;
    room.run(45);
    assert_eq!(room.changes.iter().map(|c| c.2).collect::<Vec<_>>(), [Level { size: (960, 540), fps: 30 }; 3], "{:?}", room.changes);
}

#[test]
fn the_camera_an_app_moves_to_gets_its_size_back_and_the_other_one_pays_for_it() {
    let mut room = Room::of(3);
    room.computer = 1.4;
    room.run(35);
    assert_eq!((room.at("b"), room.at("c")), (LOWEST, LOWEST));
    room.changes.clear();
    // A look at another scene for a moment changes nothing
    room.phones[1].2 = Some(true);
    room.run(2);
    room.phones[1].2 = Some(false);
    room.run(2);
    assert_eq!(room.changes, []);
    (room.phones[0].2, room.phones[1].2) = (Some(false), Some(true));
    room.run(23);
    assert!(room.at("b") == FULL && room.at("a").size.1 <= 540, "{:?}", room.changes);
    assert!(room.changes.len() <= 3, "{:?}", room.changes);
}

#[test]
fn a_phone_that_joins_while_others_are_lighter_starts_low_and_one_that_goes_makes_room() {
    let mut room = Room::of(4);
    let d = room.phones.pop().unwrap();
    room.computer = 1.5;
    room.run(60);
    room.phones.push(d);
    room.run(3);
    assert_eq!((room.at("d"), room.at("a")), (LOWEST, FULL));
    room.changes.clear();
    room.phones.remove(1);
    room.run(3);
    assert!(room.changes.iter().all(|c| c.1 != "a"), "{:?}", room.changes);
}

#[test]
fn the_panels_moving_on_resize_no_phone_and_the_pick_stays_saved() {
    let mut room = Room::of(3);
    room.computer = 1.5;
    room.run(35);
    room.changes.clear();
    let info = |id: &str| StreamInfo { source_id: id.into(), url: "url".into(), session: 1 };
    let mut state = room.host.phone_state.clone().unwrap();
    room.p.on_focus_lost(&mut room.host);
    room.p.set_config(&json!({"resolution": "1920 x 1080", "fps": 30})).unwrap();
    room.host.focused = Some("b".into());
    room.p.on_event(&mut room.host, &Event::DeviceChanged { source_id: "b".into() });
    room.p.on_focus_gained(&mut room.host, &info("b"));
    (state["stream_width"], state["stream_height"]) = (json!(640), json!(360));
    room.p.on_phone_state(&mut room.host, &state);
    room.p.on_event(&mut room.host, &Event::TimerFired { owner: NAME.into(), token: T_INITIAL.into() });
    room.run(10);
    assert_eq!((room.changes.clone(), room.at("b")), (vec![], LOWEST));
    assert_eq!((room.p.get_config()["resolution"].clone(), room.p.get_config()["fps"].clone()), (json!("1920 x 1080"), json!(30)));
    // A pick there gets its turn, and nobody else moves for it
    pick_1080(&mut room);
    room.hear();
    assert_eq!((room.at("b"), room.at("c")), (FULL, LOWEST));
}

fn pick_1080(room: &mut Room) {
    room.p.on_ui(&mut room.host, &UiEvent { ui: "card".into(), callback: "res-picked".into(), args: vec![json!(0)] });
}

/// Phones whose lens has 60 and 120 fps only in its slow motion mode, at 720p, each running at `fps` in it.
fn in_slow_motion(fps: u32) -> Room {
    let mut room = Room::of(3);
    let mut state = room.host.phone_state.clone().unwrap();
    (state["cameras"][0]["maxFps"], state["cameras"][0]["overdrive"]) = (json!(30), json!([{"width": 1280, "height": 720, "rates": [60, 120]}, {"width": 960, "height": 540, "rates": [60]}]));
    (state["overdrive"], state["stream_width"], state["stream_height"]) = (json!(true), json!(1280), json!(720));
    room.host.phone_state = Some(state.clone());
    room.host.share("setup", "overdrive", Some(json!(true))).unwrap();
    room.p.set_config(&json!({"resolution": "1280 x 720", "fps": fps, "overdrive": true})).unwrap();
    room.p.stream = None;
    room.p.on_event(&mut room.host, &Event::SharedChanged { key: OVERDRIVE.into() });
    room.p.on_stream_start(&mut room.host, &StreamInfo { source_id: "a".into(), url: "url".into(), session: 1 });
    room.p.forget_sizes();
    room.p.on_phone_state(&mut room.host, &state);
    room.phones.iter_mut().for_each(|p| (p.1, p.3) = (Level { size: (1280, 720), fps }, fps as f64));
    room.host.calls.clear();
    room.read = 0;
    room
}

#[test]
fn a_phone_in_slow_motion_is_only_asked_for_what_it_has_there() {
    for (picked, sizes) in [(120, vec![(1280, 720)]), (60, vec![(1280, 720), (960, 540)])] {
        let mut room = in_slow_motion(picked);
        assert_eq!(room.p.fps(), picked);
        room.computer = 0.2;
        room.run(200);
        for id in ["a", "b", "c"] {
            assert!(room.changes.iter().any(|c| c.1 == id), "{id} wasn't made lighter: {:?}", room.changes);
        }
        let fast = |l: &Level| l.fps <= 30 || l.size == (1280, 720) || l.fps == 60;
        assert!(room.changes.iter().all(|c| sizes.contains(&c.2.size) && fast(&c.2)), "{picked}: {:?}", room.changes);
        room.computer = 9.0;
        room.run(900);
        assert!(room.phones.iter().all(|p| p.1 == Level { size: (1280, 720), fps: picked }), "{:?}", room.changes);
    }
}

#[test]
fn switching_overdrive_off_takes_every_camera_out_of_slow_motion() {
    let mut room = in_slow_motion(120);
    room.host.phone_state.as_mut().unwrap()["phone_fps"] = json!(120);
    room.host.background = ["b", "c"].map(|id| telescope_core::host::BackgroundStream { source_id: id.into(), name: id.into(), session: 1 }).into();
    room.run(3);
    room.host.calls.clear();
    room.read = 0;
    room.host.share("setup", "overdrive", None).unwrap();
    room.p.on_event(&mut room.host, &Event::SharedChanged { key: OVERDRIVE.into() });
    for id in ["b", "c"] {
        assert!(room.host.calls.iter().any(|c| c.starts_with(&format!("phone_control Some(\"{id}\")")) && c.contains("\"overdrive\"") && c.contains("\"value\":0")), "{id}: {:?}", room.host.calls);
    }
    room.hear();
    let state = room.host.phone_state.as_mut().unwrap();
    (state["overdrive"], state["phone_fps"]) = (json!(false), json!(30));
    room.run(30);
    assert!(room.phones.iter().all(|p| p.1.fps == 30), "{:?}", room.changes);
}

#[test]
fn the_camera_a_layout_is_drawn_into_keeps_its_rate() {
    let mut room = Room::of(3);
    // It has no tile of its own, and the picture is drawn once for each of its frames
    let shares = [("b".to_string(), 1.0), ("c".to_string(), 0.5)].into();
    room.p.on_event(&mut room.host, &Event::PicturesUsed { owner: "composite".into(), into: "a".into(), shares });
    room.computer = 1.6;
    room.run(60);
    assert_eq!((room.at("a"), room.at("b")), (Level { size: (640, 360), fps: 30 }, FULL), "{:?}", room.changes);
}

#[test]
fn the_last_camera_gets_its_pick_back_once_one_that_kept_its_own_is_gone() {
    let mut room = Room::of(2);
    room.p.on_event(&mut room.host, &Event::CameraPickHeld { source_id: "b".into(), pick: PICK_SIZE.into(), on: true });
    room.computer = 1.2;
    room.run(60);
    assert!(room.at("a") != FULL && room.at("b") == FULL, "{:?}", room.changes);
    room.phones.pop();
    room.computer = 9.0;
    room.run(300);
    assert_eq!(room.at("a"), FULL, "{:?}", room.changes);
}

#[test]
fn a_camera_behind_the_panels_keeps_its_pick_while_that_is_asked_for() {
    let mut room = Room::of(3);
    room.computer = 1.4;
    room.run(35);
    assert_eq!((room.at("b"), room.at("c"), room.told()), (LOWEST, LOWEST, vec!["b", "c"]));
    let hold = |on: bool| Event::CameraPickHeld { source_id: "b".into(), pick: PICK_SIZE.into(), on };
    room.p.on_event(&mut room.host, &hold(true));
    room.run(3);
    assert_eq!((room.at("b"), room.at("c"), room.told()), (FULL, LOWEST, vec!["c"]));
    room.run(120);
    assert_eq!(room.at("b"), FULL, "{:?}", room.changes);
    room.p.on_event(&mut room.host, &hold(false));
    room.run(60);
    assert_eq!(room.at("b"), LOWEST);
}
