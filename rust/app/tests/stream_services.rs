// What a stream's phone offers plugins through the window: its sensors and its photos, and a camera's own photos.
use crate::rig;

use rig::{state_with, FakeSource, Listener, Picker, Rig};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telescope_core::host::Host;
use telescope_core::link::PhoneStills;
use telescope_core::media::PacketTap;
use telescope_core::plugin::Plugin;
use telescope_core::source::{PairedPhone, SourceStills};
use telescope_link::sensors::SensorHub;
use telescope_shell::worker::VideoWorker;

thread_local! {
    static STOP_LOG: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct StopLogger;

impl log::Log for StopLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool { true }
    fn log(&self, record: &log::Record<'_>) {
        let line = record.args().to_string();
        if line.contains(": Stopped by ") {
            let _ = STOP_LOG.try_with(|lines| lines.borrow_mut().push(line));
        }
    }
    fn flush(&self) {}
}

fn capture_stops() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        log::set_logger(&StopLogger).unwrap();
        log::set_max_level(log::LevelFilter::Info);
    });
    STOP_LOG.with(|lines| lines.borrow_mut().clear());
}

fn asks<R>(r: &Rig, f: impl FnOnce(&mut dyn Host) -> R) -> R {
    let at = r.w.state.borrow().index("panel").unwrap();
    let answer = r.w.state.borrow_mut().call(at, |_, host| f(host)).unwrap();
    r.w.process();
    answer
}

fn status(r: &Rig, id: Option<&str>) -> Value {
    asks(r, |host| host.sensor_status(id))
}

#[test]
fn the_shown_streams_phone_state_tells_the_sensors_what_it_has() {
    let r = Rig::new("sensors-state");
    *r.link.sensors.lock().unwrap() = Some(Arc::new(SensorHub::new(|_| {})));
    asks(&r, |host| host.want_sensors("test", &["orientation".to_string()]));
    assert_eq!(status(&r, None)["state"], "off", "nothing streams");
    r.start();
    assert_eq!(status(&r, None)["state"], "starting");
    r.phone_says("pixel", state_with(json!({"sensors": ["orientation", "light"]})));
    r.pump();
    assert_eq!(status(&r, Some("pixel"))["kinds"], json!(["orientation", "light"]));
    assert!(r.did_hear("panel sensors pixel"), "{:?}", r.heard());
    r.stop(Some("pixel"));
    r.pump();
    assert_eq!(status(&r, None)["state"], "off");
    assert!(asks(&r, |host| host.sensors()).reading(None).is_none());
    asks(&r, |host| host.want_sensors("test", &[]));
}

type Taken = (Option<String>, Value, String);
type Later<T> = Mutex<Option<Box<T>>>;

/// The phone's photos, doing what a test says when it says.
#[derive(Default)]
struct Stills {
    caps: Mutex<Option<Value>>,
    busy: AtomicBool,
    taken: Mutex<Vec<Taken>>,
    progress: Later<dyn Fn(Value) + Send>,
    done: Later<dyn FnOnce(Value) + Send>,
    alive: Later<dyn Fn() -> bool + Send>,
    /// The flags a photo that asked to be skipped while hidden was given for its own thread.
    gates: Mutex<Vec<Arc<AtomicBool>>>,
    /// What each stream asked its phone for from before, and the photos that weren't wanted after all.
    collects: Mutex<Vec<Collect>>,
    let_go: Mutex<Vec<String>>,
    /// The number each photo was asked for with, and the pictures that stand in for one.
    requests: Mutex<Vec<u64>>,
    stand_ins: Mutex<Vec<(u64, std::path::PathBuf)>>,
}

type Collect = (Box<dyn Fn() -> bool + Send + Sync>, Box<dyn Fn(&str, Value) + Send>);

impl PhoneStills for Stills {
    fn note_state(&self, _source_id: Option<&str>, state: &Value) {
        if let Some(stills) = state.get("stills_caps") {
            *self.caps.lock().unwrap() = Some(stills.clone());
        }
    }
    fn note_lens(&self, _source_id: Option<&str>, _camera: &Value) {}
    fn caps(&self, _source_id: Option<&str>) -> Option<Value> {
        self.caps.lock().unwrap().clone()
    }
    fn busy(&self, _source_id: Option<&str>) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
    fn take(&self, source_id: Option<&str>, _stream_base: &str, _phone: &PairedPhone, options: &Value, folder: &str,
            on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>, alive: Box<dyn Fn() -> bool + Send>) -> bool {
        let mut options = options.clone();
        self.requests.lock().unwrap().push(options.as_object_mut().unwrap().remove("_request").and_then(|r| r.as_u64()).unwrap());
        self.taken.lock().unwrap().push((source_id.map(String::from), options, folder.into()));
        *self.progress.lock().unwrap() = Some(on_progress);
        *self.done.lock().unwrap() = Some(on_done);
        *self.alive.lock().unwrap() = Some(alive);
        true
    }
    fn take_unless_hidden(&self, source_id: Option<&str>, stream_base: &str, phone: &PairedPhone, options: &Value, folder: &str,
                          on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>, alive: Box<dyn Fn() -> bool + Send>,
                          hidden: Arc<AtomicBool>) -> bool {
        self.gates.lock().unwrap().push(hidden);
        self.take(source_id, stream_base, phone, options, folder, on_progress, on_done, alive)
    }
    fn collect(&self, _source_id: Option<&str>, _stream_base: &str, _phone: &PairedPhone, alive: Box<dyn Fn() -> bool + Send + Sync>, on_saved: Box<dyn Fn(&str, Value) + Send>) {
        self.collects.lock().unwrap().push((alive, on_saved));
    }
    fn stand_in(&self, request: u64, path: &std::path::Path) {
        self.stand_ins.lock().unwrap().push((request, path.into()));
    }
    fn let_go(&self, _stream_base: &str, _phone: &PairedPhone, id: &str) {
        self.let_go.lock().unwrap().push(id.into());
    }
    fn shutdown(&self) {}
}

fn on_air_with_stills(name: &str) -> (Rig, Arc<Stills>) {
    let r = Rig::new(name);
    let stills = Arc::new(Stills::default());
    *r.link.stills.lock().unwrap() = Some(stills.clone());
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    (r, stills)
}

fn take(r: &Rig) -> bool {
    let asked = asks(r, |host| host.take_still(&json!({"format": "jpeg"}), "/tmp", None)).is_some();
    r.pump();
    asked
}

#[test]
fn a_stream_ending_during_a_photo_logs_the_photo_as_its_reason() {
    let (r, stills) = on_air_with_stills("photo-stop-log");
    *stills.caps.lock().unwrap() = Some(json!({"formats": ["jpeg"]}));
    assert!(take(&r));
    let source = r.source("pixel");
    let label = telescope_shell::session::stream_label(&source);
    r.link.answers_recovery("pixel", telescope_core::link::Resolution::new(telescope_core::link::PhoneStatus::Ready));
    capture_stops();
    r.worker(0).says("reconnecting", "Stream dropped - reconnecting");
    r.until("the phone's stream stopped", |r| r.streaming().is_empty());
    STOP_LOG.with(|lines| assert_eq!(*lines.borrow(), [format!("{label}: Stopped by taking a photo")]));
}

#[test]
fn a_phone_going_away_overrides_a_leftover_shortcut_reason() {
    let r = Rig::new("phone-stop-log");
    r.start();
    let source = r.source("pixel");
    let label = telescope_shell::session::stream_label(&source);
    r.w.with_flow(|flow, host| {
        flow.stop_reason = "a shortcut, the remote or a plugin";
        flow.stop_stream(host, Some("missing"));
    });
    r.link.answers_recovery("pixel", telescope_core::link::Resolution::new(telescope_core::link::PhoneStatus::Ready));
    capture_stops();
    r.worker(0).says("reconnecting", "Stream dropped - reconnecting");
    r.until("the phone's stream stopped", |r| r.streaming().is_empty());
    STOP_LOG.with(|lines| assert_eq!(*lines.borrow(), [format!("{label}: Stopped by the phone stopping or disconnecting")]));
    assert_eq!(r.link.logged("stop pixel"), 0);
}

fn busy(r: &Rig) -> Vec<String> {
    r.heard().into_iter().filter(|l| l.starts_with("panel busy ")).collect()
}

/// What the window adds to every photo for the transforms
fn with_transforms(mut options: Value) -> Value {
    options["rotation"] = json!(0);
    options["desktop_transforms"] = json!(true);
    options["_photo_lens_ratio"] = json!(1.0);
    options["_photo_transform"] = json!({"flip_h": false, "flip_v": false, "rotation": 0, "zoom": 1.0, "pan_x": 0.0, "pan_y": 0.0});
    options
}

#[test]
fn photos_follow_the_shown_streams_phone_and_tell_every_plugin() {
    let (r, stills) = on_air_with_stills("photos");
    assert!(asks(&r, |host| host.still_caps(None)).is_none());
    assert!(!take(&r), "nothing said yet");
    r.phone_says("pixel", state_with(json!({"stills_caps": {"formats": ["jpeg"]}})));
    r.pump();
    assert_eq!(asks(&r, |host| host.still_caps(None)).unwrap()["formats"], json!(["jpeg"]));

    r.forget_heard();
    assert!(take(&r));
    assert_eq!(*stills.taken.lock().unwrap(), [(Some("pixel".to_string()), with_transforms(json!({"format": "jpeg", "_owner": "panel"})), "/tmp".to_string())]);
    assert_eq!(busy(&r), ["panel busy pixel true"]);
    (stills.progress.lock().unwrap().as_ref().unwrap())(json!({"state": "capturing"}));
    r.until("the stream is held", |r| r.worker(0).did("hold_for_photo 3"));
    stills.done.lock().unwrap().take().unwrap()(json!({"ok": true, "files": ["/tmp/IMG_1.jpg"]}));
    r.until("it reported back", |r| r.heard().iter().any(|l| l.starts_with("panel done true")));
    r.pump();
    assert_eq!(busy(&r), ["panel busy pixel true", "panel busy pixel false"]);
    assert!(r.did_hear("panel saved pixel [\"/tmp/IMG_1.jpg\"]"), "{:?}", r.heard());
}

#[test]
fn a_photo_ending_while_the_next_has_started_stays_busy() {
    let (r, stills) = on_air_with_stills("photos-next");
    r.phone_says("pixel", state_with(json!({"stills_caps": {"formats": ["jpeg"]}})));
    r.pump();
    take(&r);
    r.forget_heard();
    stills.busy.store(true, Ordering::SeqCst);
    stills.done.lock().unwrap().take().unwrap()(json!({"ok": true, "files": []}));
    r.until("it reported back", |r| r.heard().iter().any(|l| l.starts_with("panel done true")));
    r.pump();
    assert_eq!(busy(&r), ["panel busy pixel true"]);
    assert!(take(&r), "another one waits its turn");
}

#[test]
fn photos_left_on_the_phone_are_asked_for_once_a_stream_and_go_to_the_plugin_that_took_them() {
    let (r, stills) = on_air_with_stills("photos-left");
    let state = || state_with(json!({"stills_caps": {"formats": ["jpeg"]}}));
    r.phone_says("pixel", state());
    r.phone_says("pixel", state());
    r.pump();
    assert_eq!(stills.collects.lock().unwrap().len(), 1);
    (stills.collects.lock().unwrap()[0].1)("panel", json!({"ok": true, "files": ["/tmp/IMG_9.jpg"]}));
    r.until("the plugin heard", |r| r.did_hear("panel late [\"/tmp/IMG_9.jpg\"]"));
    // One that ended with files still on the phone is tried again, and one nobody wants any more is let go of
    take(&r);
    stills.done.lock().unwrap().take().unwrap()(json!({"ok": false, "files": [], "code": "save", "kept": "11"}));
    assert_eq!((stills.collects.lock().unwrap().len(), stills.let_go.lock().unwrap().len()), (2, 0));
    let request = asks(&r, |host| host.take_still(&json!({"format": "jpeg"}), "/tmp", None)).unwrap();
    r.pump();
    asks(&r, |host| host.cancel_still(request));
    stills.done.lock().unwrap().take().unwrap()(json!({"ok": false, "files": [], "code": "interrupted", "kept": "22"}));
    assert_eq!((stills.collects.lock().unwrap().len(), stills.let_go.lock().unwrap().clone()), (2, vec!["22".to_string()]));
    // The stream's end is the end of the looking
    assert!(stills.collects.lock().unwrap().iter().all(|(alive, _)| alive()));
    r.stop(Some("pixel"));
    r.pump();
    assert!(stills.collects.lock().unwrap().iter().all(|(alive, _)| !alive()));
}

#[test]
fn a_photos_service_hears_which_picture_stands_in_for_it() {
    let (r, stills) = on_air_with_stills("photos-stand-in");
    r.phone_says("pixel", state_with(json!({"stills_caps": {"formats": ["jpeg"]}})));
    r.pump();
    let folder = telescope_core::testing::scratch_dir("photos-stand-in-files");
    assert!(asks(&r, |host| host.take_still(&json!({"format": "jpeg", "at_once": true}), folder.to_str().unwrap(), None)).is_some());
    r.until("the picture of the press is there", |_| !stills.stand_ins.lock().unwrap().is_empty());
    let (request, path) = stills.stand_ins.lock().unwrap()[0].clone();
    assert!(path.exists() && *stills.requests.lock().unwrap() == [request], "{path:?}");
}

fn skippable() -> Value {
    json!({"format": "jpeg", "skip_if_hidden": true})
}

#[test]
fn a_photo_that_asks_is_given_a_flag_that_follows_whether_the_picture_is_hidden() {
    let (r, stills) = on_air_with_stills("photos-gate");
    r.phone_says("pixel", state_with(json!({"stills_caps": {"formats": ["jpeg"]}})));
    r.pump();
    assert!(asks(&r, |host| host.take_still(&skippable(), "/tmp", None)).is_some());
    r.pump();
    assert_eq!(stills.taken.lock().unwrap().len(), 1);
    let flag = stills.gates.lock().unwrap()[0].clone();
    assert!(!flag.load(Ordering::SeqCst));
    // A cover that lands after the photo went to the phone's thread is seen by it at once, not once the steps are made again
    asks(&r, |host| host.set_hiding("wait_screen", None, true));
    assert!(flag.load(Ordering::SeqCst));
    asks(&r, |host| host.set_hiding("wait_screen", None, false));
    assert!(!flag.load(Ordering::SeqCst));
    // One that doesn't ask has nothing to watch
    stills.done.lock().unwrap().take().unwrap()(json!({"ok": true, "files": []}));
    r.until("it reported back", |r| r.heard().iter().any(|l| l.starts_with("panel done true")));
    assert!(asks(&r, |host| host.take_still(&json!({"format": "jpeg"}), "/tmp", None)).is_some());
    r.pump();
    assert_eq!(stills.gates.lock().unwrap().len(), 1);
    assert_eq!(stills.taken.lock().unwrap().len(), 2);
}

#[test]
fn a_cover_asked_for_in_the_same_batch_as_a_photo_stops_it_and_it_ends_as_hidden() {
    let (r, stills) = on_air_with_stills("photos-same-batch");
    r.phone_says("pixel", state_with(json!({"stills_caps": {"formats": ["jpeg"]}})));
    r.pump();
    r.forget_heard();
    // The photo is asked for, then a plugin says the picture is covered, before the window gets to either
    let asked = asks(&r, |host| {
        let id = host.take_still(&skippable(), "/tmp", None);
        host.set_hiding("wait_screen", None, true);
        id
    });
    assert!(asked.is_some());
    r.until("it ended", |r| r.heard().iter().any(|l| l.starts_with("panel done false")));
    assert!(stills.taken.lock().unwrap().is_empty(), "never reached the phone");
    assert!(r.did_hear("panel done code hidden"), "{:?}", r.heard());
    assert!(!busy(&r).iter().any(|l| l.ends_with("true")), "the phone never became busy: {:?}", busy(&r));
}

#[test]
fn cancelling_a_pending_photo_prevents_it_reaching_the_phone() {
    let (r, stills) = on_air_with_stills("photos-cancel-queued");
    r.phone_says("pixel", state_with(json!({"stills_caps": {"formats": ["jpeg"]}})));
    r.pump();
    asks(&r, |host| {
        let request = host.take_still(&skippable(), "/tmp", None).unwrap();
        host.cancel_still(request);
    });
    r.until("it ended", |r| r.did_hear("panel done code interrupted"));
    assert!(stills.taken.lock().unwrap().is_empty());
    assert_eq!(r.w.state.borrow().still_alive.len(), 1, "only the look for photos left on the phone");
}

#[test]
fn cancellation_only_ends_the_requested_photo() {
    let (r, stills) = on_air_with_stills("photos-cancel-running");
    r.phone_says("pixel", state_with(json!({"stills_caps": {"formats": ["jpeg"]}})));
    r.pump();
    let request = asks(&r, |host| host.take_still(&skippable(), "/tmp", None)).unwrap();
    r.pump();
    let alive = stills.alive.lock().unwrap().take().unwrap();
    asks(&r, |host| host.cancel_still(telescope_core::host::RequestId(request.0 + 1)));
    assert!(alive());
    asks(&r, |host| host.cancel_still(request));
    assert!(!alive());
    stills.done.lock().unwrap().take().unwrap()(json!({"ok": false, "files": [], "code": "interrupted"}));
    r.until("it ended", |r| r.did_hear("panel done code interrupted"));
    let next = asks(&r, |host| host.take_still(&skippable(), "/tmp", None)).unwrap();
    r.pump();
    asks(&r, |host| host.cancel_still(request));
    assert!((stills.alive.lock().unwrap().as_ref().unwrap())());
    asks(&r, |host| host.cancel_still(next));
    assert!(!(stills.alive.lock().unwrap().as_ref().unwrap())());
}

#[test]
fn a_restart_ends_the_photo_on_the_old_session() {
    let (r, stills) = on_air_with_stills("photos-restart");
    r.phone_says("pixel", state_with(json!({"stills_caps": {"formats": ["jpeg"]}})));
    r.pump();
    take(&r);
    assert!((stills.alive.lock().unwrap().as_ref().unwrap())());
    r.w.toggle_stream();
    r.pump();
    assert!(!(stills.alive.lock().unwrap().as_ref().unwrap())());
}

/// A DSLR's photos, doing what a test says when it says.
#[derive(Default)]
struct CameraStills {
    caps: Mutex<Option<Value>>,
    busy: AtomicBool,
    taken: Mutex<Vec<(Value, String)>>,
    progress: Later<dyn Fn(Value) + Send>,
    done: Later<dyn FnOnce(Value) + Send>,
    alive: Later<dyn Fn() -> bool + Send>,
    on_change: Later<dyn Fn() + Send + Sync>,
    /// Which way each photo was asked for, and the flags the guarded ones were given.
    calls: Mutex<Vec<&'static str>>,
    gates: Mutex<Vec<Arc<AtomicBool>>>,
}

impl CameraStills {
    fn start(&self, options: &Value, folder: &str, on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
             alive: Box<dyn Fn() -> bool + Send>) -> bool {
        self.taken.lock().unwrap().push((options.clone(), folder.into()));
        *self.progress.lock().unwrap() = Some(on_progress);
        *self.done.lock().unwrap() = Some(on_done);
        *self.alive.lock().unwrap() = Some(alive);
        true
    }
}

impl SourceStills for CameraStills {
    fn caps(&self) -> Option<Value> {
        self.caps.lock().unwrap().clone()
    }
    fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
    fn take(&self, options: &Value, folder: &str, on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
            alive: Box<dyn Fn() -> bool + Send>) -> bool {
        self.calls.lock().unwrap().push("take");
        self.start(options, folder, on_progress, on_done, alive)
    }
    fn take_unless_hidden(&self, options: &Value, folder: &str, on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
                          alive: Box<dyn Fn() -> bool + Send>, hidden: Arc<AtomicBool>) -> bool {
        self.calls.lock().unwrap().push("take_unless_hidden");
        self.gates.lock().unwrap().push(hidden);
        self.start(options, folder, on_progress, on_done, alive)
    }
    fn set_on_change(&self, on_change: Box<dyn Fn() + Send + Sync>) {
        *self.on_change.lock().unwrap() = Some(on_change);
    }
}

/// A DSLR as the source, streaming, with the phones' photo service not in the picture at all.
fn camera_on_air(name: &str) -> (Rig, Arc<CameraStills>) {
    let r = Rig::with(name, |link, heard| vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(Picker(link.clone()))]);
    let stills = Arc::new(CameraStills::default());
    *stills.caps.lock().unwrap() = Some(json!({"formats": ["jpeg"], "camera": true}));
    r.offer(FakeSource { stills: Some(stills.clone()), ..FakeSource::new("webcam:d5100") });
    r.pick("webcam:d5100");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    (r, stills)
}

#[test]
fn a_cameras_photos_go_through_its_own_service_and_tell_every_plugin() {
    let (r, stills) = camera_on_air("photos-camera");
    assert_eq!(asks(&r, |host| host.still_caps(None)).unwrap()["camera"], json!(true));
    assert!(!asks(&r, |host| host.still_busy(None)));
    r.forget_heard();
    assert!(take(&r));
    let (mut options, folder) = stills.taken.lock().unwrap()[0].clone();
    assert!(options.as_object_mut().unwrap().remove("_request").is_some_and(|r| r.is_u64()));
    assert_eq!((options, folder.as_str()), (with_transforms(json!({"format": "jpeg"})), "/tmp"));
    assert_eq!(busy(&r), ["panel busy webcam:d5100 true"]);
    stills.busy.store(true, Ordering::SeqCst);
    assert!(asks(&r, |host| host.still_busy(None)));
    (stills.progress.lock().unwrap().as_ref().unwrap())(json!({"state": "capturing", "paused": true}));
    r.until("the stream is held", |r| r.worker(0).did("hold_for_photo 3"));
    stills.busy.store(false, Ordering::SeqCst);
    stills.done.lock().unwrap().take().unwrap()(json!({"ok": true, "files": ["/tmp/Telescope_1.jpg"]}));
    r.until("it reported back", |r| r.heard().iter().any(|l| l.starts_with("panel done true")));
    r.pump();
    assert_eq!(busy(&r), ["panel busy webcam:d5100 true", "panel busy webcam:d5100 false"]);
    assert!(r.did_hear("panel saved webcam:d5100 [\"/tmp/Telescope_1.jpg\"]"), "{:?}", r.heard());
}

#[test]
fn a_cameras_photo_that_asks_to_be_skipped_while_hidden_goes_through_the_guarded_call_with_a_flag_that_follows() {
    let (r, stills) = camera_on_air("photos-camera-gate");
    assert!(asks(&r, |host| host.take_still(&skippable(), "/tmp", None)).is_some());
    r.pump();
    assert_eq!(*stills.calls.lock().unwrap(), ["take_unless_hidden"]);
    let flag = stills.gates.lock().unwrap()[0].clone();
    assert!(!flag.load(Ordering::SeqCst));
    asks(&r, |host| host.set_hiding("wait_screen", None, true));
    assert!(flag.load(Ordering::SeqCst), "a cover that lands later is seen on the camera's thread");
    asks(&r, |host| host.set_hiding("wait_screen", None, false));
    stills.done.lock().unwrap().take().unwrap()(json!({"ok": true, "files": []}));
    r.until("it reported back", |r| r.heard().iter().any(|l| l.starts_with("panel done true")));
    // One that doesn't ask takes the plain way
    assert!(asks(&r, |host| host.take_still(&json!({"format": "jpeg"}), "/tmp", None)).is_some());
    r.pump();
    assert_eq!(*stills.calls.lock().unwrap(), ["take_unless_hidden", "take"]);
    assert_eq!(stills.gates.lock().unwrap().len(), 1);
}

#[test]
fn a_cameras_photo_service_is_announced_when_the_window_installs_it_and_not_again_while_it_stays() {
    // The camera published what it takes before the window had its service to listen to, so nothing else would tell the cards
    let (r, _stills) = camera_on_air("photos-camera-installed");
    assert!(r.did_hear("panel caps webcam:d5100"), "{:?}", r.heard());
    r.forget_heard();
    r.pump();
    r.emit(telescope_core::event::Event::StreamStopped);
    r.pump();
    assert!(!r.did_hear("panel caps webcam:d5100"), "the same service stays quiet: {:?}", r.heard());
}

#[test]
fn a_camera_is_asked_for_every_photo_and_offers_nothing_once_it_lets_go() {
    let (r, stills) = camera_on_air("photos-camera-busy");
    stills.busy.store(true, Ordering::SeqCst);
    assert!(take(&r), "the camera's own line is what it waits in");
    assert_eq!(stills.taken.lock().unwrap().len(), 1);
    *stills.caps.lock().unwrap() = None;
    assert!(asks(&r, |host| host.still_caps(None)).is_none());
    assert!(!take(&r), "a camera with no photos to offer");
}

#[test]
fn the_plugins_hear_when_what_a_camera_takes_changes_and_when_its_stream_ends_the_photo() {
    let (r, stills) = camera_on_air("photos-camera-changes");
    r.forget_heard();
    (stills.on_change.lock().unwrap().as_ref().expect("listened to once it streams"))();
    r.until("they heard", |r| r.did_hear("panel caps webcam:d5100"));
    assert!(take(&r));
    assert!((stills.alive.lock().unwrap().as_ref().unwrap())());
    r.stop(Some("webcam:d5100"));
    r.pump();
    assert!(!(stills.alive.lock().unwrap().as_ref().unwrap())());
}

#[test]
fn a_photo_the_camera_wont_start_ends_in_the_cameras_words() {
    struct Refusing;
    impl SourceStills for Refusing {
        fn caps(&self) -> Option<Value> {
            Some(json!({"formats": ["jpeg"], "camera": true}))
        }
        fn busy(&self) -> bool {
            false
        }
        fn take(&self, _: &Value, _: &str, _: Box<dyn Fn(Value) + Send>, _: Box<dyn FnOnce(Value) + Send>, _: Box<dyn Fn() -> bool + Send>) -> bool {
            false
        }
        fn set_on_change(&self, _: Box<dyn Fn() + Send + Sync>) {}
    }
    let r = Rig::with("photos-camera-refused", |link, heard| vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(Picker(link.clone()))]);
    r.offer(FakeSource { stills: Some(Arc::new(Refusing)), ..FakeSource::new("webcam:d5100") });
    r.pick("webcam:d5100");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r.forget_heard();
    assert!(take(&r), "the host sent it on");
    r.until("it reported back", |r| r.heard().iter().any(|l| l.starts_with("panel done false")));
    assert!(r.heard().iter().any(|l| l.starts_with("panel done false The camera is already taking a photo.")), "{:?}", r.heard());
}

#[test]
fn auto_framing_on_one_camera_doesnt_zoom_the_next_one_out() {
    use telescope_core::ui::UiEvent;
    use telescope_effects::framing::FramingPlugin;
    use telescope_effects::transforms::TransformsPlugin;
    let r = Rig::with("framing-two", |link, heard| {
        let list: Vec<Box<dyn Plugin>> = vec![Box::new(Listener::new("panel", heard)), Box::new(TransformsPlugin::new()), Box::new(rig::Picker(link.clone()))];
        list
    });
    r.w.state.borrow_mut().register(Box::new(FramingPlugin::with_clock(|| 10.0))).unwrap(); // optional, so it isn't loaded with the others
    let zoom = |r: &Rig| r.w.state.borrow().view.zoom;
    let focus = |r: &Rig, id: &str| {
        r.w.with_flow(|flow, host| flow.focus_stream(host, id));
        r.pump();
    };
    r.start();
    r.add("oneplus");
    r.until("the second stream", |r| r.workers_made() == 2);
    r.pump();
    assert_eq!(r.shown().as_deref(), Some("oneplus"));
    r.w.state.borrow_mut().ui_event("transforms", UiEvent { ui: "card".into(), callback: "zoom-moved".into(), args: vec![json!(2.0)] });
    r.pump();
    assert_eq!(zoom(&r), 2.0, "the desk camera, zoomed in by hand");
    focus(&r, "pixel");
    r.w.state.borrow_mut().ui_event("framing", UiEvent { ui: "card".into(), callback: "switch-toggled-by-hand".into(), args: vec![json!(true)] });
    r.pump();
    asks(&r, |host| host.steer_view("Auto framing", 1.5, 0.0, 0.0)); // framing someone on the face camera
    // no pump here: it would let the framing tick ease the zoom on, and a slow machine gets that tick in
    assert_eq!(zoom(&r), 1.5, "{:?}", r.w.state.borrow().plugin_config("framing"));
    focus(&r, "oneplus");
    assert_eq!(r.w.state.borrow().plugin_config("framing").unwrap()["on"], false);
    assert_eq!(zoom(&r), 2.0);
    r.w.stop_all_streams();
}

#[test]
fn re_pairing_a_background_phone_restarts_it_with_the_new_token() {
    let r = Rig::new("repair-background");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r.add("oneplus");
    r.until("the second stream", |r| r.workers_made() == 2);
    r.worker(1).says("ok", "Streaming");
    r.pump();
    assert_eq!(r.shown().as_deref(), Some("oneplus"));
    r.link.set_token("pixel", "new-token");
    asks(&r, |host| host.reconnect_source("pixel"));
    r.until("it's back", |r| r.workers_made() == 3);
    r.pump();
    assert_eq!(r.shown().as_deref(), Some("pixel"));
    assert!(r.worker(0).stops());
    assert!(!r.worker(1).is_stopped(), "the other stream stays");
    assert_eq!(r.link.logged("open pixel with new-token"), 1);
}

#[test]
fn packet_steps_coming_on_or_off_ask_the_phone_for_a_keyframe() {
    struct Nothing;
    impl telescope_core::host::PacketStepFactory for Nothing {
        fn make(&self) -> Box<dyn telescope_core::host::PacketStep> {
            unimplemented!("no packets in this test")
        }
    }
    let r = Rig::new("packets");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    let control = r.link.control("pixel");
    let keyframes = || control.sent.lock().unwrap().iter().filter(|s| s["action"] == "keyframe").count();
    let on = r.worker(0).packets.clone();
    asks(&r, |host| host.change_packets("fun", Some(Arc::new(Nothing))));
    assert!(on.on());
    assert_eq!(keyframes(), 1);
    asks(&r, |host| host.change_packets("fun", None));
    assert!(!on.on());
    assert_eq!(keyframes(), 2);
    asks(&r, |host| host.change_packets("fun", None));
    assert_eq!(keyframes(), 2, "nothing came on or off");
}

#[test]
fn a_poll_reaches_the_poller_and_no_other_plugin() {
    let r = Rig::new("polled");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    *r.link.control("pixel").state.lock().unwrap() = Some(state_with(json!({})));
    r.forget_heard();
    r.w.request_phone_state(None);
    r.until("the reading", |r| r.did_hear("panel polled pixel true"));
    r.pump();
    let others: Vec<String> = r.heard().into_iter().filter(|l| !l.ends_with("polled pixel true")).collect();
    assert_eq!(others, [] as [String; 0], "no plugin reloads from it");

    // A reading from a stream that has since stopped is dropped
    let state = state_with(json!({}));
    let session_id = r.session_id("pixel");
    r.w.stop_all_streams();
    r.pump();
    r.forget_heard();
    r.answers("pixel", telescope_shell::sources::Run::Stream(session_id), telescope_shell::sources::Answer::Polled(state));
    r.pump();
    assert!(!r.heard().iter().any(|l| l.contains("polled")));
}

#[test]
fn packet_steps_stay_on_the_stream_they_were_put_on() {
    struct Nothing;
    impl telescope_core::host::PacketStepFactory for Nothing {
        fn make(&self) -> Box<dyn telescope_core::host::PacketStep> {
            unimplemented!("no packets in this test")
        }
    }
    let r = Rig::new("packets-move");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r.add("oneplus");
    r.until("the second stream", |r| r.workers_made() == 2);
    r.worker(1).says("ok", "Streaming");
    r.pump();
    asks(&r, |host| host.change_packets("fun", Some(Arc::new(Nothing))));
    assert!(r.worker(1).packets.on() && !r.worker(0).packets.on());
    let keyframes = |id: &str| r.link.control(id).sent.lock().unwrap().iter().filter(|s| s["action"] == "keyframe").count();
    let before = (keyframes("pixel"), keyframes("oneplus"));
    for id in ["pixel", "oneplus", "pixel"] {
        r.w.with_flow(|flow, host| flow.focus_stream(host, id));
        r.pump();
        assert!(r.worker(1).packets.on() && !r.worker(0).packets.on());
    }
    assert_eq!((keyframes("pixel"), keyframes("oneplus")), before, "neither picture starts again");
    // One that starts again comes back with them
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some("oneplus")));
    r.until("it's back", |r| r.workers_made() == 3);
    r.pump();
    assert!(r.worker(2).packets.on());
    r.w.state.borrow_mut().forget_device_settings("oneplus");
    r.w.process();
    assert!(!r.worker(2).packets.on(), "a camera that's removed keeps nothing");
}

#[test]
fn each_tile_shows_its_own_streams_picture() {
    let r = Rig::new("tile-pictures");
    slint::ComponentHandle::show(&r.w.ui).unwrap();
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r.add("oneplus");
    r.until("the second stream", |r| r.workers_made() == 2);
    r.pump();
    let shown = |id: &str| r.tile_pictured(id);
    r.w.update_thumbnails();
    assert!(!shown("pixel"), "nothing to show yet");
    r.worker(0).slot().publish(rig::frame());
    r.worker(1).slot().publish(rig::frame());
    r.w.update_thumbnails();
    // Their own thread scales them and wakes the window when they're ready
    r.until("both tiles have their pictures", |_| shown("pixel") && shown("oneplus"));
    r.w.refresh_tiles();
    assert!(shown("pixel"), "a tile that's written again keeps its picture");
    r.w.with_flow(|flow, host| flow.stop_stream(host, Some("oneplus")));
    r.pump();
    r.add("oneplus");
    r.until("it streams again", |r| r.workers_made() == 3);
    r.pump();
    assert!(shown("pixel") && !shown("oneplus"), "a stream started again doesn't come with its old picture");
}

#[test]
fn a_preview_frame_from_the_last_stream_isnt_shown_on_the_next() {
    let r = Rig::new("preview-last");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r.add("oneplus");
    r.until("the second stream", |r| r.workers_made() == 2);
    r.pump();
    r.w.with_flow(|flow, host| flow.focus_stream(host, "pixel"));
    r.pump();
    r.worker(0).slot().publish(rig::frame()); // came in before the switch
    r.w.with_flow(|flow, host| flow.focus_stream(host, "oneplus"));
    r.pump();
    assert!(r.w.preview_picture().is_none());
}

#[test]
fn stopping_a_stream_lets_go_of_its_colour_lut() {
    use telescope_core::colour::{lattice, ColourPipeline};
    use telescope_core::host::ColourStage;
    use std::time::Duration;
    let r = Rig::new("colour-let-go");
    r.w.state.borrow_mut().colour = ColourPipeline::inline();
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    let stage = ColourStage::new(2, Arc::new(lattice(2).iter().map(|v| 1.0 - v).collect()), None);
    r.w.state.borrow_mut().colour.set_stage("grade", Some(stage), 0, Some("pixel"));
    r.w.state.borrow_mut().pipeline_steps(Some("pixel"));
    assert!(r.w.state.borrow().colour.settle(Duration::from_secs(5)));
    assert!(r.w.state.borrow().colour.holds("pixel"));
    r.stop(Some("pixel"));
    r.pump();
    assert!(!r.w.state.borrow().colour.holds("pixel"));
}

#[test]
fn stopping_a_stream_forgets_who_it_was_tracking() {
    #[derive(Default)]
    struct Tracks(Mutex<Vec<String>>);
    impl telescope_core::vision::VisionService for Tracks {
        fn attach(&self, _bus: telescope_core::BusSender) {}
        fn state(&self) -> String {
            String::new()
        }
        fn load(&self) {}
        fn person_mask(&self, _source_id: &str, _frame: &telescope_core::Frame) -> Option<Arc<Vec<u8>>> {
            None
        }
        fn want_people(&self, _owner: &str, _on: bool) {}
        fn wants_people(&self) -> bool {
            false
        }
        fn feed_raw(&self, _source_id: &str, _frame: &telescope_core::Frame, _upright: telescope_core::vision::Upright) {}
        fn tracked_people(&self, _source_id: &str) -> (Vec<Value>, u32) {
            (Vec::new(), 0)
        }
        fn view_turned(&self, _source_id: &str, _old: telescope_core::vision::Turn, _new: telescope_core::vision::Turn) {}
        fn drop_stream(&self, source_id: &str) {
            self.0.lock().unwrap().push(source_id.to_string());
        }
        fn set_power_saving(&self, _on: bool) {}
        fn diagnostics(&self) -> Vec<(String, String)> {
            Vec::new()
        }
        fn shutdown(&self) {}
        fn pack(&self) -> telescope_core::vision::VisionPack {
            Default::default()
        }
        fn download(&self, _switch_on: &str) {}
        fn cancel_download(&self) {}
        fn remove_pack(&self) -> Result<(), String> {
            Ok(())
        }
        fn download_failed(&self, _error: &str, _plugin: &str) {}
    }
    let r = Rig::new("tracking-forgot");
    let vision = Arc::new(Tracks::default());
    r.w.state.borrow_mut().vision = Some(vision.clone());
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r.stop(Some("pixel"));
    r.until("the vision service is told", |_| !vision.0.lock().unwrap().is_empty());
    assert_eq!(*vision.0.lock().unwrap(), ["pixel"]);
}

#[test]
fn stopping_a_stream_forgets_what_moved_on_it() {
    let room = |square: bool| {
        let mut data = vec![100u8; 320 * 180 * 4];
        data.chunks_mut(4).for_each(|p| p[3] = 255);
        if square {
            for y in 60..120 {
                data[(y * 320 + 220) * 4..(y * 320 + 280) * 4].chunks_mut(4).for_each(|p| p[..3].fill(230));
            }
        }
        telescope_core::Frame::new(320, 180, telescope_core::PixelFormat::Rgba, data)
    };
    let r = Rig::new("motion-forgot");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    let motion = r.w.state.borrow().motion.clone();
    motion.watch("watcher", &telescope_core::motion::widen(&[[0.0, 0.0, 1.0, 1.0]]), 5);
    for i in 1..=10 {
        motion.feed(&room(false), "pixel", None, i as f64 * 0.1);
    }
    motion.feed(&room(true), "pixel", None, 1.1);
    assert_eq!(motion.moving("pixel", "watcher"), [0], "something moved");
    r.stop(Some("pixel"));
    r.until("what moved is forgotten", |_| motion.moving("pixel", "watcher").is_empty());
}

#[test]
fn a_stream_that_ended_leaves_no_picture_for_the_compare() {
    let r = Rig::new("compare-forgot");
    r.start();
    r.add("oneplus");
    r.worker(0).says("ok", "Streaming");
    r.worker(1).says("ok", "Streaming");
    r.pump();
    let warm = telescope_core::host::ColourStage::new(2, Arc::new(telescope_core::colour::lattice(2).iter().map(|v| v * 0.5).collect()), None);
    r.w.state.borrow_mut().colour.set_stage("grade", Some(warm), 0, None);
    r.w.state.borrow_mut().colour.set_split("grade", Some(0.5));
    for id in ["pixel", "oneplus"] {
        r.w.state.borrow_mut().pipeline_steps(Some(id));
    }
    assert!(r.w.state.borrow().colour.settle(std::time::Duration::from_secs(5)), "the grade is ready");
    let before = r.w.state.borrow().colour_before.clone();
    let frame = telescope_core::Frame::new(2, 1, telescope_core::PixelFormat::Rgba, vec![9; 8]);
    before.lock().unwrap().extend(["pixel", "oneplus"].map(|id| (id.to_string(), frame.clone())));
    r.stop(Some("pixel"));
    r.until("its picture is gone", |_| !before.lock().unwrap().contains_key("pixel"));
    assert!(before.lock().unwrap().contains_key("oneplus"), "the other one goes on");
}

#[test]
fn a_stream_that_takes_long_to_stop_doesnt_forget_what_its_restart_saw() {
    let room = |square: bool| {
        let mut data = vec![100u8; 320 * 180 * 4];
        data.chunks_mut(4).for_each(|p| p[3] = 255);
        if square {
            for y in 60..120 {
                data[(y * 320 + 220) * 4..(y * 320 + 280) * 4].chunks_mut(4).for_each(|p| p[..3].fill(230));
            }
        }
        telescope_core::Frame::new(320, 180, telescope_core::PixelFormat::Rgba, data)
    };
    let r = Rig::new("motion-restart");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    let old = r.worker(0);
    old.hang_stop.store(true, Ordering::SeqCst);
    r.stop(Some("pixel"));
    // The same phone streams again while the old worker is still stopping
    r.start();
    r.worker(1).says("ok", "Streaming");
    r.pump();
    let motion = r.w.state.borrow().motion.clone();
    motion.watch("watcher", &telescope_core::motion::widen(&[[0.0, 0.0, 1.0, 1.0]]), 5);
    for i in 1..=10 {
        motion.feed(&room(false), "pixel", None, i as f64 * 0.1);
    }
    motion.feed(&room(true), "pixel", None, 1.1);
    assert_eq!(motion.moving("pixel", "watcher"), [0], "something moved");
    old.hang_stop.store(false, Ordering::SeqCst);
    assert!(old.stops(), "the old worker ends");
    // Its cleanup runs on the stopping thread after that, which pumping the window doesn't wait for
    r.until("the old worker has let go of the stream's state", |r| r.w.streams.cleaned.load(Ordering::SeqCst) >= 1);
    r.pump();
    assert_eq!(motion.moving("pixel", "watcher"), [0], "the old worker's end took the new stream's state with it");
    r.stop(Some("pixel"));
    r.until("what moved is forgotten when the new stream ends", |_| motion.moving("pixel", "watcher").is_empty());
}
