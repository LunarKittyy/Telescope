//! Background with the person found on the graphics card, through the app's own frame pipeline.

use super::*;
use telescope_core::balance::{Balance, Place};
use telescope_core::image::rgb_to_420;
use telescope_core::media::{FramePipeline, StagedStep};
use telescope_media::gpu::Gpu;
use telescope_media::pipeline::Pipeline;

/// A stream that fails the test when the vision service is asked for anything.
struct Alone;

impl FrameContext for Alone {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        panic!("the card finds the person itself")
    }
    fn person_mask_at(&self, _frame: &Frame, _w: usize, _h: usize) -> Option<Arc<Vec<u8>>> {
        panic!("the card finds the person itself")
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// The same for a stream whose frames run late.
struct Late;

impl FrameContext for Late {
    fn source_id(&self) -> &str {
        Alone.source_id()
    }
    fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        Alone.person_mask(frame)
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
    fn effort(&self) -> u8 {
        1
    }
}

fn pipeline(config: Value) -> Pipeline {
    pipeline_on(Place::Card, config)
}

fn pipeline_on(place: Place, config: Value) -> Pipeline {
    // A picture's name is the grey it's full of
    let mut plugin = BackgroundPlugin::with_reader(Arc::new(|grey: &str| Ok(Frame::new(64, 36, PixelFormat::Rgba, vec![grey.parse().unwrap(); 64 * 36 * 4]))));
    plugin.set_config(&config).unwrap();
    let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(place)));
    pipeline.set_steps(vec![StagedStep { owner: NAME.into(), stage: FrameStage::Background, step: plugin.frame_step().unwrap() }]);
    pipeline
}

/// Whether there's a card here that finds people, waiting until it is ready.
fn card_finds_people() -> bool {
    let here = Gpu::shared().is_some_and(|gpu| loop {
        match gpu.finds_people() {
            Some(can) => break can,
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    });
    if !here {
        eprintln!("no graphics card here that finds people: skipped");
    }
    here
}

/// The stand-in portrait `shift` of the picture to the side, as I420.
fn portrait(w: usize, h: usize, shift: f32, number: u64) -> Frame {
    let (scene, _) = crate::peek::sample_scene(w, h);
    let by = (shift * w as f32) as usize;
    let rgb: Vec<u8> = scene.data.chunks_exact(w * 3).flat_map(|line| (0..w).flat_map(move |x| line[x.saturating_sub(by) * 3..][..3].to_vec())).collect();
    let mut data = vec![0; PixelFormat::I420.size(w as u32, h as u32)];
    rgb_to_420(&rgb, w, h, &mut data, false);
    let mut frame = Frame::new(w as u32, h as u32, PixelFormat::I420, data);
    (frame.number, frame.time_ns) = (number, number * 33_333_333);
    frame
}

fn cpu_step(config: Value) -> Box<dyn CpuStep> {
    let mut plugin = BackgroundPlugin::new();
    plugin.set_config(&config).unwrap();
    let Some(FrameStep::Either(_, step)) = plugin.frame_step() else { panic!("Blur runs either way") };
    step
}

/// The mean difference of two frames' luma, in levels.
fn apart(a: &Frame, b: &Frame) -> f64 {
    let n = (a.width * a.height) as usize;
    a.data[..n].iter().zip(&b.data[..n]).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>() as f64 / n as f64
}

#[test]
fn the_card_and_the_processor_cut_the_same_person_out() {
    if !card_finds_people() {
        return;
    }
    // Late, both let the model look at every second picture and still follow the edges of every one
    for (config, ctx) in [(json!({"mode": "blur"}), &Alone as &dyn FrameContext), (json!({"mode": "blur", "blur": 10, "edges": 0}), &Alone), (json!({"mode": "blur", "edges": 9, "cut_in": 4}), &Alone), (json!({"mode": "blur", "cutout": "strict"}), &Alone), (json!({"mode": "blur"}), &Late)] {
        let (mut card, mut cpu) = (pipeline(config.clone()), cpu_step(config.clone()));
        for number in 0..4 {
            let mut frame = portrait(1280, 720, number as f32 * 0.02, number);
            // So far apart that the model looks at every picture on the slowest card there may be (over a quarter of the time between two, it leaves out every second one)
            frame.time_ns = number * 45_000_000;
            let mut here = frame.clone();
            cpu.process(&mut here, ctx);
            let there = card.process(frame.clone(), ctx);
            assert_eq!(card.last_transfers().1, 1, "only the finished picture comes down");
            let (off, changed) = (apart(&there, &here), apart(&here, &frame));
            assert!(off < 0.6 && changed > 2.0, "{config} frame {number}: {off:.2} levels apart, {changed:.2} from the camera's");
        }
    }
}

#[test]
fn the_person_is_there_in_the_very_first_frame_and_the_room_is_not() {
    let frame = portrait(1280, 720, 0.0, 0);
    let mut out = frame.clone();
    cpu_step(json!({"mode": "blur", "blur": 10})).process(&mut out, &Alone);
    let (_, mask) = crate::peek::sample_scene(1280, 720);
    let mean = |person: bool| {
        let of: Vec<u64> = (0..1280 * 720).filter(|i| if person { mask.data[*i] == 255 } else { mask.data[*i] == 0 }).map(|i| u64::from(out.data[i].abs_diff(frame.data[i]))).collect();
        of.iter().sum::<u64>() as f64 / of.len() as f64
    };
    assert!(mean(true) < 1.0 && mean(false) > 3.0, "the person moved {:.2} levels, the room {:.2}", mean(true), mean(false));
}

/// On the processor, which goes on with one answer while a picture stands still.
#[test]
fn another_cutout_takes_over_in_the_very_next_picture() {
    let mut plugin = BackgroundPlugin::new();
    let mut shown = |cutout: &str, number: u64| {
        plugin.set_config(&json!({"mode": "blur", "blur": 10, "cutout": cutout})).unwrap();
        let Some(FrameStep::Either(_, mut step)) = plugin.frame_step() else { panic!("Blur runs either way") };
        let mut frame = portrait(1280, 720, 0.0, number);
        step.process(&mut frame, &Alone);
        frame
    };
    let fresh = |cutout: &str| {
        let mut frame = portrait(1280, 720, 0.0, 0);
        cpu_step(json!({"mode": "blur", "blur": 10, "cutout": cutout})).process(&mut frame, &Alone);
        frame
    };
    let steady = shown("", 0);
    assert_eq!(steady.data, fresh("").data);
    let strict = shown("strict", 1);
    assert_ne!(strict.data, steady.data);
    assert!(apart(&strict, &fresh("strict")) < 0.2, "{:.3} levels from a stream that began with it", apart(&strict, &fresh("strict")));
    assert!(apart(&shown("", 2), &steady) < 0.5);
}

#[test]
fn the_card_changes_the_cutout_at_once_and_never_shows_the_room() {
    if !card_finds_people() {
        return;
    }
    let (_, mask) = crate::peek::sample_scene(1280, 720);
    for look in [json!({"mode": "blur", "blur": 10}), json!({"mode": "picture", "picture": "200"})] {
        let with = |cutout: &str| {
            let mut config = look.clone();
            config["cutout"] = json!(cutout);
            let mut plugin = BackgroundPlugin::with_reader(Arc::new(|grey: &str| Ok(Frame::new(64, 36, PixelFormat::Rgba, vec![grey.parse().unwrap(); 64 * 36 * 4]))));
            plugin.set_config(&config).unwrap();
            vec![StagedStep { owner: NAME.into(), stage: FrameStage::Background, step: plugin.frame_step().unwrap() }]
        };
        let [mut changing, mut steady, mut strict] = ["", "", "strict"].map(|cutout| {
            let mut pipe = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
            pipe.set_steps(with(cutout));
            pipe
        });
        for number in 0..40u64 {
            let now_strict = number / 4 % 2 == 1;
            if number % 4 == 0 {
                changing.set_steps(with(if now_strict { "strict" } else { "" }));
            }
            let mut frame = portrait(1280, 720, (number as f32 * 0.3).sin().abs() * 0.01, number);
            // All within a second, before a second look can come in
            frame.time_ns = number * 20_000_000;
            let (out, steady, strict) = (changing.process(frame.clone(), &Alone), steady.process(frame.clone(), &Alone), strict.process(frame.clone(), &Alone));
            let room = moved(&out, &frame, &mask.data).1;
            assert!(room > 3.0, "{look} picture {number}: the room is only {room:.2} levels from the camera's");
            let (from_steady, from_strict) = (apart(&out, &steady), apart(&out, &strict));
            assert!(from_steady < 1.0, "{look} picture {number}: {from_steady:.3} levels from a stream without changes");
            // Steady goes on from what was found before, which Strict makes nothing of here
            assert_eq!(from_strict < 0.002, now_strict, "{look} picture {number}: {from_strict:.4} levels from Strict's, strict {now_strict}");
        }
    }
}

/// The portrait as a camera turned by `way` quarter turns sees it, and who is where in it.
fn turned(way: usize) -> (Frame, Vec<u8>) {
    const SCENE: (usize, usize) = (1024, 576);
    let (w, h) = if way % 2 == 1 { (SCENE.1, SCENE.0) } else { SCENE };
    let (scene, mask) = crate::peek::sample_scene(SCENE.0, SCENE.1);
    let from = |i: usize| {
        let (x, y) = match (way, i % w, i / w) {
            (1, x, y) => (y, w - 1 - x),
            (2, x, y) => (w - 1 - x, h - 1 - y),
            (3, x, y) => (h - 1 - y, x),
            (_, x, y) => (x, y),
        };
        y * SCENE.0 + x
    };
    let rgb: Vec<u8> = (0..w * h).flat_map(|i| scene.data[from(i) * 3..][..3].to_vec()).collect();
    let mut data = vec![0; PixelFormat::I420.size(w as u32, h as u32)];
    rgb_to_420(&rgb, w, h, &mut data, false);
    (Frame::new(w as u32, h as u32, PixelFormat::I420, data), (0..w * h).map(|i| mask.data[from(i)]).collect())
}

/// How many levels the person and the room are from the camera's picture, on average.
fn moved(out: &Frame, frame: &Frame, mask: &[u8]) -> (f64, f64) {
    let mean = |of: u8| {
        let off: Vec<u64> = mask.iter().enumerate().filter(|(_, m)| **m == of).map(|(i, _)| u64::from(out.data[i].abs_diff(frame.data[i]))).collect();
        off.iter().sum::<u64>() as f64 / off.len().max(1) as f64
    };
    (mean(255), mean(0))
}

/// Shows a stream of someone turned until they are cut out, which takes a second and a half at most.
fn is_found(way: usize, process: &mut dyn FnMut(Frame) -> Frame) {
    telescope_core::second_look::answer_at_once();
    let (mut frame, mask) = turned(way);
    let mut last = (0.0, 0.0);
    let found = (0..45).any(|number| {
        (frame.number, frame.time_ns) = (number, number * 33_333_333);
        // A corner of the room flickers: the model leaves out most pictures of a scene that stands still
        let w = frame.width as usize;
        frame.data_mut()[..40 * w].chunks_exact_mut(w).for_each(|row| row[..40].fill(60 + 40 * (number % 2) as u8));
        last = moved(&process(frame.clone()), &frame, &mask);
        last.0 < 1.0 && last.1 > 3.0
    });
    assert!(found, "{way} quarter turns: the person moved {:.2} levels, the room {:.2}", last.0, last.1);
}

fn is_found_on_the_processor(way: usize) {
    let mut step = cpu_step(json!({"mode": "blur", "blur": 10}));
    is_found(way, &mut |mut frame| {
        step.process(&mut frame, &Alone);
        frame
    });
}

#[test]
fn someone_filmed_by_a_phone_on_its_left_side_is_cut_out_too() {
    is_found_on_the_processor(1);
}

#[test]
fn someone_filmed_by_a_phone_upside_down_is_cut_out_too() {
    is_found_on_the_processor(2);
}

#[test]
fn someone_filmed_by_a_phone_on_its_right_side_is_cut_out_too() {
    is_found_on_the_processor(3);
}

#[test]
fn the_card_cuts_out_someone_filmed_by_a_turned_phone_too() {
    if card_finds_people() {
        for way in 0..4 {
            let mut pipe = pipeline(json!({"mode": "blur", "blur": 10}));
            is_found(way, &mut |frame| pipe.process(frame, &Alone));
        }
    }
}

#[test]
fn moving_the_sliders_never_flashes() {
    let card = card_finds_people();
    let mut plugin = BackgroundPlugin::new();
    let mut pipe = Pipeline::with_balance(Arc::new(Balance::pinned_to(if card { Place::Card } else { Place::Cpu })));
    let mut last: Option<Frame> = None;
    for number in 0..18u64 {
        // Still, then moving, with a new setting on every third frame
        let frame = portrait(640, 360, number.saturating_sub(9) as f32 * 0.004, number);
        if number % 3 == 0 {
            plugin.set_config(&json!({"mode": "blur", "blur": 5 + number / 6, "edges": number * 7 / 15, "cut_in": number / 5, "cutout": (["", "strict"][number as usize / 3 % 2])})).unwrap();
            pipe.set_steps(vec![StagedStep { owner: NAME.into(), stage: FrameStage::Background, step: plugin.frame_step().unwrap() }]);
        }
        let out = pipe.process(frame, &Alone);
        if let Some(last) = last {
            assert!(apart(&out, &last) < 6.0, "frame {number} is {:.2} levels from the one before", apart(&out, &last));
        }
        last = Some(out);
    }
}

#[test]
fn nothing_of_the_room_shows_while_the_card_gets_ready() {
    let Some(gpu) = Gpu::shared() else { return };
    let mut pipe = pipeline(json!({"mode": "blur", "blur": 10}));
    let frame = portrait(1280, 720, 0.0, 0);
    let mut hidden = Rgb::from_frame(&frame).map(|rgb| blurred(&rgb, 10, None)).unwrap();
    hidden = hidden.shrink(160, 90);
    // Whether the kit is ready yet depends on the other tests, so this only looks at frames made before it is
    while gpu.finds_people().is_none() {
        let out = pipe.process(frame.clone(), &Alone);
        if gpu.finds_people().is_none() {
            let out = Rgb::from_frame(&out).unwrap().shrink(160, 90);
            let off = out.data.iter().zip(&hidden.data).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(off < 12, "{off} levels from the whole picture blurred");
        }
    }
}

#[test]
fn a_replaced_step_goes_on_with_the_finder_of_its_stream() {
    let mut plugin = BackgroundPlugin::new();
    plugin.set_config(&json!({"mode": "blur"})).unwrap();
    let run = |plugin: &mut BackgroundPlugin| {
        let Some(FrameStep::Either(_, mut step)) = plugin.frame_step() else { panic!("a step") };
        step.process(&mut portrait(640, 360, 0.0, 0), &Alone);
    };
    run(&mut plugin);
    assert_eq!(plugin.finders.lock().unwrap().len(), 1);
    run(&mut plugin);
    assert_eq!(plugin.finders.lock().unwrap().len(), 1, "taken over, not made again");
    plugin.mode = 0;
    drop(plugin.frame_step());
    assert!(plugin.finders.lock().unwrap().is_empty(), "nothing is kept once it is off");
}

/// Seconds of processor time this process has used.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let fields: Vec<f64> = stat[stat.rfind(')').unwrap() + 2..].split(' ').map(|f| f.trim().parse().unwrap_or(0.0)).collect();
    (fields[11] + fields[12]) / 100.0
}

#[test]
#[ignore = "a lab run: TELESCOPE_PERSON_CLIP is a file of I420 frames, 1920x1080 or what TELESCOPE_PERSON_SIZE says, TELESCOPE_PERSON_OUT takes what comes out"]
fn a_clip_through_the_blur() {
    let clip = std::fs::read(std::env::var("TELESCOPE_PERSON_CLIP").unwrap()).unwrap();
    let config = std::env::var("TELESCOPE_PERSON_CONFIG").map_or(json!({"mode": "blur"}), |c| serde_json::from_str(&c).unwrap());
    let place = if card_finds_people() { Place::Card } else { Place::Cpu };
    let (w, h) = std::env::var("TELESCOPE_PERSON_SIZE").map_or((1920, 1080), |s| s.split_once('x').map(|(w, h)| (w.parse().unwrap(), h.parse().unwrap())).unwrap());
    let frames: Vec<Frame> = clip.chunks_exact(PixelFormat::I420.size(w, h)).map(|data| Frame::new(w, h, PixelFormat::I420, data.to_vec())).collect();
    for (what, config) in [("nothing", json!({"mode": "off"})), ("the blur", config)] {
        let mut pipeline = pipeline_on(place, config);
        let mut out = Vec::new();
        let (mut began, mut cpu) = (std::time::Instant::now(), cpu_seconds());
        let runs = frames.len().max(300);
        for i in 0..runs + 30 {
            if i == 30 {
                (began, cpu) = (std::time::Instant::now(), cpu_seconds());
            }
            let mut frame = frames[i % frames.len()].clone();
            (frame.number, frame.time_ns) = (i as u64, i as u64 * 33_333_333);
            let done = pipeline.process(frame, &Alone);
            if i < frames.len() {
                out.extend_from_slice(&done.data);
            }
        }
        println!("{what}: {:.2} ms a frame, {:.2} ms of it processor time", began.elapsed().as_secs_f64() * 1e3 / runs as f64, (cpu_seconds() - cpu) * 1e3 / runs as f64);
        std::fs::write(std::env::var("TELESCOPE_PERSON_OUT").unwrap(), out).unwrap();
    }
}
