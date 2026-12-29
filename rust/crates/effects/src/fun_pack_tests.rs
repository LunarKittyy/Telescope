use super::*;
use telescope_core::frame::{FrameStage, PixelFormat};
use telescope_core::media::{Media, StagedStep};
use telescope_core::testing::FakeHost;

const W: usize = 160;
const H: usize = 90;

fn room() -> Rgb {
    let mut r = Rgb::new(W, H);
    for y in 0..H {
        for x in 0..W {
            r.set(x, y, [70, (60.0 + 40.0 * y as f32 / (H - 1) as f32) as u8, (40.0 + 80.0 * x as f32 / (W - 1) as f32) as u8]);
        }
    }
    r
}

fn with_person(room: &Rgb, x0: usize, x1: usize) -> Rgb {
    let mut f = room.clone();
    for y in 20..80 {
        for x in x0..x1 {
            f.set(x, y, [240, 220, 20]);
        }
    }
    f
}

fn frame_of(rgb: &Rgb) -> Frame {
    let mut f = Frame::new(rgb.w as u32, rgb.h as u32, PixelFormat::Rgba, vec![0; rgb.w * rgb.h * 4]);
    rgb.write_to(&mut f);
    f
}

struct Ctx(&'static str);

impl FrameContext for Ctx {
    fn source_id(&self) -> &str {
        self.0
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

struct Rig {
    plugin: FunPackPlugin,
    host: FakeHost,
}

impl Rig {
    /// A card with a phone paired and the saved settings loaded, as the window does at startup.
    fn new() -> Rig {
        let mut rig = Rig { plugin: FunPackPlugin::new(), host: FakeHost::new() };
        rig.host.focused = Some("phone".into());
        rig.plugin.setup(&mut rig.host);
        rig.event(Event::PhonesChanged { count: 1 });
        rig.plugin.set_config(&json!({})).unwrap();
        rig.event(Event::PhonesChanged { count: 1 });
        rig
    }

    fn event(&mut self, e: Event) {
        self.plugin.on_event(&mut self.host, &e);
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: callback.into(), args });
    }

    fn pick(&mut self, effect: &str) {
        let i = EFFECTS.iter().position(|(k, _)| *k == effect).unwrap();
        self.ui("effect-picked", vec![json!(i)]);
    }

    fn shown(&self, key: &str) -> Value {
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props card ")).filter_map(|j| serde_json::from_str::<Value>(j).ok())
            .find_map(|v| v.get(key).cloned()).unwrap_or(Value::Null)
    }

    fn calls(&self, what: &str) -> usize {
        self.host.calls.iter().filter(|c| *c == what).count()
    }

    /// What this camera's effect works with.
    fn look_of(&self, source: &str) -> Arc<Look> {
        lock(&self.plugin.cameras.of(source).state).look.clone()
    }

    fn look(&self) -> Arc<Look> {
        self.look_of("phone")
    }

    /// The panels move to another camera with these settings, in the order the window does it: the settings come while the stream shown is still the one they leave.
    fn select(&mut self, source: &str, settings: Value) {
        self.host.picked = Some(source.into());
        self.plugin.set_config(&json!({})).unwrap();
        self.plugin.set_config(&settings).unwrap();
        self.plugin.on_profile_applied(&mut self.host);
        self.host.focused = Some(source.into());
        self.event(Event::DeviceChanged { source_id: source.into() });
    }

    /// The step of the camera the panels show, as a stream keeps it.
    fn step(&mut self) -> Box<dyn CpuStep> {
        let Some(FrameStep::Cpu(step) | FrameStep::Either(_, step)) = self.plugin.frame_step() else { panic!("a step") };
        step
    }

    /// What the shown stream's step does with a frame, and what the plugin hears about it after.
    fn stream(&mut self, source: &'static str, rgb: &Rgb) -> Rgb {
        self.frame(source, frame_of(rgb))
    }

    /// The same with the picture as this view shows it.
    fn stream_at(&mut self, geometry: Geometry, rgb: &Rgb) -> Rgb {
        let mut f = frame_of(rgb);
        f.geometry = Some(Box::new(geometry));
        self.frame("phone", f)
    }

    fn frame(&mut self, source: &'static str, mut f: Frame) -> Rgb {
        self.step().process(&mut f, &Ctx(source));
        for (token, data) in self.host.take_posted() {
            self.event(Event::Posted { owner: NAME.into(), token, data });
        }
        Rgb::from_frame(&f).unwrap()
    }

    fn count_down(&mut self, what: &str, ticks: usize) {
        self.ui(if what == "plate" { "plate-clicked" } else { "clone-clicked" }, vec![]);
        for _ in 0..ticks {
            self.event(Event::TimerFired { owner: NAME.into(), token: "tick".into() });
        }
    }

    fn take_room(&mut self, room: &Rgb) {
        self.count_down("plate", 3);
        self.stream("phone", room);
        assert!(self.look().plate.is_some());
    }
}

#[test]
fn off_by_default_with_nothing_on_the_stream() {
    let mut r = Rig::new();
    assert_eq!(r.plugin.get_config()["effect"], json!("off"));
    assert!(r.plugin.frame_step().is_none());
    assert!(!r.host.calls.iter().any(|c| c == "change_packets fun_pack true"));
}

#[test]
fn datamosh_puts_a_packet_step_on_and_takes_it_off() {
    let mut r = Rig::new();
    r.pick("mosh");
    assert_eq!(r.calls("change_packets fun_pack true"), 1);
    let make = r.host.packets["fun_pack"].clone().expect("a packet step");
    // the step it makes takes packets: a parameter set goes straight through
    assert_eq!(make.make().step(&[0, 0, 0, 1, 0x67, 1, 2]), vec![vec![0, 0, 0, 1, 0x67, 1, 2]]);
    // it's all in the packets
    assert!(r.plugin.frame_step().is_none());
    r.pick("vhs");
    assert_eq!(r.calls("change_packets fun_pack false"), 1);
    assert!(r.host.packets["fun_pack"].is_none());
}

#[test]
fn datamosh_on_heavy_says_why_and_changes_no_packets() {
    let mut r = Rig::new();
    r.host.packets_problem = "Needs Light".into();
    r.pick("mosh");
    assert_eq!(r.calls("change_packets fun_pack true"), 0);
    assert_eq!((r.shown("problem"), r.shown("show-clean")), (json!("Needs Light"), json!(false)));
    r.host.packets_problem = String::new();
    r.event(Event::StreamTransportChanged);
    assert_eq!(r.calls("change_packets fun_pack true"), 1);
    assert_eq!(r.shown("problem"), json!(""));
}

#[test]
fn clean_up_lets_a_keyframe_through() {
    let mut r = Rig::new();
    let before = r.host.calls.len();
    r.pick("mosh");
    r.ui("clean-clicked", vec![]);
    let calls: Vec<&String> = r.host.calls[before..].iter().filter(|c| c.starts_with("change_packets")).collect();
    // off and on again, which asks the phone for a keyframe
    assert_eq!(calls, ["change_packets fun_pack true", "change_packets fun_pack false", "change_packets fun_pack true"]);
}

#[test]
fn shutting_down_lets_go_of_the_packets() {
    let mut r = Rig::new();
    r.pick("mosh");
    r.plugin.shutdown(&mut r.host);
    assert_eq!(r.calls("change_packets fun_pack false"), 1);
}

#[test]
fn the_empty_room_and_a_clone_are_taken_from_the_next_frame() {
    let mut r = Rig::new();
    r.pick("clones");
    let room = room();
    r.ui("plate-clicked", vec![]);
    assert_eq!(r.shown("plate-text"), json!("Taking the empty room in 3…"));
    assert!(r.host.is_scheduled("tick"));
    for _ in 0..3 {
        r.event(Event::TimerFired { owner: NAME.into(), token: "tick".into() });
    }
    assert!(lock(&r.plugin.here().state).grab.is_some());
    r.stream("phone", &room);
    assert!(r.look().plate.is_some());
    assert_eq!(r.shown("plate-text"), json!("Take the empty room again"));
    r.count_down("clone", 3);
    r.stream("phone", &with_person(&room, 20, 50));
    assert_eq!(r.look().clones.as_ref().map(|c| c.count), Some(1));
    let out = r.stream("phone", &room);
    // the clone stands there now
    assert!((out.at(35, 50)[0] as i32 - room.at(35, 50)[0] as i32).abs() > 50);
    r.ui("clear-clicked", vec![]);
    assert!(r.look().clones.is_none());
}

#[test]
fn switching_camera_calls_off_taking_the_empty_room() {
    for ticks in [1, 3] {
        let mut r = Rig::new();
        r.pick("cloak");
        r.count_down("plate", ticks);
        r.select("other", json!({"effect": "cloak"}));
        for _ in 0..3 - ticks {
            r.event(Event::TimerFired { owner: NAME.into(), token: "tick".into() });
        }
        for source in ["phone", "other"] {
            r.stream(source, &room());
            assert!(r.look_of(source).plate.is_none(), "{ticks}");
        }
        assert_eq!(r.shown("plate-text"), json!("Take the empty room"));
    }
}

#[test]
fn a_room_taken_as_the_panels_moved_on_belongs_to_the_camera_it_was_taken_on() {
    let mut r = Rig::new();
    r.pick("cloak");
    r.count_down("plate", 3);
    let mut step = r.step();
    let mut f = frame_of(&room());
    step.process(&mut f, &Ctx("phone"));
    r.select("other", json!({"effect": "cloak"}));
    for (token, data) in r.host.take_posted() {
        r.event(Event::Posted { owner: NAME.into(), token, data });
    }
    assert!(r.look_of("other").plate.is_none() && r.look().plate.is_some());
    assert_eq!(r.shown("problem"), json!("Take the empty room first."));
}

#[test]
fn light_trails_start_again_after_the_pipeline_forgets_history() {
    let mut r = Rig::new();
    r.pick("light");
    let Some(FrameStep::Cpu(mut step)) = r.plugin.frame_step() else { panic!("a CPU step") };
    let dark = Rgb::new(W, H);
    let mut bright = Rgb::new(W, H);
    for y in 0..H {
        for x in 0..W {
            bright.set(x, y, [255, 255, 255]);
        }
    }
    let mut f = frame_of(&bright);
    step.process(&mut f, &Ctx("phone"));
    let mut held = frame_of(&dark);
    step.process(&mut held, &Ctx("phone"));
    assert_ne!(Rgb::from_frame(&held).unwrap(), dark, "the trail is still there");
    // the stream paused and came back to another scene
    step.forget_history("phone");
    let mut after = frame_of(&dark);
    step.process(&mut after, &Ctx("phone"));
    assert_eq!(Rgb::from_frame(&after).unwrap(), dark);
}

#[test]
fn a_clone_without_the_empty_room_or_vision_says_what_to_do() {
    let mut r = Rig::new();
    r.pick("clones");
    r.count_down("clone", 3);
    r.stream("phone", &room());
    assert!(r.look().clones.is_none());
    assert_eq!(r.shown("problem"), json!("Take the empty room first so you can be cut out."));
}

#[test]
fn off_and_datamosh_leave_frames_alone() {
    let frame = room();
    for effect in ["off", "mosh"] {
        assert_eq!(Runner::default().run(&frame, &Look { effect: effect.into(), ..Look::default() }, None), frame, "{effect}");
    }
    // Neither has a frame step, and one handed out earlier stops changing the shown stream too
    let mut r = Rig::new();
    r.pick("vhs");
    let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = r.plugin.frame_step() else { panic!("a CPU step") };
    for effect in ["off", "mosh"] {
        r.pick(effect);
        assert!(r.plugin.frame_step().is_none(), "{effect}");
        let mut f = frame_of(&frame);
        let before = f.data.clone();
        step.process(&mut f, &Ctx("phone"));
        assert_eq!(f.data, before, "{effect}");
    }
}

#[test]
fn a_camera_that_only_passes_by_the_cards_gets_its_own_effect() {
    let mut r = Rig::new();
    r.pick("ascii");
    // A camera that starts beside the shown one has the cards for a moment, with no other hook before its step is frozen
    r.host.focused = Some("desk".into());
    r.plugin.set_config(&json!({"effect": "light"})).unwrap();
    r.plugin.on_profile_applied(&mut r.host);
    assert!(r.plugin.frame_step().is_some());
    assert_eq!((r.look_of("desk").effect.as_str(), r.look().effect.as_str()), ("light", "ascii"));
}

#[test]
fn a_step_goes_on_with_its_own_cameras_settings() {
    let mut r = Rig::new();
    r.pick("game_boy");
    assert!(matches!(r.plugin.frame_step(), Some(FrameStep::Either(..))));
    r.pick("vhs");
    let mut step = r.step();
    r.select("other", json!({"effect": "off"}));
    assert!(r.plugin.frame_step().is_none());
    let frame = rgb_big();
    let mut f = frame_of(&frame);
    step.process(&mut f, &Ctx("phone"));
    assert_ne!(Rgb::from_frame(&f).unwrap(), frame);
}

fn rgb_big() -> Rgb {
    with_person(&room(), 60, 100).nearest(W * 2, H * 2)
}

#[test]
fn settings_come_back() {
    let mut r = Rig::new();
    r.plugin.set_config(&json!({"effect": "slit", "spread": 30, "across": true, "fade": 99})).unwrap();
    r.event(Event::PhonesChanged { count: 1 });
    let cfg = r.plugin.get_config();
    assert_eq!((cfg["effect"].clone(), cfg["spread"].clone(), cfg["across"].clone(), cfg["fade"].clone()), (json!("slit"), json!(30), json!(true), json!(10)));
    assert_eq!(cfg.to_string(), r#"{"effect":"slit","across":true,"edges":3,"fade":10,"brightness":6,"spread":30,"smear":0}"#, "the keys Python saves, in its order");
    r.plugin.set_config(&json!({"effect": "nonsense"})).unwrap();
    assert_eq!(r.plugin.get_config()["effect"], json!("off"));
    r.plugin.set_config(&json!({"edges": "x", "smear": 7, "spread": 1.9, "across": 1})).unwrap();
    let cfg = r.plugin.get_config();
    assert_eq!((cfg["edges"].clone(), cfg["smear"].clone(), cfg["spread"].clone(), cfg["across"].clone()), (json!(3), json!(3), json!(5), json!(false)));
}

#[test]
fn the_empty_room_is_not_used_while_the_picture_shows_another_place() {
    let someone = with_person(&room(), 60, 100);
    let zoomed = Geometry { zoom: 1.5, ..Geometry::default() };
    for change in ["zoom", "flip", "shape"] {
        let mut r = Rig::new();
        r.pick("cloak");
        r.take_room(&room());
        let moved = |r: &mut Rig| match change {
            "zoom" => r.stream_at(zoomed, &someone) == someone,
            "flip" => r.stream_at(Geometry { flip_h: true, ..Geometry::default() }, &someone) == someone,
            _ => r.stream("phone", &someone.nearest(H, W)) == someone.nearest(H, W),
        };
        assert_ne!(r.stream("phone", &someone), someone);
        assert!(moved(&mut r), "{change}: left as it is");
        assert!(r.shown("problem").as_str().unwrap().contains("again"), "{change}");
        // A view that only passes the old place doesn't flicker
        assert_eq!(r.stream("phone", &someone), someone, "{change}");
        assert!(moved(&mut r), "{change}");
        for _ in 0..SETTLED {
            r.stream("phone", &someone);
        }
        assert_ne!(r.stream("phone", &someone), someone, "{change}: back where the room was taken");
        assert_eq!(r.shown("problem"), json!(""), "{change}");
        // Taken again somewhere else, it's the room there and the clones from before go
        Arc::make_mut(&mut lock(&r.plugin.here().state).look).clones = Some(Arc::new(Clones::add(None, &room(), &Gray::new(W, H))));
        r.count_down("plate", 3);
        r.stream_at(zoomed, &room());
        assert!(r.look().clones.is_none() && r.stream_at(zoomed, &someone) != someone, "{change}");
        assert_eq!(r.shown("problem"), json!(""), "{change}");
    }
}

#[test]
fn a_stream_sent_smaller_for_a_while_keeps_its_room_and_clones() {
    let mut r = Rig::new();
    r.pick("clones");
    r.take_room(&room());
    r.count_down("clone", 3);
    r.stream("phone", &with_person(&room(), 20, 50));
    let small = room().area(W / 2, H / 2);
    let out = r.stream("phone", &small);
    assert!((out.at(17, 25)[0] as i32 - small.at(17, 25)[0] as i32).abs() > 50, "the clone still stands there");
    // A clone added at that size joins the one from before
    r.count_down("clone", 3);
    r.stream("phone", &with_person(&room(), 100, 130).area(W / 2, H / 2));
    assert_eq!(r.look().clones.as_ref().map(|c| (c.count, c.picture.w)), Some((2, W / 2)));
    r.pick("cloak");
    let someone = with_person(&room(), 60, 100);
    assert!(r.stream("phone", &someone) != someone, "and the room is as it was at the full size");
}

#[test]
fn a_zoom_the_phone_does_part_of_is_the_same_place() {
    let place = |zoom, pan_x| Place { view: Geometry { zoom, pan_x, ..Geometry::default() }, size: (1920, 1080) };
    assert!(place(2.0, 0.3).same(&place(2.0002, 0.3003)));
    assert!(!place(2.0, 0.3).same(&place(2.0, 0.35)) && !place(2.0, 0.0).same(&place(2.02, 0.0)));
    assert!(place(1.0, 0.0).same(&Place { size: (1280, 720), ..place(1.0, 0.0) }) && !place(1.0, 0.0).same(&Place { size: (1440, 1080), ..place(1.0, 0.0) }));
}

/// A bright spot moving over the dark, for what an effect remembers of the pictures before.
fn moving(n: usize) -> Rgb {
    let mut picture = Rgb::filled(W, H, [(n * 9 % 60) as u8; 3]);
    for y in 0..H {
        picture.set(n * 11 % W, y, [255; 3]);
    }
    picture
}

#[test]
fn selecting_cameras_back_and_forth_changes_nothing_in_what_either_sends() {
    let someone = with_person(&room(), 60, 100);
    let other_room = Rgb::filled(W, H, [30, 90, 160]);
    let other_someone = with_person(&other_room, 20, 60);
    for (effect, other) in [("cloak", "clones"), ("clones", "cloak"), ("cloak", "cloak"), ("light", "slit"), ("slit", "light"), ("cloak", "off")] {
        // The same frames with the panels moving at every one and with them staying: the same pictures
        let run = |moves: bool| {
            let mut r = Rig::new();
            let mut steps: Vec<Option<Box<dyn CpuStep>>> = Vec::new();
            for (source, effect, room) in [("phone", effect, &room()), ("other", other, &other_room)] {
                r.select(source, json!({"effect": effect, "edges": 1}));
                if ["cloak", "clones"].contains(&effect) {
                    r.count_down("plate", 3);
                    r.stream(source, room);
                }
                if effect == "clones" {
                    r.count_down("clone", 3);
                    r.stream(source, &with_person(room, 120, 150));
                }
                steps.push(r.plugin.frame_step().map(|_| r.step()));
            }
            let mut sent = Vec::new();
            for n in 0..12 {
                if moves {
                    let at = n % 2;
                    // The one the panels leave is handed its step once more before they go
                    steps[1 - at] = r.plugin.frame_step().map(|_| r.step());
                    let (source, effect) = [("phone", effect), ("other", other)][at];
                    r.host.picked = Some(source.into());
                    for settings in [json!({}), json!({"effect": effect, "edges": 1})] {
                        r.plugin.set_config(&settings).unwrap();
                    }
                    r.plugin.on_profile_applied(&mut r.host);
                    // Frames come in the middle of it, while the stream shown is still the one they leave
                    sent.extend(frames(&mut steps, n, [&someone, &other_someone], [effect, other]));
                    r.host.focused = Some(source.into());
                    r.event(Event::DeviceChanged { source_id: source.into() });
                    steps[at] = r.plugin.frame_step().map(|_| r.step());
                } else {
                    sent.extend(frames(&mut steps, n, [&someone, &other_someone], [effect, other]));
                }
            }
            sent
        };
        let (moved, stayed) = (run(true), run(false));
        assert!(moved == stayed, "{effect} and {other}");
        if effect == "cloak" {
            assert!(moved.iter().step_by(2).all(|out| *out != someone), "nobody was ever in the picture as they stand there");
        }
    }
}

/// One frame of each camera through its step. An effect that needs a trail or a history gets a picture that moves.
fn frames(steps: &mut [Option<Box<dyn CpuStep>>], n: usize, people: [&Rgb; 2], effects: [&str; 2]) -> Vec<Rgb> {
    let sources = ["phone", "other"];
    (0..2).map(|i| {
        let picture = if ["light", "slit"].iter().any(|e| effects.contains(e)) { moving(n + i * 3) } else { people[i].clone() };
        let mut f = frame_of(&picture);
        if let Some(step) = &mut steps[i] {
            step.process(&mut f, &Ctx(sources[i]));
        }
        Rgb::from_frame(&f).unwrap()
    }).collect()
}

#[test]
fn what_is_changed_on_one_camera_stays_there() {
    let mut r = Rig::new();
    r.pick("cloak");
    r.take_room(&room());
    let mut left = r.step();
    r.select("other", json!({"effect": "cloak"}));
    r.count_down("plate", 3);
    r.stream("other", &Rgb::filled(W, H, [30, 90, 160]));
    // Off, another effect, its clones gone and a preset: none of it reaches the camera behind
    let someone = with_person(&room(), 60, 100);
    let mut cloaked = || {
        let mut f = frame_of(&someone);
        left.process(&mut f, &Ctx("phone"));
        Rgb::from_frame(&f).unwrap()
    };
    let before = cloaked();
    assert_ne!(before, someone);
    for what in ["off", "clones", "light"] {
        r.pick(what);
        r.ui("clear-clicked", vec![]);
        assert!(cloaked() == before, "{what}");
    }
    r.plugin.apply_preset(&mut r.host, &json!({"effect": "ascii", "edges": 9})).unwrap();
    r.ui("reset-clicked", vec![]);
    assert!(cloaked() == before);
    // A copy for a shortcut works on its own camera and finds its room there
    let mut copy = r.plugin.copy("phone").unwrap();
    r.host.picked = Some("phone".into());
    copy.set_config(&json!({"effect": "cloak"})).unwrap();
    copy.on_profile_applied(&mut r.host);
    assert!(cloaked() == before);
    copy.run_action(&mut r.host, "fun_pack.effect", &json!({"op": "set", "option": "Off"}));
    assert!(cloaked() == someone);
    assert!(r.look().plate.is_some() && r.look_of("other").plate.is_some());
}

#[test]
fn a_removed_camera_takes_its_room_with_it() {
    let mut r = Rig::new();
    r.pick("cloak");
    r.take_room(&room());
    r.select("other", json!({}));
    r.event(Event::CameraForgotten { source_id: "phone".into() });
    assert!(r.look().plate.is_none());
}

#[test]
fn datamosh_stays_on_the_camera_it_was_picked_for() {
    let mut r = Rig::new();
    r.pick("mosh");
    r.ui("slider-moved", vec![json!(4), json!(2)]);
    let before = r.calls("change_packets fun_pack true") + r.calls("change_packets fun_pack false");
    r.select("other", json!({"effect": "off", "smear": 0}));
    r.select("phone", json!({"effect": "mosh", "smear": 2}));
    assert_eq!(r.calls("change_packets fun_pack true") + r.calls("change_packets fun_pack false"), before, "nothing came on or off");
    let smear = |r: &Rig, id: &str| lock(&r.plugin.cameras.of(id).mosh).repeats;
    r.ui("slider-moved", vec![json!(4), json!(3)]);
    assert_eq!((smear(&r, "phone"), smear(&r, "other")), (3, 0));
}

#[test]
fn a_stick_figure_from_an_older_version_is_off() {
    let mut r = Rig::new();
    r.plugin.set_config(&json!({"effect": "stick", "edges": 7})).unwrap();
    r.event(Event::PhonesChanged { count: 1 });
    assert_eq!((r.plugin.get_config()["effect"].clone(), r.plugin.get_config()["edges"].clone()), (json!("off"), json!(7)));
    assert!(r.plugin.frame_step().is_none());
    assert_eq!(r.shown("problem"), json!(""));
    // A preset with it is the one in use after it was applied
    let (mut saved, mut now) = (json!({"effect": "stick", "edges": 7}), json!({"effect": "off", "edges": 7}));
    r.plugin.preset_compare(&mut saved, &mut now);
    assert_eq!(saved, now);
    assert_eq!(r.plugin.preset_words(&json!({"effect": "stick"})), "Off");
    assert_eq!(r.plugin.run_action(&mut r.host, "fun_pack.effect", &json!({"op": "set", "option": "Stick figure"})), None);
}

#[test]
fn the_shortcuts_pick_the_effect_and_run_the_buttons() {
    let mut r = Rig::new();
    let run = |r: &mut Rig, id: &str, p: Value| r.plugin.run_action(&mut r.host, id, &p);
    let why = |r: &mut Rig, id: &str| r.plugin.why_not(&mut r.host, id, &json!({}));
    assert_eq!(why(&mut r, "fun_pack.plate").as_deref(), Some("Pick Clone party / Invisibility cloak to use this"));
    assert_eq!(run(&mut r, "fun_pack.effect", json!({"op": "set", "option": "Clone party"})).as_deref(), Some("Fun pack effect: Clone party"));
    assert_eq!(r.plugin.effect(), "clones");
    assert_eq!(run(&mut r, "fun_pack.plate", json!({})).as_deref(), Some("Take the empty room"));
    // counting already: not again
    assert_eq!(run(&mut r, "fun_pack.clone", json!({})), None);
    assert_eq!(why(&mut r, "fun_pack.clone").map(Value::from), Some(r.plugin.all_props(None)["plate-text"].clone()), "the button counts down");
    assert_eq!(why(&mut r, "fun_pack.smear").as_deref(), Some("Pick Datamosh to use this"));
    // the datamosh ones only work with datamosh on
    assert_eq!(run(&mut r, "fun_pack.clean", json!({})), None);
    assert_eq!(run(&mut r, "fun_pack.smear", json!({"op": "set", "value": 2})), None);
    run(&mut r, "fun_pack.effect", json!({"op": "set", "option": "Datamosh"}));
    assert_eq!(run(&mut r, "fun_pack.smear", json!({"op": "set", "value": 2})).as_deref(), Some("Datamosh smear: 2"));
    assert_eq!(r.plugin.get_config()["smear"], json!(2));
    assert_eq!(run(&mut r, "fun_pack.clean", json!({})).as_deref(), Some("Clean up the datamosh"));
    let ids: Vec<String> = r.plugin.actions().into_iter().map(|a| a.id).collect();
    assert_eq!(ids, ["fun_pack.effect", "fun_pack.plate", "fun_pack.clone", "fun_pack.clean", "fun_pack.smear"]);
    let mut unpaired = FunPackPlugin::new();
    assert_eq!(unpaired.run_action(&mut r.host, "fun_pack.plate", &json!({})), None);
    assert_eq!(unpaired.why_not(&mut r.host, "fun_pack.plate", &json!({})).as_deref(), Some("Add a phone to stream from."));
}

#[test]
fn it_says_what_it_is() {
    let info = FunPackPlugin::new().info();
    assert_eq!((info.name.as_str(), info.category.as_str(), info.icon.as_str()), ("fun_pack", "look", "sparkle"));
    assert!(info.optional && info.in_presets && info.device_local);
    assert_eq!(FunPackPlugin::new().card().unwrap().region, "right");
    assert_eq!(FunPackPlugin::new().diagnostics(), vec![("Fun pack".to_string(), "off".to_string())]);
}

#[test]
fn an_effect_that_is_off_or_not_a_picture_step_forgets_the_trail() {
    for between in ["off", "mosh"] {
        let mut r = Rig::new();
        r.pick("light");
        let dark = Rgb::filled(W, H, [10; 3]);
        let mut lit = dark.clone();
        lit.set(80, 45, [255; 3]);
        r.stream("phone", &lit);
        assert!(r.stream("phone", &dark).at(80, 45)[0] > 100, "the trail shows before");
        r.pick(between);
        r.pick("light");
        assert!(r.stream("phone", &dark) == dark, "{between}: the old trail is gone");
    }
}

#[test]
fn a_clone_is_not_cut_out_against_an_empty_room_of_another_shape() {
    let mut r = Rig::new();
    r.pick("clones");
    r.take_room(&room());
    r.count_down("clone", 3);
    // the picture turned portrait since the room was taken: stretching it would only bend it
    r.stream("phone", &with_person(&room(), 20, 50).nearest(H, W));
    assert!(r.look().clones.is_none());
}


#[test]
fn the_card_uses_the_vision_pack_as_soon_as_it_is_downloaded() {
    use telescope_core::vision::{VisionPack, MISSING, READY};
    let mut r = Rig::new();
    r.host.vision = Some(MISSING.into());
    r.host.pack = VisionPack { available: true, size_mb: 47, ..VisionPack::default() };
    let status = |r: &Rig| (r.shown("vision-text").as_str().unwrap().to_string(), r.shown("vision-download"));
    r.pick("cloak");
    assert_eq!(status(&r), ("Cleaner edges with a one-time download (about 47 MB).".to_string(), json!(true)));
    r.ui("download-clicked", vec![]);
    assert!(r.host.calls.iter().any(|c| c == "download_vision"), "{:?}", r.host.calls);
    // What the window does when the download finishes, whichever card started it
    r.host.vision = Some(READY.into());
    r.event(Event::VisionDownloadFinished { error: String::new(), switch_on: String::new() });
    r.event(Event::VisionStateChanged { state: READY.into() });
    assert_eq!(status(&r).0, "", "nothing to say once it's there");
}

#[test]
fn a_clone_or_cloak_with_nothing_taken_leaves_the_frame_where_it_is() {
    use telescope_core::frame::Touch;
    let mut r = Rig::new();
    for effect in ["clones", "cloak"] {
        r.pick(effect);
        let Some(FrameStep::Cpu(step)) = r.plugin.frame_step() else { panic!("a CPU step") };
        assert_eq!(step.touch(&Ctx("phone")), Touch::Nothing, "{effect} with nothing taken");
    }
    // Taking the empty room needs the picture, and with it taken both have something to do
    r.pick("cloak");
    r.count_down("plate", 3);
    let Some(FrameStep::Cpu(step)) = r.plugin.frame_step() else { panic!("a CPU step") };
    assert_eq!(step.touch(&Ctx("phone")), Touch::Changes, "the room is about to be taken");
    r.stream("phone", &room());
    assert_eq!(r.step().touch(&Ctx("phone")), Touch::Changes, "the room is taken");
    // Selecting another camera changes nothing there, and a camera without a room of its own has nothing to do
    let left = r.step();
    r.select("other", json!({"effect": "cloak"}));
    assert_eq!((left.touch(&Ctx("phone")), r.step().touch(&Ctx("other"))), (Touch::Changes, Touch::Nothing));
}

#[test]
fn the_effects_that_need_a_plane_work_on_an_i420_frame_without_an_rgb_picture() {
    let big = rgb_big();
    for effect in ["vhs", "ascii", "webcam"] {
        let mut r = Rig::new();
        r.pick(effect);
        let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = r.plugin.frame_step() else { panic!("a CPU step") };
        let mut f = Frame::new(big.w as u32, big.h as u32, PixelFormat::I420, vec![0; PixelFormat::I420.size(big.w as u32, big.h as u32)]);
        big.write_to(&mut f);
        let before = f.data.clone();
        step.process(&mut f, &Ctx("phone"));
        assert_eq!((f.width as usize, f.height as usize, f.format, f.data.len()), (big.w, big.h, PixelFormat::I420, before.len()), "{effect}");
        assert_ne!(f.data, before, "{effect} changed the picture");
    }
}

// ── Game Boy: two pixels a tap, against one pixel a tap ──

const GAME_BOY_BEFORE_LOOP: &str = r#"
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var y = first.y; y < last.y; y++) {
        let wy = min(f32(y + 1), hi.y) - max(f32(y), lo.y);
        for (var x = first.x; x < last.x; x++) {
            let wx = min(f32(x + 1), hi.x) - max(f32(x), lo.x);
            sum += sample((vec2<f32>(f32(x), f32(y)) + 0.5) / size).rgb * (wx * wy);
            total += wx * wy;
        }
    }
"#;

/// The shader as it was written before its cell average took two pixels a read.
fn game_boy_before() -> String {
    let now = GAME_BOY;
    let (from, to) = (now.find("    var sum = vec3<f32>(0.0);").unwrap(), now.find("    let rgb = round(sum / total * 255.0);").unwrap());
    format!("{}{}{}", &now[..from], GAME_BOY_BEFORE_LOOP.trim_start_matches('\n'), &now[to..])
}

fn shaded(wgsl: &str) -> impl FnMut(Frame) -> Frame {
    let mut pipeline = telescope_media::FfmpegMedia.pipeline().expect("a frame pipeline");
    let step = FrameStep::Shader(ShaderStep { keeps_geometry: false, wgsl: wgsl.into(), uniforms: json!({}), textures: Vec::new() });
    pipeline.set_steps(vec![StagedStep { owner: NAME.into(), stage: FrameStage::Effects, step }]);
    move |frame| pipeline.process(frame, &Ctx("phone"))
}

fn photo_frame(w: usize, h: usize) -> Frame {
    let mut rgb = Rgb::new(w, h);
    let mut n = 99u32;
    for y in 0..h {
        for x in 0..w {
            n = n.wrapping_mul(1664525).wrapping_add(1013904223);
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let inside = ((fx - 0.5).powi(2) + (fy - 0.6).powi(2)).sqrt() < 0.22;
            let base = if inside { [215.0, 170.0, 60.0 + 80.0 * fx] } else { [90.0 + 120.0 * fy, 140.0 + 80.0 * fy, 230.0 - 60.0 * fy] };
            rgb.set(x, y, base.map(|c| (c + (n >> 29) as f32 - 3.0).clamp(0.0, 255.0) as u8));
        }
    }
    frame_of(&rgb)
}

#[test]
fn the_game_boy_with_two_pixels_a_tap_draws_the_same_four_shades() {
    if telescope_media::gpu::Gpu::shared().is_none() {
        eprintln!("no graphics card here: the shader comparison is skipped");
        return;
    }
    // 1080 / 144 is 7.5 pixels a cell, so the cells' edges fall inside pixels; 2160 / 144 is 15, an odd number of whole pixels
    for (w, h) in [(270usize, 1080usize), (240, 2160), (320, 720)] {
        let frame = photo_frame(w, h);
        let (before, now) = (shaded(&game_boy_before())(frame.clone()), shaded(GAME_BOY)(frame));
        let differing = before.data.chunks(4).zip(now.data.chunks(4)).filter(|(a, b)| a != b).count() as f64 / (w * h) as f64;
        println!("game boy {w}x{h}: {:.3}% of pixels land on another shade", differing * 100.0);
        assert!(differing < 0.01, "{w}x{h}: {differing}");
        let shades: std::collections::HashSet<[u8; 4]> = now.data.chunks(4).map(|p| [p[0], p[1], p[2], p[3]]).collect();
        assert!(shades.len() <= 4, "{}", shades.len());
    }
}

#[test]
#[ignore = "timing bench, run with --release -- --ignored --nocapture"]
fn bench_game_boy() {
    if telescope_media::gpu::Gpu::shared().is_none() {
        eprintln!("no graphics card here");
        return;
    }
    for (w, h) in [(1920usize, 1080usize), (3840, 2160)] {
        let frame = photo_frame(w, h);
        for (name, wgsl) in [("before", game_boy_before()), ("after", GAME_BOY.to_string())] {
            let mut run = shaded(&wgsl);
            run(frame.clone());
            let mut times: Vec<f64> = (0..9).map(|_| {
                let input = frame.clone();
                let start = std::time::Instant::now();
                std::hint::black_box(run(input));
                start.elapsed().as_secs_f64() * 1000.0
            }).collect();
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("game boy {name} {w}x{h}: {:.2} ms through the pipeline (median of 9)", times[4]);
        }
    }
}

#[test]
fn reset_switches_the_effect_off_and_puts_the_sliders_back() {
    let mut p = FunPackPlugin::new();
    let mut host = FakeHost::new();
    p.setup(&mut host);
    let ui = |p: &mut FunPackPlugin, host: &mut FakeHost, cb: &str, args: Vec<Value>| p.on_ui(host, &UiEvent { ui: "card".into(), callback: cb.into(), args });
    let slit = EFFECTS.iter().position(|(k, _)| *k == "slit").unwrap();
    ui(&mut p, &mut host, "effect-picked", vec![json!(slit)]);
    ui(&mut p, &mut host, "slider-moved", vec![json!(3), json!(7)]);
    ui(&mut p, &mut host, "direction-picked", vec![json!(1)]);
    assert!(p.reset_shown());
    ui(&mut p, &mut host, "reset-clicked", vec![]);
    assert_eq!(p.effect(), "off");
    assert_eq!(p.get_config(), FunPackPlugin::defaults());
    assert!(!p.reset_shown());
    assert!(host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"reset-shown\":false")));
    assert!(host.calls.iter().any(|c| c == "schedule_save"));
}

#[test]
fn the_declared_settings_round_trip() {
    telescope_core::testing::settings_round_trip(&mut FunPackPlugin::new(), &mut telescope_core::testing::FakeHost::new());
}

/// The step the plugin hands out for an effect, put through the pipeline on the CPU after a cut-out was made, and whether the frame still carries it.
fn keeps_cut_out_through(effect: &str) -> bool {
    use telescope_core::balance::{Balance, Place};
    use telescope_core::frame::Alpha;
    use telescope_core::media::FramePipeline;
    let mut r = Rig::new();
    r.pick(effect);
    let step = r.plugin.frame_step().expect("a step");
    let mut pipeline = telescope_media::pipeline::Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Cpu)));
    pipeline.set_steps(vec![StagedStep { owner: NAME.into(), stage: FrameStage::Effects, step }]);
    let mut frame = frame_of(&room());
    assert!(frame.set_alpha(Arc::new(Alpha::new(frame.width, frame.height, vec![200; W * H], false))));
    pipeline.process(frame, &Ctx("phone")).alpha().is_some()
}

#[test]
fn light_painting_only_brightens_places_so_a_cut_out_goes_through_it() {
    assert!(keeps_cut_out_through("light"));
}

#[test]
fn the_effects_that_move_or_redraw_pixels_take_the_cut_out_off_the_frame() {
    // slit-scan shifts bands in time, ASCII redraws, webcam and VHS resample and shift, CRT bulges the picture, Game Boy pixelates it
    for effect in ["slit", "webcam", "vhs", "crt", "ascii", "game_boy"] {
        assert!(!keeps_cut_out_through(effect), "{effect}");
    }
}

#[test]
fn an_effect_picked_with_no_camera_there_is_the_first_streams() {
    let mut r = Rig::new();
    r.host.focused = None;
    r.plugin = FunPackPlugin::new();
    r.plugin.setup(&mut r.host);
    r.event(Event::PhonesChanged { count: 1 });
    r.pick("cloak");
    // The stream's first frames may come before the plugin hears of it
    let mut step = r.step();
    r.count_down("plate", 3);
    step.process(&mut frame_of(&room()), &Ctx("phone"));
    r.host.focused = Some("phone".into());
    r.event(Event::StreamStarted { url: String::new() });
    assert!(r.look().plate.is_some() && r.look().effect == "cloak");
    let someone = with_person(&room(), 60, 100);
    assert_ne!(r.stream("phone", &someone), someone);
}
