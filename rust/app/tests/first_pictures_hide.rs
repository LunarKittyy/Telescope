//! Privacy blur for more than one person, from the first picture a stream sends: the real step in a real stream worker, and what the camera gets.

use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::event::Event;
use telescope_core::frame::{Frame, FrameStage, PixelFormat};
use telescope_core::media::{Codec, FeedEnd, FeedStopper, Packet, StagedStep, StreamFrames, VideoFeed};
use telescope_core::output::{Outputs, Slot as OutputSlot, VideoOutput};
use telescope_core::pose::Person;
use telescope_core::plugin::Plugin;
use telescope_core::testing::FakeHost;
use telescope_effects::privacy_blur::PrivacyBlurPlugin;
use telescope_media::frames::Frames as StreamStore;
use telescope_media::FfmpegMedia;
use telescope_shell::worker::{Opener, StreamWorker, WorkerSetup};

pub const SIZE: (u32, u32) = (640, 360);
pub const STRIPES: [u8; 2] = [230, 75];

pub struct Clip(pub Arc<Vec<Vec<u8>>>, pub usize, pub Instant, pub Arc<AtomicBool>);

struct Stop(Arc<AtomicBool>);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl VideoFeed for Clip {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        self.2 = (self.2 + Duration::from_millis(33)).max(Instant::now());
        while Instant::now() < self.2 {
            if self.3.load(Ordering::SeqCst) {
                return Err(FeedEnd::Stopped);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.1 += 1;
        Ok(Packet { data: self.0[(self.1 - 1) % self.0.len()].clone(), time_ns: telescope_core::time::monotonic_ns() })
    }
    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.3.clone()))
    }
}

/// Whether each picture that went to the camera shows the stripes, or black, or neither.
#[derive(Default)]
pub struct Sent(pub Mutex<Vec<&'static str>>);

pub struct Camera(pub Arc<Sent>);

struct Opened(Arc<Sent>, (u32, u32));

impl VideoOutput for Opened {
    fn send(&mut self, frame: &Frame) -> Result<(), String> {
        let frame = frame.materialise();
        let luma = &frame.data[..frame.width as usize * frame.height as usize];
        let near = |level: u8| luma.iter().filter(|y| y.abs_diff(level) <= 6).count() as f64 / luma.len() as f64;
        let what = if near(STRIPES[0]) > 0.02 && near(STRIPES[1]) > 0.02 { "clear" } else if near(16) > 0.9 { "dark" } else { "hidden" };
        self.0.0.lock().unwrap().push(what);
        Ok(())
    }
    fn size(&self) -> (u32, u32) {
        self.1
    }
    fn device(&self) -> String {
        "memory".into()
    }
}

impl Outputs for Camera {
    fn slots(&self) -> Vec<OutputSlot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        vec![PixelFormat::I420]
    }
    fn open(&self, _slot: u32, width: u32, height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Ok(Box::new(Opened(self.0.clone(), (width, height))))
    }
}

struct Rig {
    plugin: PrivacyBlurPlugin,
    host: FakeHost,
    store: Arc<StreamStore>,
    packets: Arc<Vec<Vec<u8>>>,
    sent: Arc<Sent>,
    worker: Option<StreamWorker>,
}

impl Rig {
    fn new() -> Option<Rig> {
        let packets = Arc::new(telescope_media::test_h264_stripes(STRIPES, 30, SIZE.0, SIZE.1)?);
        let mut host = FakeHost::new();
        host.focused = Some("phone".into());
        host.vision = Some("ready".into());
        host.streaming = false;
        let mut plugin = PrivacyBlurPlugin::new();
        plugin.setup(&mut host);
        plugin.set_config(&json!({"on": true})).unwrap();
        plugin.on_plugins_ready(&mut host);
        Some(Rig { plugin, host, store: StreamStore::new(), packets, sent: Arc::default(), worker: None })
    }

    /// The stream starts. What the plugin hears of it comes later, as it does while the window is busy.
    fn start(&mut self) {
        let (packets, stopped) = (self.packets.clone(), Arc::new(AtomicBool::new(false)));
        let opener: Opener = Arc::new(move |_| Ok((Codec::H264, Box::new(Clip(packets.clone(), 0, Instant::now(), stopped.clone())) as Box<dyn VideoFeed>).into()));
        let steps = vec![StagedStep { owner: "privacy_blur".into(), stage: FrameStage::Privacy, step: self.plugin.frame_step().unwrap() }];
        let setup = WorkerSetup { label: String::new(), url: "url".into(), opener, width: None, height: None, fps: 30, canvas: (Some(SIZE.0), Some(SIZE.1)), slot: 0, source_id: "phone".into(),
                                  hardware_decode: false, hardware_default: false, plugin_source: false, waiting_text: None, vision: None, steps, gate: None, idle: None };
        let worker = StreamWorker::start(setup, Arc::new(FfmpegMedia), Arc::new(Camera(self.sent.clone())), self.store.new_slot(), Arc::new(|_| {})).unwrap();
        self.store.set_streams(vec![("phone".into(), "phone".into(), worker.slot())]);
        self.worker = Some(worker);
        self.host.streaming = true;
    }

    fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
        self.host.streaming = false;
    }

    fn told(&mut self) {
        let count = u32::from(self.host.streaming);
        self.plugin.on_event(&mut self.host, &Event::StreamsChanged { count });
    }

    fn sees(&mut self, people: usize) {
        let people = (0..people).map(|i| person(0.2 + 0.4 * i as f64).to_value()).collect();
        self.plugin.on_event(&mut self.host, &Event::PeopleSeen { source_id: "phone".into(), people });
    }

    /// The next pictures the camera gets.
    fn pictures(&self, n: usize) -> Vec<&'static str> {
        let from = self.sent.0.lock().unwrap().len();
        let until = Instant::now() + Duration::from_secs(10);
        while self.sent.0.lock().unwrap().len() < from + n {
            assert!(Instant::now() < until, "no pictures come");
            std::thread::sleep(Duration::from_millis(2));
        }
        self.sent.0.lock().unwrap()[from..].to_vec()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop();
    }
}

fn person(x: f64) -> Person {
    let points = [("nose", x, 0.3), ("left_shoulder", x + 0.05, 0.45), ("right_shoulder", x - 0.05, 0.45), ("left_hip", x + 0.03, 0.8)];
    Person { points: points.iter().map(|(n, px, py)| (n.to_string(), (*px, *py, 0.99))).collect() }
}

#[test]
fn two_people_in_the_first_picture_are_never_sent_clear() {
    let Some(mut r) = Rig::new() else { return eprintln!("skipped: no H.264 encoder") };
    r.start();
    r.pictures(5);
    r.told();
    r.pictures(5);
    // The model misses the second one at first
    for found in [0, 0, 1, 1, 2] {
        r.sees(found);
        r.pictures(3);
    }
    let sent = r.sent.0.lock().unwrap().clone();
    assert!(!sent.contains(&"clear") && sent.contains(&"hidden"), "{sent:?}");
}

#[test]
fn a_stream_that_was_shown_before_hides_its_first_pictures_after_the_next_start_too() {
    let Some(mut r) = Rig::new() else { return eprintln!("skipped: no H.264 encoder") };
    r.start();
    r.told();
    for _ in 0..15 {
        r.sees(1);
    }
    r.pictures(3);
    assert_eq!(r.pictures(2)[1], "clear", "one person is shown");
    r.stop();
    r.told();
    let from = r.sent.0.lock().unwrap().len();
    r.start();
    r.pictures(5);
    r.told();
    r.pictures(5);
    r.sees(2);
    r.pictures(5);
    let sent = r.sent.0.lock().unwrap()[from..].to_vec();
    assert!(!sent.contains(&"clear") && sent.contains(&"hidden"), "{sent:?}");
}
