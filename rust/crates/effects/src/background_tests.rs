//! Background tests, and the pictures recorded from the Python app.

use super::*;
use crate::imgops::blur_f32;
use ring::digest::{digest, SHA256};
use telescope_core::frame::PixelFormat;
use telescope_core::testing::FakeHost;
use telescope_core::vision::{self, VisionPack};

pub(crate) struct Ctx(pub Option<Gray>, pub std::cell::Cell<u32>);

impl FrameContext for Ctx {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        self.1.set(self.1.get() + 1);
        let m = self.0.as_ref()?;
        // cut to the frame, as the Python test's host does
        let (w, h) = (frame.width as usize, frame.height as usize);
        Some(Arc::new((0..h).flat_map(|y| m.data[y * m.w..y * m.w + w].to_vec()).collect()))
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn frame_of(rgb: &Rgb) -> Frame {
    let data = rgb.data.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    Frame::new(rgb.w as u32, rgb.h as u32, PixelFormat::Rgba, data)
}

fn half_mask(w: usize, h: usize) -> Gray {
    // the person on the left half
    Gray { w, h, data: (0..w * h).map(|i| if i % w < w / 2 { 255 } else { 0 }).collect() }
}

fn stripes(w: usize, h: usize) -> Rgb {
    let mut f = Rgb::new(w, h);
    for y in (0..h).step_by(2) {
        f.data[y * w * 3..(y + 1) * w * 3].fill(255);
    }
    f
}

/// One colour as a picture file would give it, by path.
fn reader_of(rgb: [u8; 3]) -> PictureReader {
    Arc::new(move |path: &str| {
        if !path.ends_with("beach.png") {
            return Err("no such file".to_string());
        }
        Ok(Frame::new(20, 10, PixelFormat::Rgba, [rgb[0], rgb[1], rgb[2], 255].repeat(200)))
    })
}

struct Rig {
    plugin: BackgroundPlugin,
    host: FakeHost,
    ctx: Ctx,
}

impl Rig {
    fn new(mask: Option<Gray>, state: &str) -> Rig {
        Rig::with(BackgroundPlugin::new(), mask, state)
    }

    fn with(plugin: BackgroundPlugin, mask: Option<Gray>, state: &str) -> Rig {
        let mut rig = Rig { plugin, host: FakeHost::new(), ctx: Ctx(mask, Default::default()) };
        rig.host.vision = Some(state.into());
        rig.plugin.setup(&mut rig.host);
        rig.event(Event::PhonesChanged { count: 1 });
        rig.plugin.set_config(&json!({})).unwrap();
        rig
    }

    fn event(&mut self, e: Event) {
        self.plugin.on_event(&mut self.host, &e);
        self.settle();
    }

    /// Waits for the files being read and looked for, and hands the plugin what their threads post. A room being drawn is left for hears().
    fn settle(&mut self) {
        loop {
            // The thread keeps its share of the list until it has posted
            let busy = Arc::strong_count(&self.plugin.read) > 1 || self.plugin.missing.is_looking();
            let (files, others): (Vec<_>, Vec<_>) = self.host.take_posted().into_iter().partition(|(token, _)| [PICTURE_READ, LOOKED].contains(&token.as_str()));
            self.host.posted.lock().unwrap().extend(others);
            if !busy && files.is_empty() {
                return;
            }
            for (token, data) in files {
                self.plugin.on_event(&mut self.host, &Event::Posted { owner: NAME.into(), token, data });
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: callback.into(), args });
        self.settle();
    }

    fn set_mode(&mut self, mode: &str) {
        let i = MODES.iter().position(|(k, _)| *k == mode).unwrap();
        self.ui("mode-picked", vec![json!(i)]);
    }

    /// The newest value the card was given for a property.
    fn shown(&self, key: &str) -> Value {
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props card ")).filter_map(|j| serde_json::from_str::<Value>(j).ok())
            .find_map(|v| v.get(key).cloned()).unwrap_or(Value::Null)
    }

    /// process_frame: the frame after the step as it is now, with the rig's mask, which the High quality cutout takes from the service.
    fn process(&mut self, rgb: &Rgb) -> Rgb {
        let mut frame = frame_of(rgb);
        let asked = std::mem::replace(&mut self.plugin.cutout, Cutout::HighQuality);
        let step = self.plugin.frame_step();
        self.plugin.cutout = asked;
        if let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = step {
            step.process(&mut frame, &self.ctx);
        }
        Rgb::from_frame(&frame).unwrap()
    }
}

fn column(rgb: &Rgb, x0: usize, x1: usize) -> Vec<u8> {
    (0..rgb.h).flat_map(|y| rgb.data[(y * rgb.w + x0) * 3..(y * rgb.w + x1) * 3].to_vec()).collect()
}

#[test]
fn the_person_stays_and_the_rest_is_the_background() {
    let frame = Rgb::filled(64, 36, [200, 200, 200]);
    let background = Rgb::new(64, 36);
    let out = compose(&frame, &half_mask(64, 36), &background);
    assert!(column(&out, 0, 32).iter().all(|v| *v == 200) && column(&out, 32, 64).iter().all(|v| *v == 0));
    let halfway = compose(&frame, &Gray::filled(64, 36, 128), &background);
    assert!((halfway.at(0, 0)[0] as i32 - 100).abs() <= 1);
}

#[test]
fn a_picture_covers_the_frame_and_is_cut_evenly() {
    // only the middle 100 rows are black
    let mut tall = Rgb::new(100, 400);
    tall.data[..150 * 100 * 3].fill(255);
    let covered = cover(&tall, 160, 90);
    assert_eq!((covered.w, covered.h), (160, 90));
    assert!((covered.data.iter().map(|v| *v as f64).sum::<f64>() / covered.data.len() as f64) < 255.0 * 0.5);
}

#[test]
fn a_picture_with_a_non_ascii_path_opens() {
    let dir = telescope_core::testing::scratch_dir("background");
    let path = dir.join("Bakgrund åäö.png");
    std::fs::write(&path, b"a picture").unwrap();
    // Paths reach the reader as text, and shared::picture_reader reads them as bytes
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let reader: PictureReader = Arc::new(move |p: &str| {
        log.lock().unwrap().push(std::fs::read(p).ok());
        if p.ends_with(".png") && std::fs::metadata(p).is_ok() { Ok(Frame::new(20, 10, PixelFormat::Rgba, vec![7; 800])) } else { Err("no".to_string()) }
    });
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader), None, vision::READY);
    rig.plugin.load_picture(path.to_str().unwrap());
    assert_eq!(rig.plugin.picture.as_ref().map(|p| (p.w, p.h)), Some((20, 10)));
    assert_eq!(seen.lock().unwrap()[0].as_deref(), Some(&b"a picture"[..]));
    rig.plugin.load_picture(dir.join("missing.png").to_str().unwrap());
    assert!(rig.plugin.picture.is_none());
    // A file that isn't a picture is the reader's answer too
    let broken: PictureReader = Arc::new(|_| Err("not a picture".to_string()));
    let mut rig = Rig::with(BackgroundPlugin::with_reader(broken), None, vision::READY);
    rig.plugin.load_picture("broken.png");
    assert!(rig.plugin.picture.is_none());
}

#[test]
fn softer_edges_feather_the_mask_and_zero_leaves_it() {
    let mask = half_mask(256, 144);
    assert_eq!(mask.soften(0), mask);
    let soft = mask.soften(8);
    assert!(soft.data[128] > 0 && soft.data[128] < 255 && soft.data[0] == 255 && soft.data[255] == 0);
}

#[test]
fn off_leaves_frames_alone_without_asking_for_a_mask() {
    let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
    let frame = Rgb::filled(64, 36, [200, 200, 200]);
    assert_eq!(rig.process(&frame), frame);
    assert_eq!(rig.ctx.1.get(), 0);
    assert!(rests(&mut rig), "the pipeline goes on as if it had no step");
}

/// Whether the step it hands out now has nothing to do on any stream.
fn rests(rig: &mut Rig) -> bool {
    matches!(rig.plugin.frame_step(), Some(FrameStep::Either(_, step)) if step.idle(None, false))
}

#[test]
fn blur_blurs_only_behind_the_person() {
    let mut rig = Rig::new(Some(half_mask(320, 180)), vision::READY);
    rig.set_mode("blur");
    rig.ui("edges-moved", vec![json!(0)]);
    // stripes: a blur turns them grey
    let frame = stripes(320, 180);
    let out = rig.process(&frame);
    assert_eq!(column(&out, 0, 150), column(&frame, 0, 150));
    let behind: Vec<f64> = column(&out, 200, 320).iter().map(|v| *v as f64).collect();
    let mean = behind.iter().sum::<f64>() / behind.len() as f64;
    let std = (behind.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / behind.len() as f64).sqrt();
    assert!(mean > 60.0 && mean < 200.0 && std < 40.0, "{mean} {std}");
    let plain = blurred(&frame, 6, None);
    assert_eq!((plain.w, plain.h), (frame.w, frame.h));
}

#[test]
fn a_picture_covers_a_frame_with_nobody_in_it() {
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([0, 0, 255])), None, vision::LOADING);
    rig.plugin.load_picture("/pics/beach.png");
    rig.set_mode("picture");
    let out = rig.process(&Rgb::filled(64, 36, [200, 200, 200]));
    assert!(out.data.as_chunks::<3>().0.iter().all(|p| *p == [0, 0, 255]));
}

#[test]
fn a_frozen_step_keeps_its_settings() {
    let mut rig = Rig::new(Some(Gray::new(64, 36)), vision::READY);
    rig.set_mode("blur");
    let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = rig.plugin.frame_step() else { panic!("a CPU step") };
    rig.set_mode("off");
    let source = stripes(64, 36);
    let mut frame = frame_of(&source);
    step.process(&mut frame, &rig.ctx);
    assert_ne!(Rgb::from_frame(&frame).unwrap(), source);
}

#[test]
fn picture_mode_puts_the_picture_behind_and_survives_a_bad_file() {
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([0, 0, 255])), Some(half_mask(64, 36)), vision::READY);
    rig.plugin.load_picture("/pics/beach.png");
    rig.set_mode("picture");
    rig.ui("edges-moved", vec![json!(0)]);
    let out = rig.process(&Rgb::filled(64, 36, [200, 200, 200]));
    assert!(column(&out, 40, 64).as_chunks::<3>().0.iter().all(|p| *p == [0, 0, 255]) && column(&out, 0, 30).iter().all(|v| *v == 200));
    assert_eq!(rig.plugin.get_config()["picture"], json!("/pics/beach.png"));
    rig.plugin.set_config(&json!({"mode": "picture", "picture": "/pics/gone.png"})).unwrap();
    rig.ui("edges-moved", vec![json!(0)]);
    let frame = stripes(64, 36);
    let out = rig.process(&frame);
    assert_ne!(out, frame, "a picture that can't be read blurs the room instead of leaving it as it is");
    assert_eq!(column(&out, 0, 20), column(&frame, 0, 20), "the person stays");
    rig.event(Event::StreamStopped);
    assert_eq!(rig.shown("picture-problem"), json!("Can't open that picture"));
}

#[test]
fn settings_round_trip_and_damaged_ones_fall_back() {
    let mut rig = Rig::new(None, vision::READY);
    rig.plugin.set_config(&json!({"mode": "blur", "blur": 9, "edges": 0})).unwrap();
    assert_eq!(rig.plugin.get_config(), json!({"mode": "blur", "blur": 9, "edges": 0, "picture": ""}));
    rig.event(Event::StreamStopped);
    assert_eq!((rig.shown("mode"), rig.shown("blur")), (json!(1), json!(9)));
    rig.plugin.set_config(&json!({"mode": "sparkles", "blur": "lots", "edges": 99, "picture": 3})).unwrap();
    assert_eq!(rig.plugin.get_config(), json!({"mode": "off", "blur": 6, "edges": 10, "picture": ""}));
}

#[test]
fn the_person_doesnt_smear_into_a_halo_around_them() {
    // a dark person in the middle of a bright room
    let mut frame = Rgb::filled(320, 180, [240, 240, 240]);
    let mut mask = Gray::new(320, 180);
    for y in 0..180 {
        for x in 100..220 {
            frame.set(x, y, [10, 10, 10]);
            mask.data[y * 320 + x] = 255;
        }
    }
    let (plain, without) = (blurred(&frame, 8, None), blurred(&frame, 8, Some(&mask)));
    // just outside: the plain blur pulls the person in
    assert!(plain.at(90, 90)[0] < 200);
    assert!(without.at(90, 90)[0] > 225);
}

// ── Beyond Python's tests ─────────────────────────────────────────────

#[test]
fn the_card_and_keys_match_the_python_actions() {
    let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
    let ids: Vec<String> = rig.plugin.actions().iter().map(|a| a.id.clone()).collect();
    assert_eq!(ids, ["background.mode", "background.blur"]);
    // no Blur row, so its key has nothing to do
    assert!(rig.plugin.run_action(&mut rig.host, "background.blur", &json!({"op": "up", "amount": 1})).is_none());
    assert_eq!(rig.plugin.why_not(&mut rig.host, "background.blur", &json!({})).as_deref(), Some("Pick Blur to use this"));
    assert_eq!(rig.plugin.run_action(&mut rig.host, "background.mode", &json!({"value": "blur"})).unwrap(), "Background: Blur");
    assert_eq!(rig.plugin.get_config()["mode"], json!("blur"));
    assert!(rig.plugin.run_action(&mut rig.host, "background.blur", &json!({"op": "set", "value": 8})).is_some());
    assert_eq!(rig.plugin.get_config()["blur"], json!(8));
    assert_eq!(rig.plugin.diagnostics(), vec![("Background".to_string(), "blur".to_string())]);
    // dimmed until a phone is paired
    rig.event(Event::PhonesChanged { count: 0 });
    assert!(rig.plugin.run_action(&mut rig.host, "background.mode", &json!({"value": "off"})).is_none());
}

#[test]
fn choosing_a_picture_opens_at_home_and_a_bad_one_keeps_the_mode() {
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([1, 2, 3])), None, vision::READY);
    rig.ui("picture-clicked", vec![]);
    assert!(rig.host.calls.iter().any(|c| c == "pick_file Open Choose a picture"));
    let request = rig.plugin.asked.unwrap();
    rig.event(Event::RequestDone { request, ok: true, message: String::new(), data: json!({"path": "/pics/nope.png"}) });
    assert_eq!(rig.plugin.get_config()["mode"], json!("off"));
    rig.ui("picture-clicked", vec![]);
    let request = rig.plugin.asked.unwrap();
    rig.event(Event::RequestDone { request, ok: true, message: String::new(), data: json!({"path": "/pics/beach.png"}) });
    assert_eq!(rig.plugin.get_config()["mode"], json!("picture"));
    assert_eq!(rig.shown("picture-text"), json!("beach.png"));
}

impl Rig {
    /// The dialog that is open gives this file, or nothing.
    fn answer(&mut self, path: Option<&str>) {
        let request = self.plugin.asked.expect("a dialog open");
        self.event(Event::RequestDone { request, ok: path.is_some(), message: String::new(), data: path.map_or(Value::Null, |p| json!({"path": p})) });
    }

    fn open(&mut self, path: &str) {
        self.ui("picture-clicked", vec![]);
        self.answer(Some(path));
    }

    /// The files of the window's own tiles.
    fn tiles(&self) -> Vec<String> {
        self.shown("pictures").as_array().unwrap().iter().filter_map(|t| path_of(t["id"].as_str().unwrap()).map(String::from)).collect()
    }
}

#[test]
fn an_opened_picture_stays_on_the_list_until_its_cross() {
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([1, 2, 3])), None, vision::READY);
    rig.open("/a/beach.png");
    rig.open("/b/beach.png");
    assert_eq!(rig.tiles(), ["/b/beach.png", "/a/beach.png"]);
    rig.open("/b/nope.png");
    assert_eq!(rig.tiles(), ["/b/beach.png", "/a/beach.png"], "one that can't be read isn't listed");
    rig.ui("picture-chosen", vec![json!("file:/a/beach.png")]);
    assert_eq!((rig.shown("pictures-picked"), rig.shown("picture-problem")), (json!("file:/a/beach.png"), json!("")));
    assert_eq!(rig.tiles(), ["/b/beach.png", "/a/beach.png"], "a tile stays under the pointer");
    rig.ui("picture-removed", vec![json!("file:/a/beach.png")]);
    assert_eq!(rig.tiles(), ["/b/beach.png"]);
    assert_eq!(rig.plugin.get_config()["picture"], json!("/a/beach.png"), "it stays in use until another is picked");
}

#[test]
fn a_full_list_says_so_and_keeps_every_picture() {
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([1, 2, 3])), None, vision::READY);
    for i in 0..15 {
        rig.open(&format!("/{i}/beach.png"));
    }
    let before = rig.tiles();
    rig.open("/new/beach.png");
    assert_eq!((rig.tiles(), rig.shown("pictures-own")), (before, json!(15)));
    assert_eq!(rig.shown("picture-problem"), json!("15 pictures is the most. Remove one to add another."));
    assert_eq!(rig.plugin.get_config()["picture"], json!("/14/beach.png"));
    rig.ui("picture-removed", vec![json!("file:/3/beach.png")]);
    assert_eq!(rig.shown("picture-problem"), json!(""));
    rig.open("/new/beach.png");
    assert_eq!(rig.tiles()[0], "/new/beach.png");
}

/// A drive that is off: it answers once `off` ends.
fn off_drive(off: &Arc<std::sync::atomic::AtomicBool>) -> impl Fn() + Send + Sync + 'static {
    let off = off.clone();
    move || while off.load(std::sync::atomic::Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn a_drive_that_is_off_never_holds_up_the_window() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let off = Arc::new(AtomicBool::new(true));
    let (waits, reads, read) = (off_drive(&off), off_drive(&off), reader_of([1, 2, 3]));
    let looked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let looks = looked.clone();
    let file = telescope_core::testing::scratch_dir("background-pictures-off").join("list.json");
    std::fs::write(&file, json!((0..15).map(|i| format!("/{i}/beach.png")).collect::<Vec<_>>()).to_string()).unwrap();
    let reader: PictureReader = Arc::new(move |path| {
        reads();
        read(path)
    });
    let there: Lookup = Arc::new(move |path| {
        looks.fetch_add(1, Ordering::SeqCst);
        waits();
        !path.starts_with("/3")
    });
    let mut plugin = BackgroundPlugin::with_reader(reader).remembering_in(&file).looking_with(there);
    let mut host = FakeHost::new();
    let began = std::time::Instant::now();
    plugin.setup(&mut host);
    plugin.on_plugins_ready(&mut host);
    assert_eq!(looked.load(Ordering::SeqCst), 0, "nothing is looked for before the window opens");
    let mut ui = |callback: &str, args| plugin.on_ui(&mut host, &UiEvent { ui: "card".into(), callback: callback.into(), args });
    ui("pictures-opened", vec![]);
    ui("picture-chosen", vec![json!("file:/2/beach.png")]);
    ui("picture-removed", vec![json!("file:/5/beach.png")]);
    ui("pictures-closed", vec![]);
    ui("pictures-opened", vec![]);
    assert!(began.elapsed() < std::time::Duration::from_secs(1), "{:?}", began.elapsed());
    off.store(false, Ordering::SeqCst);
    let mut rig = Rig { plugin, host, ctx: Ctx(None, Default::default()) };
    rig.settle();
    let missing: Vec<Value> = rig.shown("pictures").as_array().unwrap().iter().filter(|t| t["missing"] == true).map(|t| t["id"].clone()).collect();
    assert_eq!((missing, rig.tiles().len()), (vec![json!("file:/3/beach.png")], 14));
    assert_eq!(rig.shown("pictures-picked"), json!("file:/2/beach.png"));
}

#[test]
fn a_missing_picture_can_be_found_again() {
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([1, 2, 3])), None, vision::READY);
    rig.open("/a/beach.png");
    rig.open("/b/beach.png");
    rig.ui("picture-sought", vec![json!("file:/a/beach.png")]);
    rig.answer(None);
    rig.open("/c/beach.png");
    assert_eq!(rig.tiles(), ["/c/beach.png", "/b/beach.png", "/a/beach.png"], "a search given up on is over");
    rig.ui("picture-sought", vec![json!("file:/b/beach.png")]);
    rig.answer(Some("/d/beach.png"));
    assert_eq!(rig.tiles(), ["/c/beach.png", "/d/beach.png", "/a/beach.png"]);
    assert_eq!(rig.shown("pictures-picked"), json!("file:/d/beach.png"));
}

#[test]
fn the_list_is_one_for_every_camera_and_starts_with_what_they_have() {
    let file = telescope_core::testing::scratch_dir("background-pictures").join("list.json");
    let plugin = || BackgroundPlugin::with_reader(reader_of([1, 2, 3])).remembering_in(&file);
    let mut rig = Rig::with(plugin(), None, vision::READY);
    for (id, path) in [("desk", "/desk/beach.png"), ("phone", "/phone/beach.png")] {
        rig.host.device_configs.insert((id.into(), NAME.into()), json!({"picture": path}));
    }
    rig.plugin.on_plugins_ready(&mut rig.host);
    assert_eq!(rig.tiles(), ["/phone/beach.png", "/desk/beach.png"]);
    rig.ui("picture-removed", vec![json!("file:/desk/beach.png")]);
    // Another camera's settings, a preset and Reset leave the list alone
    rig.plugin.set_config(&json!({"mode": "picture", "picture": "/desk/beach.png"})).unwrap();
    rig.event(Event::StreamStopped);
    assert_eq!((rig.tiles(), rig.shown("pictures-picked")), (vec!["/phone/beach.png".to_string()], json!("file:/desk/beach.png")));
    rig.ui("reset-clicked", vec![]);
    assert_eq!(rig.tiles(), ["/phone/beach.png"]);
    let mut later = Rig::with(plugin(), None, vision::READY);
    later.host.device_configs = rig.host.device_configs.clone();
    later.plugin.on_plugins_ready(&mut later.host);
    assert_eq!(later.tiles(), ["/phone/beach.png"], "what was removed stays off");
}

impl Rig {
    /// Hears that the picture of ours is drawn.
    fn hears(&mut self) {
        let mut posted = Vec::new();
        for _ in 0..1000 {
            posted = self.host.take_posted();
            if !posted.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!posted.is_empty(), "nothing was drawn");
        for (token, data) in posted {
            self.event(Event::Posted { owner: NAME.into(), token, data });
        }
    }
}

#[test]
fn one_of_ours_goes_behind_the_person_once_it_is_drawn() {
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([0, 0, 255])), Some(half_mask(64, 36)), vision::READY);
    rig.open("/a/beach.png");
    rig.ui("edges-moved", vec![json!(0)]);
    let grey = Rgb::filled(64, 36, [200, 200, 200]);
    let mut step = rig.plugin.frame_step();
    rig.ui("picture-chosen", vec![json!("room:lilac")]);
    assert_eq!((rig.shown("picture-text"), rig.shown("has-picture"), rig.shown("pictures-picked")), (json!("Lilac paper"), json!(true), json!("room:lilac")));
    assert_eq!((rig.tiles().len(), rig.plugin.get_config()["picture"].clone()), (1, json!("room:lilac")));
    let blue = |out: &Rgb| column(out, 40, 64).as_chunks::<3>().0.iter().all(|p| *p == [0, 0, 255]);
    let before = rig.process(&grey);
    rig.hears();
    let after = rig.process(&grey);
    assert!(blue(&before) || before == after, "the picture before it stays until then, without a blur or black");
    assert!(!blue(&after) && column(&after, 40, 64).as_chunks::<3>().0.iter().all(|p| p[2] > p[1] && p[1] > 60), "lilac");
    drop(step.take());
    // A tall frame gets a drawing of its own shape
    let ours = rig.plugin.room.clone().unwrap();
    for _ in 0..1000 {
        if ours.get(true).is_some_and(|p| p.h > p.w) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(ours.get(true).is_some_and(|p| (p.w, p.h) == (1080, 1920)) && ours.get(false).is_some_and(|p| p.w == 1920));
}

#[test]
fn one_of_ours_comes_back_with_the_settings_and_is_only_drawn_when_shown() {
    let mut rig = Rig::with(BackgroundPlugin::new(), None, vision::READY);
    rig.plugin.set_config(&json!({"mode": "off", "picture": "room:books"})).unwrap();
    rig.event(Event::StreamStopped);
    assert_eq!((rig.shown("picture-text"), rig.shown("picture-problem"), rig.shown("has-picture")), (json!("Books"), json!(""), json!(true)));
    assert!(rig.plugin.picture.is_none() && rig.host.take_posted().is_empty());
    rig.set_mode("picture");
    rig.hears();
    assert!(rig.plugin.picture.is_some());
    rig.plugin.set_config(&json!({"mode": "picture", "picture": "room:gone"})).unwrap();
    rig.event(Event::StreamStopped);
    assert_eq!(rig.shown("picture-problem"), json!("Can't open that picture"));
}

/// The test pattern both sides make: every channel different, with fine and coarse detail.
pub(crate) fn pattern(w: usize, h: usize) -> Rgb {
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            for c in 0..3 {
                data.push(((x * 7 + y * 13 + c * 50 + ((x * y) % 31) * 3) % 256) as u8);
            }
        }
    }
    Rgb { w, h, data }
}

/// The mask both sides make: nobody on the left, a ramp, then the person, paler along the top.
pub(crate) fn soft_mask(w: usize, h: usize) -> Gray {
    let mut data = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let m = if x < w / 4 { 0 } else if x >= w / 2 { 255 } else { (x - w / 4) * 255 / (w / 4).max(1) };
            data.push((if y < h / 8 { m / 2 } else { m }) as u8);
        }
    }
    Gray { w, h, data }
}

pub(crate) fn sha(data: &[u8]) -> String {
    digest(&SHA256, data).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn recorded() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/vision_cards.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn the_helpers_match_opencv_to_the_byte() {
    let v = recorded();
    for case in v["blur8"].as_array().unwrap() {
        let (w, h, sigma) = (case["w"].as_u64().unwrap() as usize, case["h"].as_u64().unwrap() as usize, case["sigma"].as_f64().unwrap());
        assert_eq!(sha(&pattern(w, h).blur(sigma).data), case["sha"], "{case}");
        assert_eq!(sha(&soft_mask(w, h).blur(sigma).data), case["mask_sha"], "{case}");
    }
    for case in v["blur32"].as_array().unwrap() {
        let (w, h, sigma) = (case["w"].as_u64().unwrap() as usize, case["h"].as_u64().unwrap() as usize, case["sigma"].as_f64().unwrap());
        let source: Vec<f32> = pattern(w, h).data.iter().map(|v| *v as f32 / 7.0).collect();
        let bytes: Vec<u8> = blur_f32(&source, w, h, 3, sigma).iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(sha(&bytes), case["sha"], "{case}");
    }
    for case in v["soften"].as_array().unwrap() {
        let (w, h, edges) = (case["w"].as_u64().unwrap() as usize, case["h"].as_u64().unwrap() as usize, case["edges"].as_i64().unwrap());
        assert_eq!(sha(&soft_mask(w, h).soften(edges).data), case["sha"], "{case}");
    }
}

/// blurred the way Python's floats do it, for what the quicker one is held against.
fn blurred_as_python(frame: &Rgb, strength: i64, mask: &Gray) -> Rgb {
    let (w, h) = (frame.w, frame.h);
    let (sw, sh) = ((w / BLUR_SMALL).max(1), (h / BLUR_SMALL).max(1));
    let small = frame.shrink(sw, sh);
    let sigma = (1.0 + strength as f64 * 1.2) * SMALL / BLUR_SMALL as f64;
    let plain = small.blur(sigma);
    let rest: Vec<f32> = mask.shrink(sw, sh).data.iter().map(|m| 1.0 - *m as f32 / 255.0).collect();
    let spread = blur_f32(&rest, sw, sh, 1, sigma);
    let kept: Vec<f32> = small.data.as_chunks::<3>().0.iter().zip(&rest).flat_map(|(p, r)| p.iter().map(move |v| *v as f32 * r)).collect();
    let total = blur_f32(&kept, sw, sh, 3, sigma);
    let mut out = Rgb::new(sw, sh);
    for ((i, o), v) in out.data.iter_mut().enumerate().zip(&total) {
        let s = spread[i / 3];
        let weight = (s * 4.0).clamp(0.0, 1.0);
        *o = (v / s.max(1e-3) * weight + plain.data[i] as f32 * (1.0 - weight)).clamp(0.0, 255.0) as u8;
    }
    out.linear_exact(w, h)
}

/// The quicker blur's sums aren't OpenCV's to the last bit, and that much it may be off by.
const BLUR_LEVELS: u8 = 1;

#[test]
fn each_setting_makes_the_picture_python_makes() {
    let v = recorded();
    let (bw, bh) = (v["wide"]["w"].as_u64().unwrap() as usize, v["wide"]["h"].as_u64().unwrap() as usize);
    let (sw, sh) = (v["small"]["w"].as_u64().unwrap() as usize, v["small"]["h"].as_u64().unwrap() as usize);
    let reader: PictureReader = Arc::new(move |path: &str| {
        let (w, h) = if path == "wide" { (bw, bh) } else { (sw, sh) };
        let rgb = pattern(w, h);
        Ok(frame_of(&rgb))
    });
    for case in v["background"].as_array().unwrap() {
        let (w, h) = (case["w"].as_u64().unwrap() as usize, case["h"].as_u64().unwrap() as usize);
        let mut rig = Rig::with(BackgroundPlugin::with_reader(reader.clone()), Some(soft_mask(w, h)), vision::READY);
        rig.plugin.set_config(&case["config"]).unwrap();
        let got = rig.process(&pattern(w, h));
        if case["config"]["mode"] == "blur" {
            let (frame, mask) = (pattern(w, h), soft_mask(w, h));
            let (blur, edges) = (case["config"]["blur"].as_i64().unwrap(), case["config"]["edges"].as_i64().unwrap());
            let want = compose(&frame, &mask.soften(edges), &blurred_as_python(&frame, blur, &mask));
            assert_eq!(sha(&want.data), case["sha"], "{case}");
            let worst = got.data.iter().zip(&want.data).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= BLUR_LEVELS, "{worst} levels off: {case}");
        } else {
            assert_eq!(sha(&got.data), case["sha"], "{case}");
        }
    }
}

// ── The blur bubble ───────────────────────────────────────────────────

fn samples(r: &Rig) -> usize {
    r.host.calls.iter().filter(|c| c.starts_with("set_ui_image card blur-picture")).count()
}

#[test]
fn the_blur_bubble_shows_until_the_preview_can_show_the_blur_itself() {
    let mut r = Rig::new(None, vision::READY);
    r.set_mode("blur");
    // nothing streams: the preview has no picture to show it on
    assert_eq!(r.shown("blur-peek"), json!("picture"));
    r.host.streaming = true;
    r.event(Event::StreamStarted { url: String::new() });
    assert_eq!(r.shown("blur-peek"), json!(""), "streaming: the preview blurs");
    r.host.streaming = false;
    r.event(Event::StreamStopped);
    assert_eq!(r.shown("blur-peek"), json!("picture"));
    r.host.streaming = true;
    r.event(Event::StreamStarted { url: String::new() });
    // the effect itself is off
    r.set_mode("off");
    assert_eq!(r.shown("blur-peek"), json!("picture"));
    r.set_mode("picture");
    assert_eq!(r.shown("blur-peek"), json!("picture"));
}

#[test]
fn the_blur_sample_is_made_only_while_the_bubble_is_up_and_follows_the_strength() {
    let mut r = Rig::new(None, vision::READY);
    r.set_mode("blur");
    r.ui("blur-moved", vec![json!(3)]);
    assert_eq!(samples(&r), 0, "closed: nothing is made");
    r.ui("blur-peek-open", vec![json!(true)]);
    assert_eq!(samples(&r), 1);
    let key = ("card".to_string(), "blur-picture".to_string());
    let sharpness = |r: &Rig| {
        let f = &r.host.images[&key];
        assert_eq!((f.width as usize, f.height as usize), (peek::WIDTH, peek::HEIGHT));
        // how much the wall changes from pixel to pixel along a row of the top shelf, away from the person
        let row = 10 * f.width as usize * 4;
        (0..60).map(|x| (f.data[row + x * 4] as i64 - f.data[row + (x + 1) * 4] as i64).abs()).sum::<i64>()
    };
    let mild = sharpness(&r);
    r.ui("blur-moved", vec![json!(10)]);
    assert_eq!(samples(&r), 2, "moving the strength makes a new sample");
    let strong = sharpness(&r);
    r.ui("blur-moved", vec![json!(1)]);
    let faint = sharpness(&r);
    assert!(strong < mild && mild < faint, "{faint} {mild} {strong}");
    r.ui("blur-peek-open", vec![json!(false)]);
    r.ui("blur-moved", vec![json!(5)]);
    assert_eq!(samples(&r), 3, "closed again: nothing more is made");
}

#[test]
fn the_blur_sample_leaves_the_person_sharp_as_the_effect_does() {
    let mut r = Rig::new(None, vision::READY);
    r.set_mode("blur");
    r.ui("blur-moved", vec![json!(10)]);
    r.ui("blur-peek-open", vec![json!(true)]);
    let (scene, _) = peek::sample_scene(peek::WIDTH, peek::HEIGHT);
    // the first pick of the bubble made the sample once and kept it
    assert!(std::ptr::eq(peek::blur_scene(), peek::blur_scene()));
    let f = &r.host.images[&("card".to_string(), "blur-picture".to_string())];
    // the middle of the shirt is the scene's own colour, the wall is not
    let at = |x: usize, y: usize| [f.data[(y * f.width as usize + x) * 4], f.data[(y * f.width as usize + x) * 4 + 1], f.data[(y * f.width as usize + x) * 4 + 2]];
    let shirt = (peek::WIDTH / 2, (peek::HEIGHT as f64 * 0.85) as usize);
    let (mine, theirs) = (at(shirt.0, shirt.1), scene.at(shirt.0, shirt.1));
    assert!((0..3).all(|c| (mine[c] as i32 - theirs[c] as i32).abs() <= 3), "{mine:?} {theirs:?}");
    let wall = (20, 40);
    assert_ne!(at(wall.0, wall.1), scene.at(wall.0, wall.1));
}

// ── Masks kept between frames ──

/// A context that hands out the same Arc until the test swaps it, as the vision service does for an unchanged mask.
struct Held(std::cell::RefCell<Arc<Vec<u8>>>);

impl FrameContext for Held {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, _: &Frame) -> Option<Arc<Vec<u8>>> {
        Some(self.0.borrow().clone())
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn step_in(mode: &str, blur: i64, edges: i64) -> Step {
    let mode = MODES.iter().position(|(k, _)| *k == mode).unwrap();
    Step { settings: Settings { mode, blur, edges, cut_in: 0, picture: None, room: None, cutout: Cutout::HighQuality }, finder: None, finders: Finders::default(), wanted: Wanted::default(), covered: None, spares: Vec::new(), covered_yuv: None, derived: None, quarter: None, card: CardPictures::default(), card_alpha: Weak::new(), card_mask: None, card_room: None, on_card: 0 }
}

fn varied_mask(w: usize, h: usize, seed: usize) -> Gray {
    Gray { w, h, data: (0..w * h).map(|i| if (i % w + seed * 5) % 41 < 20 { 255 } else { (i * 7 % 256) as u8 }).collect() }
}

#[test]
fn a_late_mask_is_applied_to_the_current_picture_without_freezing_or_blacking_it() {
    let (w, h) = (64, 36);
    let held = Held(Arc::new(half_mask(w, h).data.clone()).into());
    let mut step = step_in("picture", 4, 0);
    step.settings.picture = Some(Arc::new(Rgb::filled(w, h, [20, 30, 200])));
    for colour in [[200, 30, 40], [30, 180, 70]] {
        let mut frame = frame_of(&Rgb::filled(w, h, colour));
        step.process(&mut frame, &held);
        let out = Rgb::from_frame(&frame).unwrap();
        assert_eq!(&out.data[(18 * w + 8) * 3..][..3], &colour, "the held mask keeps the current person");
        assert_eq!(&out.data[(18 * w + 56) * 3..][..3], &[20, 30, 200], "the held mask keeps the background effect");
    }
}

#[test]
fn a_kept_mask_gives_the_same_picture_as_working_it_out_each_frame() {
    let (w, h) = (96, 54);
    let source = stripes(w, h);
    let mut blur_step = step_in("blur", 4, 3);
    let held = Held(Arc::new(varied_mask(w, h, 0).data.clone()).into());
    for round in 0..6 {
        // the mask changes on round 3; the edge setting on rounds 2 and 4
        if round == 3 {
            *held.0.borrow_mut() = Arc::new(varied_mask(w, h, 1).data.clone());
        }
        if round == 2 || round == 4 {
            blur_step.settings.edges = round as i64;
        }
        let mask = Gray { w, h, data: held.0.borrow().to_vec() };
        let want = compose(&source, &mask.soften(blur_step.settings.edges), &blurred(&source, 4, Some(&mask)));
        let mut frame = frame_of(&source);
        blur_step.process(&mut frame, &held);
        assert_eq!(Rgb::from_frame(&frame).unwrap(), Rgb::from_frame(&{ let mut f = frame_of(&source); want.write_to(&mut f); f }).unwrap(), "round {round}");
    }
    // the same size with a new mask Arc of equal bytes is a new mask, and a new frame size starts again
    let held = Held(Arc::new(varied_mask(64, 36, 2).data.clone()).into());
    let small = stripes(64, 36);
    let mask = Gray { w: 64, h: 36, data: held.0.borrow().to_vec() };
    let want = compose(&small, &mask.soften(blur_step.settings.edges), &blurred(&small, 4, Some(&mask)));
    let mut frame = frame_of(&small);
    blur_step.process(&mut frame, &held);
    let mut expected = frame_of(&small);
    want.write_to(&mut expected);
    assert_eq!(frame.data, expected.data);
}

#[test]
#[ignore = "timing bench, run with --release -- --ignored --nocapture"]
fn bench_background_with_an_unchanged_mask() {
    for (w, h) in [(1920usize, 1080usize), (3840, 2160)] {
        let source = stripes(w, h);
        let held = Held(Arc::new(varied_mask(w, h, 0).data.clone()).into());
        let mut step = step_in("blur", 4, 3);
        let best = |f: &mut dyn FnMut()| (0..5).map(|_| {
            let start = std::time::Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1000.0
        }).fold(f64::MAX, f64::min);
        let mut frame = frame_of(&source);
        step.process(&mut frame, &held);
        let new = best(&mut || step.process(&mut frame, &held));
        let old = best(&mut || {
            let mask = Gray { w, h, data: held.0.borrow().to_vec() };
            let edges = mask.soften(3);
            compose(&source, &edges, &blurred(&source, 4, Some(&mask))).write_to(&mut frame);
        });
        println!("background blur {w}x{h}, unchanged mask: old {old:.2} ms, new {new:.2} ms");
    }
}

// ── Frames in YUV ──

/// A frame as the decoder makes it: I420.
fn i420_of(rgb: &Rgb) -> Frame {
    let mut frame = Frame::new(rgb.w as u32, rgb.h as u32, PixelFormat::I420, vec![0; PixelFormat::I420.size(rgb.w as u32, rgb.h as u32)]);
    rgb.write_to(&mut frame);
    frame
}

/// The vision service's way: a small mask made once and handed out at any size, the same Arc for as long as it asks the same size.
struct Served {
    base: Gray,
    made: std::cell::RefCell<Vec<((usize, usize), Arc<Vec<u8>>)>>,
}

impl Served {
    fn new(base: Gray) -> Served {
        Served { base, made: Default::default() }
    }

    fn at(&self, w: usize, h: usize) -> Arc<Vec<u8>> {
        let mut made = self.made.borrow_mut();
        if let Some((_, m)) = made.iter().find(|(size, _)| *size == (w, h)) {
            return m.clone();
        }
        let mask = Arc::new(self.base.linear_exact(w, h).data.clone());
        made.push(((w, h), mask.clone()));
        mask
    }
}

impl FrameContext for Served {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        Some(self.at(frame.width as usize, frame.height as usize))
    }
    fn person_mask_at(&self, _: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
        Some(self.at(w, h))
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}


/// (wall ms, cpu ms) a call takes, the best wall of a few runs and the cpu over all of them (every thread of the process, so work spread over the workers counts in full).
pub(crate) fn measure(f: &mut dyn FnMut()) -> (f64, f64) {
    let cpu = || {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let fields: Vec<&str> = stat.rsplit_once(')').map_or("", |(_, rest)| rest).split_whitespace().collect();
        let ticks = |i: usize| fields.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        (ticks(11) + ticks(12)) / 100.0 * 1000.0
    };
    f();
    let runs = 60;
    let before = cpu();
    let wall = (0..runs).map(|_| {
        let start = std::time::Instant::now();
        f();
        start.elapsed().as_secs_f64() * 1000.0
    }).fold(f64::MAX, f64::min);
    (wall, (cpu() - before) / runs as f64)
}

#[test]
#[ignore = "timing bench, run with --release -- --ignored --nocapture --test-threads 1"]
fn bench_background_in_yuv() {
    for (w, h) in [(1920usize, 1080usize), (3840, 2160)] {
        let (scene, mask) = peek::sample_scene(w, h);
        let served = Served::new(mask.shrink(256, 144));
        let source = i420_of(&scene);
        let mut step = step_in("blur", 6, 3);
        let mut frame = source.clone();
        step.process(&mut frame, &served);
        let (sw, sh) = ((w / BLUR_SMALL).max(1), (h / BLUR_SMALL).max(1));
        let whole = Gray { w, h, data: served.at(w, h).to_vec() };
        let (soft, rest) = (whole.soften(3), whole.shrink(sw, sh));
        // the RGB way as it was, with the mask kept for a steady picture and worked out again for a moved one
        let old_steady = measure(&mut || {
            let mut frame = source.clone();
            let rgb = Rgb::from_frame(&frame).unwrap();
            compose(&rgb, &soft, &blurred_by(&rgb, 6, Some(&rest), w, h)).write_to(&mut frame);
        });
        let old_moved = measure(&mut || {
            let mut frame = source.clone();
            let rgb = Rgb::from_frame(&frame).unwrap();
            let whole = Gray { w, h, data: served.at(w, h).to_vec() };
            let (soft, rest) = (whole.soften(3), whole.shrink(sw, sh));
            compose(&rgb, &soft, &blurred_by(&rgb, 6, Some(&rest), w, h)).write_to(&mut frame);
        });
        let new_steady = measure(&mut || {
            let mut frame = source.clone();
            step.process(&mut frame, &served);
        });
        let new_moved = measure(&mut || {
            let mut frame = source.clone();
            // a mask the model has just made: the same bytes at a new address
            for (_, m) in served.made.borrow_mut().iter_mut() {
                *m = Arc::new(m.to_vec());
            }
            step.process(&mut frame, &served);
        });
        println!("background blur {w}x{h} (wall ms, cpu ms): steady mask old {old_steady:.2?} new {new_steady:.2?}; moved mask old {old_moved:.2?} new {new_moved:.2?}");
    }
}

/// How far two pictures are apart: (PSNR in dB, the share of values more than 3 levels off, the worst gap).
fn apart(a: &Rgb, b: &Rgb) -> (f64, f64, u8) {
    let (mut sum, mut off, mut worst) = (0f64, 0usize, 0u8);
    for (x, y) in a.data.iter().zip(&b.data) {
        let d = x.abs_diff(*y);
        sum += (d as f64).powi(2);
        off += (d > 3) as usize;
        worst = worst.max(d);
    }
    let mse = (sum / a.data.len() as f64).max(1e-9);
    (10.0 * (255.0f64 * 255.0 / mse).log10(), off as f64 / a.data.len() as f64, worst)
}

/// What the RGB way makes of an I420 frame: the whole picture at full size, the mask at full size, composed.
fn in_rgb(frame: &Frame, served: &Served, blur: i64, edges: i64, behind: Option<&Rgb>) -> Rgb {
    let rgb = Rgb::from_frame(frame).unwrap();
    let mask = Gray { w: rgb.w, h: rgb.h, data: served.at(rgb.w, rgb.h).to_vec() };
    let under = match behind {
        Some(picture) => cover(picture, rgb.w, rgb.h),
        None => blurred(&rgb, blur, Some(&mask)),
    };
    // through YUV and back, as a frame goes, so only what the method changes is measured
    let mut out = frame.clone();
    compose(&rgb, &mask.soften(edges), &under).write_to(&mut out);
    Rgb::from_frame(&out).unwrap()
}

#[test]
fn the_blur_on_yuv_planes_looks_like_the_one_in_rgb() {
    let (scene, mask) = peek::sample_scene(960, 540);
    let served = Served::new(mask.shrink(256, 144));
    let frame = i420_of(&scene);
    // (blur, edges, least PSNR, most share of values over 3 levels off), set a little past what each measures
    for (blur, edges, least, share) in [(6, 3, 44.0, 0.02), (1, 0, 39.0, 0.16), (10, 10, 45.0, 0.01), (4, 5, 43.0, 0.045)] {
        let mut step = step_in("blur", blur, edges);
        let mut got = frame.clone();
        step.process(&mut got, &served);
        let want = in_rgb(&frame, &served, blur, edges, None);
        let (psnr, off, worst) = apart(&Rgb::from_frame(&got).unwrap(), &want);
        // the planes are averaged before the colours are worked out, so saturated colours come out a level or two apart
        assert!(psnr > least && off < share, "blur {blur} edges {edges}: {psnr:.1} dB, {:.3}% off by more than 3, worst {worst}", off * 100.0);
    }
}

#[test]
fn a_picture_on_yuv_planes_looks_like_the_one_in_rgb() {
    let (scene, mask) = peek::sample_scene(960, 540);
    let served = Served::new(mask.shrink(256, 144));
    let frame = i420_of(&scene);
    let behind = peek::sample_scene(480, 270).0;
    let mut step = step_in("picture", 6, 3);
    step.settings.picture = Some(Arc::new(behind.clone()));
    let mut got = frame.clone();
    step.process(&mut got, &served);
    let want = in_rgb(&frame, &served, 6, 3, Some(&behind));
    let (psnr, off, worst) = apart(&Rgb::from_frame(&got).unwrap(), &want);
    assert!(psnr > 60.0 && off < 0.0005, "{psnr:.1} dB, {:.3}% off by more than 3, worst {worst}", off * 100.0);
}

#[test]
fn with_no_one_in_the_mask_the_whole_frame_is_the_background() {
    let (scene, _) = peek::sample_scene(960, 540);
    let served = Served::new(Gray::new(256, 144));
    let frame = i420_of(&scene);
    let mut step = step_in("blur", 6, 3);
    let mut got = frame.clone();
    step.process(&mut got, &served);
    let want = in_rgb(&frame, &served, 6, 3, None);
    let (psnr, off, worst) = apart(&Rgb::from_frame(&got).unwrap(), &want);
    assert!(psnr > 44.0 && off < 0.025, "{psnr:.1} dB, {:.3}% off by more than 3, worst {worst}", off * 100.0);
    assert_ne!(got.data, frame.data);
}

#[test]
fn with_everyone_in_the_mask_the_frame_is_left_as_it_was() {
    let (scene, _) = peek::sample_scene(960, 540);
    let served = Served::new(Gray::filled(256, 144, 255));
    let frame = i420_of(&scene);
    let mut step = step_in("blur", 6, 3);
    let mut got = frame.clone();
    step.process(&mut got, &served);
    assert_eq!(got.data, frame.data);
}

#[test]
fn a_frame_in_yuv_is_hidden_until_a_mask_comes_and_again_if_it_goes() {
    let (scene, mask) = peek::sample_scene(480, 270);
    let frame = i420_of(&scene);
    let mut step = step_in("blur", 6, 3);
    let mut got = frame.clone();
    step.process(&mut got, &Ctx(None, Default::default()));
    assert_ne!(got.data, frame.data, "no mask yet: the room stays hidden");
    step.process(&mut got, &Served::new(mask.shrink(256, 144)));
    assert_ne!(got.data, frame.data);
    let mut lost = frame.clone();
    step.process(&mut lost, &Ctx(None, Default::default()));
    assert_ne!(lost.data, frame.data, "the mask went away and the room stays hidden");
}

#[test]
fn odd_sized_frames_in_yuv_come_out_the_same_size() {
    for (w, h) in [(101usize, 57usize), (7, 5), (2, 2), (640, 361)] {
        let (scene, mask) = peek::sample_scene(w, h);
        let served = Served::new(mask.shrink(256.min(w), 144.min(h)));
        for mode in ["blur", "picture"] {
            let mut step = step_in(mode, 5, 4);
            step.settings.picture = Some(Arc::new(Rgb::filled(8, 8, [10, 200, 30])));
            let mut frame = i420_of(&scene);
            step.process(&mut frame, &served);
            assert_eq!((frame.width as usize, frame.height as usize, frame.data.len()), (w, h, PixelFormat::I420.size(w as u32, h as u32)), "{mode} {w}x{h}");
        }
    }
}

/// Writes a picture as a binary PPM, for looking at.
pub(crate) fn dump_ppm(path: &std::path::Path, rgb: &Rgb) {
    let mut bytes = format!("P6\n{} {}\n255\n", rgb.w, rgb.h).into_bytes();
    bytes.extend_from_slice(&rgb.data);
    std::fs::write(path, bytes).unwrap();
}

/// Reads a binary PPM (no comments).
pub(crate) fn read_ppm(path: &str) -> Rgb {
    let bytes = std::fs::read(path).unwrap();
    let mut parts = bytes.splitn(5, |b| b.is_ascii_whitespace());
    assert_eq!(parts.next().unwrap(), b"P6");
    let mut number = || std::str::from_utf8(parts.next().unwrap()).unwrap().parse::<usize>().unwrap();
    let (w, h, _) = (number(), number(), number());
    let data = parts.next().unwrap().to_vec();
    Rgb { w, h, data }
}

/// Old, new and the gap between them times four, written as PPMs for a look.
pub(crate) fn dump_look(name: &str, old: &Rgb, new: &Rgb) {
    let Ok(dir) = std::env::var("LOOK_DIR") else { return };
    let dir = std::path::Path::new(&dir);
    std::fs::create_dir_all(dir).unwrap();
    let diff = Rgb { w: old.w, h: old.h, data: old.data.iter().zip(&new.data).map(|(a, b)| (a.abs_diff(*b) as u32 * 4).min(255) as u8).collect() };
    dump_ppm(&dir.join(format!("{name}_old.ppm")), old);
    dump_ppm(&dir.join(format!("{name}_new.ppm")), new);
    dump_ppm(&dir.join(format!("{name}_diff4x.ppm")), &diff);
}

/// A hard-edged, saturated card: colour bars, a checkerboard and thin lines in pure colours.
pub(crate) fn test_card(w: usize, h: usize) -> Rgb {
    let bars = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [255, 0, 255], [0, 255, 255], [255, 255, 255], [0, 0, 0]];
    let mut data = Vec::with_capacity(w * h * 3);
    for y in 0..h {
        for x in 0..w {
            let p = if y < h / 3 {
                bars[x * bars.len() / w]
            } else if y < 2 * h / 3 {
                if (x / 24 + y / 24) % 2 == 0 { [255, 40, 0] } else { [0, 60, 255] }
            } else if (x / 3) % 2 == 0 {
                bars[(y * 8 / h) % 8]
            } else {
                [20, 200, 40]
            };
            data.extend_from_slice(&p);
        }
    }
    Rgb { w, h, data }
}

/// A centred ellipse as a person mask at the size the model works at.
pub(crate) fn ellipse_mask(w: usize, h: usize) -> Gray {
    let mut data = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = ((x as f64 + 0.5) / w as f64 - 0.5, (y as f64 + 0.5) / h as f64 - 0.5);
            let d = (dx / 0.18).powi(2) + (dy / 0.38).powi(2);
            data[y * w + x] = (255.0 * (1.5 - d).clamp(0.0, 1.0)) as u8;
        }
    }
    Gray { w, h, data }
}

#[test]
#[ignore = "writes pictures to look at: LOOK_DIR=out LOOK_FRAME=frame.ppm cargo test -- --ignored look_at_background"]
fn look_at_background_blur_old_and_new() {
    let mut pictures = vec![("card", test_card(1920, 1080))];
    if let Ok(path) = std::env::var("LOOK_FRAME") {
        pictures.push(("clip", read_ppm(&path)));
    }
    for (name, scene) in pictures {
        let served = Served::new(ellipse_mask(256, 144));
        let frame = i420_of(&scene);
        let mut step = step_in("blur", 6, 3);
        let mut got = frame.clone();
        step.process(&mut got, &served);
        let want = in_rgb(&frame, &served, 6, 3, None);
        let new = Rgb::from_frame(&got).unwrap();
        let (psnr, off, worst) = apart(&new, &want);
        println!("background blur {name}: {psnr:.1} dB, {:.3}% off by more than 3, worst {worst}", off * 100.0);
        dump_look(&format!("background_{name}"), &want, &new);
    }
}

#[test]
#[ignore = "timing bench, run with --release -- --ignored --nocapture --test-threads 1"]
fn bench_background_at_the_vision_rate() {
    for (w, h) in [(1920usize, 1080usize), (3840, 2160)] {
        let (scene, mask) = peek::sample_scene(w, h);
        let served = Served::new(mask.shrink(256, 144));
        let source = i420_of(&scene);
        let mut step = step_in("blur", 6, 3);
        let mut frame = source.clone();
        step.process(&mut frame, &served);
        // a new mask every third frame, as the vision service makes them
        let mut n = 0usize;
        let mut run = || {
            n += 1;
            if n.is_multiple_of(3) {
                for (_, m) in served.made.borrow_mut().iter_mut() {
                    *m = Arc::new(m.to_vec());
                }
            }
            let mut frame = source.clone();
            step.process(&mut frame, &served);
        };
        run();
        let start = std::time::Instant::now();
        (0..60).for_each(|_| run());
        println!("background blur {w}x{h} vision rate, mean wall ms: {:.2}", start.elapsed().as_secs_f64() * 1000.0 / 60.0);
    }
}

#[test]
fn kept_expanded_masks_and_blur_weights_give_what_a_fresh_step_gives_in_yuv() {
    let (w, h) = (160, 90);
    let (scene, mask) = peek::sample_scene(w, h);
    let served = Served::new(mask.shrink(40, 22));
    let source = i420_of(&scene);
    let mut kept = step_in("blur", 4, 3);
    // frames on the same mask, then the edge setting and the strength move, then a new mask
    for round in 0..6 {
        if round == 2 {
            kept.settings.edges = 6;
        }
        if round == 3 {
            kept.settings.blur = 9;
        }
        if round == 5 {
            for (_, m) in served.made.borrow_mut().iter_mut() {
                *m = Arc::new(m.iter().map(|v| 255 - v).collect());
            }
        }
        let mut fresh = step_in("blur", kept.settings.blur, kept.settings.edges);
        let (mut a, mut b) = (source.clone(), source.clone());
        kept.process(&mut a, &served);
        fresh.process(&mut b, &served);
        assert!(a.data == b.data, "round {round}");
    }
}

/// One quarter-size mask whatever the frame size, as the vision service hands it out when two sizes round to the same quarter.
struct OneMask(Arc<Vec<u8>>);

impl FrameContext for OneMask {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, _: &Frame) -> Option<Arc<Vec<u8>>> {
        Some(self.0.clone())
    }
    fn person_mask_at(&self, _: &Frame, _: usize, _: usize) -> Option<Arc<Vec<u8>>> {
        Some(self.0.clone())
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

#[test]
fn a_resize_that_keeps_the_quarter_size_mask_gives_what_a_fresh_step_gives() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = OneMask(Arc::new(mask.shrink(40, 22).data.clone()));
    let mut kept = step_in("blur", 4, 3);
    // 160x90 to 162x90 keeps the 40x22 mask, then to 163x88 and back
    for (w, h) in [(160, 90), (162, 90), (163, 88), (160, 90), (162, 90)] {
        let (scene, _) = peek::sample_scene(w, h);
        let source = i420_of(&scene);
        let mut fresh = step_in("blur", 4, 3);
        let (mut a, mut b) = (source.clone(), source.clone());
        kept.process(&mut a, &served);
        fresh.process(&mut b, &served);
        assert!(a.data == b.data, "{w}x{h}");
    }
    let _ = scene;
}

// ── The High quality cutout ─────────────────────────────────────────────

/// A normal mask with the person on the left and a high quality one with the person on the right, and how often each is asked for.
struct TwoMasks(Gray, Gray, std::cell::Cell<(u32, u32)>);

impl FrameContext for TwoMasks {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        self.2.set((self.2.get().0 + 1, self.2.get().1));
        Some(Arc::new(self.0.data.clone()))
    }
    fn person_mask_hq(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        self.2.set((self.2.get().0, self.2.get().1 + 1));
        Some(Arc::new(self.1.data.clone()))
    }
    fn person_mask_hq_at(&self, _frame: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
        self.2.set((self.2.get().0, self.2.get().1 + 1));
        Some(Arc::new(self.1.shrink(w, h).data.to_vec()))
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn right_mask(w: usize, h: usize) -> Gray {
    Gray { w, h, data: (0..w * h).map(|i| if i % w >= w / 2 { 255 } else { 0 }).collect() }
}

#[test]
fn the_steady_cutout_is_used_unless_another_is_picked_and_only_that_is_kept_in_the_settings() {
    let mut rig = Rig::new(None, vision::READY);
    assert_eq!(rig.shown("cutout"), json!(0));
    assert_eq!(rig.plugin.get_config(), json!({"mode": "off", "blur": 6, "edges": 3, "picture": ""}));
    rig.set_mode("blur");
    rig.ui("cutout-picked", vec![json!(2)]);
    assert_eq!(rig.shown("cutout"), json!(2));
    assert_eq!(rig.plugin.get_config()["high_quality"], json!(true));
    // a saved setting, a preset and a damaged value
    let saved = rig.plugin.get_config();
    let mut other = Rig::new(None, vision::READY);
    other.plugin.set_config(&saved).unwrap();
    assert_eq!(other.plugin.cutout, Cutout::HighQuality);
    other.plugin.set_config(&json!({"mode": "blur", "high_quality": "yes"})).unwrap();
    assert_eq!(other.plugin.cutout, Cutout::Steady);
    rig.ui("cutout-picked", vec![json!(1)]);
    let strict = rig.plugin.get_config();
    assert_eq!((&strict["cutout"], strict.get("high_quality")), (&json!("strict"), None));
    other.plugin.set_config(&strict).unwrap();
    assert_eq!(other.plugin.cutout, Cutout::Strict);
    other.plugin.set_config(&json!({"mode": "blur", "cutout": "of a later version"})).unwrap();
    assert_eq!(other.plugin.cutout, Cutout::Steady);
    rig.ui("cutout-picked", vec![json!(0)]);
    assert_eq!(rig.plugin.get_config(), json!({"mode": "blur", "blur": 6, "edges": 3, "picture": ""}));
    assert!(rig.host.calls.iter().filter(|c| *c == "refresh_frame_step").count() >= 3, "each change reaches the stream");
}

#[test]
fn the_frame_step_asks_for_the_high_quality_mask_only_with_it_switched_on() {
    let (w, h) = (64, 36);
    let mut rig = Rig::new(None, vision::READY);
    rig.set_mode("blur");
    rig.ui("edges-moved", vec![json!(0)]);
    let ctx = TwoMasks(half_mask(w, h), right_mask(w, h), Default::default());
    let frame = stripes(w, h);
    let run = |rig: &mut Rig| {
        let mut f = frame_of(&frame);
        if let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = rig.plugin.frame_step() {
            step.process(&mut f, &ctx);
        }
        Rgb::from_frame(&f).unwrap()
    };
    run(&mut rig);
    assert_eq!(ctx.2.get(), (0, 0), "the normal cutout asks the service for nothing");
    rig.ui("cutout-picked", vec![json!(2)]);
    let better = run(&mut rig);
    assert_eq!(ctx.2.get(), (0, 1), "the normal one isn't asked for as well");
    assert_eq!(column(&better, 44, 64), column(&frame, 44, 64));
    assert_ne!(column(&better, 0, 20), column(&frame, 0, 20), "and the left is blurred now");
}

#[test]
fn a_frame_in_yuv_gets_the_high_quality_mask_too() {
    let (scene, mask) = peek::sample_scene(480, 270);
    let frame = i420_of(&scene);
    let ctx = TwoMasks(Gray::filled(mask.w, mask.h, 255), Gray::filled(mask.w, mask.h, 255), Default::default());
    let mut out = frame.clone();
    step_in("blur", 6, 3).process(&mut out, &ctx);
    assert_eq!(ctx.2.get(), (0, 1), "only the high quality one is asked, at the quarter size");
    assert_eq!(out.data, frame.data, "everyone in the mask: the frame is left as it was");
}

#[test]
fn a_service_with_no_high_quality_model_gives_the_normal_mask() {
    // Ctx leaves person_mask_hq as it is: the default is person_mask
    let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
    rig.set_mode("blur");
    rig.ui("edges-moved", vec![json!(0)]);
    let before = rig.process(&stripes(64, 36));
    rig.ui("cutout-picked", vec![json!(2)]);
    assert_eq!(rig.process(&stripes(64, 36)), before);
    assert_eq!(rig.ctx.1.get(), 2);
}

#[test]
fn the_high_quality_cutout_is_the_normal_one_while_the_service_has_nothing_to_give() {
    let (scene, _) = peek::sample_scene(640, 360);
    let nothing = Ctx(None, Default::default());
    let run = |high: bool| {
        let mut step = step_in("blur", 6, 3);
        step.settings.cutout = if high { Cutout::HighQuality } else { Cutout::Steady };
        let mut out = i420_of(&scene);
        step.process(&mut out, &nothing);
        out
    };
    let out = run(true);
    assert_ne!(out.data, i420_of(&scene).data, "the room is blurred");
    assert_eq!(out.data, run(false).data);
}

#[test]
fn the_card_offers_the_cutouts_download_and_says_the_normal_one_is_used_meanwhile() {
    let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
    rig.host.matting = Some(vision::MISSING.into());
    rig.host.matting_pack = VisionPack { available: true, size_mb: 26, ..VisionPack::default() };
    rig.set_mode("blur");
    rig.ui("edges-moved", vec![json!(0)]);
    assert_eq!(rig.shown("cutout-text"), json!(""), "nothing while another one is picked");
    rig.ui("cutout-picked", vec![json!(2)]);
    assert_eq!(rig.shown("cutout-text"), json!("One-time download required (about 26 MB). Until then the normal cutout is used."));
    assert_eq!(rig.shown("cutout-download"), json!(true));
    // the picture is not held up meanwhile
    let out = rig.process(&stripes(64, 36));
    assert_eq!(column(&out, 0, 20), column(&stripes(64, 36), 0, 20));
    rig.ui("cutout-download-clicked", vec![]);
    assert!(rig.host.calls.iter().any(|c| c == "download_matting"));
    assert!(!rig.host.calls.iter().any(|c| c == "download_vision"), "the vision pack is another download");
    rig.host.matting_pack.downloading = true;
    rig.host.matting_pack.size = 100;
    rig.host.matting_pack.done = 25;
    rig.event(Event::VisionDownloadProgress { done: 25, size: 100 });
    assert_eq!(rig.shown("cutout-text"), json!("Downloading… 25%"));
    rig.host.matting_pack = VisionPack { ready: true, available: true, size_mb: 26, ..VisionPack::default() };
    rig.host.matting = Some(vision::FAILED.into());
    rig.event(Event::MattingStateChanged { state: vision::FAILED.into() });
    assert!(rig.shown("cutout-text").as_str().unwrap().contains("didn't load"));
    rig.host.matting = Some(vision::READY.into());
    rig.event(Event::MattingStateChanged { state: vision::READY.into() });
    assert_eq!(rig.shown("cutout-text"), json!(""));
}

// ── Cut-in ──────────────────────────────────────────────────────────────

fn person_area(mask: &Gray) -> u64 {
    mask.data.iter().map(|&v| v as u64).sum()
}

#[test]
fn cut_in_zero_leaves_the_mask_and_a_positive_one_shrinks_the_person() {
    let mask = soft_mask(256, 144);
    for edges in [0, 3, 8] {
        assert_eq!(mask.soften_cut(edges, 0), mask.soften(edges));
    }
    assert_eq!(mask.cut_in(0), mask);
    let (mut last, mut last_soft) = (person_area(&mask), person_area(&mask.soften(3)));
    for cut in 1..=10 {
        let area = person_area(&mask.cut_in(cut));
        let soft = person_area(&mask.soften_cut(3, cut));
        assert!(area < last && soft < last_soft, "cut-in {cut}: {area} vs {last}, {soft} vs {last_soft}");
        (last, last_soft) = (area, soft);
    }
    // the border of a picture isn't a person's edge
    let whole = Gray::filled(32, 18, 255);
    assert_eq!(whole.cut_in(5), whole);
}

#[test]
fn cut_in_is_saved_only_when_set_and_clamped_and_reaches_the_stream() {
    let mut rig = Rig::new(None, vision::READY);
    rig.set_mode("blur");
    assert_eq!(rig.shown("cut-in"), json!(0));
    assert!(rig.plugin.get_config().get("cut_in").is_none());
    rig.ui("cut-in-moved", vec![json!(4.4)]);
    assert_eq!((rig.shown("cut-in"), rig.shown("cut-in-text")), (json!(4), json!("4")));
    assert_eq!(rig.plugin.get_config()["cut_in"], json!(4));
    let saved = rig.plugin.get_config();
    let mut other = Rig::new(None, vision::READY);
    other.plugin.set_config(&saved).unwrap();
    assert_eq!(other.plugin.cut_in, 4);
    other.plugin.set_config(&json!({"mode": "blur", "cut_in": 99})).unwrap();
    assert_eq!(other.plugin.cut_in, 10);
    other.plugin.set_config(&json!({"mode": "blur", "cut_in": "x"})).unwrap();
    assert_eq!(other.plugin.cut_in, 0);
    assert!(rig.host.calls.iter().any(|c| c == "refresh_frame_step"));
}

#[test]
fn cut_in_pulls_the_high_quality_cutout_in() {
    let (w, h) = (96, 54);
    let source = stripes(w, h);
    let ctx = TwoMasks(half_mask(w, h), half_mask(w, h), Default::default());
    let mut plain = step_in("blur", 4, 0);
    let mut cut = step_in("blur", 4, 0);
    cut.settings.cut_in = 3;
    let (mut a, mut b) = (frame_of(&source), frame_of(&source));
    plain.process(&mut a, &ctx);
    cut.process(&mut b, &ctx);
    let (a, b) = (Rgb::from_frame(&a).unwrap(), Rgb::from_frame(&b).unwrap());
    // the person is the left half: the columns just inside its edge are the room's now
    assert_eq!(column(&a, 44, 46), column(&source, 44, 46));
    assert_ne!(column(&b, 44, 46), column(&source, 44, 46));
    assert_eq!(column(&b, 0, 20), column(&source, 0, 20), "the middle of the person stays");
}

#[test]
fn cut_in_on_yuv_planes_looks_like_the_one_in_rgb() {
    let (scene, mask) = peek::sample_scene(960, 540);
    let served = Served::new(mask.shrink(256, 144));
    let frame = i420_of(&scene);
    for cut in [2, 5, 10] {
        let mut step = step_in("blur", 6, 3);
        step.settings.cut_in = cut;
        let mut got = frame.clone();
        step.process(&mut got, &served);
        let rgb = Rgb::from_frame(&frame).unwrap();
        let whole = Gray { w: rgb.w, h: rgb.h, data: served.at(rgb.w, rgb.h).to_vec() };
        let mut want = frame.clone();
        compose(&rgb, &whole.soften_cut(3, cut), &blurred(&rgb, 6, Some(&whole))).write_to(&mut want);
        let (psnr, off, worst) = apart(&Rgb::from_frame(&got).unwrap(), &Rgb::from_frame(&want).unwrap());
        assert!(psnr > 44.0 && off < 0.03, "cut-in {cut}: {psnr:.1} dB, {:.3}% off by more than 3, worst {worst}", off * 100.0);
    }
}

#[test]
fn reset_puts_the_settings_back_and_goes_dark() {
    let mut rig = Rig::new(None, "ready");
    rig.set_mode("blur");
    rig.ui("blur-moved", vec![json!(9)]);
    rig.ui("edges-moved", vec![json!(7)]);
    assert_eq!(rig.shown("reset-shown"), json!(true));
    rig.ui("reset-clicked", vec![]);
    assert_eq!(rig.plugin.get_config(), BackgroundPlugin::new().get_config());
    assert_eq!(rig.shown("reset-shown"), json!(false));
    assert!(rig.host.calls.iter().any(|c| c == "schedule_save"));
}

#[test]
fn the_declared_settings_round_trip() {
    telescope_core::testing::settings_round_trip(&mut BackgroundPlugin::new(), &mut telescope_core::testing::FakeHost::new());
}

#[test]
fn background_never_blocks_unattended_phone_photos() {
    let mut rig = Rig::new(None, "ready");
    assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)), "off hides nothing");
    rig.set_mode("blur");
    assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    let told = rig.host.hiding.len();
    rig.set_mode("picture");
    assert_eq!(rig.host.hiding.len(), told, "still a comfort effect: not said again");
    rig.set_mode("off");
    assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
}

#[test]
fn background_settings_refreshes_keep_frames_non_black_without_a_new_mask() {
    let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
    rig.set_mode("blur");
    let source = Rgb::filled(64, 36, [80, 120, 180]);
    for (callback, value) in [("blur-moved", json!(8)), ("edges-moved", json!(7)), ("cut-in-moved", json!(2)), ("cutout-picked", json!(1)), ("mode-picked", json!(2))] {
        rig.ui(callback, vec![value]);
        let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = rig.plugin.frame_step() else { panic!("Background step") };
        assert!(!step.hides(), "{callback}: Background must not trigger a pipeline blackout");
        for context in [&rig.ctx, &Ctx(None, Default::default())] {
            let mut frame = frame_of(&source);
            step.process(&mut frame, context);
            let rgb = Rgb::from_frame(&frame).unwrap();
            assert!(rgb.data.iter().all(|&v| v > 0), "{callback}: the current frame remains visible");
        }
        assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    }
}

#[test]
fn shutdown_does_not_change_the_background_capture_status() {
    let mut rig = Rig::new(None, "ready");
    rig.set_mode("blur");
    assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    rig.plugin.shutdown(&mut rig.host);
    assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    let told = rig.host.hiding.len();
    rig.plugin.shutdown(&mut rig.host);
    assert_eq!(rig.host.hiding.len(), told, "nothing to let go of twice");
}

#[test]
fn the_host_hears_again_when_the_panels_move_to_a_camera_with_the_same_settings() {
    let mut rig = Rig::new(None, "ready");
    rig.set_mode("blur");
    let told = rig.host.hiding.len();
    // The next camera's settings arrive (here the same ones), then the panels are on it
    let cfg = rig.plugin.get_config();
    rig.plugin.set_config(&cfg).unwrap();
    rig.event(Event::PhonesChanged { count: 1 });
    assert_eq!(rig.host.hiding.len(), told + 1, "the new camera's settings are told");
    assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    // A camera shown again with nothing else changing is told too
    rig.event(Event::SourceShown { source_id: "b".into() });
    assert_eq!(rig.host.hiding.len(), told + 2);
    // Settings that didn't move, nothing shown: nothing said
    rig.event(Event::PhonesChanged { count: 1 });
    assert_eq!(rig.host.hiding.len(), told + 2);
}

// ── Cut out ─────────────────────────────────────────────────────────────

/// The step as a plugin hands it out, for a stream that asks for its cut-out or not.
fn cutting(wanted: bool, mode: &str) -> Step {
    let step = step_in(mode, 4, 3);
    step.wanted.set("phone", wanted);
    step
}

#[test]
fn a_stream_that_wants_its_cut_out_gets_the_soft_mask_as_alpha_on_yuv_planes() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let frame = i420_of(&scene);
    for mode in ["blur", "picture"] {
        let (mut with, mut without) = (frame.clone(), frame.clone());
        let mut step = cutting(true, mode);
        step.process(&mut with, &served);
        cutting(false, mode).process(&mut without, &served);
        assert!(without.alpha().is_none(), "nothing is attached unless it is wanted");
        assert!(with.data == without.data, "{mode}: the picture itself is what it is today");
        let alpha = with.alpha().expect("a cut-out");
        assert_eq!((alpha.w, alpha.h, alpha.premultiplied), (160, 90, false), "the room's blur is under the person, so the colour isn't multiplied");
        let soft = &step.quarter.as_ref().unwrap().wide.as_ref().unwrap().luma;
        assert_eq!(&alpha.data, soft, "the mask the person was laid over the background with");
        assert!(alpha.data.contains(&255) && alpha.data.contains(&0), "a person and a room");
    }
}

#[test]
fn a_stream_that_wants_its_cut_out_gets_the_soft_mask_as_alpha_on_rgb_frames() {
    let (w, h) = (96, 54);
    let source = stripes(w, h);
    let ctx = TwoMasks(half_mask(w, h), half_mask(w, h), Default::default());
    let (mut with, mut without) = (frame_of(&source), frame_of(&source));
    cutting(true, "blur").process(&mut with, &ctx);
    cutting(false, "blur").process(&mut without, &ctx);
    assert!(with.data == without.data && without.alpha().is_none());
    let want = half_mask(w, h).soften_cut(3, 0);
    assert_eq!(with.alpha().expect("a cut-out").data, want.data);
}

#[test]
fn nobody_in_the_mask_is_a_cut_out_with_nothing_in_it() {
    let (scene, _) = peek::sample_scene(160, 90);
    let frame = i420_of(&scene);
    let mut empty = frame.clone();
    cutting(true, "blur").process(&mut empty, &Served::new(Gray::filled(40, 22, 0)));
    assert!(empty.alpha().expect("a cut-out").data.iter().all(|&a| a == 0));
}

#[test]
fn missing_or_empty_background_coverage_keeps_the_rendered_backdrop_on_opaque_outputs() {
    let source = stripes(160, 90);
    for frame in [frame_of(&source), i420_of(&source)] {
        for mode in ["blur", "picture"] {
            for missing in [false, true] {
                let ctx = Ctx((!missing).then(|| Gray::filled(160, 90, 0)), Default::default());
                let picture = Some(Arc::new(Rgb::filled(20, 10, [40, 170, 220])));
                let (mut cut, mut opaque) = (frame.clone(), frame.clone());
                let mut with = cutting(true, mode);
                with.settings.picture = picture.clone();
                with.process(&mut cut, &ctx);
                let mut without = cutting(false, mode);
                without.settings.picture = picture;
                without.process(&mut opaque, &ctx);
                assert!(cut.alpha().unwrap().data.iter().all(|&a| a == 0), "transparent outputs retain the empty cutout");
                let flat = cut.flattened([0, 0, 0]);
                assert_eq!(flat.data, opaque.data, "{:?}, {mode}, missing {missing}", frame.format);
                assert!(flat.alpha().is_none());
                assert!(flat.data.iter().any(|&v| v > 16));
            }
        }
    }
}

#[test]
fn card_textures_and_cutout_share_one_mask_snapshot_even_if_inference_finishes_between_them() {
    struct Changing {
        calls: std::cell::Cell<u32>,
        first_missing: bool,
    }
    impl FrameContext for Changing {
        fn source_id(&self) -> &str { "phone" }
        fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> { None }
        fn background_mask_at(&self, _frame: &Frame, w: usize, h: usize, _high: bool) -> Option<Arc<Vec<u8>>> {
            let call = self.calls.replace(self.calls.get() + 1);
            if call == 0 && self.first_missing {
                return None;
            }
            Some(Arc::new((0..w * h).map(|i| if (i % w < w / 2) == (call == 0) { 255 } else { 0 }).collect()))
        }
        fn colour_preview(&self, frame: &Frame) -> Frame { frame.clone() }
    }
    let source = stripes(160, 90);
    for frame in [frame_of(&source), i420_of(&source)] {
        for first_missing in [false, true] {
            let ctx = Changing { calls: Default::default(), first_missing };
            let mut step = cutting(true, "blur");
            step.settings.edges = 0;
            let textures = step.card_textures(&frame, &ctx).unwrap();
            let alpha = step.card_cut_out(&frame, &ctx).unwrap();
            assert_eq!(ctx.calls.get(), 1, "one inference snapshot for both requests");
            if first_missing {
                assert!(textures.is_empty());
                assert!(alpha.data.iter().all(|&a| a == 0));
                let mut rendered = frame.clone();
                rendered.set_alpha(alpha);
                assert_eq!(rendered.flattened([0, 0, 0]).data, frame.data);
            } else {
                let cutout = textures.iter().find(|(name, _)| name == BLUR_CUTOUT).unwrap();
                assert_eq!(cutout.1.data[0], 255);
                assert_eq!(alpha.data[0], 255);
                assert_eq!(*alpha.data.last().unwrap(), 0);
            }
            let mut next = frame.clone();
            next.number += 1;
            step.card_textures(&next, &ctx);
            let alpha = step.card_cut_out(&next, &ctx).unwrap();
            assert_eq!(ctx.calls.get(), 2, "the next frame receives a fresh snapshot");
            assert_eq!(alpha.data[0], 0);
            assert_eq!(*alpha.data.last().unwrap(), 255);
        }
    }
}

#[test]
fn the_card_ways_cut_out_is_the_one_the_cpu_way_makes() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let frame = i420_of(&scene);
    let mut cpu = frame.clone();
    cutting(true, "blur").process(&mut cpu, &served);
    let mut step = cutting(true, "blur");
    let alpha = step.card_cut_out(&frame, &served).expect("a cut-out for the card's frame");
    assert_eq!(alpha.data, cpu.alpha().unwrap().data);
    assert!(Arc::ptr_eq(&alpha, &step.card_cut_out(&frame, &served).unwrap()), "made once while the mask stays the same");
    // on RGB frames
    let (w, h) = (96, 54);
    let source = stripes(w, h);
    let ctx = TwoMasks(half_mask(w, h), half_mask(w, h), Default::default());
    let (rgb, mut on_cpu) = (frame_of(&source), frame_of(&source));
    cutting(true, "blur").process(&mut on_cpu, &ctx);
    let alpha = cutting(true, "blur").card_cut_out(&rgb, &ctx).expect("a cut-out");
    assert_eq!(alpha.data, on_cpu.alpha().unwrap().data);
}

#[test]
fn the_card_way_gives_no_cut_out_to_a_stream_not_asking_or_one_that_has_it() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let frame = i420_of(&scene);
    assert!(cutting(false, "blur").card_cut_out(&frame, &served).is_none());
    let mut has = frame.clone();
    assert!(has.set_alpha(Arc::new(Alpha::new(160, 90, vec![9; 160 * 90], true))));
    assert!(cutting(true, "blur").card_cut_out(&has, &served).is_none(), "the first one attached wins");
}

#[test]
fn a_cut_out_another_step_made_is_kept_and_a_stream_not_asking_is_left_alone() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let mut frame = i420_of(&scene);
    let first = Arc::new(Alpha::new(160, 90, vec![9; 160 * 90], true));
    assert!(frame.set_alpha(first.clone()));
    cutting(true, "blur").process(&mut frame, &served);
    assert!(Arc::ptr_eq(frame.alpha().unwrap(), &first), "the first one attached wins");
    // a stream that isn't the one asking
    let step = step_in("blur", 4, 3);
    step.wanted.set("somewhere else", true);
    let mut other = i420_of(&scene);
    let mut step = step;
    step.process(&mut other, &served);
    assert!(other.alpha().is_none());
}

#[test]
fn the_mask_is_made_into_an_alpha_plane_once_while_it_stays_the_same() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let mut step = cutting(true, "blur");
    let (mut a, mut b) = (i420_of(&scene), i420_of(&scene));
    step.process(&mut a, &served);
    step.process(&mut b, &served);
    assert!(Arc::ptr_eq(a.alpha().unwrap(), b.alpha().unwrap()));
    step.settings.edges = 6;
    let mut c = i420_of(&scene);
    step.process(&mut c, &served);
    assert_ne!(a.alpha().unwrap().data, c.alpha().unwrap().data, "a new edge setting is a new cut-out");
}

#[test]
fn the_plugins_steps_hear_which_streams_want_a_cut_out_without_being_made_again() {
    let mut rig = Rig::new(None, "ready");
    rig.set_mode("blur");
    let Some(FrameStep::Either(_, mut step)) = rig.plugin.frame_step() else { panic!("blur") };
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let mut before = i420_of(&scene);
    step.process(&mut before, &served);
    assert!(before.alpha().is_none());
    rig.event(Event::CutOutWanted { source_id: "phone".into(), on: true });
    let mut during = i420_of(&scene);
    step.process(&mut during, &served);
    assert!(during.alpha().is_some());
    rig.event(Event::CutOutWanted { source_id: "phone".into(), on: false });
    let mut after = i420_of(&scene);
    step.process(&mut after, &served);
    assert!(after.alpha().is_none());
}

#[test]
fn wanting_a_cut_out_switches_blur_on_and_the_last_stream_letting_go_puts_it_back() {
    let mut rig = Rig::new(None, "ready");
    assert!(rests(&mut rig), "off to start with");
    let told = rig.host.calls.iter().filter(|c| *c == "refresh_frame_step").count();
    rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
    assert_eq!(rig.plugin.mode_name(), "blur");
    assert!(!rests(&mut rig));
    assert_eq!(rig.shown("mode"), json!(1));
    assert!(rig.host.calls.iter().filter(|c| *c == "refresh_frame_step").count() > told, "the stream is given the step");
    assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    // it isn't what was chosen, so it isn't what is saved, and a second stream changes nothing
    assert_eq!(rig.plugin.get_config()["mode"], json!("off"));
    rig.event(Event::CutOutWanted { source_id: "b".into(), on: true });
    rig.event(Event::CutOutWanted { source_id: "a".into(), on: false });
    assert_eq!(rig.plugin.mode_name(), "blur", "b still wants it");
    rig.event(Event::CutOutWanted { source_id: "b".into(), on: false });
    assert_eq!(rig.plugin.mode_name(), "off");
    assert!(rests(&mut rig));
    assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
}

#[test]
fn a_mode_somebody_picked_is_never_switched_or_put_back() {
    for mode in ["blur", "picture"] {
        let mut rig = Rig::new(None, "ready");
        rig.set_mode(mode);
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: false });
        assert_eq!(rig.plugin.mode_name(), mode);
    }
    // taking over while it is switched on keeps the pick
    let mut rig = Rig::new(None, "ready");
    rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
    rig.set_mode("blur");
    assert_eq!(rig.plugin.get_config()["mode"], json!("blur"));
    rig.event(Event::CutOutWanted { source_id: "a".into(), on: false });
    assert_eq!(rig.plugin.mode_name(), "blur");
    // and a camera's settings arriving are the camera's own
    let mut rig = Rig::new(None, "ready");
    rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
    rig.plugin.set_config(&json!({"mode": "picture"})).unwrap();
    rig.event(Event::CutOutWanted { source_id: "a".into(), on: false });
    assert_eq!(rig.plugin.mode_name(), "picture");
}

#[test]
fn only_the_camera_shown_has_its_background_switched_on() {
    let mut rig = Rig::new(None, "ready");
    rig.host.focused = Some("shown".into());
    rig.event(Event::CutOutWanted { source_id: "behind".into(), on: true });
    assert_eq!(rig.plugin.mode_name(), "off", "the settings here are the shown camera's");
    rig.event(Event::CutOutWanted { source_id: "shown".into(), on: true });
    assert_eq!(rig.plugin.mode_name(), "blur");
}

#[test]
fn a_stream_behind_the_panels_is_cut_out_while_asked_with_the_steps_it_has() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    // the steps from before the ask, and the ones from while its blur was switched on for it
    for asked_before in [false, true] {
        let mut rig = Rig::new(None, "ready");
        rig.host.focused = Some("phone".into());
        let ask = |on: bool| Event::CutOutWanted { source_id: "phone".into(), on };
        if asked_before {
            rig.event(ask(true));
            assert_eq!(rig.plugin.mode_name(), "blur");
        }
        let Some(FrameStep::Either(_, mut step)) = rig.plugin.frame_step() else { panic!("the blur, on the card where there's room") };
        rig.host.focused = Some("another".into());
        rig.event(ask(true));
        assert_eq!(step.touch(&served), Touch::Changes);
        assert!(!step.idle(Some("phone"), false) && step.idle(Some("another"), false), "only the stream that was asked");
        assert!(step.idle(Some("phone"), true), "Chroma key made the cut-out already");
        assert!(step.card_cut_out(&i420_of(&scene), &served).is_some_and(|a| a.data.contains(&255) && a.data.contains(&0)), "the card's way gives it too");
        let mut asked = i420_of(&scene);
        step.process(&mut asked, &served);
        assert!(asked.alpha().is_some_and(|a| a.data.contains(&255) && a.data.contains(&0)));
        rig.event(ask(false));
        assert!(step.idle(None, false) && step.idle(Some("phone"), false) && step.touch(&served) == Touch::Nothing);
        let mut let_go = i420_of(&scene);
        step.process(&mut let_go, &served);
        assert!(let_go.alpha().is_none() && let_go.data == i420_of(&scene).data, "no blur stays on it");
    }
}

#[test]
fn a_frame_the_card_lost_after_its_cut_out_was_made_is_still_blurred() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let mut on_the_cpu = i420_of(&scene);
    cutting(true, "off").process(&mut on_the_cpu, &served);
    assert_ne!(on_the_cpu.data, i420_of(&scene).data);
    let mut step = cutting(true, "off");
    let mut lost = i420_of(&scene);
    let alpha = step.card_cut_out(&lost, &served).expect("a cut-out for the card's frame");
    assert!(lost.set_alpha(alpha));
    step.process(&mut lost, &served);
    assert_eq!(lost.data, on_the_cpu.data);
    let mut keyed = i420_of(&scene);
    assert!(keyed.set_alpha(Arc::new(Alpha::new(160, 90, vec![9; 160 * 90], true))));
    step.process(&mut keyed, &served);
    assert_eq!(keyed.data, i420_of(&scene).data, "Chroma key's own is left as it is");
}

#[test]
fn settings_arriving_with_off_still_leave_a_wanted_cut_out_its_blur() {
    let mut rig = Rig::new(None, "ready");
    rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
    rig.plugin.set_config(&json!({"mode": "off"})).unwrap();
    rig.event(Event::SourceShown { source_id: "a".into() });
    assert_eq!(rig.plugin.mode_name(), "blur");
    assert_eq!(rig.plugin.get_config()["mode"], json!("off"), "still not saved as chosen");
}

#[test]
fn chroma_key_making_the_cut_out_leaves_the_background_off() {
    let mut rig = Rig::new(None, "ready");
    rig.host.share("chroma_key", "keying", Some(json!(true))).unwrap();
    rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
    assert_eq!(rig.plugin.mode_name(), "off");
    rig.host.share("chroma_key", "keying", Some(json!(false))).unwrap();
    rig.event(Event::SharedChanged { key: "chroma_key.keying".into() });
    assert_eq!(rig.plugin.mode_name(), "blur", "the key went off, so Background makes it");
    rig.host.share("chroma_key", "keying", Some(json!(true))).unwrap();
    rig.event(Event::SharedChanged { key: "chroma_key.keying".into() });
    assert_eq!(rig.plugin.mode_name(), "off");
}

#[test]
fn cached_quarter_alpha_does_not_rebuild_luma() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let mut step = cutting(true, "blur");
    step.process(&mut i420_of(&scene), &served);
    let quarter = step.quarter.as_mut().unwrap();
    let alpha = quarter.alpha((160, 90));
    quarter.wide = None;
    assert!(Arc::ptr_eq(&alpha, &quarter.alpha((160, 90))));
    assert!(quarter.wide.is_none(), "cached alpha needs no luma construction");
}

#[test]
fn disabling_either_cut_out_consumer_keeps_background_until_both_release() {
    for (first, second) in [("composite", "spout_send"), ("spout_send", "composite")] {
        let mut rig = Rig::new(None, "ready");
        for owner in [first, second] {
            rig.event(Event::CutOutWantedBy { owner: owner.into(), source_id: "phone".into(), on: true });
            rig.event(Event::CutOutWanted { source_id: "phone".into(), on: true });
        }
        rig.event(Event::CutOutWantedBy { owner: first.into(), source_id: "phone".into(), on: false });
        rig.event(Event::CutOutWanted { source_id: "phone".into(), on: false });
        assert_eq!(rig.plugin.mode_name(), "blur");
        assert!(rig.plugin.wanted.has("phone"));
        rig.event(Event::CutOutWantedBy { owner: second.into(), source_id: "phone".into(), on: false });
        rig.event(Event::CutOutWanted { source_id: "phone".into(), on: false });
        assert_eq!(rig.plugin.mode_name(), "off");
        assert!(!rig.plugin.wanted.any());
    }
}

#[test]
fn what_only_the_processor_s_way_uses_is_let_go_after_a_while_on_the_card() {
    let (scene, _) = crate::peek::sample_scene(320, 180);
    let mut data = vec![0; PixelFormat::I420.size(320, 180)];
    telescope_core::image::rgb_to_420(&scene.data, 320, 180, &mut data, false);
    let picture = Frame::new(320, 180, PixelFormat::I420, data);
    let nobody_asked = Held(Arc::new(half_mask(320, 180).data.clone()).into());
    let mut step = step_in("blur", 4, 3);
    step.settings.cutout = Cutout::Steady;
    step.process(&mut picture.clone(), &nobody_asked);
    (1..CARD_FOR_A_WHILE).for_each(|_| assert!(step.card_person(&picture, &nobody_asked).is_some()));
    assert!(step.finder.is_some(), "kept for a card that is only free for a moment");
    step.card_person(&picture, &nobody_asked);
    assert!(step.finder.is_none() && step.quarter.is_none() && step.spares.is_empty());
}

#[test]
fn a_saved_picture_on_a_drive_that_doesnt_answer_holds_nothing_up() {
    let answers = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let drive = answers.clone();
    let reader: PictureReader = Arc::new(move |_| {
        while !drive.load(std::sync::atomic::Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        Ok(Frame::new(4, 4, PixelFormat::Rgba, [200, 0, 0, 255].repeat(16)))
    });
    let mut r = Rig::with(BackgroundPlugin::with_reader(reader), None, vision::READY);
    let late = answers.clone();
    let (tell, told) = std::sync::mpsc::channel::<()>();
    let gives_up = std::thread::spawn(move || {
        let _ = told.recv_timeout(std::time::Duration::from_secs(4));
        late.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let began = std::time::Instant::now();
    r.plugin.set_config(&json!({"mode": "blur", "picture": "/away/beach.png"})).unwrap();
    assert!(began.elapsed() < std::time::Duration::from_secs(3), "waited {:?}", began.elapsed());
    assert!(r.plugin.picture.is_none() && r.plugin.picture_problem.is_empty(), "nothing is known yet");
    tell.send(()).unwrap();
    gives_up.join().unwrap();
    r.settle();
    assert!(r.plugin.picture.is_some());
    assert_eq!(r.plugin.mode_name(), "blur", "the settings' picture changes nothing else");
}
