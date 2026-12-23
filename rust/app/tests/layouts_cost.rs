// What several cameras in one picture and each output cost, with real decoding and real stream workers: `cargo test --profile nightly -p telescope-app --test all layouts_cost:: -- --ignored --nocapture` (LAYOUTS_COST_CASE=text runs only the cases with it in their name, LAYOUTS_COST_CLIP=file.h264 uses that clip, delimiters and all).
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::balance::{Balance, Place};
use telescope_core::frame::{Frame, FrameStage, FrameStep, PixelFormat};
use telescope_core::media::{Codec, DecodeOptions, Decoder, FeedEnd, FeedStopper, FramePipeline, FrameReader, Media, Packet, PacketTap, Scaler, StagedStep, StreamFrames, VideoFeed};
use telescope_core::output::{Held, Outputs, Slot as OutputSlot, VideoOutput};
use telescope_core::plugin::{Plugin, StreamInfo};
use telescope_core::testing::FakeHost;
use telescope_core::ui::UiEvent;
use telescope_effects::composite::{Layout, Tile};
use telescope_effects::composite_plugin::CompositePlugin;
use telescope_media::frames::Frames as StreamStore;
use telescope_media::gpu::{CardPreview, Gpu};
use telescope_media::pipeline::Pipeline;
use telescope_media::FfmpegMedia;
use telescope_outputs::spout_send::{Backend, Sender, SpoutSendPlugin};
use telescope_shell::idle::IdleGate;
use telescope_shell::worker::{Opener, StreamWorker, WorkerSetup};

const CANVAS: (u32, u32) = (1920, 1080);

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    // Each stream to its own camera, nothing put together
    Apart,
    Side,
    Inset,
    Grid,
    // Between side by side and picture in picture all the time
    Fade,
    Glide,
}

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    streams: usize,
    shape: Shape,
    // An app reads the main camera, and the other streams' cameras
    camera: bool,
    others: bool,
    preview: bool,
    // The picture is shared (Spout, PipeWire), and a program takes it
    share: Option<bool>,
}

const BASE: Case = Case { name: "", streams: 2, shape: Shape::Side, camera: true, others: false, preview: false, share: None };

fn cases() -> Vec<Case> {
    vec![
        Case { name: "1 camera, decoding alone", streams: 1, shape: Shape::Apart, camera: false, ..BASE },
        Case { name: "2 cameras, decoding alone", shape: Shape::Apart, camera: false, ..BASE },
        Case { name: "3 cameras, decoding alone", streams: 3, shape: Shape::Apart, camera: false, ..BASE },
        Case { name: "4 cameras, decoding alone", streams: 4, shape: Shape::Apart, camera: false, ..BASE },
        Case { name: "2 side by side, camera", ..BASE },
        Case { name: "3 side by side, camera", streams: 3, ..BASE },
        Case { name: "4 side by side, camera", streams: 4, ..BASE },
        Case { name: "2 inset, camera", shape: Shape::Inset, ..BASE },
        Case { name: "3 inset, camera", streams: 3, shape: Shape::Inset, ..BASE },
        Case { name: "4 inset, camera", streams: 4, shape: Shape::Inset, ..BASE },
        Case { name: "4 grid, camera", streams: 4, shape: Shape::Grid, ..BASE },
        Case { name: "2 fading, camera", shape: Shape::Fade, ..BASE },
        Case { name: "3 fading, camera", streams: 3, shape: Shape::Fade, ..BASE },
        Case { name: "4 fading, camera", streams: 4, shape: Shape::Fade, ..BASE },
        Case { name: "3 gliding, camera", streams: 3, shape: Shape::Glide, ..BASE },
        Case { name: "3 inset, preview", streams: 3, shape: Shape::Inset, camera: false, preview: true, ..BASE },
        Case { name: "3 inset, share", streams: 3, shape: Shape::Inset, camera: false, share: Some(true), ..BASE },
        Case { name: "3 inset, share nobody takes", streams: 3, shape: Shape::Inset, camera: false, share: Some(false), ..BASE },
        Case { name: "3 inset, camera and preview", streams: 3, shape: Shape::Inset, preview: true, ..BASE },
        Case { name: "3 inset, camera and share", streams: 3, shape: Shape::Inset, share: Some(true), ..BASE },
        Case { name: "3 inset, all cameras", streams: 3, shape: Shape::Inset, others: true, ..BASE },
        Case { name: "3 inset, everything", streams: 3, shape: Shape::Inset, others: true, preview: true, share: Some(true), ..BASE },
        Case { name: "3 inset, nobody", streams: 3, shape: Shape::Inset, camera: false, ..BASE },
    ]
}

// ---- the phones: a clip sent at 30 fps, each a third of a frame behind the one before

struct Clip(Arc<Vec<Vec<u8>>>, usize, Instant, Arc<AtomicBool>);

impl VideoFeed for Clip {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        let due = self.2 + Duration::from_nanos(1_000_000_000 / 30 * self.1 as u64);
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        if self.3.load(Ordering::SeqCst) {
            return Err(FeedEnd::Stopped);
        }
        self.1 += 1;
        Ok(Packet { data: self.0[(self.1 - 1) % self.0.len()].clone(), time_ns: telescope_core::time::monotonic_ns() })
    }
    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.3.clone()))
    }
}

struct Stop(Arc<AtomicBool>);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn clip() -> Arc<Vec<Vec<u8>>> {
    let Ok(path) = std::env::var("LAYOUTS_COST_CLIP") else {
        return Arc::new(telescope_media::test_h264_moving(60, CANVAS.0, CANVAS.1, 30, "high").expect("this build has an encoder"));
    };
    let data = std::fs::read(path).unwrap();
    let mut marks: Vec<usize> = data.windows(5).enumerate().filter(|(_, w)| w[..4] == [0, 0, 0, 1] && w[4] & 31 == 9).map(|(i, _)| i).collect();
    marks.push(data.len());
    Arc::new(marks.windows(2).map(|m| data[m[0]..m[1]].to_vec()).collect())
}

/// The app's media with every step held on the card, so another program's load doesn't move them.
struct OnCard;

impl Media for OnCard {
    fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
        FfmpegMedia.decoder(codec, options)
    }
    fn decoder_with_tap(&self, codec: Codec, options: &DecodeOptions, tap: Arc<dyn PacketTap>) -> Result<Box<dyn Decoder>, String> {
        FfmpegMedia.decoder_with_tap(codec, options, tap)
    }
    fn packet_tap(&self) -> Option<Arc<dyn PacketTap>> {
        FfmpegMedia.packet_tap()
    }
    fn frame_reader(&self, feed: Box<dyn VideoFeed>, decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
        FfmpegMedia.frame_reader(feed, decoder)
    }
    fn scaler(&self) -> Box<dyn Scaler> {
        FfmpegMedia.scaler()
    }
    fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
        Ok(Box::new(Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)))))
    }
}

// ---- the outputs: each copies a picture once, as the camera's driver and a program taking a shared picture do

#[derive(Default)]
struct Taken {
    pictures: AtomicU64,
    bytes: AtomicU64,
    last: Mutex<Vec<u8>>,
}

impl Taken {
    fn take(&self, data: &[u8]) {
        let mut last = self.last.lock().unwrap();
        last.resize(data.len(), 0);
        last.copy_from_slice(data);
        self.pictures.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
    }
}

struct Cameras(Vec<Arc<Taken>>, bool, bool);

struct Camera(Arc<Taken>, (u32, u32));

impl VideoOutput for Camera {
    fn send(&mut self, frame: &Frame) -> Result<(), String> {
        // From where the card put it, as Linux's camera is written
        match frame.surface() {
            Some(there) if there.read(&mut |bytes| self.0.take(bytes)) => {}
            Some(there) => self.0.take(&there.ram().data),
            None => self.0.take(&frame.data),
        }
        Ok(())
    }
    fn size(&self) -> (u32, u32) {
        self.1
    }
    fn device(&self) -> String {
        "memory".into()
    }
}

impl Outputs for Cameras {
    fn slots(&self) -> Vec<OutputSlot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        vec![PixelFormat::I420]
    }
    fn open(&self, slot: u32, width: u32, height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Ok(Box::new(Camera(self.0[slot as usize].clone(), (width, height))))
    }
    fn locked_size(&self, _slot: u32) -> Option<(u32, u32)> {
        None
    }
    fn watch_slot(&self, slot: u32, on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn Held>> {
        Some(Box::new(Watch(on_change, if slot == 0 { self.1 } else { self.2 })))
    }
}

/// The watch of a camera whose readers are known from the start.
struct Watch(Box<dyn Fn(bool) + Send + Sync>, bool);

impl Held for Watch {
    fn start(&self) {
        (self.0)(self.1);
    }
    fn stop(&self) {}
    fn running(&self) -> bool {
        true
    }
    fn certain(&self) -> bool {
        true
    }
}

struct Program(Arc<Taken>, bool);

impl Backend for Program {
    fn open(&self, _name: &str, _width: u32, _height: u32) -> Result<Box<dyn Sender>, String> {
        Ok(Box::new(Program(self.0.clone(), self.1)))
    }
}

impl Sender for Program {
    fn wants_frame(&self) -> bool {
        self.1
    }
    fn send(&mut self, bgra: &[u8]) -> Result<(), String> {
        self.0.take(bgra);
        Ok(())
    }
}

// ---- the layouts

fn layout(shape: Shape, streams: usize) -> Layout {
    let n = streams as f64;
    let at = |i: usize| -> (f64, f64, f64, f64) {
        match shape {
            Shape::Inset if i == 0 => (0.0, 0.0, 1.0, 1.0),
            Shape::Inset => (0.72, 0.04 + 0.32 * (i - 1) as f64, 0.25, 0.25),
            Shape::Grid => (0.5 * (i % 2) as f64, 0.5 * (i / 2) as f64, 0.5, 0.5),
            _ => (i as f64 / n, 0.0, 1.0 / n, 1.0),
        }
    };
    Layout::of((0..streams).map(|i| {
        let (x, y, w, h) = at(i);
        let inset = shape == Shape::Inset && i > 0;
        Tile { radius: if inset { 24 } else { 0 }, border: if inset { 4 } else { 0 }, ..Tile::boxed(&format!("s{i}"), "", x, y, w, h) }
    }).collect())
}

// ---- the numbers

/// What each kind of thread used, and all of them (ns), by the first word of its name.
fn threads() -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for task in std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten() {
        let read = |file: &str| std::fs::read_to_string(task.path().join(file)).unwrap_or_default();
        let ns: u64 = read("schedstat").split(' ').next().and_then(|v| v.parse().ok()).unwrap_or(0);
        *out.entry(read("comm").trim().to_string()).or_default() += ns;
    }
    out
}

/// This process's time on the card's engines (ns) and its memory there (MB), each client counted once.
fn card() -> BTreeMap<String, u64> {
    let (mut seen, mut out) = (std::collections::BTreeSet::new(), BTreeMap::new());
    for fd in std::fs::read_dir("/proc/self/fdinfo").into_iter().flatten().flatten() {
        let text = std::fs::read_to_string(fd.path()).unwrap_or_default();
        let fields: Vec<(&str, u64)> = text.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k, v.trim().split(' ').next().unwrap_or("").parse().unwrap_or(0))).collect();
        let Some((_, id)) = fields.iter().find(|(k, _)| *k == "drm-client-id") else { continue };
        if seen.insert(*id) {
            for (k, v) in fields.iter().filter(|(k, _)| k.starts_with("drm-engine-") || *k == "drm-memory-vram") {
                *out.entry(k.trim_start_matches("drm-").to_string()).or_default() += v;
            }
        }
    }
    out
}

fn memory_mb() -> u64 {
    std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default().lines().filter(|l| l.starts_with("Pss_Anon:") || l.starts_with("SwapPss:"))
        .filter_map(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok()).sum::<u64>() / 1024
}

fn staged(owner: &str, stage: FrameStage, step: FrameStep) -> StagedStep {
    StagedStep { owner: owner.into(), stage, step }
}

fn run(case: &Case, clip: &Arc<Vec<Vec<u8>>>, seconds: f64) {
    let n = case.streams;
    let ids: Vec<String> = (0..n).map(|i| format!("s{i}")).collect();
    let store = StreamStore::new();
    let mut host = FakeHost::new();
    host.frame_store = Some(store.clone());
    host.cameras = vec![(0, "s0".into(), Some(CANVAS.0), Some(CANVAS.1))];
    host.canvas = (Some(CANVAS.0), Some(CANVAS.1));
    host.live = ids.clone();
    let together = case.shape != Shape::Apart;
    let kind = if case.shape == Shape::Glide { "glide" } else { "crossfade" };
    let moving = matches!(case.shape, Shape::Fade | Shape::Glide);
    let (first, second) = (layout(if moving { Shape::Side } else { case.shape }, n), layout(Shape::Inset, n));
    let mut plugin = CompositePlugin::new();
    plugin.set_config(&json!({"transition": {"kind": kind, "ms": 2000, "ease": "even"}})).unwrap();
    plugin.setup(&mut host);

    let shared = Arc::new(Taken::default());
    let mut share = SpoutSendPlugin::new(Some(Arc::new(Program(shared.clone(), case.share == Some(true)))));
    let mut share_host = FakeHost::new();
    share_host.focused = Some("s0".into());
    if case.share.is_some() {
        share.set_config(&json!({"streams": {"s0": {"name": "Main"}}})).unwrap();
        share.setup(&mut share_host);
        share.on_stream_start(&mut share_host, &StreamInfo { source_id: "s0".into(), url: "u".into(), session: 0 });
    }

    let cameras: Vec<Arc<Taken>> = (0..n).map(|_| Arc::default()).collect();
    // Every camera is reported read or unread the way the app's own watch does
    let gates: Vec<Arc<IdleGate>> = (0..n).map(|_| Arc::new(IdleGate::after(1_000_000_000))).collect();
    let began = Instant::now();
    let workers: Vec<StreamWorker> = ids.iter().enumerate().map(|(i, id)| {
        let clip = clip.clone();
        let opener: Opener = Arc::new(move |_| Ok((Codec::H264, Box::new(Clip(clip.clone(), 0, began + Duration::from_millis(11 * i as u64), Arc::default())) as Box<dyn VideoFeed>).into()));
        let mut steps = Vec::new();
        if together {
            steps.push(staged("composite", FrameStage::Combine, plugin.frame_step().unwrap()));
        }
        if case.share.is_some() {
            steps.push(staged("spout_send", FrameStage::Final, share.frame_step().unwrap()));
        }
        let setup = WorkerSetup { label: String::new(), url: "url".into(), opener, width: None, height: None, fps: 30, canvas: if i == 0 { (Some(CANVAS.0), Some(CANVAS.1)) } else { (None, None) }, slot: i as u32,
                                  source_id: id.clone(), hardware_decode: true, hardware_default: false, plugin_source: false, waiting_text: None, vision: None, steps, gate: None, idle: Some(gates[i].clone()) };
        StreamWorker::start(setup, Arc::new(OnCard), Arc::new(Cameras(cameras.clone(), case.camera, case.others)), store.new_slot(), Arc::new(|_| {})).unwrap()
    }).collect();
    store.set_streams(ids.iter().zip(&workers).map(|(id, w)| (id.clone(), id.clone(), w.slot())).collect());
    if together {
        plugin.on_stream_start(&mut host, &StreamInfo { source_id: "s0".into(), url: "u".into(), session: 0 });
        plugin.set_layout(&mut host, first.clone());
        plugin.on_ui(&mut host, &UiEvent { ui: "card".into(), callback: "switch-toggled-by-hand".into(), args: vec![json!(true)] });
    }
    let done = Arc::new(AtomicBool::new(false));
    let painted = Arc::new(AtomicU64::new(0));
    let window = case.preview.then(|| {
        let (slot, done, painted) = (workers[0].slot(), done.clone(), painted.clone());
        std::thread::Builder::new().name("window".into()).spawn(move || {
            let mut preview = CardPreview::new(Gpu::shared().expect("a graphics card"), 256);
            let mut seen = 0;
            while !done.load(Ordering::SeqCst) {
                if slot.wait_newer(seen, Duration::from_millis(50)) {
                    let Some((picture, version)) = slot.latest_picture() else { continue };
                    seen = version;
                    if preview.paint_picture(&picture, 1280, 720, None).is_some() {
                        painted.fetch_add(1, Ordering::Relaxed);
                    } else {
                        slot.want_ram();
                    }
                }
            }
        }).unwrap()
    });

    let mut flips = 0;
    let mut hold = |time: Duration| {
        let end = Instant::now() + time;
        while Instant::now() < end {
            let wanted = case.preview || !host.frames_wanted.is_empty() && together || case.share.is_some();
            for (i, gate) in gates.iter().enumerate() {
                gate.reliable(true);
                gate.watched(if i == 0 { case.camera } else { case.others });
                gate.wanted(wanted);
            }
            if moving {
                // Turned round before it can end, so every picture is one of a transition
                flips += 1;
                plugin.switch_layout(&mut host, if flips % 2 == 0 { first.clone() } else { second.clone() });
            }
            std::thread::sleep(Duration::from_millis(1500).min(end.saturating_duration_since(Instant::now())));
        }
    };
    hold(Duration::from_secs(4));
    let sent = || cameras.iter().map(|c| c.pictures.load(Ordering::Relaxed)).collect::<Vec<_>>();
    let (t0, sent0, threads0, card0, moves0, painted0, shared0) = (Instant::now(), sent(), threads(), card(), telescope_media::transfers::totals(), painted.load(Ordering::Relaxed), shared.pictures.load(Ordering::Relaxed));
    hold(Duration::from_secs_f64(seconds));
    let (sent1, threads1, card1, moves1) = (sent(), threads(), card(), telescope_media::transfers::totals());
    let secs = t0.elapsed().as_secs_f64();
    let frames = secs * 30.0;
    let used: Vec<(String, f64)> = {
        let mut each: Vec<_> = threads1.iter().map(|(k, v)| (k.clone(), v.saturating_sub(threads0.get(k).copied().unwrap_or(0)) as f64 / 1e6 / frames)).filter(|(_, ms)| *ms >= 0.02).collect();
        each.sort_by(|a, b| b.1.total_cmp(&a.1));
        each
    };
    let cpu: f64 = threads1.iter().map(|(k, v)| v.saturating_sub(threads0.get(k).copied().unwrap_or(0)) as f64 / 1e6 / frames).sum();
    let engine = |key: &str| card1.iter().filter(|(k, _)| k.starts_with("engine-") && k.contains(key)).map(|(k, v)| v.saturating_sub(card0.get(k).copied().unwrap_or(0))).sum::<u64>() as f64 / 1e6 / frames;
    let per = |a: u64, b: u64| (b - a) as f64 / frames;
    let waits: Vec<String> = telescope_core::perf::stage_summaries().iter().filter(|s| ["pipeline", "transfer", "readback", "gpu_wait", "camera"].contains(&s.stage)).map(|s| format!("{} {:.2}", s.stage, s.p50_ms)).collect();
    println!("{:28} | cpu {:5.2} ms | card {:5.2} ms, video {:5.2} | off the card {:.2} decoded, {:.2} made; onto it {:.2} steps, {:.2} preview | camera {:4.1} fps, others {:4.1} | preview {:4.1}, shared {:4.1} fps | {} MB, {} MB on the card | {} | {} | load {:.0}",
             case.name, cpu, engine("gfx") + engine("compute"), engine("dec") + engine("enc") + engine("video"), per(moves0.decoded_down, moves1.decoded_down), per(moves0.down, moves1.down), per(moves0.up, moves1.up), per(moves0.preview_up, moves1.preview_up),
             (sent1[0] - sent0[0]) as f64 / secs, sent1[1..].iter().zip(&sent0[1..]).map(|(a, b)| a - b).sum::<u64>() as f64 / secs / (n - 1).max(1) as f64, (painted.load(Ordering::Relaxed) - painted0) as f64 / secs, (shared.pictures.load(Ordering::Relaxed) - shared0) as f64 / secs,
             memory_mb(), card1.get("memory-vram").copied().unwrap_or(0) / 1024, used.iter().take(8).map(|(k, ms)| format!("{k} {ms:.2}")).collect::<Vec<_>>().join(", "), waits.join(", "),
             std::fs::read_to_string("/proc/loadavg").unwrap_or_default().split(' ').next().and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0));
    if let Ok(folder) = std::env::var("LAYOUTS_COST_PICTURES") {
        std::fs::write(format!("{folder}/{}.yuv", case.name.replace([' ', ','], "-")), &*cameras[0].last.lock().unwrap()).unwrap();
    }
    done.store(true, Ordering::SeqCst);
    window.map(|w| w.join());
    workers.iter().for_each(StreamWorker::request_stop);
    workers.iter().for_each(StreamWorker::stop);
    plugin.shutdown(&mut host);
    share.shutdown(&mut share_host);
    store.set_streams(Vec::new());
}

#[cfg_attr(test, test)]
#[cfg_attr(test, ignore)]
pub fn what_layouts_and_outputs_cost() {
    let filter = std::env::var("LAYOUTS_COST_CASE").unwrap_or_default();
    let seconds = std::env::var("LAYOUTS_COST_SECONDS").ok().and_then(|s| s.parse().ok()).unwrap_or(10.0);
    let clip = clip();
    println!("per picture of the main camera (30 a second); card: {}", Gpu::shared().map_or("none".into(), |g| g.adapter_name.clone()));
    for case in cases().iter().filter(|c| filter.split('|').any(|f| c.name.contains(f))) {
        run(case, &clip, seconds);
    }
}
