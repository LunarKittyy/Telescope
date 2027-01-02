// Hiding against layouts: two real streams with real decoding through their own workers, one of them laid out on the other's camera, and every picture that camera is sent looked at for what was hidden.
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::balance::{Balance, Place};
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, PixelFormat, Touch};
use telescope_core::media::{Codec, DecodeOptions, Decoder, FeedEnd, FeedStopper, FramePipeline, FrameReader, Leave, Media, Packet, PacketTap, Scaler, StagedStep, StreamFrames, VideoFeed};
use telescope_core::output::{Held, Outputs, Slot as OutputSlot, VideoOutput};
use telescope_core::plugin::{Plugin, StreamInfo};
use telescope_core::testing::FakeHost;
use telescope_core::ui::UiEvent;
use telescope_effects::composite::{Layout, Tile};
use telescope_effects::composite_plugin::CompositePlugin;
use telescope_media::frames::Frames as StreamStore;
use telescope_media::gpu::Gpu;
use telescope_media::pipeline::Pipeline;
use telescope_media::FfmpegMedia;
use telescope_shell::worker::{Opener, StreamWorker, WorkerSetup};

const SIZE: (u32, u32) = (1280, 720);
/// How bright the stripes of each stream's clear picture are, which a blur makes one grey of, and a hidden one.
const CLEAR: [[u8; 2]; 2] = [[230, 160], [145, 75]];
const HIDDEN: u8 = 60;
const ROUNDS: u64 = 8;

/// Hides while the cue is on, over the whole picture as Privacy blur does, and takes this long over it.
struct Hides(Arc<AtomicBool>, Duration);

impl CpuStep for Hides {
    fn hides(&self) -> bool {
        true
    }
    fn touch(&self, _: &dyn FrameContext) -> Touch {
        if self.0.load(Ordering::SeqCst) { Touch::Changes } else { Touch::Nothing }
    }
    fn process(&mut self, frame: &mut Frame, _: &dyn FrameContext) {
        if self.0.load(Ordering::SeqCst) {
            std::thread::sleep(self.1);
            let luma = frame.width as usize * frame.height as usize;
            frame.data_mut()[..luma].fill(HIDDEN);
        }
    }
}

struct Clip {
    packets: Arc<Vec<Vec<u8>>>,
    at: usize,
    due: Instant,
    stalls: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

impl VideoFeed for Clip {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        self.due = (self.due + Duration::from_millis(33)).max(Instant::now());
        while Instant::now() < self.due || self.stalls.load(Ordering::SeqCst) {
            if self.stopped.load(Ordering::SeqCst) {
                return Err(FeedEnd::Stopped);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.at += 1;
        Ok(Packet { data: self.packets[(self.at - 1) % self.packets.len()].clone(), time_ns: telescope_core::time::monotonic_ns() })
    }
    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.stopped.clone()))
    }
}

struct Stop(Arc<AtomicBool>);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// The app's media with every step held on the card.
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

type Told = Arc<dyn Fn(bool) + Send + Sync>;

/// One camera: when each picture went in, how much of it is each stream's clear one, and how much of it is dark.
#[derive(Default)]
struct Camera {
    sent: Mutex<Vec<(Instant, [f64; 2], f64)>>,
    /// Told between the stream's last look for a hiding and the camera's own, which then takes this long to come.
    held_up: Mutex<Option<(std::sync::mpsc::Sender<()>, Duration)>>,
    reads: Mutex<Option<Told>>,
}

impl Camera {
    /// How many pictures that went in after `then` show stream i's clear one, and how long after it the last did.
    fn clear_after(&self, i: usize, then: Instant) -> (usize, Duration) {
        let sent = self.sent.lock().unwrap();
        let clear: Vec<Instant> = sent.iter().filter(|(at, clear, _)| *at > then && clear[i] > 0.01).map(|(at, ..)| *at).collect();
        (clear.len(), clear.last().map_or(Duration::ZERO, |at| *at - then))
    }

    /// How long after `then` a picture that is dark all over went in.
    fn went_dark_after(&self, then: Instant) -> Option<Duration> {
        self.sent.lock().unwrap().iter().find(|(at, _, dark)| *at > then && *dark == 1.0).map(|(at, ..)| *at - then)
    }

    /// The most of any picture after `then` that is dark, and how much of the last one before it was.
    fn dark_share(&self, then: Instant) -> (f64, f64) {
        let sent = self.sent.lock().unwrap();
        let after = sent.iter().filter(|(at, ..)| *at > then).map(|(.., dark)| *dark).fold(0.0, f64::max);
        (after, sent.iter().rfind(|(at, ..)| *at <= then).map_or(0.0, |(.., dark)| *dark))
    }

    fn shows(&self, i: usize) -> bool {
        self.sent.lock().unwrap().last().is_some_and(|(_, clear, _)| clear[i] > 0.01)
    }
}

struct Cameras([Arc<Camera>; 2]);

struct Opened(Arc<Camera>, (u32, u32), Option<Leave>);

impl VideoOutput for Opened {
    fn send(&mut self, frame: &Frame) -> Result<(), String> {
        let frame = frame.materialise();
        let luma = &frame.data[..frame.width as usize * frame.height as usize];
        // Clear is where both of its stripes are next to each other
        let share = |stripes: [u8; 2]| {
            let windows = luma.chunks_exact(frame.width as usize).step_by(15).flat_map(|row| row.windows(20).step_by(10));
            let clear = windows.clone().filter(|w| stripes.iter().all(|s| w.iter().filter(|y| y.abs_diff(*s) <= 3).count() >= 3)).count();
            clear as f64 / windows.count() as f64
        };
        let (clear, dark) = (CLEAR.map(share), luma.iter().filter(|y| **y <= 20).count() as f64 / luma.len() as f64);
        // Looked at again right before the write, as every real camera does
        Leave::let_out(self.2.take().as_ref(), || self.0.sent.lock().unwrap().push((Instant::now(), clear, dark)));
        Ok(())
    }
    /// Called right after the stream's last look.
    fn goes_with(&mut self, leave: Leave) {
        self.2 = Some(leave);
        let held_up = self.0.held_up.lock().unwrap().take();
        if let Some((looked, takes)) = held_up {
            looked.send(()).unwrap();
            std::thread::sleep(takes);
        }
    }
    fn size(&self) -> (u32, u32) {
        self.1
    }
    fn device(&self) -> String {
        "memory".into()
    }
}

struct Watch(Arc<Camera>);

impl Held for Watch {
    fn start(&self) {
        self.0.reads.lock().unwrap().as_ref().unwrap()(true);
    }
    fn stop(&self) {}
    fn running(&self) -> bool {
        true
    }
    fn certain(&self) -> bool {
        true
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
        Ok(Box::new(Opened(self.0[slot as usize].clone(), (width, height), None)))
    }
    fn watch_slot(&self, slot: u32, on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn Held>> {
        *self.0[slot as usize].reads.lock().unwrap() = Some(Arc::from(on_change));
        Some(Box::new(Watch(self.0[slot as usize].clone())))
    }
}

struct Rig {
    plugin: CompositePlugin,
    host: FakeHost,
    store: Arc<StreamStore>,
    workers: Vec<StreamWorker>,
    cameras: [Arc<Camera>; 2],
    cues: [Arc<AtomicBool>; 2],
    stalls: [Arc<AtomicBool>; 2],
}

fn beside() -> Layout {
    Layout::of(vec![Tile::boxed("a", "", 0.0, 0.0, 0.5, 1.0), Tile::boxed("b", "", 0.5, 0.0, 0.5, 1.0)])
}

fn inset() -> Layout {
    Layout::of(vec![Tile::boxed("a", "", 0.0, 0.0, 1.0, 1.0), Tile::boxed("b", "", 0.6, 0.6, 0.35, 0.35)])
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < until, "{what} never came");
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl Rig {
    /// `waiting`: no step that could hide is there before hiding comes on, as with a plugin that is off, which leaves the pictures on the card.
    fn new(waiting: bool) -> Option<Rig> {
        if Gpu::shared().is_none_or(|g| g.is_software()) {
            eprintln!("no graphics card; skipped");
            return None;
        }
        let store = StreamStore::new();
        let mut host = FakeHost::new();
        host.frame_store = Some(store.clone());
        host.cameras = vec![(0, "a".into(), Some(SIZE.0), Some(SIZE.1))];
        host.canvas = (Some(SIZE.0), Some(SIZE.1));
        host.live = vec!["a".into(), "b".into()];
        let mut plugin = CompositePlugin::new();
        plugin.set_config(&json!({"transition": {"kind": "glide", "ms": 300, "ease": "even"}})).unwrap();
        plugin.setup(&mut host);
        let (cameras, cues, stalls): ([Arc<Camera>; 2], [Arc<AtomicBool>; 2], [Arc<AtomicBool>; 2]) = Default::default();
        let mut workers = Vec::new();
        for (i, id) in ["a", "b"].into_iter().enumerate() {
            let Some(packets) = telescope_media::test_h264_stripes(CLEAR[i], 30, SIZE.0, SIZE.1).map(Arc::new) else {
                eprintln!("no H.264 encoder; skipped");
                return None;
            };
            let stall = stalls[i].clone();
            let opener: Opener = Arc::new(move |_| Ok((Codec::H264, Box::new(Clip { packets: packets.clone(), at: 0, due: Instant::now() + Duration::from_millis(11 * i as u64), stalls: stall.clone(), stopped: Arc::default() }) as Box<dyn VideoFeed>).into()));
            let steps = steps(&mut plugin, (!waiting).then_some(&cues[i]));
            let setup = WorkerSetup { label: String::new(), url: "url".into(), opener, width: None, height: None, fps: 30, canvas: (Some(SIZE.0), Some(SIZE.1)), slot: i as u32, source_id: id.into(),
                                      hardware_decode: true, hardware_default: false, plugin_source: false, waiting_text: None, vision: None, steps, gate: None, idle: None };
            workers.push(StreamWorker::start(setup, Arc::new(OnCard), Arc::new(Cameras(cameras.clone())), store.new_slot(), Arc::new(|_| {})).unwrap());
        }
        store.set_streams(["a", "b"].iter().zip(&workers).map(|(id, w)| (id.to_string(), id.to_string(), w.slot())).collect());
        plugin.on_stream_start(&mut host, &StreamInfo { source_id: "a".into(), url: "u".into(), session: 0 });
        plugin.set_layout(&mut host, beside());
        plugin.on_ui(&mut host, &UiEvent { ui: "editor".into(), callback: "put-on".into(), args: Vec::new() });
        let rig = Rig { plugin, host, store, workers, cameras, cues, stalls };
        wait_for("the layout", || rig.cameras[0].shows(0) && rig.cameras[0].shows(1));
        Some(rig)
    }

    /// An app reads camera i from now on, or none does.
    fn read(&self, i: usize, read: bool) {
        let told = self.cameras[i].reads.lock().unwrap().clone().unwrap();
        told(read);
    }

    /// Hiding comes on for stream i, the way it does for a stream behind the panels or with new steps for the shown one; when that was done.
    fn hide(&mut self, i: usize, handed_over: bool) -> Instant {
        if handed_over {
            self.cues[i] = Arc::new(AtomicBool::new(true));
            let steps = steps(&mut self.plugin, Some(&self.cues[i]));
            self.workers[i].set_steps(steps);
        } else {
            self.cues[i].store(true, Ordering::SeqCst);
            self.workers[i].hide_behind();
        }
        Instant::now()
    }

    /// Hiding is asked for on stream i, whose own turn to hide its picture comes `later`; when it was asked for.
    fn hide_later(&mut self, i: usize, later: Duration) -> Instant {
        self.cues[i].store(true, Ordering::SeqCst);
        self.store.hiding_began(Some(["a", "b"][i]));
        let asked = Instant::now();
        std::thread::sleep(later);
        self.workers[i].hide_behind();
        asked
    }

    fn show(&mut self, i: usize, waiting: bool) {
        self.cues[i].store(false, Ordering::SeqCst);
        if waiting {
            let steps = steps(&mut self.plugin, None);
            self.workers[i].set_steps(steps);
        }
        wait_for("the clear picture", || self.cameras[0].shows(i));
    }
}

fn steps(plugin: &mut CompositePlugin, cue: Option<&Arc<AtomicBool>>) -> Vec<StagedStep> {
    slow_steps(plugin, cue, Duration::ZERO)
}

fn slow_steps(plugin: &mut CompositePlugin, cue: Option<&Arc<AtomicBool>>, takes: Duration) -> Vec<StagedStep> {
    let hides = cue.map(|cue| StagedStep { owner: "privacy".into(), stage: FrameStage::Privacy, step: FrameStep::Cpu(Box::new(Hides(cue.clone(), takes))) });
    hides.into_iter().chain([StagedStep { owner: "composite".into(), stage: FrameStage::Combine, step: plugin.frame_step().unwrap() }]).collect()
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.workers.iter().for_each(StreamWorker::request_stop);
        self.workers.iter().for_each(StreamWorker::stop);
        self.plugin.shutdown(&mut self.host);
        self.store.set_streams(Vec::new());
    }
}

/// Hiding comes on in every way a layout can be in, and no picture that goes into the layout's camera after it shows the hidden stream clear.
fn nothing_gets_out(i: usize, waiting: bool) {
    let Some(mut rig) = Rig::new(waiting) else { return };
    // Nobody reads the other stream's own camera, as when only the layout is used
    rig.read(1, false);
    std::thread::sleep(Duration::from_millis(2100));
    let mut on_card = 0;
    for (glides, stalled) in [(false, None), (true, None), (false, Some(0)), (false, Some(1))] {
        for round in 0..ROUNDS {
            if glides {
                rig.plugin.switch_layout(&mut rig.host, if round % 2 == 0 { inset() } else { beside() });
                std::thread::sleep(Duration::from_millis(40 + round * 17 % 200));
            }
            if let Some(s) = stalled {
                rig.stalls[s].store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(100));
            }
            std::thread::sleep(Duration::from_millis(round * 7 % 33));
            on_card += rig.workers[i].slot().latest_picture().is_some_and(|(p, _)| p.landed().is_none()) as u32;
            let then = rig.hide(i, waiting);
            std::thread::sleep(Duration::from_millis(120));
            let (n, last) = rig.cameras[0].clear_after(i, then);
            assert_eq!(n, 0, "stream {i}, waiting {waiting}, gliding {glides}, stalled {stalled:?}, round {round}: clear pictures up to {last:?} after hiding");
            assert!(rig.cameras[0].went_dark_after(then).is_none(), "stream {i}, waiting {waiting}, gliding {glides}, stalled {stalled:?}, round {round}: the layout flashed dark");
            rig.stalls.iter().for_each(|s| s.store(false, Ordering::SeqCst));
            rig.show(i, waiting);
        }
    }
    eprintln!("stream {i}, waiting {waiting}: {on_card} of {} pictures were still on the card", 4 * ROUNDS);
}

#[test]
fn hiding_the_main_stream_shows_in_every_layout_after_it() {
    nothing_gets_out(0, false);
}

#[test]
fn hiding_the_main_stream_with_steps_it_didnt_have_shows_in_every_layout_after_it() {
    nothing_gets_out(0, true);
}

#[test]
fn hiding_another_stream_shows_in_every_layout_after_it() {
    nothing_gets_out(1, false);
}

#[test]
fn hiding_another_stream_whose_picture_waits_on_the_card_shows_in_every_layout_after_it() {
    nothing_gets_out(1, true);
}

/// The window hides the streams one after another: from the moment hiding is asked for, no camera is sent stream i's clear picture while that one waits its turn.
fn nothing_gets_out_before_its_turn(i: usize) {
    let Some(mut rig) = Rig::new(false) else { return };
    for (glides, stalled) in [(false, None), (true, None), (false, Some(0)), (false, Some(1))] {
        for round in 0..ROUNDS {
            if glides {
                rig.plugin.switch_layout(&mut rig.host, if round % 2 == 0 { inset() } else { beside() });
                std::thread::sleep(Duration::from_millis(40 + round * 17 % 200));
            }
            if let Some(s) = stalled {
                rig.stalls[s].store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(100));
            }
            std::thread::sleep(Duration::from_millis(round * 7 % 33));
            // The longer one is more than a layout waits for the hidden picture, so that one shows this stream blurred
            let then = rig.hide_later(i, Duration::from_millis(if round % 2 == 0 { 60 } else { 250 }));
            std::thread::sleep(Duration::from_millis(120));
            for camera in [0, i] {
                let (n, last) = rig.cameras[camera].clear_after(i, then);
                assert_eq!(n, 0, "camera {camera}, stream {i}, gliding {glides}, stalled {stalled:?}, round {round}: clear pictures up to {last:?} after hiding was asked for");
                assert!(rig.cameras[camera].went_dark_after(then).is_none(), "camera {camera}, stream {i}, gliding {glides}, stalled {stalled:?}, round {round}: it flashed dark");
            }
            rig.stalls.iter().for_each(|s| s.store(false, Ordering::SeqCst));
            rig.show(i, false);
        }
    }
}

#[test]
fn the_main_streams_clear_picture_goes_nowhere_while_it_waits_its_turn_to_hide() {
    nothing_gets_out_before_its_turn(0);
}

#[test]
fn another_streams_clear_picture_goes_nowhere_while_it_waits_its_turn_to_hide() {
    nothing_gets_out_before_its_turn(1);
}

/// Another stream begins hiding while a layout is on its way into the camera: no clear picture goes in after, also when that takes longer than hiding waits for it.
#[test]
fn a_stream_that_hides_while_a_layout_goes_out_is_never_clear_in_it_however_slow_the_camera_is() {
    for asked in [true, false] {
        let Some(mut rig) = Rig::new(false) else { return };
        for round in 0..ROUNDS {
            let (looked, looks) = std::sync::mpsc::channel();
            *rig.cameras[0].held_up.lock().unwrap() = Some((looked, Duration::from_millis(if round % 2 == 0 { 30 } else { 130 })));
            looks.recv_timeout(Duration::from_secs(10)).expect("a picture on its way into the camera");
            let then = if asked { rig.hide_later(1, Duration::ZERO) } else { rig.hide(1, false) };
            std::thread::sleep(Duration::from_millis(120));
            assert_eq!(rig.cameras[0].clear_after(1, then).0, 0, "asked for {asked}, round {round}: a clear picture after hiding");
            assert!(rig.cameras[0].went_dark_after(then).is_none(), "asked for {asked}, round {round}: it flashed dark");
            rig.show(1, false);
        }
    }
}

/// A slow computer takes longer to hide a picture than the camera waits for a new layout: that one is still waited for.
#[test]
fn a_long_wait_for_its_turn_to_hide_never_flashes_dark() {
    let Some(mut rig) = Rig::new(false) else { return };
    for round in 0..6 {
        rig.stalls[0].store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100 + round * 7));
        let then = rig.hide_later(0, Duration::from_millis(700));
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(rig.cameras[0].clear_after(0, then).0, 0, "round {round}: a clear picture after hiding was asked for");
        assert!(rig.cameras[0].went_dark_after(then).is_none(), "round {round}: it flashed dark");
        rig.stalls[0].store(false, Ordering::SeqCst);
        rig.show(0, false);
    }
}

/// A slow computer takes a while to hide a picture that is still on the card: its place in the layout doesn't go dark until then.
#[test]
fn a_picture_on_the_card_that_is_hidden_slowly_never_leaves_its_tile_dark() {
    let Some(mut rig) = Rig::new(true) else { return };
    rig.read(1, false);
    std::thread::sleep(Duration::from_millis(2100));
    for round in 0..4 {
        std::thread::sleep(Duration::from_millis(100 + round * 7));
        rig.cues[1] = Arc::new(AtomicBool::new(true));
        let steps = slow_steps(&mut rig.plugin, Some(&rig.cues[1]), Duration::from_millis(300));
        rig.workers[1].set_steps(steps);
        let then = Instant::now();
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(rig.cameras[0].clear_after(1, then).0, 0, "round {round}: a clear picture after hiding");
        let (after, before) = rig.cameras[0].dark_share(then);
        assert!(after < before + 0.02, "round {round}: {after:.2} of the picture flashed dark, {before:.2} before");
        rig.show(1, true);
    }
}

/// The whole app gets no time from the processor right after hiding came on, so the new layout is late however quickly it is drawn.
#[cfg(target_os = "linux")]
fn an_app_held_up_never_flashes_dark(waiting: bool) {
    let Some(mut rig) = Rig::new(waiting) else { return };
    // Nobody reads the other stream's own camera, as when only the layout is used
    rig.read(1, false);
    std::thread::sleep(Duration::from_millis(2100));
    for round in 0..8 {
        let mut wake = std::process::Command::new("sh").args(["-c", &format!("sleep 0.8; kill -CONT {}", std::process::id())]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let then = rig.hide(1, waiting);
        std::thread::sleep(Duration::from_millis(round * 3));
        // SAFETY: a plain libc call that stops this process; the shell above wakes it
        unsafe { libc::raise(libc::SIGSTOP) };
        wake.wait().unwrap();
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(rig.cameras[0].clear_after(1, then).0, 0, "round {round}: a clear picture after hiding");
        let (after, before) = rig.cameras[0].dark_share(then);
        assert!(after < before + 0.02, "round {round}: {after:.2} of the picture flashed dark, {before:.2} before");
        rig.show(1, waiting);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_app_held_up_while_a_stream_hides_never_flashes_dark() {
    an_app_held_up_never_flashes_dark(false);
}

#[cfg(target_os = "linux")]
#[test]
fn an_app_held_up_while_a_stream_on_the_card_hides_never_flashes_dark() {
    an_app_held_up_never_flashes_dark(true);
}

/// How long a thread takes here to wake up and copy some pictures, over and over while a test runs: a busy computer does both later.
struct Pace(Arc<Mutex<Vec<(Instant, Duration)>>>, Arc<AtomicBool>);

impl Pace {
    fn start() -> Pace {
        let pace = Pace(Arc::default(), Arc::default());
        let (beats, over) = (pace.0.clone(), pace.1.clone());
        std::thread::spawn(move || {
            while !over.load(Ordering::SeqCst) {
                let began = Instant::now();
                std::thread::sleep(Duration::from_millis(1));
                (0..120).for_each(|_| drop(std::hint::black_box(Frame::dark(SIZE.0, SIZE.1, PixelFormat::I420))));
                beats.lock().unwrap().push((began, began.elapsed()));
            }
        });
        pace
    }

    /// By how much the slowest beat of a stretch of time took longer than the quickest one of the test.
    fn lost(&self, from: Instant, to: Instant) -> Duration {
        // The beat that was under way at its end counts too
        wait_for("the next beat", || self.0.lock().unwrap().last().is_some_and(|(began, _)| *began > to));
        let beats = self.0.lock().unwrap();
        let slowest = beats.iter().filter(|(began, took)| *began <= to && *began + *took >= from).map(|(_, took)| *took).max().unwrap_or_default();
        slowest.saturating_sub(beats.iter().map(|(_, took)| *took).min().unwrap_or_default())
    }
}

impl Drop for Pace {
    fn drop(&mut self) {
        self.1.store(true, Ordering::SeqCst);
    }
}

/// How long hiding may take to reach a camera where a thread lost this much time: it goes through about four, and always sooner than any wait of its own ends (worker.rs's LAYOUT_WAIT is the shortest at 500 ms).
fn in_time(lost: Duration) -> Duration {
    (Duration::from_millis(40) + lost * 4).min(Duration::from_millis(400))
}

/// An app opens a camera nobody read right after hiding came on: what the camera holds is hidden or dark by then, and stays so.
fn an_unread_camera_holds_nothing_clear(camera: usize, i: usize, waiting: bool) {
    let Some(mut rig) = Rig::new(waiting) else { return };
    let (mut held, pace) = (Vec::new(), Pace::start());
    for round in 0..3 {
        rig.read(camera, false);
        std::thread::sleep(Duration::from_millis(2400 + round * 130));
        assert!(rig.cameras[camera].shows(i), "the camera holds a clear picture before");
        let then = rig.hide(i, waiting);
        wait_for("a hidden picture", || !rig.cameras[camera].shows(i));
        let took = rig.cameras[camera].sent.lock().unwrap().iter().find(|(at, ..)| *at > then).map_or(Duration::ZERO, |(at, ..)| *at - then);
        rig.read(camera, true);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(rig.cameras[camera].clear_after(i, then).0, 0, "camera {camera}, stream {i}, waiting {waiting}: a clear picture after hiding");
        held.push((took, in_time(pace.lost(then - Duration::from_secs(1), then + took))));
        rig.cues[i].store(false, Ordering::SeqCst);
        if waiting {
            rig.show(i, waiting);
        }
        wait_for("the clear picture", || rig.cameras[camera].shows(i));
    }
    eprintln!("camera {camera}, stream {i}, waiting {waiting}: nothing clear after hiding, and the limits: {held:?}");
    // Two of three: a busy computer can hold up one of them
    assert!(held.iter().filter(|(took, limit)| took < limit).count() >= 2, "the camera went on holding the clear picture for longer than its limit: {held:?}");
}

#[test]
fn a_stream_hidden_while_nobody_reads_its_camera_leaves_nothing_clear_in_it() {
    an_unread_camera_holds_nothing_clear(1, 1, false);
}

#[test]
fn a_stream_hidden_while_its_picture_waits_on_the_card_leaves_nothing_clear_in_its_unread_camera() {
    an_unread_camera_holds_nothing_clear(1, 1, true);
}

#[test]
fn a_stream_hidden_while_nobody_reads_the_layouts_camera_leaves_nothing_clear_in_it() {
    an_unread_camera_holds_nothing_clear(0, 1, true);
}

#[test]
fn the_main_stream_hidden_while_nobody_reads_the_layouts_camera_leaves_nothing_clear_in_it() {
    an_unread_camera_holds_nothing_clear(0, 0, true);
}
