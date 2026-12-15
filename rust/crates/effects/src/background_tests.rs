//! Background tests.

use super::*;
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
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: callback.into(), args });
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

    /// process_frame: the frame after the step as it is now.
    fn process(&mut self, rgb: &Rgb) -> Rgb {
        let mut frame = frame_of(rgb);
        if let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = self.plugin.frame_step() {
            step.process(&mut frame, &self.ctx);
        }
        Rgb::from_frame(&frame).unwrap()
    }
}

fn column(rgb: &Rgb, x0: usize, x1: usize) -> Vec<u8> {
    (0..rgb.h).flat_map(|y| rgb.data[(y * rgb.w + x0) * 3..(y * rgb.w + x1) * 3].to_vec()).collect()
}

#[test]
fn compose_cover_and_soften_mask_helpers() {
    {
        let frame = Rgb::filled(64, 36, [200, 200, 200]);
        let background = Rgb::new(64, 36);
        let out = compose(&frame, &half_mask(64, 36), &background);
        assert!(column(&out, 0, 32).iter().all(|v| *v == 200) && column(&out, 32, 64).iter().all(|v| *v == 0));
        let halfway = compose(&frame, &Gray::filled(64, 36, 128), &background);
        assert!((halfway.at(0, 0)[0] as i32 - 100).abs() <= 1);
    }
    {
        let mut tall = Rgb::new(100, 400);
        tall.data[..150 * 100 * 3].fill(255);
        let covered = cover(&tall, 160, 90);
        assert_eq!((covered.w, covered.h), (160, 90));
        assert!((covered.data.iter().map(|v| *v as f64).sum::<f64>() / covered.data.len() as f64) < 255.0 * 0.5);
    }
    {
        let mask = half_mask(256, 144);
        assert_eq!(mask.soften(0), mask);
        let soft = mask.soften(8);
        assert!(soft.data[128] > 0 && soft.data[128] < 255 && soft.data[0] == 255 && soft.data[255] == 0);
    }
}

#[test]
fn picture_loading_handles_non_ascii_paths_picker_and_bad_files() {
    {
        let dir = telescope_core::testing::scratch_dir("background");
        let path = dir.join("Bakgrund åäö.png");
        std::fs::write(&path, b"a picture").unwrap();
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
        let broken: PictureReader = Arc::new(|_| Err("not a picture".to_string()));
        let mut rig = Rig::with(BackgroundPlugin::with_reader(broken), None, vision::READY);
        rig.plugin.load_picture("broken.png");
        assert!(rig.plugin.picture.is_none());
    }
    {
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
}

#[test]
fn off_blur_and_frozen_step_behaviour() {
    {
        let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
        let frame = Rgb::filled(64, 36, [200, 200, 200]);
        assert_eq!(rig.process(&frame), frame);
        assert_eq!(rig.ctx.1.get(), 0);
        assert!(rig.plugin.frame_step().is_none());
    }
    {
        let mut rig = Rig::new(Some(half_mask(320, 180)), vision::READY);
        rig.set_mode("blur");
        rig.ui("edges-moved", vec![json!(0)]);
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
    {
        let mut rig = Rig::new(Some(Gray::new(64, 36)), vision::READY);
        rig.set_mode("blur");
        let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = rig.plugin.frame_step() else { panic!("a CPU step") };
        rig.set_mode("off");
        let source = stripes(64, 36);
        let mut frame = frame_of(&source);
        step.process(&mut frame, &rig.ctx);
        assert_ne!(Rgb::from_frame(&frame).unwrap(), source);
    }
}

#[test]
fn without_a_mask_rgb_and_yuv_frames_hide_the_room() {
    {
        let mut rig = Rig::new(None, vision::LOADING);
        rig.set_mode("blur");
        let frame = stripes(64, 40);
        assert_eq!(rig.process(&frame), blurred(&frame, 6, None));
        assert_ne!(rig.process(&frame), frame);
        assert_eq!(rig.shown("vision-text"), json!("Getting ready…"));
        let source = i420_of(&frame);
        let mut yuv = source.clone();
        let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = rig.plugin.frame_step() else { panic!("a CPU step") };
        step.process(&mut yuv, &rig.ctx);
        assert_ne!(yuv.data, source.data);
    }
    {
        let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([0, 0, 255])), None, vision::LOADING);
        rig.plugin.load_picture("/pics/beach.png");
        rig.set_mode("picture");
        let out = rig.process(&Rgb::filled(64, 36, [200, 200, 200]));
        assert!(out.data.as_chunks::<3>().0.iter().all(|p| *p == [0, 0, 255]));
    }
}

#[test]
fn a_mask_that_goes_away_leaves_the_room_hidden() {
    let mut rig = Rig::new(Some(half_mask(320, 180)), vision::READY);
    rig.set_mode("blur");
    let frame = stripes(320, 180);
    rig.process(&frame);
    rig.ctx.0 = None;
    assert_eq!(rig.process(&frame), blurred(&frame, 6, None), "a new step knows too, and the person goes with it");
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([0, 0, 255])), Some(half_mask(64, 36)), vision::READY);
    rig.plugin.load_picture("/pics/beach.png");
    rig.set_mode("picture");
    let frame = Rgb::filled(64, 36, [200, 200, 200]);
    rig.process(&frame);
    rig.ctx.0 = None;
    assert!(rig.process(&frame).data.as_chunks::<3>().0.iter().all(|p| *p == [0, 0, 255]));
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
fn settings_round_trip_reset_and_download_prompt() {
    {
        let mut rig = Rig::new(None, vision::READY);
        rig.plugin.set_config(&json!({"mode": "blur", "blur": 9, "edges": 0})).unwrap();
        assert_eq!(rig.plugin.get_config(), json!({"mode": "blur", "blur": 9, "edges": 0, "picture": ""}));
        rig.event(Event::StreamStopped);
        assert_eq!((rig.shown("mode"), rig.shown("blur")), (json!(1), json!(9)));
        rig.plugin.set_config(&json!({"mode": "sparkles", "blur": "lots", "edges": 99, "picture": 3})).unwrap();
        assert_eq!(rig.plugin.get_config(), json!({"mode": "off", "blur": 6, "edges": 10, "picture": ""}));
    }
    {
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
    {
        let mut rig = Rig::new(None, vision::MISSING);
        rig.host.pack = VisionPack { available: true, size_mb: 47, ..VisionPack::default() };
        rig.set_mode("blur");
        assert!(rig.shown("vision-text").as_str().unwrap().starts_with("One-time download required (about "));
        assert_eq!(rig.shown("vision-download"), json!(true));
        rig.ui("download-clicked", vec![]);
        assert!(rig.host.calls.iter().any(|c| c == "download_vision"));
        rig.host.pack.downloading = true;
        rig.host.pack.size = 100;
        rig.host.pack.done = 50;
        rig.event(Event::VisionDownloadProgress { done: 50, size: 100 });
        assert_eq!(rig.shown("vision-text"), json!("Downloading… 50%"));
    }
    telescope_core::testing::settings_round_trip(&mut BackgroundPlugin::new(), &mut telescope_core::testing::FakeHost::new());
}

#[test]
fn the_person_doesnt_smear_into_a_halo_around_them() {
    let mut frame = Rgb::filled(320, 180, [240, 240, 240]);
    let mut mask = Gray::new(320, 180);
    for y in 0..180 {
        for x in 100..220 {
            frame.set(x, y, [10, 10, 10]);
            mask.data[y * 320 + x] = 255;
        }
    }
    let (plain, without) = (blurred(&frame, 8, None), blurred(&frame, 8, Some(&mask)));
    assert!(plain.at(90, 90)[0] < 200);
    assert!(without.at(90, 90)[0] > 225);
}

#[test]
fn the_card_and_keys_match_the_python_actions() {
    let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
    let ids: Vec<String> = rig.plugin.actions().iter().map(|a| a.id.clone()).collect();
    assert_eq!(ids, ["background.mode", "background.blur"]);
    assert!(rig.plugin.run_action(&mut rig.host, "background.blur", &json!({"op": "up", "amount": 1})).is_none());
    assert_eq!(rig.plugin.run_action(&mut rig.host, "background.mode", &json!({"value": "blur"})).unwrap(), "Background: Blur");
    assert_eq!(rig.plugin.get_config()["mode"], json!("blur"));
    assert!(rig.plugin.run_action(&mut rig.host, "background.blur", &json!({"op": "set", "value": 8})).is_some());
    assert_eq!(rig.plugin.get_config()["blur"], json!(8));
    assert_eq!(rig.plugin.diagnostics(), vec![("Background".to_string(), "blur".to_string())]);
    rig.event(Event::PhonesChanged { count: 0 });
    assert!(rig.plugin.run_action(&mut rig.host, "background.mode", &json!({"value": "off"})).is_none());
}

/// The mask with nobody on the left, a ramp, then the person, paler along the top.
fn soft_mask(w: usize, h: usize) -> Gray {
    let mut data = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let m = if x < w / 4 { 0 } else if x >= w / 2 { 255 } else { (x - w / 4) * 255 / (w / 4).max(1) };
            data.push((if y < h / 8 { m / 2 } else { m }) as u8);
        }
    }
    Gray { w, h, data }
}

// ── The blur bubble ───────────────────────────────────────────────────

fn samples(r: &Rig) -> usize {
    r.host.calls.iter().filter(|c| c.starts_with("set_ui_image card blur-picture")).count()
}

#[test]
fn the_blur_bubble_visibility_lazy_rendering_and_person_sharpness() {
    {
        let mut r = Rig::new(None, vision::READY);
        r.set_mode("blur");
        assert_eq!(r.shown("blur-peek"), json!("picture"));
        r.host.streaming = true;
        r.event(Event::StreamStarted { url: String::new() });
        assert_eq!(r.shown("blur-peek"), json!(""), "streaming with vision ready: the preview blurs");
        r.host.streaming = false;
        r.event(Event::StreamStopped);
        assert_eq!(r.shown("blur-peek"), json!("picture"));
        r.host.streaming = true;
        r.host.vision = Some(vision::LOADING.into());
        r.event(Event::VisionStateChanged { state: vision::LOADING.into() });
        assert_eq!(r.shown("blur-peek"), json!("picture"));
        r.host.vision = Some(vision::READY.into());
        r.event(Event::VisionStateChanged { state: vision::READY.into() });
        assert_eq!(r.shown("blur-peek"), json!(""));
        r.set_mode("off");
        assert_eq!(r.shown("blur-peek"), json!("picture"));
        r.set_mode("picture");
        assert_eq!(r.shown("blur-peek"), json!("picture"));
    }
    {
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
    {
        let mut r = Rig::new(None, vision::READY);
        r.set_mode("blur");
        r.ui("blur-moved", vec![json!(10)]);
        r.ui("blur-peek-open", vec![json!(true)]);
        let (scene, _) = peek::sample_scene(peek::WIDTH, peek::HEIGHT);
        assert!(std::ptr::eq(peek::blur_scene(), peek::blur_scene()));
        let f = &r.host.images[&("card".to_string(), "blur-picture".to_string())];
        let at = |x: usize, y: usize| [f.data[(y * f.width as usize + x) * 4], f.data[(y * f.width as usize + x) * 4 + 1], f.data[(y * f.width as usize + x) * 4 + 2]];
        let shirt = (peek::WIDTH / 2, (peek::HEIGHT as f64 * 0.85) as usize);
        let (mine, theirs) = (at(shirt.0, shirt.1), scene.at(shirt.0, shirt.1));
        assert!((0..3).all(|c| (mine[c] as i32 - theirs[c] as i32).abs() <= 3), "{mine:?} {theirs:?}");
        let wall = (20, 40);
        assert_ne!(at(wall.0, wall.1), scene.at(wall.0, wall.1));
    }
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
    Step { settings: Settings { mode, blur, edges, cut_in: 0, picture: None, high_quality: false }, wanted: Wanted::default(), covered: None, spares: Vec::new(), covered_yuv: None, derived: None, quarter: None, card: CardPictures::default(), card_mask: None, card_room: None }
}

fn varied_mask(w: usize, h: usize, seed: usize) -> Gray {
    Gray { w, h, data: (0..w * h).map(|i| if (i % w + seed * 5) % 41 < 20 { 255 } else { (i * 7 % 256) as u8 }).collect() }
}

#[test]
fn held_and_kept_masks_stay_live_and_match_recomputation() {
    {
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
    {
        let (w, h) = (96, 54);
        let source = stripes(w, h);
        let mut blur_step = step_in("blur", 4, 3);
        let held = Held(Arc::new(varied_mask(w, h, 0).data.clone()).into());
        for round in 0..6 {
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
    let mut out = frame.clone();
    compose(&rgb, &mask.soften(edges), &under).write_to(&mut out);
    Rgb::from_frame(&out).unwrap()
}

#[test]
fn yuv_blur_picture_and_odd_sizes_match_rgb() {
    {
        let (scene, mask) = peek::sample_scene(960, 540);
        let served = Served::new(mask.shrink(256, 144));
        let frame = i420_of(&scene);
        for (blur, edges, least, share) in [(6, 3, 44.0, 0.02), (1, 0, 39.0, 0.16), (10, 10, 45.0, 0.01), (4, 5, 43.0, 0.045)] {
            let mut step = step_in("blur", blur, edges);
            let mut got = frame.clone();
            step.process(&mut got, &served);
            let want = in_rgb(&frame, &served, blur, edges, None);
            let (psnr, off, worst) = apart(&Rgb::from_frame(&got).unwrap(), &want);
            assert!(psnr > least && off < share, "blur {blur} edges {edges}: {psnr:.1} dB, {:.3}% off by more than 3, worst {worst}", off * 100.0);
        }
        let behind = peek::sample_scene(480, 270).0;
        let mut step = step_in("picture", 6, 3);
        step.settings.picture = Some(Arc::new(behind.clone()));
        let mut got = frame.clone();
        step.process(&mut got, &served);
        let want = in_rgb(&frame, &served, 6, 3, Some(&behind));
        let (psnr, off, worst) = apart(&Rgb::from_frame(&got).unwrap(), &want);
        assert!(psnr > 60.0 && off < 0.0005, "picture: {psnr:.1} dB, {:.3}% off by more than 3, worst {worst}", off * 100.0);
    }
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

#[test]
fn yuv_empty_full_and_missing_masks_behave_safely() {
    {
        let (scene, _) = peek::sample_scene(960, 540);
        let frame = i420_of(&scene);
        let served_empty = Served::new(Gray::new(256, 144));
        let mut step = step_in("blur", 6, 3);
        let mut got = frame.clone();
        step.process(&mut got, &served_empty);
        let want = in_rgb(&frame, &served_empty, 6, 3, None);
        let (psnr, off, worst) = apart(&Rgb::from_frame(&got).unwrap(), &want);
        assert!(psnr > 44.0 && off < 0.025, "empty mask: {psnr:.1} dB, {:.3}% off, worst {worst}", off * 100.0);
        assert_ne!(got.data, frame.data);

        let served_full = Served::new(Gray::filled(256, 144, 255));
        let mut full_step = step_in("blur", 6, 3);
        let mut full_got = frame.clone();
        full_step.process(&mut full_got, &served_full);
        assert_eq!(full_got.data, frame.data, "everyone in mask leaves frame untouched");
    }
    {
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
fn yuv_kept_masks_and_quarter_resize_match_fresh_step() {
    {
        let (w, h) = (160, 90);
        let (scene, mask) = peek::sample_scene(w, h);
        let served = Served::new(mask.shrink(40, 22));
        let source = i420_of(&scene);
        let mut kept = step_in("blur", 4, 3);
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
    {
        let (_scene, mask) = peek::sample_scene(160, 90);
        let served = OneMask(Arc::new(mask.shrink(40, 22).data.clone()));
        let mut kept = step_in("blur", 4, 3);
        for (w, h) in [(160, 90), (162, 90), (163, 88), (160, 90), (162, 90)] {
            let (scene, _) = peek::sample_scene(w, h);
            let source = i420_of(&scene);
            let mut fresh = step_in("blur", 4, 3);
            let (mut a, mut b) = (source.clone(), source.clone());
            kept.process(&mut a, &served);
            fresh.process(&mut b, &served);
            assert!(a.data == b.data, "{w}x{h}");
        }
    }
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
fn high_quality_cutout_config_and_download_prompt() {
    {
        let mut rig = Rig::new(None, vision::READY);
        assert_eq!(rig.shown("high-quality"), json!(false));
        assert_eq!(rig.plugin.get_config(), json!({"mode": "off", "blur": 6, "edges": 3, "picture": ""}));
        rig.set_mode("blur");
        rig.ui("high-quality-toggled", vec![json!(true)]);
        assert_eq!(rig.shown("high-quality"), json!(true));
        assert_eq!(rig.plugin.get_config()["high_quality"], json!(true));
        let saved = rig.plugin.get_config();
        let mut other = Rig::new(None, vision::READY);
        other.plugin.set_config(&saved).unwrap();
        assert!(other.plugin.high_quality);
        other.plugin.set_config(&json!({"mode": "blur", "high_quality": "yes"})).unwrap();
        assert!(!other.plugin.high_quality);
        rig.ui("high-quality-toggled", vec![json!(false)]);
        assert!(rig.plugin.get_config().get("high_quality").is_none());
        assert!(rig.host.calls.iter().filter(|c| *c == "refresh_frame_step").count() >= 3, "each change reaches the stream");
    }
    {
        let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
        rig.host.matting = Some(vision::MISSING.into());
        rig.host.matting_pack = VisionPack { available: true, size_mb: 26, ..VisionPack::default() };
        rig.set_mode("blur");
        rig.ui("edges-moved", vec![json!(0)]);
        assert_eq!(rig.shown("cutout-text"), json!(""), "nothing while the switch is off");
        rig.ui("high-quality-toggled", vec![json!(true)]);
        assert_eq!(rig.shown("cutout-text"), json!("One-time download required (about 26 MB). Until then the normal cutout is used."));
        assert_eq!(rig.shown("cutout-download"), json!(true));
        assert!(rig.shown("quality-tip").as_str().unwrap().contains("40% of a CPU core"));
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
}

#[test]
fn high_quality_mask_routing_on_rgb_and_yuv_with_fallback() {
    {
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
        let normal = run(&mut rig);
        assert_eq!(ctx.2.get(), (1, 0));
        assert_eq!(column(&normal, 0, 20), column(&frame, 0, 20));
        rig.ui("high-quality-toggled", vec![json!(true)]);
        let better = run(&mut rig);
        assert_eq!(ctx.2.get(), (1, 1), "the normal one isn't asked for as well");
        assert_eq!(column(&better, 44, 64), column(&frame, 44, 64));
        assert_ne!(column(&better, 0, 20), column(&frame, 0, 20), "and the left is blurred now");
    }
    {
        let (scene, mask) = peek::sample_scene(480, 270);
        let frame = i420_of(&scene);
        let ctx = TwoMasks(Gray::filled(mask.w, mask.h, 255), mask, Default::default());
        let mut normal = step_in("blur", 6, 3);
        let mut better = step_in("blur", 6, 3);
        better.settings.high_quality = true;
        let (mut a, mut b) = (frame.clone(), frame.clone());
        normal.process(&mut a, &ctx);
        assert_eq!(ctx.2.get(), (1, 0));
        better.process(&mut b, &ctx);
        assert_eq!(ctx.2.get(), (1, 1), "only the high quality one is asked, at the quarter size");
        assert_ne!(a.data, b.data, "the person is cut out differently");
        assert_eq!(a.data, frame.data, "everyone in the normal mask: the frame is left as it was");
    }
    {
        let mut rig = Rig::new(Some(half_mask(64, 36)), vision::READY);
        rig.set_mode("blur");
        rig.ui("edges-moved", vec![json!(0)]);
        let before = rig.process(&stripes(64, 36));
        rig.ui("high-quality-toggled", vec![json!(true)]);
        assert_eq!(rig.process(&stripes(64, 36)), before);
        assert_eq!(rig.ctx.1.get(), 2);
    }
}

#[test]
fn with_the_high_quality_cutout_on_and_no_mask_at_all_the_room_stays_hidden() {
    let mut rig = Rig::new(None, vision::LOADING);
    rig.set_mode("blur");
    rig.ui("high-quality-toggled", vec![json!(true)]);
    let frame = stripes(64, 40);
    assert_eq!(rig.process(&frame), blurred(&frame, 6, None));
    let source = i420_of(&frame);
    let mut yuv = source.clone();
    let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = rig.plugin.frame_step() else { panic!("a CPU step") };
    step.process(&mut yuv, &rig.ctx);
    assert_ne!(yuv.data, source.data);
    let mut rig = Rig::with(BackgroundPlugin::with_reader(reader_of([0, 0, 255])), None, vision::LOADING);
    rig.plugin.load_picture("/pics/beach.png");
    rig.set_mode("picture");
    rig.ui("high-quality-toggled", vec![json!(true)]);
    assert!(rig.process(&Rgb::filled(64, 36, [200, 200, 200])).data.as_chunks::<3>().0.iter().all(|p| *p == [0, 0, 255]));
}

// ── Cut-in ──────────────────────────────────────────────────────────────

fn person_area(mask: &Gray) -> u64 {
    mask.data.iter().map(|&v| v as u64).sum()
}

#[test]
fn cut_in_mask_shrink_and_config_clamping() {
    {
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
        let whole = Gray::filled(32, 18, 255);
        assert_eq!(whole.cut_in(5), whole);
    }
    {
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
}

#[test]
fn cut_in_applies_to_rgb_and_yuv_with_either_mask() {
    {
        let (w, h) = (96, 54);
        let source = stripes(w, h);
        let ctx = TwoMasks(half_mask(w, h), half_mask(w, h), Default::default());
        for high in [false, true] {
            let mut plain = step_in("blur", 4, 0);
            let mut cut = step_in("blur", 4, 0);
            (plain.settings.high_quality, cut.settings.high_quality, cut.settings.cut_in) = (high, high, 3);
            let (mut a, mut b) = (frame_of(&source), frame_of(&source));
            plain.process(&mut a, &ctx);
            cut.process(&mut b, &ctx);
            let (a, b) = (Rgb::from_frame(&a).unwrap(), Rgb::from_frame(&b).unwrap());
            assert_eq!(column(&a, 44, 46), column(&source, 44, 46));
            assert_ne!(column(&b, 44, 46), column(&source, 44, 46), "high quality {high}");
            assert_eq!(column(&b, 0, 20), column(&source, 0, 20), "the middle of the person stays");
        }
    }
    {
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
    for (callback, value) in [("blur-moved", json!(8)), ("edges-moved", json!(7)), ("cut-in-moved", json!(2)), ("high-quality-toggled", json!(true)), ("mode-picked", json!(2))] {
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
fn shutdown_and_camera_switch_report_capture_status() {
    {
        let mut rig = Rig::new(None, "ready");
        rig.set_mode("blur");
        assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
        rig.plugin.shutdown(&mut rig.host);
        assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
        let told = rig.host.hiding.len();
        rig.plugin.shutdown(&mut rig.host);
        assert_eq!(rig.host.hiding.len(), told, "nothing to let go of twice");
    }
    {
        let mut rig = Rig::new(None, "ready");
        rig.set_mode("blur");
        let told = rig.host.hiding.len();
        let cfg = rig.plugin.get_config();
        rig.plugin.set_config(&cfg).unwrap();
        rig.event(Event::PhonesChanged { count: 1 });
        assert_eq!(rig.host.hiding.len(), told + 1, "the new camera's settings are told");
        assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
        rig.event(Event::SourceShown { source_id: "b".into() });
        assert_eq!(rig.host.hiding.len(), told + 2);
        rig.event(Event::PhonesChanged { count: 1 });
        assert_eq!(rig.host.hiding.len(), told + 2);
    }
}

// ── Cut out ─────────────────────────────────────────────────────────────

/// The step as a plugin hands it out, for a stream that asks for its cut-out or not.
fn cutting(wanted: bool, mode: &str) -> Step {
    let step = step_in(mode, 4, 3);
    step.wanted.set("phone", wanted);
    step
}

#[test]
fn cut_out_attaches_soft_mask_alpha_on_yuv_rgb_and_empty_masks() {
    {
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
            assert_eq!((alpha.w, alpha.h, alpha.premultiplied), (160, 90, false));
            let soft = &step.quarter.as_ref().unwrap().wide.as_ref().unwrap().luma;
            assert_eq!(&alpha.data, soft, "the mask the person was laid over the background with");
            assert!(alpha.data.contains(&255) && alpha.data.contains(&0), "a person and a room");
        }
        let mut empty = frame.clone();
        cutting(true, "blur").process(&mut empty, &Served::new(Gray::filled(40, 22, 0)));
        assert!(empty.alpha().expect("a cut-out").data.iter().all(|&a| a == 0));
        let mut unknown = frame.clone();
        cutting(true, "blur").process(&mut unknown, &Ctx(None, Default::default()));
        assert!(unknown.alpha().expect("a cut-out").data.iter().all(|&a| a == 0));
    }
    {
        let (w, h) = (96, 54);
        let source = stripes(w, h);
        let ctx = TwoMasks(half_mask(w, h), half_mask(w, h), Default::default());
        for high in [false, true] {
            let mut step = cutting(true, "blur");
            step.settings.high_quality = high;
            let (mut with, mut without) = (frame_of(&source), frame_of(&source));
            step.process(&mut with, &ctx);
            let mut plain = cutting(false, "blur");
            plain.settings.high_quality = high;
            plain.process(&mut without, &ctx);
            assert!(with.data == without.data && without.alpha().is_none(), "high quality {high}");
            let want = half_mask(w, h).soften_cut(3, 0);
            assert_eq!(with.alpha().expect("a cut-out").data, want.data, "high quality {high}");
        }
    }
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
fn card_and_cpu_cut_out_parity_precedence_and_caching() {
    let (scene, mask) = peek::sample_scene(160, 90);
    let served = Served::new(mask.shrink(40, 22));
    let frame = i420_of(&scene);
    {
        let mut cpu = frame.clone();
        cutting(true, "blur").process(&mut cpu, &served);
        let mut step = cutting(true, "blur");
        let alpha = step.card_cut_out(&frame, &served).expect("a cut-out for the card's frame");
        assert_eq!(alpha.data, cpu.alpha().unwrap().data);
        assert!(Arc::ptr_eq(&alpha, &step.card_cut_out(&frame, &served).unwrap()), "made once while the mask stays the same");
        let (w, h) = (96, 54);
        let source = stripes(w, h);
        let ctx = TwoMasks(half_mask(w, h), half_mask(w, h), Default::default());
        let (rgb, mut on_cpu) = (frame_of(&source), frame_of(&source));
        cutting(true, "blur").process(&mut on_cpu, &ctx);
        let alpha = cutting(true, "blur").card_cut_out(&rgb, &ctx).expect("a cut-out");
        assert_eq!(alpha.data, on_cpu.alpha().unwrap().data);
    }
    {
        assert!(cutting(false, "blur").card_cut_out(&frame, &served).is_none());
        let mut has = frame.clone();
        assert!(has.set_alpha(Arc::new(Alpha::new(160, 90, vec![9; 160 * 90], true))));
        assert!(cutting(true, "blur").card_cut_out(&has, &served).is_none(), "the first one attached wins");
        let blank = cutting(true, "blur").card_cut_out(&frame, &Ctx(None, Default::default())).expect("nobody to cut out");
        assert!(blank.data.iter().all(|&a| a == 0));

        let mut frame2 = i420_of(&scene);
        let first = Arc::new(Alpha::new(160, 90, vec![9; 160 * 90], true));
        assert!(frame2.set_alpha(first.clone()));
        cutting(true, "blur").process(&mut frame2, &served);
        assert!(Arc::ptr_eq(frame2.alpha().unwrap(), &first), "the first one attached wins");
        let mut step = step_in("blur", 4, 3);
        step.wanted.set("somewhere else", true);
        let mut other = i420_of(&scene);
        step.process(&mut other, &served);
        assert!(other.alpha().is_none());
    }
    {
        let mut step = cutting(true, "blur");
        let (mut a, mut b) = (i420_of(&scene), i420_of(&scene));
        step.process(&mut a, &served);
        step.process(&mut b, &served);
        assert!(Arc::ptr_eq(a.alpha().unwrap(), b.alpha().unwrap()));
        let quarter = step.quarter.as_mut().unwrap();
        let alpha = quarter.alpha((160, 90));
        quarter.wide = None;
        assert!(Arc::ptr_eq(&alpha, &quarter.alpha((160, 90))));
        assert!(quarter.wide.is_none(), "cached alpha needs no luma construction");
        step.settings.edges = 6;
        let mut c = i420_of(&scene);
        step.process(&mut c, &served);
        assert_ne!(a.alpha().unwrap().data, c.alpha().unwrap().data, "a new edge setting is a new cut-out");
    }
}

#[test]
fn cut_out_wanted_lifecycle_multi_stream_and_consumers() {
    {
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
    {
        let mut rig = Rig::new(None, "ready");
        assert!(rig.plugin.frame_step().is_none(), "off to start with");
        let told = rig.host.calls.iter().filter(|c| *c == "refresh_frame_step").count();
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
        assert_eq!(rig.plugin.mode_name(), "blur");
        assert!(matches!(rig.plugin.frame_step(), Some(FrameStep::Either(..))));
        assert_eq!(rig.shown("mode"), json!(1));
        assert!(rig.host.calls.iter().filter(|c| *c == "refresh_frame_step").count() > told, "the stream is given the step");
        assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
        assert_eq!(rig.plugin.get_config()["mode"], json!("off"));
        rig.event(Event::CutOutWanted { source_id: "b".into(), on: true });
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: false });
        assert_eq!(rig.plugin.mode_name(), "blur", "b still wants it");
        rig.event(Event::CutOutWanted { source_id: "b".into(), on: false });
        assert_eq!(rig.plugin.mode_name(), "off");
        assert!(rig.plugin.frame_step().is_none());
        assert_eq!(rig.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    }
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
fn cut_out_respects_user_mode_shown_camera_settings_and_chroma_key() {
    {
        for mode in ["blur", "picture"] {
            let mut rig = Rig::new(None, "ready");
            rig.set_mode(mode);
            rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
            rig.event(Event::CutOutWanted { source_id: "a".into(), on: false });
            assert_eq!(rig.plugin.mode_name(), mode);
        }
        let mut rig = Rig::new(None, "ready");
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
        rig.set_mode("blur");
        assert_eq!(rig.plugin.get_config()["mode"], json!("blur"));
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: false });
        assert_eq!(rig.plugin.mode_name(), "blur");
        let mut rig = Rig::new(None, "ready");
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
        rig.plugin.set_config(&json!({"mode": "picture"})).unwrap();
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: false });
        assert_eq!(rig.plugin.mode_name(), "picture");
    }
    {
        let mut rig = Rig::new(None, "ready");
        rig.host.focused = Some("shown".into());
        rig.event(Event::CutOutWanted { source_id: "behind".into(), on: true });
        assert_eq!(rig.plugin.mode_name(), "off", "the settings here are the shown camera's");
        rig.event(Event::CutOutWanted { source_id: "shown".into(), on: true });
        assert_eq!(rig.plugin.mode_name(), "blur");
    }
    {
        let mut rig = Rig::new(None, "ready");
        rig.event(Event::CutOutWanted { source_id: "a".into(), on: true });
        rig.plugin.set_config(&json!({"mode": "off"})).unwrap();
        rig.event(Event::SourceShown { source_id: "a".into() });
        assert_eq!(rig.plugin.mode_name(), "blur");
        assert_eq!(rig.plugin.get_config()["mode"], json!("off"), "still not saved as chosen");
    }
    {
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
}
