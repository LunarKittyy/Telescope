use super::*;
use telescope_core::host::Pick;
use telescope_core::media::{Media, StagedStep};
use telescope_core::testing::FakeHost;

const GREEN: [u8; 3] = [60, 180, 50];
const BLUE: [u8; 3] = [190, 80, 20];
/// B, G, R
const SKIN: [u8; 3] = [120, 150, 210];

struct NoContext;

impl FrameContext for NoContext {
    fn source_id(&self) -> &str {
        ""
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// A frame of one B, G, R colour.
fn flat(w: u32, h: u32, bgr: [u8; 3]) -> Frame {
    Frame::new(w, h, PixelFormat::Rgba, [bgr[2], bgr[1], bgr[0], 255].repeat((w * h) as usize))
}

struct Rig {
    plugin: ChromaKeyPlugin,
    host: FakeHost,
}

impl Rig {
    fn new(can_pick: bool) -> Rig {
        let mut rig = Rig { plugin: ChromaKeyPlugin::new(), host: FakeHost::new() };
        rig.host.can_pick = can_pick;
        rig.plugin.setup(&mut rig.host);
        // the card is dimmed until a phone is paired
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

    /// The newest value the card was given for a property.
    fn shown(&self, key: &str) -> Value {
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props card ")).filter_map(|j| serde_json::from_str::<Value>(j).ok())
            .find_map(|v| v.get(key).cloned()).unwrap_or(Value::Null)
    }

    fn config(&self) -> Value {
        self.plugin.get_config()
    }

    /// What the stream does with a frame while a pick runs: it only looks.
    fn look(&mut self, mut frame: Frame) {
        let Some(FrameStep::Cpu(mut tap)) = self.plugin.frame_step() else { panic!("a CPU step that looks") };
        tap.process(&mut frame, &NoContext);
    }

    fn picking(&mut self) {
        self.event(Event::PreviewPickChanged { owner: NAME.into() });
    }

    fn click(&mut self, at: [f32; 2]) {
        let pick = Pick { kind: PickKind::Point, shown: vec![at], full: vec![at], in_picture: vec![at], picture: None };
        self.event(Event::PreviewPicked { owner: NAME.into(), pick: Some(pick) });
    }
}

fn shader(plugin: &mut ChromaKeyPlugin) -> ShaderStep {
    match plugin.frame_step() {
        Some(FrameStep::Shader(s)) => s,
        other => panic!("a shader step, got {other:?}"),
    }
}

/// Whether this machine has a graphics card the key's shader can run on.
fn gpu_here() -> bool {
    let here = telescope_media::gpu::Gpu::shared().is_some();
    if !here {
        eprintln!("no graphics card here: the shader checks are skipped");
    }
    here
}

/// A step through the app's own frame pipeline.
fn through(step: FrameStep, frame: Frame) -> Frame {
    let mut pipeline = telescope_media::FfmpegMedia.pipeline().expect("a frame pipeline");
    pipeline.set_steps(vec![StagedStep { owner: NAME.into(), stage: FrameStage::Background, step }]);
    pipeline.process(frame, &NoContext)
}

/// A pixel of a frame as B, G, R.
fn at(frame: &Frame, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * frame.width + x) * 4) as usize;
    [frame.data[i + 2], frame.data[i + 1], frame.data[i]]
}

/// What a key leaves of a frame: how much of each pixel stays, and the picture over a black backdrop.
struct Matte {
    width: u32,
    alpha: Vec<u8>,
    over_black: Frame,
}

impl Matte {
    fn a(&self, x: u32, y: u32) -> u8 {
        self.alpha[(y * self.width + x) as usize]
    }

    /// The largest and smallest alpha of a block of the picture.
    fn range(&self, ys: std::ops::Range<u32>, xs: std::ops::Range<u32>) -> (u8, u8) {
        let all: Vec<u8> = ys.flat_map(|y| xs.clone().map(move |x| (x, y))).map(|(x, y)| self.a(x, y)).collect();
        (*all.iter().max().unwrap(), *all.iter().min().unwrap())
    }

    /// The colour with the spill out, where nothing of the backdrop shows through.
    fn clean(&self, x: u32, y: u32) -> [u8; 3] {
        assert_eq!(self.a(x, y), 255, "all of the pixel has to stay for its colour to show");
        at(&self.over_black, x, y)
    }
}

/// matte() read off the production shader: the gap between a white and a black backdrop is what didn't stay.
fn matte(frame: &Frame, cfg: Value) -> Matte {
    let over = |colour: [u8; 3]| {
        let mut p = ChromaKeyPlugin::new();
        let mut cfg = cfg.clone();
        cfg["on"] = json!(true);
        cfg["colour"] = json!(colour);
        p.set_config(&cfg).unwrap();
        through(p.frame_step().expect("a key"), frame.clone())
    };
    let (white, black) = (over([255; 3]), over([0; 3]));
    let alpha = (0..frame.height).flat_map(|y| (0..frame.width).map(move |x| (x, y))).map(|(x, y)| 255 - (at(&white, x, y)[0] - at(&black, x, y)[0])).collect();
    Matte { width: frame.width, alpha, over_black: black }
}

/// A green screen with a skin-coloured block in the middle.
fn scene() -> Frame {
    let (w, h) = (64usize, 36usize);
    let mut data = flat(w as u32, h as u32, GREEN).data.to_vec();
    for y in 10..26 {
        for x in 20..44 {
            data[(y * w + x) * 4..(y * w + x) * 4 + 3].copy_from_slice(&[SKIN[2], SKIN[1], SKIN[0]]);
        }
    }
    Frame::new(w as u32, h as u32, PixelFormat::Rgba, data)
}

#[test]
fn keying_tolerance_softness_spill_and_blue_screen() {
    crate::shared::tests::run_case("the_screen_goes_and_the_person_stays", || {
        if !gpu_here() {
            return;
        }
        let m = matte(&scene(), json!({"tolerance": 40, "softness": 30, "spill": 60}));
        assert!(m.range(2..6, 2..10).0 < 10, "screen");
        assert!(m.range(14..22, 26..38).1 > 245, "person");
    });
    crate::shared::tests::run_case("tolerance_decides_how_far_from_the_screen_still_goes", || {
        if !gpu_here() {
            return;
        }
        // a slightly different green, as a crease or shadow on the screen would be
        let near = flat(4, 4, [80, 170, 70]);
        assert!(matte(&near, json!({"tolerance": 0, "softness": 0, "spill": 0})).range(0..4, 0..4).1 > 200);
        assert!(matte(&near, json!({"tolerance": 90, "softness": 0, "spill": 0})).range(0..4, 0..4).0 < 30);
    });
    crate::shared::tests::run_case("softness_makes_a_ramp_instead_of_a_cliff", || {
        let (cb, cr) = chroma_of(GREEN);
        let hard = key_tables(GREEN, 40, 0, 0).alpha;
        let soft = key_tables(GREEN, 40, 100, 0).alpha;
        let ramp = |t: &[u8]| t.iter().filter(|&&a| a > 10 && a < 245).count();
        assert!(ramp(&soft) > 3 * ramp(&hard));
        let at = ((cr.round() as i32 + 128) * 256 + cb.round() as i32 + 128) as usize;
        assert_eq!((hard[at], soft[at]), (0, 0));
    });
    crate::shared::tests::run_case("spill_takes_green_out_of_a_green_tinged_edge_but_leaves_other_colours", || {
        if !gpu_here() {
            return;
        }
        // skin with green light on it
        let tinged = flat(4, 4, [110, 170, 140]);
        let kept = matte(&tinged, json!({"tolerance": 10, "softness": 10, "spill": 0})).clean(0, 0);
        let clean = matte(&tinged, json!({"tolerance": 10, "softness": 10, "spill": 100})).clean(0, 0);
        let green_in = |px: [u8; 3]| px[1] as i32 - (px[0] as i32 + px[2] as i32) / 2;
        assert!(green_in(clean) < green_in(kept) - 10, "{clean:?} against {kept:?}");
        // skin, red, blue: nowhere near green
        for colour in [SKIN, [40, 40, 220], [220, 60, 40]] {
            let clean = matte(&flat(4, 4, colour), json!({"tolerance": 40, "softness": 30, "spill": 100})).clean(0, 0);
            assert!((0..3).all(|c| (clean[c] as i32 - colour[c] as i32).abs() <= 6), "{colour:?} became {clean:?}");
        }
    });
    crate::shared::tests::run_case("a_blue_screen_keys_blue_and_keeps_green", || {
        if !gpu_here() {
            return;
        }
        let mut data = flat(8, 8, BLUE).data.to_vec();
        for y in 0..8 {
            for x in 4..8 {
                data[(y * 8 + x) * 4..(y * 8 + x) * 4 + 3].copy_from_slice(&[GREEN[2], GREEN[1], GREEN[0]]);
            }
        }
        let m = matte(&Frame::new(8, 8, PixelFormat::Rgba, data), json!({"screen": "blue", "tolerance": 40, "softness": 30, "spill": 60}));
        assert!(m.range(0..8, 0..3).0 < 10 && m.range(0..8, 5..8).1 > 245);
    });
}

#[test]
fn colour_picking_from_input_preview_and_refusals() {
    crate::shared::tests::run_case("a_picked_colour_is_the_median_around_the_click", || {
        let mut img = vec![];
        for _ in 0..40 * 40 {
            img.extend_from_slice(&[GREEN[2], GREEN[1], GREEN[0], 255]);
        }
        // one bright speck doesn't decide it
        let at = (20 * 40 + 20) * 4;
        img[at..at + 4].copy_from_slice(&[255; 4]);
        let frame = Frame::new(40, 40, PixelFormat::Rgba, img);
        assert_eq!(sample(&frame, 0.5, 0.5), GREEN);
        assert_eq!(sample(&frame, 1.0, 0.0), GREEN);
        assert!(keyable(GREEN) && !keyable([128, 128, 128]) && !keyable([250, 250, 250]));
    });
    crate::shared::tests::run_case("a_pick_starts_where_the_card_says_and_keys_that_colour", || {
        let mut r = Rig::new(true);
        let purple = [160, 40, 150];
        r.picking();
        r.look(flat(64, 36, purple));
        // nothing picked yet: Picked stays what it was until one comes in
        r.ui("screen-picked", vec![json!(2)]);
        assert!(r.host.calls.iter().any(|c| c == "pick_on_preview chroma_key Point"));
        assert_eq!(r.config()["picked"], Value::Null);
        assert_eq!(r.config()["screen"], json!("green"));
        assert_eq!(r.shown("screen"), json!(0), "nothing picked yet");
        r.click([0.5, 0.5]);
        assert_eq!(r.config()["picked"], json!(purple));
        assert_eq!((r.config()["screen"].clone(), r.shown("screen")), (json!("picked"), json!(2)));
        r.event(Event::PreviewPickChanged { owner: String::new() });
        r.ui("switch-toggled-by-hand", vec![json!(true)]);
        let step = shader(&mut r.plugin);
        if gpu_here() {
            assert_eq!(at(&through(FrameStep::Shader(step), flat(64, 36, purple)), 5, 5), DEFAULT_COLOUR);
        }
    });
    crate::shared::tests::run_case("a_pick_reads_the_keys_own_input_not_the_cleaned_up_preview", || {
        let mut r = Rig::new(true);
        r.host.stream_frames = vec![telescope_core::frame::StreamFrame { source_id: String::new(), name: String::new(), frame: flat(40, 20, [255, 255, 255]) }];
        // the screen, where the click lands once mapped back past Desk mode's warp
        let mut data = flat(64, 36, [128, 128, 128]).data.to_vec();
        for y in 0..36 {
            for x in 0..20 {
                let i = (y * 64 + x) * 4;
                data[i..i + 4].copy_from_slice(&[150, 40, 160, 255]);
            }
        }
        r.picking();
        r.look(Frame::new(64, 36, PixelFormat::Rgba, data));
        // on the preview Desk's Black and white turned it all white
        let pick = Pick { kind: PickKind::Point, shown: vec![[0.2, 0.5]], full: vec![[0.2, 0.5]], in_picture: vec![[0.9, 0.5]], picture: Some(flat(40, 20, [255, 255, 255])) };
        r.event(Event::PreviewPicked { owner: NAME.into(), pick: Some(pick) });
        assert_eq!(r.config()["picked"], json!([160, 40, 150]));
    });
    crate::shared::tests::run_case("without_a_frame_yet_a_pick_reads_the_preview", || {
        let mut r = Rig::new(true);
        let mut data = flat(40, 20, [128, 128, 128]).data.to_vec();
        for y in 0..20 {
            for x in 30..40 {
                let i = (y * 40 + x) * 4;
                data[i..i + 4].copy_from_slice(&[150, 40, 160, 255]);
            }
        }
        // A newer frame is in the store by now: the one clicked on is what counts
        r.host.stream_frames = vec![telescope_core::frame::StreamFrame { source_id: String::new(), name: String::new(), frame: flat(40, 20, [128, 128, 128]) }];
        r.picking();
        let shown = Some(Frame::new(40, 20, PixelFormat::Rgba, data));
        let pick = Pick { kind: PickKind::Point, shown: vec![[0.2, 0.5]], full: vec![[0.2, 0.5]], in_picture: vec![[0.9, 0.5]], picture: shown };
        r.event(Event::PreviewPicked { owner: NAME.into(), pick: Some(pick) });
        assert_eq!(r.config()["picked"], json!([160, 40, 150]));
    });
    crate::shared::tests::run_case("keying_waits_while_its_own_pick_runs", || {
        let mut r = Rig::new(true);
        r.plugin.set_config(&json!({"on": true})).unwrap();
        let frame = scene();
        assert!(matches!(r.plugin.frame_step(), Some(FrameStep::Shader(_))));
        r.event(Event::PreviewPickChanged { owner: NAME.into() });
        let Some(FrameStep::Cpu(mut tap)) = r.plugin.frame_step() else { panic!("a step that only looks") };
        let mut seen = frame.clone();
        tap.process(&mut seen, &NoContext);
        assert_eq!(seen.data, frame.data, "the picture goes through untouched");
        assert!(r.host.calls.iter().filter(|c| *c == "refresh_frame_step").count() >= 1);
        r.event(Event::PreviewPickChanged { owner: String::new() });
        let keyed = r.plugin.frame_step().expect("the key is back");
        if gpu_here() {
            assert_ne!(through(keyed, frame.clone()).data, frame.data);
        }
        // somebody else's pick isn't ours to wait for
        r.event(Event::PreviewPickChanged { owner: "desk_mode".into() });
        assert!(matches!(r.plugin.frame_step(), Some(FrameStep::Shader(_))));
    });
    crate::shared::tests::run_case("a_grey_pick_is_refused", || {
        let mut r = Rig::new(true);
        r.picking();
        r.look(flat(64, 36, [128, 128, 128]));
        r.ui("screen-picked", vec![json!(2)]);
        r.click([0.5, 0.5]);
        assert_eq!(r.config()["picked"], Value::Null);
        assert_eq!(r.shown("status"), json!("No colour there"));
        assert!(r.shown("status-detail").as_str().unwrap().contains("hardly any colour"));
    });
    crate::shared::tests::run_case("without_a_stream_the_card_says_to_start_one", || {
        let mut r = Rig::new(false);
        r.ui("screen-picked", vec![json!(2)]);
        assert_eq!(r.shown("status"), json!("Not streaming"));
        assert!(r.shown("status-detail").as_str().unwrap().contains("Start streaming"));
        // picking again, with a colour picked before
        r.plugin.set_config(&json!({"picked": [200, 40, 160]})).unwrap();
        r.event(Event::StreamStopped);
        r.ui("screen-picked", vec![json!(2)]);
        assert_eq!(r.shown("status"), json!("Not streaming"));
        assert!(r.shown("status-detail").as_str().unwrap().contains("Start streaming"));
        assert_eq!(r.shown("status-kind"), json!("status_warn"));
    });
}

#[test]
fn tables_clamping_and_plugin_info() {
    crate::shared::tests::run_case("the_tables_are_the_ones_opencv_makes", || {
        // chroma_of is cv2.cvtColor's own fixed-point maths, checked against what Python printed
        assert_eq!((chroma_of(GREEN), chroma_of(BLUE), chroma_of([160, 40, 150])), ((-38.0, -55.0), (65.0, -39.0), (41.0, 45.0)));
        let t = key_tables(GREEN, 40, 30, 60);
        let sum = |v: &[u8]| v.iter().map(|&x| x as u64).sum::<u64>();
        assert_eq!((sum(&t.alpha), sum(&t.cr), sum(&t.cb)), (15731621, 9011248, 8808676));
        assert_eq!((t.alpha.len(), t.cr.len(), t.cb.len()), (65536, 65536, 65536));
        let texture = t.texture();
        assert_eq!((texture.width, texture.height), (256, 256));
        assert_eq!(&texture.data[4 * 777..4 * 777 + 4], &[t.alpha[777], t.cr[777], t.cb[777], 255]);
    });
    crate::shared::tests::run_case("it_says_what_it_is", || {
        let info = ChromaKeyPlugin::new().info();
        assert_eq!((info.name.as_str(), info.category.as_str(), info.icon.as_str()), ("chroma_key", "look", "eyedropper"));
        assert!(info.optional && info.in_presets && info.device_local);
        assert_eq!(info.frame_stage, FrameStage::Background);
        assert_eq!(ChromaKeyPlugin::new().card().unwrap().region, "right");
        assert_eq!(ChromaKeyPlugin::new().diagnostics(), vec![("Chroma key".to_string(), "off, green screen, colour behind".to_string())]);
    });
    crate::shared::tests::run_case("a_saturated_key_colour_is_clamped_to_a_byte_as_opencv_does", || {
        // pure red would reach Cr 256 unclamped; OpenCV saturates it to 255, so it centres at 127
        assert_eq!((chroma_of([0, 0, 255]), chroma_of([255, 0, 0])), ((-43.0, 127.0), (127.0, -21.0)));
        // and the tables around it are the ones Python makes
        let sum = |v: &[u8]| v.iter().map(|&x| x as u64).sum::<u64>();
        let red = key_tables([0, 0, 255], 40, 30, 60);
        assert_eq!((sum(&red.alpha), sum(&red.cr), sum(&red.cb)), (14722651, 7659545, 8591522));
        let blue = key_tables([255, 0, 0], 40, 30, 60);
        assert_eq!((sum(&blue.alpha), sum(&blue.cr), sum(&blue.cb)), (14877747, 8471525, 7655053));
    });
}

#[test]
fn config_reset_shortcuts_and_behind_panels() {
    crate::shared::tests::run_case("settings_round_trip_and_bad_values_fall_back", || {
        let mut r = Rig::new(true);
        let cfg = json!({"on": true, "screen": "picked", "picked": [160, 40, 150], "tolerance": 70, "softness": 10, "spill": 0,
                         "background": "colour", "colour": [1, 2, 3], "picture": ""});
        r.plugin.set_config(&cfg).unwrap();
        assert_eq!(r.config().to_string(), cfg.to_string(), "the same keys in the same order");
        r.plugin.set_config(&json!({"screen": "picked", "picked": [128, 128, 128], "tolerance": 500, "colour": "red", "background": "video"})).unwrap();
        let got = r.config();
        assert_eq!((got["screen"].clone(), got["picked"].clone(), got["tolerance"].clone(), got["background"].clone()), (json!("green"), Value::Null, json!(100), json!("colour")));
        assert_eq!(got["colour"], json!([40, 34, 30]));
        r.plugin.set_config(&json!({"picked": [1.5, 2, 3], "colour": [1, 2, 300], "on": 1, "softness": "12", "spill": null})).unwrap();
        let got = r.config();
        assert_eq!((got["picked"].clone(), got["colour"].clone(), got["on"].clone(), got["softness"].clone(), got["spill"].clone()), (Value::Null, json!([40, 34, 30]), json!(false), json!(12), json!(60)));
        r.plugin.set_config(&json!([1, 2])).unwrap();
        assert_eq!(r.config()["tolerance"], json!(40));
    });
    crate::shared::tests::run_case("a_stream_behind_the_panels_keeps_its_key", || {
        let mut r = Rig::new(true);
        assert!(r.plugin.frame_step().is_none());
        r.plugin.set_config(&json!({"on": true, "colour": [9, 9, 9]})).unwrap();
        let step = shader(&mut r.plugin);
        r.plugin.set_config(&json!({})).unwrap();
        let nine = 9.0 / 255.0;
        assert_eq!(step.uniforms["backdrop"], json!([nine as f32, nine as f32, nine as f32, 0.0]));
        assert!(r.plugin.frame_step().is_none());
        if gpu_here() {
            assert_eq!(at(&through(FrameStep::Shader(step), scene()), 2, 2), [9, 9, 9]);
        }
    });
    crate::shared::tests::run_case("the_shortcuts_switch_it_pick_the_screen_and_move_the_tolerance", || {
        let mut r = Rig::new(true);
        let run = |r: &mut Rig, id: &str, p: Value| r.plugin.run_action(&mut r.host, id, &p);
        assert_eq!(run(&mut r, "chroma_key.on", json!({"mode": "on"})).as_deref(), Some("Chroma key: on"));
        assert!(r.plugin.is_on());
        assert_eq!(run(&mut r, "chroma_key.screen", json!({"op": "next"})).as_deref(), Some("Chroma key screen: Blue"));
        assert_eq!(r.config()["screen"], json!("blue"));
        // Picked with nothing picked yet starts a pick and stays on blue
        assert_eq!(run(&mut r, "chroma_key.screen", json!({"op": "set", "option": "picked"})).as_deref(), Some("Chroma key screen: Picked"));
        assert_eq!(r.config()["screen"], json!("blue"));
        assert_eq!(run(&mut r, "chroma_key.tolerance", json!({"op": "up", "amount": 5.0})).as_deref(), Some("Chroma key tolerance: 45"));
        assert_eq!(run(&mut r, "chroma_key.tolerance", json!({"op": "reset"})).as_deref(), Some("Chroma key tolerance: 40"));
        let ids: Vec<String> = r.plugin.actions().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["chroma_key.on", "chroma_key.screen", "chroma_key.tolerance"]);
        // a card nobody paired a phone with has nothing for a key to do
        let mut idle = ChromaKeyPlugin::new();
        assert_eq!(idle.run_action(&mut r.host, "chroma_key.on", &json!({})), None);
    });
    crate::shared::tests::run_case("reset_puts_the_settings_back_and_keeps_the_switch", || {
        let mut p = ChromaKeyPlugin::new();
        let mut host = FakeHost::new();
        p.setup(&mut host);
        let ui = |p: &mut ChromaKeyPlugin, host: &mut FakeHost, cb: &str, args: Vec<Value>| p.on_ui(host, &UiEvent { ui: "card".into(), callback: cb.into(), args });
        ui(&mut p, &mut host, "switch-toggled-by-hand", vec![json!(true)]);
        ui(&mut p, &mut host, "slider-moved", vec![json!(0), json!(90)]);
        ui(&mut p, &mut host, "screen-picked", vec![json!(1)]);
        assert!(p.reset_shown());
        ui(&mut p, &mut host, "reset-clicked", vec![]);
        assert!(p.is_on(), "the switch stays");
        let mut want = ChromaKeyPlugin::new().get_config();
        want["on"] = json!(true);
        assert_eq!(p.get_config(), want);
        assert!(!p.reset_shown());
        assert!(host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"reset-shown\":false")));
        assert!(host.calls.iter().any(|c| c == "schedule_save"));
    });
    crate::shared::tests::run_case("the_declared_settings_round_trip", || {
        telescope_core::testing::settings_round_trip(&mut ChromaKeyPlugin::new(), &mut telescope_core::testing::FakeHost::new());
    });
}

#[test]
fn backdrop_colour_picture_and_async_loading() {
    crate::shared::tests::run_case("the_backdrop_is_a_colour_or_the_picture_covering_the_frame", || {
        let tables = json!({"tolerance": 40, "softness": 30, "spill": 60, "on": true});
        let mut cfg = tables.clone();
        cfg["colour"] = json!([10, 20, 30]);
        let mut p = ChromaKeyPlugin::new();
        p.set_config(&cfg).unwrap();
        let solid = shader(&mut p);
        let picture = flat(10, 10, [0, 0, 200]);
        let given = picture.clone();
        let mut p = ChromaKeyPlugin::with_reader(Arc::new(move |path| if path == "/pics/red.png" { Ok(given.clone()) } else { Err("no".into()) }));
        let mut cfg = tables.clone();
        cfg["background"] = json!("picture");
        cfg["picture"] = json!("/pics/red.png");
        cfg["colour"] = json!([10, 20, 30]);
        p.set_config(&cfg).unwrap();
        let step = shader(&mut p);
        assert_eq!(step.uniforms["backdrop"][3], json!(1.0));
        assert_eq!(step.uniforms["picture"], json!([10.0, 10.0]));
        assert_eq!(step.textures.iter().map(|(n, f)| (n.as_str(), f.width)).collect::<Vec<_>>(), vec![("keys", 256), ("picture", 10)]);
        if gpu_here() {
            let out = through(FrameStep::Shader(solid), scene());
            assert_eq!(at(&out, 2, 2), [10, 20, 30]);
            assert!((0..3).all(|c| (at(&out, 32, 18)[c] as i32 - SKIN[c] as i32).abs() <= 6), "{:?}", at(&out, 32, 18));
            assert_eq!(at(&through(FrameStep::Shader(step), scene()), 2, 2), [0, 0, 200]);
        }
        // switched off, or a picture that won't open: the colour
        p.set_config(&json!({"on": true, "background": "picture", "picture": "/pics/gone.png", "colour": [9, 9, 9]})).unwrap();
        assert_eq!(shader(&mut p).uniforms["backdrop"][3], json!(0.0));
        p.set_config(&json!({"on": false})).unwrap();
        assert!(p.frame_step().is_none());
    });
    crate::shared::tests::run_case("a_picture_that_wont_open_or_is_missing_says_so", || {
        let mut r = Rig::new(true);
        r.plugin.set_config(&json!({"on": true, "background": "picture", "picture": "/pics/gone.png"})).unwrap();
        r.event(Event::PhonesChanged { count: 1 });
        assert_eq!(r.shown("picture-problem"), json!("Can't open that picture"));
        assert_eq!(r.shown("picture-text"), json!("gone.png"));
        r.plugin.set_config(&json!({"on": true, "background": "picture"})).unwrap();
        r.event(Event::PhonesChanged { count: 1 });
        assert_eq!((r.shown("picture-text"), r.shown("picture-problem"), r.shown("has-picture")), (json!(""), json!(""), json!(false)));
        r.plugin.set_config(&json!({"on": false, "background": "picture"})).unwrap();
        r.event(Event::PhonesChanged { count: 1 });
        assert_eq!(r.shown("status"), json!(""));
    });
    crate::shared::tests::run_case("the_saved_picture_is_held_in_full_only_while_it_is_behind_you", || {
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (given, counted) = (flat(10, 10, [0, 0, 200]), reads.clone());
        let mut p = ChromaKeyPlugin::with_reader(Arc::new(move |_| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(given.clone())
        }));
        let mut cfg = json!({"on": false, "background": "picture", "picture": "/pics/red.png"});
        p.set_config(&cfg).unwrap();
        // off: read once for the card's thumb and not kept
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(p.picture.is_none() && p.has_picture && p.thumb.is_some());
        assert_eq!(p.all_props()["has-picture"], json!(true));
        // switched on: read again for the stream, once
        cfg["on"] = json!(true);
        p.set_config(&cfg).unwrap();
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(shader(&mut p).uniforms["backdrop"][3], json!(1.0));
        shader(&mut p);
        assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 2);
        // a colour behind you needs none of it
        cfg["background"] = json!("colour");
        p.set_config(&cfg).unwrap();
        assert!(p.picture.is_none() && p.has_picture);
    });
    crate::shared::tests::run_case("switching_the_key_on_reads_the_picture_off_the_calling_thread", || {
        let mut r = Reading::new();
        assert_eq!(r.reads(), 1);
        *r.gate.lock().unwrap() = false;
        r.switch(true);
        // not here yet: the colour until it lands
        assert!(r.plugin.picture.is_none());
        assert_eq!(shader(&mut r.plugin).uniforms["backdrop"][3], json!(0.0));
        *r.gate.lock().unwrap() = true;
        r.land();
        assert_eq!(shader(&mut r.plugin).uniforms["backdrop"][3], json!(1.0));
        assert_eq!(r.reads(), 2);
    });
    crate::shared::tests::run_case("a_read_that_finishes_after_the_key_went_off_is_dropped", || {
        let mut r = Reading::new();
        *r.gate.lock().unwrap() = false;
        r.switch(true);
        r.switch(false);
        *r.gate.lock().unwrap() = true;
        r.land();
        assert!(r.plugin.picture.is_none());
        // and a later switching on reads again and keeps that one
        r.switch(true);
        r.land();
        assert!(r.plugin.picture.is_some());
    });
    crate::shared::tests::run_case("a_read_for_an_old_path_is_not_kept", || {
        let mut r = Reading::new();
        *r.gate.lock().unwrap() = false;
        r.switch(true);
        // the path changes (its own read is done here) while the old one's thread is still out
        *r.gate.lock().unwrap() = true;
        r.plugin.set_config(&json!({"on": false, "background": "colour", "picture": "/pics/other.png"})).unwrap();
        r.land();
        assert!(r.plugin.picture.is_none());
    });
    crate::shared::tests::run_case("a_picture_that_went_missing_says_so_once_and_is_not_read_again_until_switched_on_again", || {
        let mut r = Reading::new();
        *r.works.lock().unwrap() = false;
        r.switch(true);
        r.land();
        let shown = |r: &Reading| r.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props card ")).filter_map(|j| serde_json::from_str::<Value>(j).ok()).find_map(|v| v.get("picture-problem").cloned());
        assert_eq!(shown(&r), Some(json!("Can't open that picture")));
        let after_fail = r.reads();
        for tolerance in [10.0, 20.0, 30.0] {
            r.plugin.on_ui(&mut r.host, &UiEvent { ui: "card".into(), callback: "slider-moved".into(), args: vec![json!(0), json!(tolerance)] });
            shader(&mut r.plugin);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(r.reads(), after_fail);
        assert!(r.host.take_posted().is_empty());
        // off and on again is a new try
        *r.works.lock().unwrap() = true;
        r.switch(false);
        r.switch(true);
        r.land();
        assert!(r.plugin.picture.is_some());
    });
}

#[test]
fn colour_pad_pipette_and_hex_input() {
    crate::shared::tests::run_case("the_pad_and_strip_set_the_stored_colour_as_before", || {
        let mut r = Rig::new(false);
        assert_eq!(r.config()["colour"], json!(DEFAULT_COLOUR));
        // full red at the top right of the pad, red's hue
        r.ui("colour-moved", vec![json!(0.0), json!(1.0), json!(1.0)]);
        assert_eq!(r.config()["colour"], json!([0, 0, 255]), "stored as B, G, R, whole numbers");
        assert_eq!((r.shown("colour-h"), r.shown("colour-s"), r.shown("colour-v")), (json!(0.0), json!(1.0), json!(1.0)));
        assert_eq!((r.shown("backdrop-colour"), r.shown("colour-hex"), r.shown("channel-value")), (json!("#ff0000"), json!("#ff0000"), json!([255, 0, 0])));
        // dragging down to black keeps the hue the person had, so coming back up is the same colour
        r.ui("colour-moved", vec![json!(0.25), json!(0.5), json!(0.0)]);
        assert_eq!(r.config()["colour"], json!([0, 0, 0]));
        assert_eq!((r.shown("colour-h"), r.shown("colour-s")), (json!(0.25), json!(0.5)));
        r.ui("colour-moved", vec![json!(0.25), json!(0.5), json!(1.0)]);
        assert_eq!(r.config()["colour"], json!([128, 255, 191]));
        // the card changed the setting, so it is saved and the stream rebuilt
        assert!(r.host.calls.iter().any(|c| c == "schedule_save") && r.host.calls.iter().any(|c| c == "refresh_frame_step"));
        // a colour that came from the saved settings is what it is on the pad
        r.plugin.set_config(&json!({"colour": [0, 255, 0]})).unwrap();
        r.ui("hex-typed", vec![json!("#00ff00")]);
        assert_eq!((r.shown("colour-h"), r.shown("colour-s"), r.shown("colour-v")), (json!(1.0f32 / 3.0), json!(1.0), json!(1.0)));
    });
    crate::shared::tests::run_case("typed_values_set_the_colour_and_nonsense_leaves_it", || {
        let mut r = Rig::new(false);
        r.ui("hex-typed", vec![json!(" #FF8800 ")]);
        assert_eq!(r.config()["colour"], json!([0, 136, 255]));
        r.ui("hex-typed", vec![json!("not a colour")]);
        assert_eq!(r.config()["colour"], json!([0, 136, 255]), "a typo changes nothing");
        assert_eq!(r.shown("colour-hex"), json!("#ff8800"), "and the box is told what it still is, with its #");
        r.ui("channel-typed", vec![json!(2), json!("12")]);
        r.ui("channel-typed", vec![json!(1), json!("999")]);
        r.ui("channel-typed", vec![json!(0), json!("-5")]);
        assert_eq!(r.config()["colour"], json!([12, 255, 0]), "blue 12, green and red held to 0 to 255, stored as B, G, R");
        r.ui("channel-typed", vec![json!(0), json!("lots")]);
        assert_eq!(r.config()["colour"], json!([12, 255, 0]));
    });
    crate::shared::tests::run_case("the_pipette_picks_the_backdrop_from_the_preview_without_pausing_the_key", || {
        let mut r = Rig::new(true);
        r.ui("pipette-clicked", vec![]);
        assert!(r.host.calls.iter().any(|c| c == "pick_on_preview chroma_key.backdrop Point"));
        // the key keeps working while it runs: only the screen's own pick steps it aside
        r.event(Event::PreviewPickChanged { owner: "chroma_key.backdrop".into() });
        r.ui("switch-toggled-by-hand", vec![json!(true)]);
        assert!(matches!(r.plugin.frame_step(), Some(FrameStep::Shader(_))));
        // the colour is the one on the picture the preview showed
        let pick = Pick { kind: PickKind::Point, shown: vec![[0.5, 0.5]], full: vec![[0.5, 0.5]], in_picture: vec![[0.5, 0.5]], picture: Some(flat(32, 18, [20, 90, 200])) };
        r.event(Event::PreviewPicked { owner: "chroma_key.backdrop".into(), pick: Some(pick) });
        assert_eq!(r.config()["colour"], json!([20, 90, 200]));
        assert_eq!(r.config()["picked"], Value::Null, "and the screen's own pick is untouched");
        // without a preview it says why
        let mut r = Rig::new(false);
        r.ui("pipette-clicked", vec![]);
        assert_eq!(r.shown("status"), json!("Not streaming"));
        assert!(r.shown("status-detail").as_str().unwrap().contains("Start streaming"));
    });
    crate::shared::tests::run_case("hex_is_read_with_or_without_the_hash_short_or_long_and_alpha_is_dropped", || {
        use crate::shared::parse_hex;
        for (typed, want) in [
            ("#ff8800", Some([255, 136, 0])),
            ("ff8800", Some([255, 136, 0])),
            ("  #FF8800  ", Some([255, 136, 0])),
            ("#f80", Some([255, 136, 0])),
            ("f80", Some([255, 136, 0])),
            ("#ff8800cc", Some([255, 136, 0])),
            ("ff880000", Some([255, 136, 0])),
            ("#f80c", Some([255, 136, 0])),
            ("f80c", Some([255, 136, 0])),
        ] {
            assert_eq!(parse_hex(typed), want, "{typed:?}");
        }
        for typed in ["", "#", "##ff8800", "#ff880", "#ff88000", "#ff8800cc1", "#gg0000", "#ff 88 00", "#ff8800;", "\u{ff03}ff8800", "ff88\u{e9}0", "red"] {
            assert_eq!(parse_hex(typed), None, "{typed:?}");
        }
    });
    crate::shared::tests::run_case("a_long_hex_with_alpha_sets_the_colour_and_the_box_shows_it_as_six_digits", || {
        let mut r = Rig::new(false);
        r.ui("hex-typed", vec![json!("#12345678")]);
        assert_eq!(r.config()["colour"], json!([0x56, 0x34, 0x12]), "stored as B, G, R");
        assert_eq!(r.shown("colour-hex"), json!("#123456"));
        r.ui("hex-typed", vec![json!("#12345")]);
        assert_eq!(r.shown("colour-hex"), json!("#123456"), "five digits is a typo: it reverts");
    });
}

/// A plugin set up on a host with a poster, reading pictures through a counted reader that may be told to fail or wait.
struct Reading {
    plugin: ChromaKeyPlugin,
    host: FakeHost,
    reads: Arc<std::sync::atomic::AtomicUsize>,
    gate: Arc<Mutex<bool>>,
    works: Arc<Mutex<bool>>,
}

impl Reading {
    fn new() -> Reading {
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (gate, works) = (Arc::new(Mutex::new(true)), Arc::new(Mutex::new(true)));
        let (counted, open, good, given) = (reads.clone(), gate.clone(), works.clone(), flat(10, 10, [0, 0, 200]));
        let reader: PictureReader = Arc::new(move |_| {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            while !*open.lock().unwrap() {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            if *good.lock().unwrap() { Ok(given.clone()) } else { Err("gone".into()) }
        });
        let mut plugin = ChromaKeyPlugin::with_reader(reader);
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
        plugin.set_config(&json!({"on": false, "background": "picture", "picture": "/pics/red.png"})).unwrap();
        Reading { plugin, host, reads, gate, works }
    }

    fn reads(&self) -> usize {
        self.reads.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn switch(&mut self, on: bool) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: "switch-toggled-by-hand".into(), args: vec![json!(on)] });
    }

    /// Waits for the thread's post and delivers it the way the host does.
    fn land(&mut self) {
        for _ in 0..1000 {
            let posted = self.host.take_posted();
            if let Some((token, data)) = posted.into_iter().next() {
                self.plugin.on_event(&mut self.host, &Event::Posted { owner: NAME.into(), token, data });
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("nothing was posted");
    }
}

#[test]
fn the_host_is_told_when_the_key_starts_and_stops_hiding_the_screen() {
    let mut r = Rig::new(true);
    assert_eq!(r.host.hiding.last(), Some(&(NAME.to_string(), None, false)), "off hides nothing");
    r.ui("switch-toggled-by-hand", vec![json!(true)]);
    assert_eq!(r.host.hiding.last(), Some(&(NAME.to_string(), None, true)));
    assert_eq!(r.host.shared("chroma_key.keying"), Some(json!(true)), "Background reads it to leave the cut-out to the key");
    // Its own pick only looks at the picture
    r.event(Event::PreviewPickChanged { owner: NAME.into() });
    assert_eq!(r.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    r.event(Event::PreviewPickChanged { owner: String::new() });
    assert_eq!(r.host.hiding.last(), Some(&(NAME.to_string(), None, true)));
    r.ui("switch-toggled-by-hand", vec![json!(false)]);
    assert_eq!(r.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
}

#[test]
fn shutdown_stops_hiding_so_the_host_isnt_left_thinking_the_picture_is_covered() {
    let mut r = Rig::new(true);
    r.ui("switch-toggled-by-hand", vec![json!(true)]);
    assert_eq!(r.host.hiding.last(), Some(&(NAME.to_string(), None, true)));
    r.plugin.shutdown(&mut r.host);
    assert_eq!(r.host.hiding.last(), Some(&(NAME.to_string(), None, false)));
    let told = r.host.hiding.len();
    r.plugin.shutdown(&mut r.host);
    assert_eq!(r.host.hiding.len(), told, "nothing to let go of twice");
}

#[test]
fn the_host_hears_again_when_the_panels_move_to_a_camera_with_the_same_settings() {
    let mut r = Rig::new(true);
    r.ui("switch-toggled-by-hand", vec![json!(true)]);
    let told = r.host.hiding.len();
    let cfg = r.plugin.get_config();
    r.plugin.set_config(&cfg).unwrap();
    r.event(Event::PhonesChanged { count: 1 });
    assert_eq!(r.host.hiding.len(), told + 1, "the new camera's settings are told");
    assert_eq!(r.host.hiding.last(), Some(&(NAME.to_string(), None, true)));
    r.event(Event::SourceShown { source_id: "b".into() });
    assert_eq!(r.host.hiding.len(), told + 2);
    r.event(Event::PhonesChanged { count: 1 });
    assert_eq!(r.host.hiding.len(), told + 2);
}

// ── Cut out ─────────────────────────────────────────────────────────────

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn tables_for(cfg: &Value) -> Arc<Tables> {
    let mut plugin = ChromaKeyPlugin::new();
    plugin.set_config(cfg).unwrap();
    let key = plugin.key_colour().expect("a screen to key");
    plugin.tables(key)
}

/// The cases the matte is checked on: the fixtures' scenes and key settings.
fn cases() -> Vec<(String, Frame, Value)> {
    let doc: Value = serde_json::from_slice(&fixture("chroma.json")).unwrap();
    doc["cases"].as_array().unwrap().iter().map(|c| {
        let (w, h) = (c["width"].as_u64().unwrap() as u32, c["height"].as_u64().unwrap() as u32);
        let scene = Frame::new(w, h, PixelFormat::Rgba, fixture(c["scene"].as_str().unwrap()));
        (c["name"].as_str().unwrap().to_string(), scene, c["config"].clone())
    }).collect()
}

#[test]
fn matte_cpu_and_shader_parity() {
    crate::shared::tests::run_case("the_matte_on_the_cpu_is_the_one_python_recorded", || {
        // Two recorded pictures of one scene and one key, over a dark and a pale colour: what differs is the part of the backdrop that shows, so the matte is what is left
        let cases = cases();
        let scene = &cases[0].1;
        let (dark, pale) = (fixture("chroma_00.rgba"), fixture("chroma_06.rgba"));
        assert_eq!(cases[0].2, json!({"screen": "green"}));
        let rgb = Rgb::from_frame(scene).unwrap();
        let got = chroma_matte::matte(&rgb.data, (rgb.w, rgb.h), &tables_for(&cases[0].2));
        let (b_dark, b_pale) = (DEFAULT_COLOUR[0] as f64, 230.0);
        let mut worst = 0.0f64;
        for (i, &a) in got.iter().enumerate() {
            let shown = (pale[i * 4 + 2] as f64 - dark[i * 4 + 2] as f64) / (b_pale - b_dark);
            worst = worst.max((255.0 - shown * 255.0 - a as f64).abs());
        }
        // each recorded picture is rounded on its own, which is up to 1 level of backdrop either way
        assert!(worst <= 2.0, "the recorded pictures are {worst:.2} levels from the matte");
        assert!(got.contains(&0) && got.contains(&255) && got.iter().any(|&a| a > 0 && a < 255));
    });
    crate::shared::tests::run_case("the_matte_on_the_cpu_is_the_shaders_to_within_a_level_in_every_fixture_case", || {
        if !gpu_here() {
            return;
        }
        for (name, scene, cfg) in cases() {
            let rgb = Rgb::from_frame(&scene).unwrap();
            let got = chroma_matte::matte(&rgb.data, (rgb.w, rgb.h), &tables_for(&cfg));
            let shader = matte(&scene, cfg).alpha;
            let worst = got.iter().zip(&shader).map(|(&a, &b)| (a as i32 - b as i32).abs()).max().unwrap();
            let off = got.iter().zip(&shader).filter(|(&a, &b)| (a as i32 - b as i32).abs() > 1).count();
            // the card keys the picture after its own YUV conversion, so a pixel on the cliff of a hard table can land a cell away: few of them, not a drift
            assert!(off * 50 <= got.len(), "{name}: {off} of {} pixels are more than a level apart (worst {worst})", got.len());
        }
    });
}

/// What cut_out does to a matte, a pixel at a time: the smallest of the 3 x 3 around it, then their mean.
fn pulled_in_and_feathered(raw: &[u8], (w, h): (usize, usize)) -> Vec<u8> {
    let near = |plane: &dyn Fn(usize, usize) -> u32, x: usize, y: usize| -> Vec<u32> {
        (-1i32..=1).flat_map(|dy| (-1i32..=1).map(move |dx| (dx, dy))).map(|(dx, dy)| plane((x as i32 + dx).clamp(0, w as i32 - 1) as usize, (y as i32 + dy).clamp(0, h as i32 - 1) as usize)).collect()
    };
    let eroded = |x: usize, y: usize| near(&|x, y| raw[y * w + x] as u32, x, y).into_iter().min().unwrap();
    let plane: Vec<u32> = (0..w * h).map(|i| eroded(i % w, i / w)).collect();
    (0..w * h).map(|i| ((near(&|x, y| plane[y * w + x], i % w, i / w).into_iter().sum::<u32>() + 4) / 9) as u8).collect()
}

#[test]
fn cut_out_alpha_pipeline_and_consumers() {
    crate::shared::tests::run_case("the_cut_out_is_the_matte_pulled_in_by_a_pixel_and_feathered_by_a_pixel", || {
        let cases = cases();
        for index in [0usize, 5] {
            let (_, scene, cfg) = &cases[index];
            let rgb = Rgb::from_frame(scene).unwrap();
            let tables = tables_for(cfg);
            let size = (rgb.w, rgb.h);
            let raw = chroma_matte::matte(&rgb.data, size, &tables);
            let cut = chroma_matte::cut_out(&rgb.data, size, &tables);
            assert!(cut == pulled_in_and_feathered(&raw, size), "case {index}: odd sizes too");
            assert!(cut != raw);
        }
    });
    crate::shared::tests::run_case("a_stream_that_wants_its_cut_out_gets_the_keys_matte_as_alpha_and_nothing_else_changes", || {
        let mut rig = Rig::new(false);
        assert!(cut_step(&mut rig).is_none(), "off");
        keying(&mut rig);
        let idle = cut_step(&mut rig).expect("on: the step is there before anyone asks");
        assert_eq!(idle.touch(&Stream("phone")), Touch::Nothing, "and does nothing until then");
        rig.event(Event::CutOutWanted { source_id: "phone".into(), on: true });
        assert!(rig.host.calls.iter().filter(|c| *c == "refresh_frame_step").count() >= 2, "the stream is given the step");
        let mut step = cut_step(&mut rig).expect("the matte's step");
        assert_eq!(step.touch(&Stream("other")), Touch::Nothing);
        assert_eq!(step.touch(&Stream("phone")), Touch::Reads);
        let scene = scene();
        let (mut asked, mut other) = (scene.clone(), scene.clone());
        step.process(&mut asked, &Stream("phone"));
        step.process(&mut other, &Stream("other"));
        assert!(other.alpha().is_none());
        assert!(asked.data == scene.data, "the picture is untouched");
        let alpha = asked.alpha().expect("a cut-out");
        assert!(!alpha.premultiplied && (alpha.w, alpha.h) == (64, 36));
        assert_eq!((alpha.data[4 * 64 + 4], alpha.data[18 * 64 + 32]), (0, 255), "the screen is gone and the person stays");
        // a cut-out already there is the one that stays
        let mut taken = scene.clone();
        let first = Arc::new(Alpha::new(64, 36, vec![7; 64 * 36], false));
        assert!(taken.set_alpha(first.clone()));
        step.process(&mut taken, &Stream("phone"));
        assert!(Arc::ptr_eq(taken.alpha().unwrap(), &first));
        // not wanted any more, or not keying any more
        rig.event(Event::CutOutWanted { source_id: "phone".into(), on: false });
        assert_eq!(cut_step(&mut rig).expect("still there").touch(&Stream("phone")), Touch::Nothing);
        rig.event(Event::CutOutWanted { source_id: "phone".into(), on: true });
        rig.ui("switch-toggled-by-hand", vec![json!(false)]);
        assert!(cut_step(&mut rig).is_none());
    });
    crate::shared::tests::run_case("the_cut_out_comes_out_of_the_pipeline_with_the_keyed_picture", || {
        if !gpu_here() {
            return;
        }
        let mut rig = Rig::new(false);
        keying(&mut rig);
        rig.event(Event::CutOutWanted { source_id: String::new(), on: true });
        let cut = cut_step(&mut rig).unwrap();
        let key = rig.plugin.frame_step().unwrap();
        let mut pipeline = telescope_media::FfmpegMedia.pipeline().expect("a frame pipeline");
        pipeline.set_steps(vec![StagedStep { owner: NAME.into(), stage: FrameStage::Reading, step: FrameStep::Cpu(cut) }, StagedStep { owner: NAME.into(), stage: FrameStage::Background, step: key }]);
        let out = pipeline.process(scene(), &NoContext);
        let keyed = through(rig.plugin.frame_step().unwrap(), scene());
        assert!(out.data == keyed.data, "the key makes the picture it always did");
        let alpha = out.alpha().expect("the cut-out lands with the picture");
        assert_eq!((alpha.data[4 * 64 + 4], alpha.data[18 * 64 + 32]), (0, 255));
    });
    crate::shared::tests::run_case("chroma_cut_out_survives_one_consumers_release", || {
        let mut rig = Rig::new(false);
        keying(&mut rig);
        for owner in ["composite", "spout_send"] {
            rig.event(Event::CutOutWantedBy { owner: owner.into(), source_id: "phone".into(), on: true });
        }
        let step = cut_step(&mut rig).unwrap();
        rig.event(Event::CutOutWantedBy { owner: "composite".into(), source_id: "phone".into(), on: false });
        assert_eq!(step.touch(&Stream("phone")), Touch::Reads);
        rig.event(Event::CutOutWantedBy { owner: "spout_send".into(), source_id: "phone".into(), on: false });
        assert_eq!(step.touch(&Stream("phone")), Touch::Nothing);
    });
    crate::shared::tests::run_case("the_key_made_again_with_the_same_settings_is_the_same_step", || {
        // The pipeline tells steps apart by their textures: a key made again for another plugin's change mustn't look new, or the camera gets a dark frame
        let mut p = ChromaKeyPlugin::new();
        p.set_config(&json!({"on": true, "screen": "green"})).unwrap();
        let (a, b) = (shader(&mut p), shader(&mut p));
        for ((name, x), (_, y)) in a.textures.iter().zip(&b.textures) {
            assert!(Arc::ptr_eq(&x.data, &y.data), "{name} was made again");
        }
    });
}

/// A context that is the stream with this source id.
struct Stream(&'static str);

impl FrameContext for Stream {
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

fn keying(rig: &mut Rig) {
    rig.ui("switch-toggled-by-hand", vec![json!(true)]);
    assert!(rig.plugin.is_on());
}

fn cut_step(rig: &mut Rig) -> Option<Box<dyn CpuStep>> {
    match rig.plugin.staged_frame_steps().pop() {
        Some((stage, FrameStep::Cpu(step))) => {
            assert_eq!(stage, FrameStage::Reading, "before the key changes the picture");
            Some(step)
        }
        Some(other) => panic!("a CPU step, got {other:?}"),
        None => None,
    }
}

#[test]
fn a_key_made_again_never_darkens_the_frame_sent_again_and_a_changed_key_does_not_reuse_the_old_picture() {
    // The still frame a stalled stream keeps sending goes through the steps that hide again when any plugin's setting moves
    let mut p = ChromaKeyPlugin::new();
    p.set_config(&json!({"on": true, "screen": "green"})).unwrap();
    let mut pipeline = telescope_media::FfmpegMedia.pipeline().expect("a frame pipeline");
    let step = |p: &mut ChromaKeyPlugin| vec![StagedStep { owner: NAME.into(), stage: FrameStage::Background, step: p.frame_step().unwrap() }];
    pipeline.set_steps(step(&mut p));
    let out = pipeline.process(scene(), &NoContext);
    if gpu_here() {
        pipeline.set_steps(step(&mut p));
        assert!(pipeline.hide_again(out.clone(), &NoContext).is_none(), "the same key made again is no new step");
    }
    // Any setting or the screen colour that goes into the tables gives a picture of its own
    let first = shader(&mut p);
    let key_of = |s: &ShaderStep| s.textures.iter().find(|(n, _)| n == "keys").unwrap().1.data.clone();
    for change in [json!({"screen": "blue"}), json!({"tolerance": 10}), json!({"softness": 5}), json!({"spill": 20})] {
        let mut changed = ChromaKeyPlugin::new();
        let mut config = json!({"on": true, "screen": "green"});
        config.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        changed.set_config(&json!({"on": true, "screen": "green"})).unwrap();
        let before = key_of(&shader(&mut changed));
        changed.set_config(&config).unwrap();
        let after = key_of(&shader(&mut changed));
        assert!(!Arc::ptr_eq(&before, &after) && before != after, "{change} left the old key");
    }
    // Other settings leave the key as it was
    p.set_config(&json!({"on": true, "screen": "green", "background": "colour", "colour": [10, 20, 30]})).unwrap();
    assert!(Arc::ptr_eq(&key_of(&first), &key_of(&shader(&mut p))), "a backdrop change doesn't make the key again");
}
