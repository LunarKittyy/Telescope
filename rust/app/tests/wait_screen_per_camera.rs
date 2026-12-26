//! Privacy blur with "Show the wait screen" over several cameras: which of them show the wait screen, are blurred or are clear, through each stream's own frame steps.

use serde_json::json;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::balance::{Balance, Place};
use telescope_core::event::Event;
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, PixelFormat};
use telescope_core::host::BackgroundStream;
use telescope_core::media::{FramePipeline, StagedStep};
use telescope_core::output::{Outputs, VideoOutput};
use telescope_core::plugin::{Plugin, StreamInfo};
use telescope_core::pose::Person;
use telescope_core::testing::FakeHost;
use telescope_core::ui::UiEvent;
use telescope_effects::privacy_blur::{PrivacyBlurPlugin, OFF_S};
use telescope_media::pipeline::Pipeline;
use telescope_outputs::wait_screen::{Loader, Rgb};
use telescope_outputs::wait_screen_plugin::WaitScreenPlugin;

const SIZE: (u32, u32) = (64, 36);
/// The wait screen here: one flat grey nothing else comes near.
const WAIT: u8 = 150;

fn grey(w: u32, h: u32) -> Result<Vec<(Rgb, f64)>, String> {
    Ok(vec![(Rgb { width: w, height: h, data: vec![WAIT; (w * h * 3) as usize] }, 1.0)])
}

struct NoCameras;

impl Outputs for NoCameras {
    fn slots(&self) -> Vec<telescope_core::output::Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        vec![PixelFormat::I420]
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no camera".into())
    }
}

struct On<'a>(&'a str);

impl FrameContext for On<'_> {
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

/// What a camera sends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Sends {
    Clear,
    Blurred,
    WaitScreen,
    Dark,
}

fn sent_by(stream: &mut Pipeline, id: &str) -> Sends {
    let luma = (SIZE.0 * SIZE.1) as usize;
    let mut data = vec![128u8; luma * 3 / 2];
    data[..luma].iter_mut().enumerate().for_each(|(i, y)| *y = if i % 2 == 0 { 40 } else { 200 });
    let out = stream.process(Frame::new(SIZE.0, SIZE.1, PixelFormat::I420, data.clone()), &On(id));
    if *out.data == data {
        return Sends::Clear;
    }
    let y = out.data[..luma].iter().map(|y| u32::from(*y)).sum::<u32>() / luma as u32;
    match y {
        0..=20 => Sends::Dark,
        // 150 as video has it
        140..=150 => Sends::WaitScreen,
        _ => Sends::Blurred,
    }
}

thread_local! {
    /// What happens in the window while a frame is at Meanwhile's place in the steps.
    static MEANWHILE: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

struct Meanwhile;

impl CpuStep for Meanwhile {
    fn process(&mut self, _frame: &mut Frame, _ctx: &dyn FrameContext) {
        if let Some(then) = MEANWHILE.take() {
            then();
        }
    }
}

/// A colour step that leaves the picture as it is and counts its frames.
struct Colour(Arc<AtomicU32>);

impl CpuStep for Colour {
    fn process(&mut self, _frame: &mut Frame, _ctx: &dyn FrameContext) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn pixels_only(&self) -> bool {
        true
    }
}

fn own(stage: FrameStage, step: impl CpuStep + 'static) -> StagedStep {
    StagedStep { owner: "test".into(), stage, step: FrameStep::Cpu(Box::new(step)) }
}

/// The two plugins on one host, and every stream with the steps it was last handed: only the shown one gets new ones.
struct Rig {
    plugins: [Box<dyn Plugin>; 2],
    host: FakeHost,
    streams: BTreeMap<&'static str, Pipeline>,
    clock: Arc<Mutex<f64>>,
}

impl Rig {
    fn new() -> Rig {
        Rig::with_loader(Arc::new(|_, w, h| grey(w, h)))
    }

    fn with_loader(loader: Loader) -> Rig {
        let clock = Arc::new(Mutex::new(100.0));
        let reading = clock.clone();
        let blur = PrivacyBlurPlugin::with_clock(Box::new(move || *reading.lock().unwrap()));
        let wait = WaitScreenPlugin::with_loader(Arc::new(NoCameras), loader);
        let mut host = FakeHost::new();
        host.vision = Some("ready".into());
        host.canvas = (Some(SIZE.0), Some(SIZE.1));
        let mut rig = Rig { plugins: [Box::new(blur), Box::new(wait)], host, streams: BTreeMap::new(), clock };
        for p in &mut rig.plugins {
            // An own picture, as the note's screen is drawn without the loader
            p.set_config(&json!({"on": true, "mode": "wait", "image": "own.png"})).unwrap();
            p.setup(&mut rig.host);
        }
        rig.plugins.iter_mut().for_each(|p| p.on_plugins_ready(&mut rig.host));
        rig.start("phone");
        rig.start("laptop");
        rig.start("tablet");
        rig.show("phone");
        rig
    }

    fn steps(&mut self) -> Vec<StagedStep> {
        self.plugins.iter_mut().filter_map(|p| Some(StagedStep { owner: p.info().name, stage: p.info().frame_stage, step: p.frame_step()? })).collect()
    }

    /// Delivers what the plugins said until nobody says anything more, and hands the shown stream its new steps.
    fn settle(&mut self) {
        while !self.host.events.is_empty() {
            for event in std::mem::take(&mut self.host.events) {
                self.plugins.iter_mut().for_each(|p| p.on_event(&mut self.host, &event));
            }
        }
        if let Some(shown) = self.host.focused.clone() {
            let steps = self.steps();
            // One that is making a frame right now gets them after it
            if let Some(stream) = self.streams.get_mut(shown.as_str()) {
                stream.set_steps(steps);
            }
        }
    }

    fn start(&mut self, id: &'static str) {
        let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Cpu)));
        pipeline.set_steps(self.steps());
        self.streams.insert(id, pipeline);
        self.host.streaming = true;
        self.host.live = self.streams.keys().map(|s| s.to_string()).collect();
        self.show(id);
        self.see(id, 0, 1.5);
    }

    fn stop(&mut self, id: &str) {
        self.streams.remove(id);
        self.host.live.retain(|s| s != id);
        self.host.background.retain(|s| s.source_id != id);
        self.host.events.push(Event::StreamsChanged { count: self.streams.len() as u32 });
        self.settle();
    }

    fn show(&mut self, id: &str) {
        if self.host.focused.is_some() {
            self.plugins.iter_mut().for_each(|p| p.on_focus_lost(&mut self.host));
        }
        self.host.focused = Some(id.into());
        self.host.background = self.streams.keys().filter(|s| **s != id).map(|s| BackgroundStream { source_id: s.to_string(), name: s.to_string(), session: 0 }).collect();
        self.plugins.iter_mut().for_each(|p| p.on_focus_gained(&mut self.host, &StreamInfo { source_id: id.into(), url: "url".into(), session: 0 }));
        self.settle();
    }

    /// This many people on that camera for this many seconds.
    fn see(&mut self, id: &str, people: usize, seconds: f64) {
        let person = |x: f64| Person { points: [("nose", x, 0.3), ("left_shoulder", x + 0.05, 0.45), ("right_shoulder", x - 0.05, 0.45)].iter().map(|(n, x, y)| (n.to_string(), (*x, *y, 0.99))).collect() };
        let found: Vec<_> = (0..people).map(|i| person(0.2 + 0.3 * i as f64).to_value()).collect();
        for _ in 0..(seconds * 12.0) as u32 {
            *self.clock.lock().unwrap() += 1.0 / 12.0;
            self.host.events.push(Event::PeopleSeen { source_id: id.into(), people: found.clone() });
            self.settle();
        }
    }

    fn picks(&mut self, control: &str, i: i32) {
        self.plugins[0].on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: "control".into(), args: vec![json!(control), json!(i)] });
        self.settle();
    }

    /// What this camera sends for the next frame.
    fn sends(&mut self, id: &str) -> Sends {
        sent_by(self.streams.get_mut(id).unwrap(), id)
    }

    fn all(&mut self) -> [Sends; 3] {
        ["phone", "laptop", "tablet"].map(|id| self.sends(id))
    }

    /// Once the wait screen's picture has been made on its thread, as it is on a stream's first covered frame.
    fn all_once_made(&mut self, want: [Sends; 3]) {
        let until = Instant::now() + Duration::from_secs(10);
        while self.all() != want {
            assert!(Instant::now() < until, "sends {:?}, not {want:?}", self.all());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

use Sends::{Blurred, Clear, WaitScreen};

#[test]
fn a_camera_left_under_the_wait_screen_is_clear_again_once_the_person_is_gone() {
    let mut rig = Rig::new();
    assert_eq!(rig.all(), [Clear; 3]);
    rig.see("phone", 2, 0.5);
    rig.all_once_made([WaitScreen, Blurred, Blurred]);
    rig.show("laptop");
    assert_eq!(rig.all(), [WaitScreen, Clear, Clear], "nobody else is on the others");
    rig.see("phone", 1, OFF_S - 0.5);
    assert_eq!(rig.all(), [WaitScreen, Clear, Clear]);
    rig.see("phone", 1, 1.0);
    assert_eq!(rig.all(), [Clear; 3], "one person there");
}

#[test]
fn a_second_person_on_a_camera_behind_the_panels_puts_the_wait_screen_on_that_one() {
    let mut rig = Rig::new();
    rig.see("laptop", 2, 0.5);
    rig.all_once_made([Clear, WaitScreen, Clear]);
    rig.see("tablet", 2, 0.5);
    assert_eq!(rig.all(), [Clear, WaitScreen, WaitScreen]);
    rig.see("laptop", 1, OFF_S + 0.5);
    assert_eq!(rig.all(), [Clear, Clear, WaitScreen]);
}

#[test]
fn going_between_cameras_never_shows_one_that_should_be_covered() {
    let mut rig = Rig::new();
    rig.see("phone", 2, 0.5);
    rig.see("tablet", 2, 0.5);
    rig.all_once_made([WaitScreen, Blurred, WaitScreen]);
    for id in ["laptop", "tablet", "phone", "laptop", "phone", "tablet"] {
        rig.show(id);
        let [phone, laptop, tablet] = rig.all();
        assert_eq!((phone, tablet), (WaitScreen, WaitScreen), "showing {id}");
        assert_eq!(laptop, if id == "laptop" { Clear } else { Blurred }, "showing {id}");
    }
}

#[test]
fn picking_blur_or_switching_it_off_lets_go_of_the_wait_screen_behind_the_panels_too() {
    let mut rig = Rig::new();
    rig.see("phone", 2, 0.5);
    rig.all_once_made([WaitScreen, Blurred, Blurred]);
    rig.show("laptop");
    rig.picks("mode", 0);
    assert_eq!(rig.all(), [Blurred, Clear, Clear], "still hidden, the other way");
    rig.picks("mode", 1);
    assert_eq!(rig.all(), [WaitScreen, Clear, Clear]);
    rig.picks("on", 0);
    assert_eq!(rig.all(), [Clear; 3]);
}

#[test]
fn a_covered_camera_that_stops_and_comes_back_waits_for_its_own_first_look() {
    let mut rig = Rig::new();
    rig.see("phone", 2, 0.5);
    rig.show("laptop");
    rig.stop("phone");
    let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Cpu)));
    pipeline.set_steps(rig.steps());
    rig.streams.insert("phone", pipeline);
    assert_eq!(rig.all(), [Blurred, Clear, Clear], "nobody has been looked for on it yet");
}

/// What the phone sends for a frame during which `then` happens in the window, at that stage, and for the one after.
fn while_a_frame_is_made(stage: FrameStage, crowded: &[&'static str], shown: &str, then: impl FnOnce(&mut Rig) + 'static) -> (Sends, Sends) {
    let mut rig = Rig::new();
    crowded.iter().for_each(|id| rig.see(id, 2, 0.5));
    rig.show(shown);
    let until = Instant::now() + Duration::from_secs(10);
    while rig.sends("phone") != WaitScreen {
        assert!(Instant::now() < until, "the phone isn't covered");
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut steps = rig.steps();
    steps.push(own(stage, Meanwhile));
    let mut phone = rig.streams.remove("phone").unwrap();
    phone.set_steps(steps);
    assert_eq!(sent_by(&mut phone, "phone"), WaitScreen, "with nothing happening");
    let rig = Rc::new(RefCell::new(rig));
    let window = rig.clone();
    MEANWHILE.set(Some(Box::new(move || then(&mut window.borrow_mut()))));
    let during = sent_by(&mut phone, "phone");
    assert!(MEANWHILE.take().is_none(), "the step ran");
    (during, sent_by(&mut phone, "phone"))
}

#[test]
fn a_frame_that_was_to_be_covered_is_covered_though_the_request_goes_away_while_it_is_made() {
    // Before Privacy blur's turn and after it, when it has already left its blur to the wait screen
    let sent = [FrameStage::Effects, FrameStage::Overlay].map(|stage| [
        while_a_frame_is_made(stage, &["phone"], "phone", |rig| rig.picks("mode", 0)),
        while_a_frame_is_made(stage, &["phone"], "phone", |rig| rig.picks("on", 0)),
        while_a_frame_is_made(stage, &["phone"], "laptop", |rig| rig.picks("mode", 0)),
    ]);
    assert_eq!(sent, [[(WaitScreen, Blurred), (WaitScreen, Clear), (WaitScreen, Blurred)]; 2], "to blur, off, and to blur behind the panels");
}

#[test]
fn the_colours_stay_on_a_blurred_camera_until_its_wait_screen_is_made() {
    let open = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let gate = open.clone();
    let mut rig = Rig::with_loader(Arc::new(move |_, w, h| {
        drop(gate.1.wait_timeout_while(gate.0.lock().unwrap(), Duration::from_secs(20), |open| !*open).unwrap());
        grey(w, h)
    }));
    let coloured = Arc::new(AtomicU32::new(0));
    let mut steps = rig.steps();
    steps.push(own(FrameStage::Colour, Colour(coloured.clone())));
    rig.show("phone");
    rig.streams.get_mut("laptop").unwrap().set_steps(steps);
    rig.see("laptop", 2, 0.5);
    for n in 1..=3 {
        assert_eq!((rig.sends("laptop"), coloured.load(Ordering::SeqCst)), (Blurred, n));
    }
    *open.0.lock().unwrap() = true;
    open.1.notify_all();
    rig.all_once_made([Clear, WaitScreen, Clear]);
    let before = coloured.load(Ordering::SeqCst);
    assert_eq!((rig.sends("laptop"), coloured.load(Ordering::SeqCst)), (WaitScreen, before), "no work for a picture nobody sees");
}

#[test]
fn what_is_taken_of_a_covered_camera_before_its_wait_screen_is_blurred() {
    /// Keeps the picture as One picture has it for the camera's tile and its editor.
    struct Copies(Arc<Mutex<Option<Frame>>>);
    impl CpuStep for Copies {
        fn process(&mut self, frame: &mut Frame, _ctx: &dyn FrameContext) {
            *self.0.lock().unwrap() = Some(frame.clone());
        }
    }
    let mut rig = Rig::new();
    rig.see("phone", 2, 0.5);
    rig.all_once_made([WaitScreen, Blurred, Blurred]);
    let copy = Arc::<Mutex<Option<Frame>>>::default();
    let steps = rig.steps().into_iter().chain([own(FrameStage::Combine, Copies(copy.clone()))]).collect();
    rig.streams.get_mut("phone").unwrap().set_steps(steps);
    assert_eq!(rig.sends("phone"), WaitScreen);
    let copy = copy.lock().unwrap().take().expect("a copy");
    assert!(copy.data[0].abs_diff(copy.data[1]) < 100, "the room is in it");
}
