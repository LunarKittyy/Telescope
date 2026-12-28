// Browser camera in the real window: the real plugin and its sources, with a stand-in for its network server, as
use crate::rig;

use rig::{FakeLink, Listener, Picker, Rig};
use serde_json::{json, Value};
use slint_interpreter::Value as SValue;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telescope_core::event::Event;
use telescope_core::host::{Host, RequestId};
use telescope_core::media::{Codec, FeedEnd, FeedStopper, Packet, VideoFeed};
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::source::{ControlClient, StreamSource};
use telescope_core::web::ServerStats;
use telescope_link::browser::feed::BrowserHub;
use telescope_link::browser::plugin::{BrowserCameraPlugin, Serving, SOURCE_ID};
use telescope_link::browser::server::Camera;

/// The real picker's part: the pick moves, and it tells the plugins.
struct Panels(Arc<FakeLink>);

impl Plugin for Panels {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "panels".into(), title: "panels".into(), ..Default::default() }
    }
    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        if let Event::SelectSource { source_id } | Event::SourceShown { source_id } = event {
            *self.0.picked.lock().unwrap() = Some(source_id.clone()).filter(|s| !s.is_empty());
            host.emit(Event::SourceSelected { source_id: source_id.clone() });
        }
    }
}

type OnChange = Arc<dyn Fn() + Send + Sync>;

/// The stand-in server: no network, and a browser arriving says so as the real one's threads do.
#[derive(Default)]
struct Server {
    stopped: AtomicBool,
    on_change: Mutex<Option<OnChange>>,
}

struct Running(Arc<Server>);

impl Serving for Running {
    fn start(&self) -> Result<(), String> {
        Ok(())
    }
    fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
    }
    fn port(&self) -> u16 {
        7481
    }
    fn set_cameras(&self, _cameras: Vec<Camera>) {}
    fn set_names(&self, _names: &[String]) {}
    fn set_addresses(&self, _addresses: &[String]) {}
    fn reclaim_port(&self) -> bool {
        false
    }
    fn stats(&self) -> Option<Arc<ServerStats>> {
        None
    }
}

/// Makes a stand-in server, for a window whose browsers don't matter.
pub fn quiet_server() -> telescope_link::browser::plugin::ServerMaker {
    Box::new(|_, _| Ok(Box::new(Running(Arc::default())) as Box<dyn Serving>))
}

pub struct Browsers {
    pub hub: Arc<BrowserHub>,
    server: Arc<Server>,
}

fn window(name: &str) -> (Rig, Browsers) {
    window_with(name, Vec::new())
}

pub fn window_with(name: &str, more: Vec<Box<dyn Plugin>>) -> (Rig, Browsers) {
    let parts: Arc<Mutex<Option<Browsers>>> = Arc::default();
    let filled = parts.clone();
    let rig = Rig::with(name, move |link, _| {
        let server = Arc::new(Server::default());
        let made = server.clone();
        let plugin = BrowserCameraPlugin::new(Box::new(move |_hub, on_change| {
            *made.on_change.lock().unwrap() = Some(on_change);
            Ok(Box::new(Running(made.clone())) as Box<dyn Serving>)
        }), || vec!["192.168.1.20".into()]);
        *filled.lock().unwrap() = Some(Browsers { hub: plugin.hub.clone(), server });
        let own: [Box<dyn Plugin>; 2] = [Box::new(Panels(link.clone())), Box::new(plugin)];
        own.into_iter().chain(more).collect()
    });
    rig.pump();
    let parts = parts.lock().unwrap().take().unwrap();
    (rig, parts)
}

/// A browser connects and says what it runs on, as the server's thread would report it.
pub fn arrive(r: &Rig, b: &Browsers, camera: &str, device: &str) {
    let feed = b.hub.join(camera).expect("room for it");
    let gen = feed.connect();
    feed.note_hello(gen, on(device), "");
    let on_change = b.server.on_change.lock().unwrap().clone().expect("the server runs");
    on_change();
    r.pump();
}

/// One more camera, as Add a source makes it; its id.
pub fn add(r: &Rig, hub: &BrowserHub) -> String {
    let ids = || hub.feeds().into_iter().map(|(id, _)| id).collect::<Vec<_>>();
    let before = ids();
    r.emit(Event::SourceKindStepOpened { kind: SOURCE_ID.into() });
    r.pump();
    ids().into_iter().find(|id| !before.contains(id)).expect("a camera was added")
}

fn pick(r: &Rig, id: &str) {
    r.pick(id);
    r.emit(Event::SourceSelected { source_id: id.into() });
    r.pump();
}

fn tiles(r: &Rig) -> Vec<String> {
    r.rows("tiles").iter().map(|t| t["id"].clone()).collect()
}

fn streams_from(r: &Rig, id: &str) -> bool {
    r.streaming().iter().any(|s| s == id)
}

#[test]
fn a_browser_takes_the_waiting_tile_over_next_to_a_phone() {
    let (r, b) = window("browser-takes-over");
    r.start();
    r.w.with_flow(|flow, host| flow.add_stream(host, SOURCE_ID));
    r.pump();
    assert_eq!(tiles(&r), ["pixel", SOURCE_ID]);

    arrive(&r, &b, SOURCE_ID, "Chrome on Android");
    r.until("the browser streams", |r| streams_from(r, SOURCE_ID)); // it used to stop the server on the way, and itself
    r.pump();
    assert_eq!(tiles(&r), ["pixel", SOURCE_ID]);
    assert!(r.w.streams.flow.borrow().sessions.pending.is_none());
    assert_eq!(r.shown().as_deref(), Some(SOURCE_ID));
    assert!(!b.server.stopped.load(Ordering::SeqCst));
}

#[test]
fn every_browser_that_joined_during_a_phone_start_streams_after_it() {
    let (r, b) = window("browser-during-start");
    let (second, third) = (add(&r, &b.hub), add(&r, &b.hub));
    pick(&r, SOURCE_ID);
    arrive(&r, &b, SOURCE_ID, "Chrome on Mac");
    r.until("the first browser streams", |r| r.streaming().len() == 1);

    r.link.hold_wakes(true);
    r.w.with_flow(|flow, host| flow.add_stream(host, "pixel"));
    r.until("the phone wakes", |r| r.w.streams.flow.borrow().sessions.waking);
    arrive(&r, &b, &second, "Chrome on Android");
    arrive(&r, &b, &third, "Safari on iOS");
    r.pump();
    assert_eq!(r.streaming().len(), 1, "they wait for the phone");

    r.link.hold_wakes(false);
    r.until("all four stream", |r| r.streaming().len() == 4);
    assert!(streams_from(&r, &second) && streams_from(&r, &third));
}

#[test]
fn a_browser_that_joins_while_the_extra_cameras_are_set_up_streams_after() {
    let (r, b) = window("browser-during-slots");
    r.cameras.extras.store(0, Ordering::SeqCst);
    let (second, third) = (add(&r, &b.hub), add(&r, &b.hub));
    pick(&r, SOURCE_ID);
    arrive(&r, &b, SOURCE_ID, "Chrome");
    r.until("the first browser streams", |r| r.streaming().len() == 1);
    r.cameras.held.store(true, Ordering::SeqCst);
    arrive(&r, &b, &second, "Firefox"); // sets up the extra cameras
    assert!(r.w.asks_for_slots());
    r.w.ui.invoke("slots-answered", &[SValue::Bool(true)]).unwrap();
    r.until("the cameras are being set up", |r| !r.cameras.asked.lock().unwrap().is_empty());
    arrive(&r, &b, &third, "Safari"); // while that's under way
    r.cameras.held.store(false, Ordering::SeqCst);
    r.until("both stream", |r| streams_from(r, &second) && streams_from(r, &third));
}

#[test]
fn a_camera_removed_while_the_extra_cameras_are_set_up_isnt_started_as_a_phone() {
    let (r, b) = window("browser-leaves-during-slots");
    r.cameras.extras.store(0, Ordering::SeqCst);
    let second = add(&r, &b.hub);
    pick(&r, SOURCE_ID);
    arrive(&r, &b, SOURCE_ID, "Chrome");
    r.until("the first browser streams", |r| r.streaming().len() == 1);
    arrive(&r, &b, &second, "Firefox"); // asks about the extra cameras
    r.emit(Event::ForgetSourceRequested { source_id: second.clone() });
    r.pump();
    assert!(r.w.asks_for_slots());
    r.w.ui.invoke("slots-answered", &[SValue::Bool(true)]).unwrap();
    r.until("the cameras are set up", |r| !r.cameras.asked.lock().unwrap().is_empty());
    r.pump();
    r.pump();
    assert_eq!(r.link.logged(&format!("start_route {second}")), 0, "a source that is gone was started as a phone");
    assert_eq!(r.streaming().len(), 1);
}

/// The page's connection drops and comes back by itself, as after the phone slept.
pub fn reconnect(r: &Rig, b: &Browsers, camera: &str, device: &str) {
    let feed = b.hub.feed(camera).unwrap();
    feed.disconnect(feed.generation());
    r.pump();
    arrive(r, b, camera, device);
    r.pump();
}

#[test]
fn a_browser_stopped_here_stays_stopped_until_its_started_here() {
    let (r, b) = window("browser-stays-stopped");
    r.start(); // a phone, so the browser is on an extra camera
    r.w.with_flow(|flow, host| flow.add_stream(host, SOURCE_ID));
    r.pump();
    arrive(&r, &b, SOURCE_ID, "Chrome on Android");
    r.until("the browser streams", |r| streams_from(r, SOURCE_ID));
    reconnect(&r, &b, SOURCE_ID, "Chrome on Android");
    assert!(streams_from(&r, SOURCE_ID), "a lost connection stops nothing");

    r.w.with_flow(|flow, host| flow.stop_stream(host, Some(SOURCE_ID)));
    r.until("it's stopped", |r| !streams_from(r, SOURCE_ID));
    r.pump();
    reconnect(&r, &b, SOURCE_ID, "Chrome on Android");
    assert!(!streams_from(&r, SOURCE_ID));
    assert_eq!(b.hub.feed(SOURCE_ID).unwrap().page_config().1["stopped"], true);
    r.w.with_flow(|flow, host| flow.add_stream(host, SOURCE_ID));
    r.until("it streams with nobody at the page", |r| streams_from(r, SOURCE_ID));

    r.w.stop_all_streams();
    r.until("all are stopped", |r| r.streaming().is_empty());
    r.pump();
    reconnect(&r, &b, SOURCE_ID, "Chrome on Android");
    assert!(r.streaming().is_empty());
}

/// A browser streams by itself to Telescope's camera.
fn alone(name: &str) -> (Rig, Browsers) {
    let (r, b) = window(name);
    pick(&r, SOURCE_ID);
    arrive(&r, &b, SOURCE_ID, "Chrome on Android");
    r.until("the browser streams", |r| streams_from(r, SOURCE_ID));
    r.pump();
    (r, b)
}

#[test]
fn a_browser_whose_stream_ended_with_an_error_goes_live_when_it_connects_again() {
    let (r, b) = alone("browser-ended-by-itself");
    r.worker(0).says("idle", "Not streaming");
    r.until("the stream is gone", |r| r.streaming().is_empty());
    r.pump();
    reconnect(&r, &b, SOURCE_ID, "Chrome on Android");
    r.until("it streams again", |r| streams_from(r, SOURCE_ID));
}

#[test]
fn a_browser_whose_restart_failed_goes_live_when_it_connects_again() {
    let (r, b) = alone("browser-restart-failed");
    *r.cameras.fails.lock().unwrap() = Some(("modprobe failed".into(), String::new()));
    r.cameras.gone.store(true, Ordering::SeqCst);
    r.w.restart_canvas("panel", RequestId(1), true);
    r.until("the restart came to nothing", |r| r.streaming().is_empty());
    r.pump();
    *r.cameras.fails.lock().unwrap() = None;
    r.cameras.gone.store(false, Ordering::SeqCst);
    reconnect(&r, &b, SOURCE_ID, "Chrome on Android");
    r.until("it streams again", |r| streams_from(r, SOURCE_ID));
}

#[test]
fn a_browser_that_was_away_for_hours_goes_live_when_it_connects_again() {
    let (r, b) = alone("browser-away-for-hours");
    let feed = b.hub.feed(SOURCE_ID).unwrap();
    feed.disconnect(feed.generation());
    r.worker(0).says("reconnecting", "Stream dropped - reconnecting");
    r.pump();
    r.skip(3 * 3_600_000);
    assert!(!feed.stopped());
    arrive(&r, &b, SOURCE_ID, "Chrome on Android");
    r.until("it streams", |r| streams_from(r, SOURCE_ID));
    assert!(feed.page_config().1.get("stopped").is_none());
}

#[test]
fn a_plugin_that_goes_away_stops_no_browser_for_the_next_time() {
    let (r, b) = alone("browser-plugin-off");
    r.w.remove_plugin_source(SOURCE_ID);
    r.until("its stream is gone", |r| r.streaming().is_empty());
    assert!(!b.hub.feed(SOURCE_ID).unwrap().stopped());
}

#[test]
fn quitting_stops_no_browser_for_the_next_time() {
    let (r, b) = alone("browser-quit");
    r.w.stop_streams_for_quit();
    r.pump();
    assert!(!b.hub.feed(SOURCE_ID).unwrap().stopped());
}

#[test]
fn a_browser_stopped_before_quitting_stays_stopped() {
    let (r, b) = alone("browser-stop-and-quit");
    r.w.stop_all_streams();
    r.pump();
    r.w.stop_streams_for_quit();
    r.pump();
    assert!(b.hub.feed(SOURCE_ID).unwrap().stopped());
}

#[test]
fn a_browser_stopped_in_a_layout_comes_back_with_start() {
    let (r, b) = window("browser-stopped-in-layout");
    {
        let state = r.w.state.borrow();
        let mut grid = state.grid.borrow_mut();
        grid.show(None, Some("pixel"));
        grid.keep_in_picture(SOURCE_ID);
        grid.set_joined(true, true);
    }
    r.start();
    r.pump();
    arrive(&r, &b, SOURCE_ID, "Chrome on Android");
    r.until("both stream", |r| r.streaming().len() == 2);
    r.w.stop_all_streams();
    r.until("all are stopped", |r| r.streaming().is_empty());
    r.pump();
    reconnect(&r, &b, SOURCE_ID, "Chrome on Android");
    assert!(r.streaming().is_empty());
    r.start();
    r.until("both stream again", |r| r.streaming().len() == 2);
}

/// _Source: a source that writes down what's asked of it.
#[derive(Default)]
struct Offered {
    opened: AtomicU32,
    state_asked: AtomicU32,
    sent: Mutex<Vec<Value>>,
}

struct Control(Arc<Offered>);

impl ControlClient for Control {
    fn send(&self, body: &Value) -> Result<(), String> {
        self.0.sent.lock().unwrap().push(body.clone());
        Ok(())
    }
    fn state(&self) -> Result<Value, String> {
        self.0.state_asked.fetch_add(1, Ordering::SeqCst);
        Err("no state".into())
    }
    fn has_audio(&self) -> bool {
        false
    }
}

struct NoPackets;

impl FeedStopper for NoPackets {
    fn stop(&self) {}
}

impl VideoFeed for NoPackets {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        Err(FeedEnd::Stopped)
    }
    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(NoPackets)
    }
}

struct Source(Arc<Offered>);

impl StreamSource for Source {
    fn id(&self) -> String {
        SOURCE_ID.into()
    }
    fn name(&self) -> String {
        "Browser camera".into()
    }
    fn url(&self) -> String {
        "browser:".into()
    }
    fn prepare(&self, _interactive: bool) -> bool {
        true
    }
    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.0.opened.fetch_add(1, Ordering::SeqCst);
        Ok((Codec::H264, Box::new(NoPackets)))
    }
    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        Some(Box::new(Control(self.0.clone())))
    }
    fn fps(&self) -> u32 {
        24
    }
}

#[test]
fn start_streams_from_the_source_without_waking_a_phone() {
    let r = Rig::with("source-start", |link, heard| {
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(Picker(link.clone()))]
    });
    let offered = Arc::new(Offered::default());
    r.w.add_plugin_source(Arc::new(Source(offered.clone())));
    let did = |r: &Rig, what: &str| r.link.log.lock().unwrap().iter().any(|l| l.starts_with(what));
    r.pick(SOURCE_ID);
    r.start();

    assert!(!did(&r, "wake"));
    let worker = r.worker(0);
    assert!((worker.opener.lock().unwrap())(&Default::default()).is_ok());
    assert_eq!(offered.opened.load(Ordering::SeqCst), 1, "it reads from the source");
    assert_eq!((worker.fps, worker.width), (24, None));

    // Its control client is what the plugins' controls go to
    assert!(r.did_hear("panel start browser"));
    assert!(r.heard().iter().any(|l| l.starts_with("panel url browser: ")));
    let body = json!({"action": "torch", "value": 1});
    r.w.state.borrow_mut().call(0, |_, host| telescope_core::host::HostStreams::phone_control(host, None, &body));
    r.w.process();
    r.until("the control reaches the source", |_| !offered.sent.lock().unwrap().is_empty());
    assert_eq!(*offered.sent.lock().unwrap(), [body]);

    std::thread::sleep(Duration::from_millis(50));
    r.pump();
    assert_eq!(offered.state_asked.load(Ordering::SeqCst), 0, "no phone state to fetch");
    worker.says("reconnecting", "Stream dropped - reconnecting");
    r.pump();
    assert_eq!(offered.state_asked.load(Ordering::SeqCst), 0, "nowhere else to look for it");
    assert!(!did(&r, "recovery_check"));

    r.stop(None);
    r.pump();
    assert!(!did(&r, "stop "), "no phone to stop");
    assert!(r.streaming().is_empty());
}

/// "Firefox on Android" as the page says it.
fn on(device: &str) -> telescope_link::browser::feed::Device {
    let (browser, system) = device.split_once(" on ").unwrap_or((device, ""));
    telescope_link::browser::feed::Device { browser: browser.into(), system: system.into(), model: String::new() }
}
