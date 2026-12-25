// The picture the graphics card makes of several cameras against the processor's: the same bytes, but where a sample is only part covered (rounded corners, fades, the colour of a box with an odd edge) each layer may round by one.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telescope_core::balance::{Balance, Place};
use telescope_core::frame::{Composition, CpuStep, Frame, FrameContext, FrameStage, FrameStep, PixelFormat, Touch};
use telescope_core::host::View;
use telescope_core::media::{pack_camera_fit, Codec, DecodeOptions, FramePipeline, FrameSlot, Media, Packet, PipelineFrame, StagedStep, StreamFrames};
use telescope_core::plugin::{Plugin, StreamInfo};
use telescope_core::testing::FakeHost;
use telescope_core::ui::UiEvent;
use telescope_core::view_step::steps_in;
use telescope_effects::composite::{box_px, Layout, Tile};
use telescope_effects::composite_plugin::CompositePlugin;
use telescope_effects::compositor::{Compositor, Frames};
use telescope_effects::transition::{Ease, Kind, Spec};
use telescope_media::frames::Frames as StreamStore;
use telescope_media::gpu::Gpu;
use telescope_media::pipeline::Pipeline;
use telescope_media::FfmpegMedia;

const MS: u64 = 1_000_000;

struct Main;

impl FrameContext for Main {
    fn source_id(&self) -> &str {
        "a"
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// Lays the pictures out at a set time, on the card only: a layout the card can't draw fails the test unless it is one of those.
struct Lays {
    compositor: Arc<Mutex<Compositor>>,
    others: Vec<(String, PipelineFrame)>,
    at: u64,
    on_processor: Arc<Mutex<u32>>,
}

impl CpuStep for Lays {
    fn touch(&self, _: &dyn FrameContext) -> Touch {
        Touch::Changes
    }
    fn composes(&self, _: &str) -> bool {
        true
    }
    fn compose(&mut self, frame: &Frame, _: &dyn FrameContext) -> Composition {
        let mut sizes: Frames = self.others.iter().map(|(id, p)| (id.clone(), (p.metadata().clone(), Some(p.metadata().number)))).collect();
        sizes.insert("a".into(), (frame.without_pixels(), None));
        let mut compositor = self.compositor.lock().unwrap();
        let size = compositor.size().unwrap();
        match compositor.scene_at(&sizes, self.at) {
            Some(Some(scene)) => Composition::Draw { scene, size, pictures: self.others.clone() },
            _ => Composition::Process,
        }
    }
    fn process(&mut self, _: &mut Frame, _: &dyn FrameContext) {
        *self.on_processor.lock().unwrap() += 1;
    }
}

/// A picture with fine detail and hard edges everywhere, another for each seed.
fn busy(w: u32, h: u32, seed: u32) -> Frame {
    let mut state = seed.wrapping_mul(2_654_435_761) | 1;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let data = (0..PixelFormat::I420.size(w, h)).map(|i| if i / 97 % 3 == 0 { (next() >> 8) as u8 } else { ((i as u32 * 7 + seed * 31) ^ (i as u32 / w)) as u8 }).collect();
    let mut frame = Frame::new(w, h, PixelFormat::I420, data);
    frame.number = seed as u64 + 1;
    frame
}

fn pictures() -> Frames {
    [("a", busy(1920, 1080, 1)), ("b", busy(1280, 720, 2)), ("c", busy(1078, 1918, 3)), ("d", busy(3840, 2160, 4))]
        .into_iter().map(|(id, f)| (id.to_string(), (f.clone(), Some(f.number)))).collect()
}

fn compositor(layout: &Layout, size: (u32, u32)) -> Compositor {
    let mut c = Compositor::new(Arc::new(|_| Ok(Frame::new(64, 40, PixelFormat::Rgba, (0..64 * 40).flat_map(|i| [(i * 13 % 251) as u8, (i * 7 % 241) as u8, (i % 256) as u8, 255]).collect()))));
    c.prepare(layout, size);
    c
}

/// The largest difference of any sample, and how many samples differ, of the brightness and of the colours.
fn differ(a: &Frame, b: &Frame) -> [(u8, usize); 2] {
    assert_eq!((a.width, a.height, a.format), (b.width, b.height, b.format));
    let luma = a.width as usize * a.height as usize;
    let of = |a: &[u8], b: &[u8]| a.iter().zip(b).fold((0, 0), |(most, n), (a, b)| (a.abs_diff(*b).max(most), n + (a != b) as usize));
    [of(&a.data[..luma], &b.data[..luma]), of(&a.data[luma..], &b.data[luma..])]
}

fn most([luma, colours]: [(u8, usize); 2]) -> u8 {
    luma.0.max(colours.0)
}

struct Check {
    pipeline: Pipeline,
    pictures: Frames,
}

impl Check {
    fn new() -> Option<Check> {
        if Gpu::shared().is_none_or(|g| g.is_software()) {
            eprintln!("no graphics card; skipped");
            return None;
        }
        if cfg!(windows) && std::env::var_os("TELESCOPE_PLAIN_ON_CARD").is_none() {
            eprintln!("the processor lays pictures out on Windows for now; skipped");
            return None;
        }
        Some(Check { pipeline: Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card))), pictures: pictures() })
    }

    /// Both ways at one moment and how they differ, None when the card leaves it to the processor.
    fn at(&mut self, card: &Arc<Mutex<Compositor>>, cpu: &mut Compositor, at: u64) -> Option<[(u8, usize); 2]> {
        let on_processor = Arc::new(Mutex::new(0));
        let others = self.pictures.iter().filter(|(id, _)| *id != "a").map(|(id, (f, _))| (id.clone(), f.clone().into())).collect();
        let lays = || vec![StagedStep { owner: "lays".into(), stage: FrameStage::Combine, step: FrameStep::Cpu(Box::new(Lays { compositor: card.clone(), others: Vec::clone(&others), at, on_processor: on_processor.clone() })) }];
        self.pipeline.set_steps(lays());
        let want = cpu.render_at(&self.pictures, PixelFormat::I420, at).unwrap();
        let picture = self.pipeline.process_picture(self.pictures["a"].0.clone(), &Main);
        if *on_processor.lock().unwrap() > 0 {
            return None;
        }
        assert!(picture.picture().is_some(), "the layout stays on the card");
        assert_eq!((picture.metadata().width, picture.metadata().height), (want.width, want.height));
        let got = picture.land();
        assert!(picture.stood_in().is_none(), "the card landed it");
        if let Some(dir) = std::env::var_os("LAYOUTS_ON_CARD_PICTURES") {
            let dir = std::path::Path::new(&dir);
            std::fs::write(dir.join("card.yuv"), &got.data[..]).unwrap();
            std::fs::write(dir.join("processor.yuv"), &want.data[..]).unwrap();
        }
        if cfg!(target_os = "linux") {
            // A camera of that size is written from where the card puts the same picture
            let camera = self.pipeline.camera_fit().unwrap();
            camera.store(pack_camera_fit((want.width, want.height)), Ordering::Relaxed);
            self.pipeline.set_steps(lays());
            let there = self.pipeline.process_picture(self.pictures["a"].0.clone(), &Main).in_place().expect("nothing is copied for the camera");
            assert!(there.surface().unwrap().read(&mut |bytes| assert!(bytes[..got.data.len()] == got.data[..], "the camera gets another picture")));
            camera.store(0, Ordering::Relaxed);
        }
        Some(differ(&got, &want))
    }

    fn still(&mut self, layout: &Layout, size: (u32, u32)) -> [(u8, usize); 2] {
        self.at(&Arc::new(Mutex::new(compositor(layout, size))), &mut compositor(layout, size), MS).expect("the card draws a layout that stands still")
    }
}

fn boxed(id: &str, x: f64, y: f64, w: f64, h: f64) -> Tile {
    Tile::boxed(id, id, x, y, w, h)
}

#[test]
fn square_layouts_are_the_same_bytes() {
    let Some(mut check) = Check::new() else { return };
    let half = vec![boxed("a", 0.0, 0.0, 0.5, 1.0), boxed("b", 0.5, 0.0, 0.5, 1.0)];
    let layouts = [
        ("side by side", half.clone()),
        ("picture in picture", vec![boxed("a", 0.0, 0.0, 1.0, 1.0), boxed("b", 0.7, 0.7, 0.27, 0.27)]),
        ("grid", vec![boxed("a", 0.0, 0.0, 0.5, 0.5), boxed("b", 0.5, 0.0, 0.5, 0.5), boxed("c", 0.0, 0.5, 0.5, 0.5), boxed("d", 0.5, 0.5, 0.5, 0.5)]),
        ("odd edges", vec![boxed("a", 0.013, 0.017, 0.4413, 0.713), boxed("b", 0.3331, 0.211, 0.3777, 0.5091), boxed("d", 0.71, 0.603, 0.0913, 0.1177)]),
        ("tiny", vec![boxed("a", 0.0, 0.0, 1.0, 1.0), boxed("d", 0.9, 0.9, 0.02, 0.02), boxed("c", 0.1, 0.9, 0.05, 0.03)]),
        ("borders", vec![Tile { border: 7, border_colour: "#e04020".into(), ..half[0].clone() }, Tile { border: 12, ..boxed("d", 0.41, 0.33, 0.3331, 0.4) }]),
        ("cropped", vec![Tile { zoom: 2.3, cx: 0.31, cy: 0.77, ..half[0].clone() }, Tile { crop_l: 0.13, crop_b: 0.21, stretch: true, ..half[1].clone() }]),
    ];
    for (name, tiles) in layouts {
        for size in [(1920, 1080), (1280, 720), (1080, 1920), (642, 362)] {
            for picture in ["", "backdrop.png"] {
                let layout = Layout { picture: picture.into(), ..Layout::of(tiles.clone()) };
                let even = tiles.iter().all(|t| {
                    let (x, y, w, h) = box_px(t, size.0 as i64, size.1 as i64);
                    [x, y, w, h].iter().all(|v| v % 2 == 0) && t.border == 0
                });
                let [luma, colours] = check.still(&layout, size);
                assert_eq!(luma, (0, 0), "{name} at {size:?} over {picture:?}");
                assert!(colours.0 <= !even as u8, "the colours of {name} at {size:?} over {picture:?}: {colours:?}");
            }
        }
    }
}

#[test]
fn rounded_corners_are_within_one() {
    let Some(mut check) = Check::new() else { return };
    let round = |t: Tile, radius: i64, border: i64| Tile { radius, border, ..t };
    for (radius, border) in [(24, 0), (24, 6), (90, 3), (400, 0), (5, 20)] {
        let layout = Layout::of(vec![boxed("a", 0.0, 0.0, 1.0, 1.0), round(boxed("b", 0.613, 0.601, 0.351, 0.357), radius, border), round(boxed("c", 0.03, 0.05, 0.201, 0.6), radius, border)]);
        for size in [(1920, 1080), (1280, 720)] {
            let off = check.still(&layout, size);
            assert!(most(off) <= 1, "radius {radius}, border {border} at {size:?}: {off:?}");
        }
    }
}

#[test]
fn every_transition_is_the_processors_all_the_way() {
    let Some(mut check) = Check::new() else { return };
    let from = Layout::of(vec![boxed("a", 0.0, 0.0, 0.5, 1.0), boxed("b", 0.5, 0.0, 0.5, 1.0)]);
    let to = Layout { background: "#e0d0c0".into(), ..Layout::of(vec![boxed("a", 0.0, 0.0, 1.0, 1.0), Tile { radius: 20, border: 4, ..boxed("c", 0.7, 0.5, 0.25, 0.45) }]) };
    for kind in Kind::ALL {
        for ease in [Ease::Springy, Ease::Even] {
            let spec = Spec { kind, ms: 400, ease };
            let make = || {
                let mut c = compositor(&from, (1280, 720));
                c.prepare_with(&to, (1280, 720), spec, MS);
                c
            };
            let (card, mut cpu) = (Arc::new(Mutex::new(make())), make());
            for step in 0..=9 {
                match check.at(&card, &mut cpu, MS + step * 47 * MS) {
                    // Two tiles part faded over each other are two layers
                    Some(off) => assert!(most(off) <= 1 + kind.moves_tiles() as u8, "{kind:?} {ease:?} at {} ms: {off:?}", step * 47),
                    None => assert!(matches!(kind, Kind::Iris | Kind::Dissolve), "{kind:?} isn't drawn on the card"),
                }
            }
        }
    }
}

#[test]
fn a_transition_cut_short_by_another_is_the_processors_too() {
    let Some(mut check) = Check::new() else { return };
    let first = Layout::of(vec![boxed("a", 0.0, 0.0, 0.5, 1.0), boxed("b", 0.5, 0.0, 0.5, 1.0)]);
    let second = Layout { background: "#206040".into(), ..Layout::of(vec![boxed("b", 0.0, 0.0, 1.0, 1.0), boxed("a", 0.7, 0.7, 0.27, 0.27)]) };
    let third = Layout { background: "#a02060".into(), ..Layout::of(vec![boxed("c", 0.1, 0.0, 0.4, 1.0), boxed("a", 0.5, 0.1, 0.5, 0.5)]) };
    for (one, two) in [(Kind::Crossfade, Kind::Crossfade), (Kind::Glide, Kind::Glide), (Kind::Crossfade, Kind::Glide), (Kind::Glide, Kind::Wipe), (Kind::Slide, Kind::Pixelate)] {
        let spec = |kind| Spec { kind, ms: 400, ease: Ease::Smooth };
        let make = || {
            let mut c = compositor(&first, (1280, 720));
            c.prepare_with(&second, (1280, 720), spec(one), MS);
            c
        };
        let (card, mut cpu) = (Arc::new(Mutex::new(make())), make());
        for at in [0, 90, 180] {
            assert!(most(check.at(&card, &mut cpu, MS + at * MS).unwrap()) <= 1 + one.moves_tiles() as u8, "{one:?} at {at}");
        }
        card.lock().unwrap().prepare_with(&third, (1280, 720), spec(two), MS + 200 * MS);
        cpu.prepare_with(&third, (1280, 720), spec(two), MS + 200 * MS);
        for at in [200, 290, 380, 550, 650] {
            let off = check.at(&card, &mut cpu, MS + at * MS).unwrap();
            assert!(most(off) <= 2, "{one:?} cut short by {two:?} at {at} ms: {off:?}");
        }
    }
}

#[test]
fn turned_streams_straight_from_the_decoder_are_laid_out_as_the_processor_does() {
    let Some(_) = Check::new() else { return };
    let Some(packets) = telescope_media::test_h264_moving(3, 1280, 720, 30, "high") else { return eprintln!("no H.264 encoder; skipped") };
    let mut decoder = FfmpegMedia.decoder(Codec::H264, &DecodeOptions { hardware: true }).unwrap();
    decoder.set_surface_wish(Arc::new(AtomicBool::new(true)));
    let Some(frame) = packets.into_iter().filter_map(|data| decoder.decode(&Packet { data, time_ns: 0 }).newest).last().filter(|f| f.surface().is_some()) else { return eprintln!("no decoder that leaves pictures on the card; skipped") };
    let view = |(rotation, flip_h)| View { rotation: Some(rotation), flip_h, ..View::default() };
    let layout = Layout::of(vec![boxed("a", 0.0, 0.0, 1.0, 1.0), boxed("b", 0.62, 0.04, 0.25, 0.9)]);
    // Neither turned, only one of them, and both
    for (main, side) in [((0, false), (0, false)), ((90, false), (0, false)), ((0, false), (270, false)), ((0, true), (90, true)), ((180, false), (90, false)), ((270, true), (180, true))] {
        let staged = |turn| steps_in(&view(turn), (1.0, 0.0, 0.0)).into_iter().map(|step| StagedStep { owner: "view".into(), stage: FrameStage::View, step }).collect::<Vec<_>>();
        let turned = |place, turn, id| {
            let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(place)));
            pipeline.set_steps(staged(turn));
            pipeline.process_picture(frame.clone(), &As(id))
        };
        let pictures: Frames = [("a", main), ("b", side)].into_iter().map(|(id, turn)| (id.to_string(), (turned(Place::Cpu, turn, id).land(), Some(1)))).collect();
        let want = compositor(&layout, (1920, 1080)).render_at(&pictures, PixelFormat::I420, MS).unwrap();
        let on_processor = Arc::new(Mutex::new(0));
        let beside = turned(Place::Card, side, "b");
        let lays = Lays { compositor: Arc::new(Mutex::new(compositor(&layout, (1920, 1080)))), others: vec![("b".into(), beside.clone())], at: MS, on_processor: on_processor.clone() };
        let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
        pipeline.set_steps(staged(main).into_iter().chain([StagedStep { owner: "lays".into(), stage: FrameStage::Combine, step: FrameStep::Cpu(Box::new(lays)) }]).collect());
        let picture = pipeline.process_picture(frame.clone(), &Main);
        assert_eq!(*on_processor.lock().unwrap(), 0, "{main:?} {side:?}: the processor laid it out");
        assert!(picture.picture().is_some() && beside.landed().is_none(), "{main:?} {side:?}: a picture left the card");
        assert_eq!(most(differ(&picture.land(), &want)), 0, "{main:?} {side:?}");
    }
}

struct As(&'static str);

impl FrameContext for As {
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

/// Covers the whole picture after the layout, as the wait screen does.
struct Covers;

impl CpuStep for Covers {
    fn process(&mut self, frame: &mut Frame, _: &dyn FrameContext) {
        *frame = Frame::dark(frame.width, frame.height, frame.format);
    }
}

/// Two streams through the plugin's own steps, the first one on the camera.
struct Two {
    plugin: CompositePlugin,
    host: FakeHost,
    slots: [Arc<dyn FrameSlot>; 2],
    pipelines: [Pipeline; 2],
}

impl Two {
    fn new(cover: bool) -> Option<Two> {
        if Gpu::shared().is_none_or(|g| g.is_software()) {
            eprintln!("no graphics card; skipped");
            return None;
        }
        let store = StreamStore::new();
        let mut host = FakeHost::new();
        host.frame_store = Some(store.clone());
        host.cameras = vec![(0, "a".into(), Some(1280), Some(720))];
        host.canvas = (Some(1280), Some(720));
        host.live = vec!["a".into(), "b".into()];
        let mut plugin = CompositePlugin::new();
        plugin.setup(&mut host);
        plugin.on_stream_start(&mut host, &StreamInfo { source_id: "a".into(), url: "u".into(), session: 0 });
        plugin.set_layout(&mut host, Layout::of(vec![boxed("a", 0.0, 0.0, 0.5, 1.0), boxed("b", 0.5, 0.0, 0.5, 1.0)]));
        plugin.on_ui(&mut host, &UiEvent { ui: "editor".into(), callback: "put-on".into(), args: Vec::new() });
        let slots = [store.new_slot(), store.new_slot()];
        store.set_streams(["a", "b"].iter().zip(&slots).map(|(id, s)| (id.to_string(), id.to_string(), s.clone())).collect());
        let mut pipeline = |id: &str| {
            let mut p = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
            p.set_source(id);
            let mut steps = vec![StagedStep { owner: "composite".into(), stage: FrameStage::Combine, step: plugin.frame_step().unwrap() }];
            if cover {
                steps.push(StagedStep { owner: "covers".into(), stage: FrameStage::Final, step: FrameStep::Cpu(Box::new(Covers)) });
            }
            p.set_steps(steps);
            p
        };
        let pipelines = [pipeline("a"), pipeline("b")];
        Some(Two { plugin, host, slots, pipelines })
    }

    fn send(&mut self, i: usize, seed: u32) -> PipelineFrame {
        let picture = self.pipelines[i].process_picture(busy(1280, 720, seed), &As(["a", "b"][i]));
        self.slots[i].publish_picture_at(picture.clone(), self.slots[i].epoch());
        picture
    }
}

impl Drop for Two {
    fn drop(&mut self) {
        self.plugin.shutdown(&mut self.host);
    }
}

fn half(frame: &Frame, right: bool) -> Vec<u8> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    (0..h).flat_map(|y| frame.data[y * w + if right { w / 2 } else { 0 }..][..w / 2].to_vec()).collect()
}

#[test]
fn the_layout_stays_on_the_card_and_goes_on_while_its_camera_stalls() {
    let Some(mut two) = Two::new(false) else { return };
    assert!(two.pipelines.iter().all(|p| p.surface_wish().unwrap().load(Ordering::Relaxed)), "both streams take their pictures on the card");
    two.send(1, 7);
    let out = two.send(0, 8);
    assert!(out.picture().is_some_and(|p| p.landed().is_none()), "laid out on the card and still there");
    let whole = out.land();
    // The other camera moves on while the main one stalls
    two.send(1, 9);
    // Late enough that the plugin's own clock has drawn it already, as it can at any time on a busy computer
    std::thread::sleep(std::time::Duration::from_millis(150));
    let now = telescope_core::time::monotonic_ns() + 200 * MS;
    two.plugin.draw_stalled(now);
    let (stalled, _) = two.slots[0].latest().unwrap();
    assert_eq!((stalled.width, stalled.height), (1280, 720));
    assert_eq!(half(&stalled, false), half(&whole, false), "the stalled camera shows its last picture, not the layout inside itself");
    assert_ne!(half(&stalled, true), half(&whole, true), "the other one moved");
    assert!(!two.plugin.draw_stalled(now), "not again until something moves");
}

#[test]
fn a_covered_layout_isnt_drawn_again_while_its_camera_stalls() {
    let Some(mut two) = Two::new(true) else { return };
    two.send(1, 7);
    let out = two.send(0, 8).land();
    assert!(out.data[..1280 * 720].iter().all(|y| *y == 16), "covered");
    two.send(1, 9);
    assert!(!two.plugin.draw_stalled(telescope_core::time::monotonic_ns() + 200 * MS), "drawing would take the cover off");
}
