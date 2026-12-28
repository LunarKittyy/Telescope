//! The Browser camera plugin's part: a host that keeps its own list of streams and a
//! stand-in server, as the Python tests' _Host and _Server.

use super::*;
use crate::browser::feed::Sent;
use std::collections::HashMap;
use std::sync::atomic::AtomicU32;
use telescope_core::testing::scratch_dir;

#[derive(Default)]
struct TestHost {
    sources: HashMap<String, Arc<dyn StreamSource>>,
    issues: HashMap<String, Issue>,
    starts: Vec<String>,
    /// Ids, in start order.
    streams: Vec<String>,
    starting: bool,
    saves: u32,
    /// Ids with settings saved.
    settings: Vec<String>,
    /// Ids the settings name elsewhere, like in a layout.
    named: Vec<String>,
    forgotten: Vec<String>,
    /// stop_stream calls, waiting tiles included.
    stopped: Vec<String>,
    outputs: Vec<(String, u32)>,
    card: Value,
    events: Vec<Event>,
    copied: String,
    posted: Arc<Mutex<Vec<(String, Value)>>>,
    /// Timers asked for, by token.
    timers: Vec<String>,
}

impl BrowserHost for TestHost {
    fn add_stream_source(&mut self, source: Arc<dyn StreamSource>) {
        self.sources.insert(source.id(), source);
    }
    fn remove_stream_source(&mut self, source_id: &str) {
        self.sources.remove(source_id);
        self.streams.retain(|s| s != source_id);
    }
    fn stream_source(&mut self, source_id: &str) {
        self.starts.push(source_id.into());
        self.streams.push(source_id.into());
    }
    fn stop_stream(&mut self, source_id: &str) {
        self.stopped.push(source_id.into());
        self.streams.retain(|s| s != source_id);
    }
    fn stream_output(&self, source_id: &str) -> String {
        self.streams.iter().position(|s| s == source_id).map_or(String::new(), |i| format!("Camera {}", i + 1))
    }
    fn stream_count(&self) -> u32 {
        self.streams.len() as u32
    }
    fn focused_source_id(&self) -> Option<String> {
        Some(SOURCE_ID.into())
    }
    fn has_device_settings(&self, source_id: &str) -> bool {
        self.settings.iter().any(|s| s == source_id)
    }
    fn saved_source_ids(&self, prefix: &str) -> Vec<String> {
        self.settings.iter().chain(&self.named).filter(|s| s.starts_with(prefix)).cloned().collect()
    }
    fn forget_device_settings(&mut self, source_id: &str) {
        self.forgotten.push(source_id.into());
        self.settings.retain(|s| s != source_id);
    }
    fn show_issue(&mut self, key: &str, issue: Issue, _until: Until) {
        self.issues.insert(key.into(), issue);
    }
    fn clear_issue(&mut self, key: &str) {
        self.issues.remove(key);
    }
    fn is_streaming_from(&self, source_id: &str) -> bool {
        self.streams.iter().any(|s| s == source_id)
    }
    fn is_starting(&self) -> bool {
        self.starting
    }
    fn set_fps(&mut self, source_id: &str, fps: u32) {
        self.outputs.push((source_id.into(), fps));
    }
    fn schedule_save(&mut self) {
        self.saves += 1;
    }
    fn cancel_scheduled(&mut self, token: &str) {
        self.timers.retain(|t| t != token);
    }
    fn set_card(&mut self, props: &Value) {
        self.card = props.clone();
    }
    fn emit(&mut self, event: Event) {
        self.events.push(event);
    }
    fn schedule(&mut self, _after_ms: u64, token: &str) {
        self.timers.push(token.into());
    }
    fn copy_text(&mut self, text: &str) {
        self.copied = text.into();
    }
}

struct TestPoster(Arc<Mutex<Vec<(String, Value)>>>);

impl Poster for TestPoster {
    fn post(&self, token: &str, data: Value) {
        self.0.lock().unwrap().push((token.into(), data));
    }
}

/// What the stand-in server went through.
#[derive(Default)]
struct ServerLog {
    started: AtomicBool,
    stopped: AtomicBool,
    cameras: Mutex<Vec<Camera>>,
    names: Mutex<Vec<String>>,
    reclaimed: AtomicU32,
    addresses: Mutex<Vec<String>>,
    /// What stats() says from now on, for a server that's been up a while.
    aged: Mutex<Option<Arc<ServerStats>>>,
}

impl ServerLog {
    fn token(&self, id: &str) -> Option<String> {
        self.cameras.lock().unwrap().iter().find(|c| c.id == id).map(|c| c.token.clone())
    }
}

struct FakeServer {
    log: Arc<ServerLog>,
    stats: Arc<ServerStats>,
}

impl Serving for FakeServer {
    fn start(&self) -> Result<(), String> {
        self.log.started.store(true, Ordering::SeqCst);
        Ok(())
    }
    fn stop(&self) {
        self.log.stopped.store(true, Ordering::SeqCst);
    }
    fn port(&self) -> u16 {
        self.stats.port
    }
    fn set_cameras(&self, cameras: Vec<Camera>) {
        *self.log.cameras.lock().unwrap() = cameras;
    }
    fn set_names(&self, names: &[String]) {
        *self.log.names.lock().unwrap() = names.to_vec();
    }
    fn set_addresses(&self, addresses: &[String]) {
        *self.log.addresses.lock().unwrap() = addresses.to_vec();
    }
    fn reclaim_port(&self) -> bool {
        self.log.reclaimed.fetch_add(1, Ordering::SeqCst);
        false
    }
    fn stats(&self) -> Option<Arc<ServerStats>> {
        Some(self.log.aged.lock().unwrap().clone().unwrap_or_else(|| self.stats.clone()))
    }
}

/// Names the test sets.
#[derive(Clone, Default)]
struct FakeNames {
    local: Arc<Mutex<Option<String>>>,
    tailscale: Arc<Mutex<Option<String>>>,
    taken: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
}

impl Names for FakeNames {
    fn start(&mut self, _changed: Arc<dyn Fn() + Send + Sync>) {
        self.running.store(true, Ordering::SeqCst);
    }
    fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
    fn local(&self) -> Option<String> {
        self.local.lock().unwrap().clone()
    }
    fn taken(&self) -> bool {
        self.taken.load(Ordering::SeqCst)
    }
    fn tailscale(&self) -> Option<String> {
        self.tailscale.lock().unwrap().clone()
    }
    fn refresh(&mut self, _addresses: &[String]) {}
    fn status(&self) -> &'static str {
        "answered by Telescope"
    }
}

/// Every server the plugin made, newest last, with the stats each one hands out.
type Servers = Arc<Mutex<Vec<(Arc<ServerLog>, Arc<ServerStats>)>>>;

fn fake_servers(stats: impl Fn() -> ServerStats + Send + 'static) -> (ServerMaker, Servers) {
    let made: Servers = Arc::default();
    let all = made.clone();
    let maker: ServerMaker = Box::new(move |_hub, _on_change| {
        let log = Arc::new(ServerLog::default());
        let stats = Arc::new(stats());
        all.lock().unwrap().push((log.clone(), stats.clone()));
        Ok(Box::new(FakeServer { log, stats }) as Box<dyn Serving>)
    });
    (maker, made)
}

fn plain_stats() -> ServerStats {
    ServerStats::new(7481, 7481, false, "Browser camera")
}

struct Rig {
    plugin: BrowserCameraPlugin,
    host: TestHost,
    servers: Servers,
}

impl Rig {
    fn new() -> Rig {
        Rig::with(plain_stats)
    }

    fn with(stats: impl Fn() -> ServerStats + Send + 'static) -> Rig {
        Rig::built(stats, |plugin| plugin)
    }

    fn built(stats: impl Fn() -> ServerStats + Send + 'static, build: impl FnOnce(BrowserCameraPlugin) -> BrowserCameraPlugin) -> Rig {
        Rig::on(&["192.168.1.20", "100.64.0.3"], stats, build)
    }

    /// With this computer's addresses as given.
    fn on(addresses: &'static [&'static str], stats: impl Fn() -> ServerStats + Send + 'static, build: impl FnOnce(BrowserCameraPlugin) -> BrowserCameraPlugin) -> Rig {
        Rig::of(move || addresses.iter().map(|a| a.to_string()).collect(), stats, build)
    }

    fn of(addresses: impl Fn() -> Vec<String> + Send + 'static, stats: impl Fn() -> ServerStats + Send + 'static,
          build: impl FnOnce(BrowserCameraPlugin) -> BrowserCameraPlugin) -> Rig {
        let (maker, servers) = fake_servers(stats);
        let mut plugin = build(BrowserCameraPlugin::new(maker, addresses));
        let mut host = TestHost::default();
        let poster: Arc<dyn Poster> = Arc::new(TestPoster(host.posted.clone()));
        plugin.setup_on(&mut host, Some(poster));
        Rig { plugin, host, servers }
    }

    fn server(&self) -> Arc<ServerLog> {
        self.servers.lock().unwrap().last().unwrap().0.clone()
    }

    fn stats(&self) -> Arc<ServerStats> {
        self.servers.lock().unwrap().last().unwrap().1.clone()
    }

    fn running(&self) -> bool {
        self.servers.lock().unwrap().last().is_some_and(|(log, _)| !log.stopped.load(Ordering::SeqCst))
    }

    /// What the sources posted reaches the plugin, as the host would deliver it.
    fn pump(&mut self) {
        let posted: Vec<(String, Value)> = std::mem::take(&mut *self.host.posted.lock().unwrap());
        for (token, data) in posted {
            self.plugin.hear(&mut self.host, &Event::Posted { owner: NAME.into(), token, data });
        }
    }

    fn select(&mut self, sid: &str) {
        self.plugin.hear(&mut self.host, &Event::SourceSelected { source_id: sid.into() });
    }

    /// Somebody stops its stream.
    fn stop(&mut self, id: &str) {
        self.source(id).stopped_by_hand();
        self.host.stop_stream(id);
        self.changed();
    }

    fn changed(&mut self) {
        let count = self.host.streams.len() as u32;
        self.plugin.hear(&mut self.host, &Event::StreamsChanged { count });
    }

    /// A browser connects with this camera's link (and says what it runs on), as the server's thread would report it.
    fn arrive(&mut self, id: &str, device: &str) -> (Arc<BrowserFeed>, u64) {
        let feed = self.plugin.hub.join(id).unwrap();
        let gen = feed.connect();
        if !device.is_empty() {
            feed.note_hello(gen, on(device), "");
        }
        self.plugin.on_server_changed(&mut self.host);
        (feed, gen)
    }

    /// One more camera, as Add a source makes it.
    fn add(&mut self) -> String {
        self.plugin.hear(&mut self.host, &Event::SourceKindStepOpened { kind: SOURCE_ID.into() });
        match self.host.events.iter().rev().find(|e| matches!(e, Event::SourceAdded { .. })) {
            Some(Event::SourceAdded { source_id }) => source_id.clone(),
            _ => panic!("no camera added"),
        }
    }

    fn forget(&mut self, id: &str) {
        self.plugin.hear(&mut self.host, &Event::ForgetSourceRequested { source_id: id.into() });
    }

    /// The row Add a source would show now.
    fn offer(&self) -> SourceKindOffer {
        self.host.events.iter().rev().find_map(|e| match e {
            Event::SourceKindOffered { offer } => Some(offer.clone()),
            _ => None,
        }).unwrap()
    }

    fn source(&self, id: &str) -> Arc<dyn StreamSource> {
        self.host.sources[id].clone()
    }

    fn card(&mut self) -> Value {
        self.plugin.props(&self.host)
    }
}

fn camera(feed: &BrowserFeed) -> Value {
    feed.page_config().1["camera"].clone()
}

#[test]
fn a_camera_that_is_simply_slow_is_not_falling_behind() {
    let sent = |fps, limit: &str| Sent { width: Some(1280), height: Some(720), fps, limit: limit.into() };
    assert!(camera_limited(&sent(Some(20), ""), 19.5));
    assert!(!camera_limited(&sent(Some(30), ""), 20.0), "the page sends 30 and 20 arrive");
    assert!(!camera_limited(&sent(Some(20), "cpu"), 20.0), "the device can't keep up");
    assert!(!camera_limited(&sent(Some(20), "bandwidth"), 20.0));
    assert!(!camera_limited(&sent(None, ""), 20.0), "the page hasn't said yet");
}

#[test]
fn the_first_camera_is_a_picker_entry_that_waits_for_a_browser() {
    let mut r = Rig::new();
    let source = r.source(SOURCE_ID);
    assert!(source.name() == "Browser camera" && source.redirect().is_none() && source.about().added);
    r.select(SOURCE_ID);
    assert!(!source.prepare(false)); // nothing to stream yet: the first device to connect starts
    r.pump();
    assert_eq!(r.host.issues["start"].title, "Waiting for a browser");
    r.arrive(SOURCE_ID, "Chrome on Android");
    assert_eq!(r.host.starts, [SOURCE_ID]); // like opening the app on a phone
    assert!(!r.host.issues.contains_key("start") && !source.waiting() && r.host.stopped.is_empty());
    assert!(source.prepare(false), "with a device there it just starts");
}

#[test]
fn picking_it_runs_the_server_and_shows_the_code() {
    let mut r = Rig::new();
    assert_eq!(r.card()["shown"], false);
    r.select(SOURCE_ID);
    let server = r.server();
    assert!(server.started.load(Ordering::SeqCst));
    let token = server.token(SOURCE_ID).unwrap();
    assert_eq!(token.len(), 32);
    let card = r.card();
    assert_eq!(card["shown"], true);
    assert_eq!(card["url"], format!("https://192.168.1.20:7481/#{token}"));
    assert_eq!((card["link-short"].clone(), card["ip-short"].clone()), (json!("192.168.1.20:7481"), json!("192.168.1.20:7481")));
    assert!(card["qr-size"].as_u64().unwrap() > 0);
    assert_eq!(card["show-addresses"], true); // two addresses to choose from
    assert_eq!(card["away-short"], "");

    r.plugin.new_link(&mut r.host);
    let renewed = server.token(SOURCE_ID).unwrap();
    assert_ne!(renewed, token);
    assert!(r.card()["url"].as_str().unwrap().ends_with(&format!("#{renewed}")));

    r.select("some-phone"); // nothing has used a link, so nothing listens once it isn't picked
    assert!(server.stopped.load(Ordering::SeqCst) && r.card()["shown"] == false);
}

#[test]
fn a_used_link_keeps_the_server_up_and_starts_it_with_telescope() {
    let file = scratch_dir("browser-used-link").join("links.json");
    let mut r = Rig::built(plain_stats, |p| p.with_links(file.clone()));
    r.plugin.ready(&mut r.host);
    assert!(r.servers.lock().unwrap().is_empty(), "no link used: nothing listens");
    r.select(SOURCE_ID);
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    let token = r.server().token(SOURCE_ID).unwrap();
    r.select("some-phone");
    feed.disconnect(gen);
    r.host.streams.clear();
    r.changed();
    assert!(r.running(), "the page on that device is waiting for it");

    let mut next = Rig::built(plain_stats, |p| p.with_links(file));
    next.plugin.set_config(&r.plugin.get_config()).unwrap();
    next.plugin.ready(&mut next.host);
    assert!(next.running());
    assert_eq!(next.server().token(SOURCE_ID), Some(token), "the bookmark still works");
    next.arrive(SOURCE_ID, "");
    assert_eq!(next.host.starts, [SOURCE_ID]);
    next.plugin.shutdown_on(&mut next.host);
    assert!(!next.running() && next.host.timers.iter().all(|t| t != TIMER_WATCH));
}

#[test]
fn each_camera_streams_to_a_virtual_camera_of_its_own() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let (pixel, _) = r.arrive(SOURCE_ID, "Chrome on Android");
    let second = r.add();
    assert_eq!(r.source(&second).name(), "Browser camera 2");
    r.changed();
    assert_eq!(camera(&pixel), "Camera 1");
    let (iphone, _) = r.arrive(&second, "Safari on iPhone");
    assert_eq!(r.host.starts, [SOURCE_ID.to_string(), second.clone()]);
    r.changed();
    assert_eq!(camera(&iphone), "Camera 2");
    r.select(SOURCE_ID);
    let card = r.card();
    assert_eq!(card["list-text"], "Chrome on Android: Camera 1\nSafari on iPhone: Camera 2");
    assert_eq!(card["show-list"], true);
    let server = r.server();
    assert_ne!(server.token(SOURCE_ID), server.token(&second));
}

#[test]
fn a_stopped_camera_stays_stopped_when_its_page_connects_again() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    r.changed();
    r.stop(SOURCE_ID); // the x on its tile
    assert_eq!(r.host.starts, [SOURCE_ID]);
    assert!(r.source(SOURCE_ID).prepare(true), "Start streams it again");
    assert_eq!(feed.page_config().1["stopped"], true);

    feed.disconnect(gen);
    r.plugin.on_server_changed(&mut r.host);
    assert!(r.host.sources.contains_key(SOURCE_ID), "the camera stays in the picker");
    r.arrive(SOURCE_ID, "");
    r.changed();
    assert_eq!(r.host.starts, [SOURCE_ID]);
    assert_eq!(feed.page_config().1["stopped"], true);

    assert!(r.source(SOURCE_ID).prepare(true), "Start needs nobody at the page");
    r.host.streams.push(SOURCE_ID.into());
    r.changed();
    assert!(feed.page_config().1.get("stopped").is_none());
}

#[test]
fn a_stopped_camera_goes_live_with_start_on_its_page() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    r.arrive(SOURCE_ID, "");
    r.changed();
    r.stop(SOURCE_ID);
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    assert_eq!(r.host.starts, [SOURCE_ID]);
    feed.note_tapped(gen);
    r.plugin.on_server_changed(&mut r.host);
    assert_eq!(r.host.starts, [SOURCE_ID, SOURCE_ID]);
}

#[test]
fn a_stopped_camera_stays_stopped_when_telescope_is_opened_again() {
    let mut r = Rig::new();
    let second = r.add();
    r.select(SOURCE_ID);
    r.arrive(SOURCE_ID, "");
    r.changed();
    r.arrive(&second, "");
    r.changed();
    assert_eq!(r.host.starts, [SOURCE_ID.to_string(), second.clone()]);
    r.stop(SOURCE_ID);
    let saved = r.plugin.config();

    let mut r = Rig::built(plain_stats, |mut plugin| {
        plugin.set_config(&saved).unwrap();
        plugin
    });
    r.select(SOURCE_ID);
    r.arrive(&second, "");
    assert_eq!(r.host.starts, std::slice::from_ref(&second), "one that was live goes live again");
    r.changed();
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    assert_eq!(r.host.starts, std::slice::from_ref(&second));
    assert_eq!(feed.page_config().1["stopped"], true);
    feed.note_tapped(gen);
    r.plugin.on_server_changed(&mut r.host);
    assert_eq!(r.host.starts, [second, SOURCE_ID.to_string()]);
    assert!(r.plugin.config().get("stopped").is_none(), "a start is remembered too");
}

#[test]
fn a_start_while_the_page_is_away_ends_the_stop() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    r.changed();
    r.stop(SOURCE_ID);
    feed.disconnect(gen);
    r.plugin.on_server_changed(&mut r.host);
    assert!(!r.source(SOURCE_ID).prepare(true));
    r.pump();
    r.arrive(SOURCE_ID, "");
    assert_eq!(r.host.starts, [SOURCE_ID, SOURCE_ID]);
}

#[test]
fn a_new_link_isnt_held_up_by_the_stop_of_the_old_one() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    r.arrive(SOURCE_ID, "");
    r.changed();
    r.plugin.new_link(&mut r.host);
    r.changed();
    r.arrive(SOURCE_ID, "");
    assert_eq!(r.host.starts, [SOURCE_ID, SOURCE_ID]);
}

#[test]
fn a_streaming_camera_whose_device_drops_stays_until_it_comes_back() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    r.changed();
    feed.disconnect(gen);
    r.plugin.on_server_changed(&mut r.host);
    assert!(r.source(SOURCE_ID).prepare(true), "a restart keeps waiting on the same stream");
    r.arrive(SOURCE_ID, "");
    assert_eq!(r.host.starts, [SOURCE_ID]); // still streaming: nothing to start
}

#[test]
fn a_new_link_ends_that_cameras_stream_and_no_other() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    r.arrive(SOURCE_ID, "");
    let second = r.add();
    let (feed, _) = r.arrive(&second, "");
    r.changed();
    let server = r.server();
    let (first, old) = (server.token(SOURCE_ID), server.token(&second));
    r.select(&second);
    r.plugin.new_link(&mut r.host);
    assert_eq!(r.host.streams, [SOURCE_ID]);
    assert!(!feed.connected() && r.host.stopped == [second.clone()]);
    assert_eq!(server.token(SOURCE_ID), first);
    assert_ne!(server.token(&second), old);
    assert_eq!(r.host.starts.len(), 2, "nothing starts in the place of the one that was stopped");
}

#[test]
fn add_a_source_picks_an_unused_camera_before_making_another() {
    let mut r = Rig::new();
    let offer = r.offer();
    assert_eq!((offer.source.as_str(), offer.instant, offer.sources.len()), (SOURCE_ID, false, 0));
    r.select(SOURCE_ID);
    r.arrive(SOURCE_ID, "");
    let offer = r.offer();
    assert_eq!((offer.source.as_str(), offer.instant), ("", true), "the first one is somebody's now");

    let second = r.add();
    assert!(second.starts_with(BROWSER_PREFIX) && r.host.sources.contains_key(&second) && r.host.saves > 0);
    let offer = r.offer();
    assert_eq!((offer.source.as_str(), offer.instant), (second.as_str(), false));
    assert_eq!(offer.sources.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), [second.as_str()]);
    assert!(r.server().token(&second).is_some(), "its link works at once");

    r.plugin.ui(&mut r.host, "copy", &[]);
    r.select(&second);
    r.plugin.ui(&mut r.host, "copy", &[]); // taken to another device
    assert!(r.offer().instant);
    let third = r.add();
    assert_eq!(r.source(&third).name(), "Browser camera 3");
}

#[test]
fn removing_a_camera_ends_its_link_at_once() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let second = r.add();
    let (feed, _) = r.arrive(&second, "");
    r.changed();
    r.host.settings.push(second.clone());
    let server = r.server();
    r.forget(&second);
    assert!(!feed.connected() && r.host.streams.is_empty() && !r.host.sources.contains_key(&second));
    assert_eq!((server.token(&second), r.host.forgotten.clone()), (None, vec![second.clone()]));
    assert!(r.offer().sources.is_empty() && r.plugin.hub.feed(&second).is_none());
    assert_eq!(r.plugin.get_config()["cameras"], json!([]));
}

/// A links file in a folder of its own, and what stops it being replaced (its temporary name taken by a folder).
fn stuck_links(test: &str) -> (PathBuf, PathBuf) {
    let folder = scratch_dir(test);
    (folder.join(LINKS_FILE), folder.join(format!("{LINKS_FILE}.tmp")))
}

#[test]
fn a_new_link_that_cant_be_saved_is_said_and_the_old_one_is_gone_from_the_file() {
    let (path, block) = stuck_links("browser-stuck-new");
    let file = path.clone();
    let mut r = Rig::built(plain_stats, |p| p.with_links(file));
    r.select(SOURCE_ID);
    let old = r.server().token(SOURCE_ID).unwrap();
    std::fs::create_dir(&block).unwrap();
    r.plugin.new_link(&mut r.host);
    assert!(r.host.issues[ISSUE_LINKS].text.contains("until Telescope closes"), "{}", r.host.issues[ISSUE_LINKS].text);
    assert_ne!(r.server().token(SOURCE_ID).unwrap(), old);
    assert!(!std::fs::read_to_string(&path).unwrap_or_default().contains(&old));
    std::fs::remove_dir(&block).unwrap();
    r.plugin.hear(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: TIMER_WATCH.into() });
    assert!(!r.host.issues.contains_key(ISSUE_LINKS), "saved since");
}

#[test]
fn the_server_doesnt_start_while_an_ended_link_cant_be_saved() {
    let (path, block) = stuck_links("browser-stuck-start");
    std::fs::create_dir(&block).unwrap();
    let mut r = Rig::built(plain_stats, |p| p.with_links(path));
    r.select(SOURCE_ID);
    assert!(r.running() && !r.host.issues.contains_key(ISSUE_LINKS), "nothing was ended: a folder that can't be written is no reason");
    r.plugin.new_link(&mut r.host);
    r.select("some-phone");
    assert!(!r.running());
    r.select(SOURCE_ID);
    assert!(!r.running() && r.card()["url"] == "" && r.card()["status-text"].as_str().unwrap().contains("saved"));
    std::fs::remove_dir(&block).unwrap();
    r.select("some-phone");
    r.select(SOURCE_ID);
    assert!(r.running() && !r.host.issues.contains_key(ISSUE_LINKS));
}

#[test]
fn every_remembered_browser_with_settings_becomes_a_camera_and_stays_one() {
    let mut r = Rig::new();
    let now = unix_now();
    let known: Map<String, Value> = (0..MAX_CAMERAS + 3).map(|i| (format!("browser-{i:08}"), json!({"name": "Chrome", "seen": now}))).collect();
    r.host.settings = known.keys().map(|bid| format!("{BROWSER_PREFIX}{bid}")).collect();
    r.plugin.set_config(&json!({"known": known})).unwrap();
    r.plugin.ready(&mut r.host);
    assert!(r.host.forgotten.is_empty(), "{:?}", r.host.forgotten);
    let mut next = Rig::new();
    next.plugin.set_config(&r.plugin.get_config()).unwrap();
    assert_eq!(next.plugin.cameras.len(), 1 + MAX_CAMERAS + 3);
}

#[test]
fn removing_the_first_camera_ends_its_link_and_settings_and_keeps_it_to_add_again() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    feed.disconnect(gen);
    let server = r.server();
    let old = server.token(SOURCE_ID);
    r.select("some-phone");
    assert!(r.running());
    r.forget(SOURCE_ID);
    assert_ne!(server.token(SOURCE_ID), old);
    assert!(!r.running(), "nothing is bookmarked any more");
    assert!(r.host.sources.contains_key(SOURCE_ID) && r.host.forgotten == [SOURCE_ID]);
    assert_eq!(r.offer().source, SOURCE_ID);
}

#[test]
fn cameras_and_their_names_are_saved_and_come_back() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    r.arrive(SOURCE_ID, "");
    let second = r.add();
    let saved = r.plugin.get_config();
    assert_eq!(saved["cameras"], json!([{"id": second, "number": 2}]));
    let mut next = Rig::new();
    next.plugin.set_config(&saved).unwrap();
    next.plugin.ready(&mut next.host);
    assert_eq!(next.source(&second).name(), "Browser camera 2");
    assert!(!format!("{saved}").contains(&r.server().token(&second).unwrap()), "the link isn't in the settings file");
}

#[test]
fn an_earlier_versions_remembered_browsers_become_cameras() {
    let mut r = Rig::new();
    let now = unix_now();
    r.plugin.set_config(&json!({"known": {
        "pixel-aaaaaaaa": {"name": "Chrome on Android", "seen": now},
        "guest-cccccccc": {"name": "Safari on iPhone", "seen": now},
        "older-dddddddd": {"name": "Firefox on Linux", "seen": now - (REMEMBER_DAYS + 1.0) * 86400.0},
    }})).unwrap();
    r.host.settings = vec!["browser:pixel-aaaaaaaa".into(), "browser:older-dddddddd".into()];
    r.plugin.ready(&mut r.host);
    assert_eq!(r.source("browser:pixel-aaaaaaaa").name(), "Chrome on Android");
    assert_eq!(r.plugin.cameras.len(), 2, "one with nothing changed and one long gone leave nothing");
    assert!(r.host.forgotten.contains(&"browser:older-dddddddd".to_string()));
    let saved = r.plugin.get_config();
    assert_eq!(saved["cameras"], json!([{"id": "browser:pixel-aaaaaaaa", "name": "Chrome on Android"}]));
    assert_eq!(saved.get("known"), None);
    assert_eq!(r.offer().source, SOURCE_ID, "Add a source doesn't hand out an adopted one");
}

#[test]
fn a_browser_an_earlier_version_had_in_a_layout_is_still_there_to_connect() {
    let now = unix_now();
    // One the earlier version still remembered, one it had forgotten because nothing was changed for it, and what isn't an id
    let named = ["browser:tablet-aaaaaaaa", "browser:laptop-bbbbbbbb", "browser:/audio"].map(String::from).to_vec();
    let mut r = Rig::new();
    r.plugin.set_config(&json!({"size": "720p", "known": {"tablet-aaaaaaaa": {"name": "Safari on iPad", "seen": now}}})).unwrap();
    r.host.named = named.clone();
    r.plugin.ready(&mut r.host);
    assert_eq!(r.source("browser:tablet-aaaaaaaa").name(), "Safari on iPad");
    assert_eq!(r.source("browser:laptop-bbbbbbbb").name(), "Browser camera 2");
    assert_eq!(r.plugin.cameras.len(), 3);
    // Only a version from before the list is caught up on: a camera removed later stays removed, even with a layout naming it
    let mut next = Rig::new();
    next.plugin.set_config(&json!({"cameras": []})).unwrap();
    next.host.named = named;
    next.plugin.ready(&mut next.host);
    assert_eq!(next.plugin.cameras.len(), 1);
}

#[test]
fn no_room_means_no_feed() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let second = r.add();
    r.host.streams = (1..9).map(|n| format!("phone-{n}")).collect();
    r.changed();
    assert!(r.plugin.hub.join(SOURCE_ID).is_some()); // the last of nine
    assert!(r.plugin.hub.join(&second).is_none());
}

#[test]
fn the_server_stays_up_while_a_camera_streams_behind_another() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let server = r.server();
    r.arrive(SOURCE_ID, "");
    r.select("some-phone"); // the panels moved to a phone's tile
    r.changed();
    assert!(!server.stopped.load(Ordering::SeqCst) && r.card()["shown"] == false);
}

#[test]
fn picking_a_phone_while_browser_camera_waits_alone_ends_the_wait() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let source = r.source(SOURCE_ID);
    assert!(!source.prepare(true)); // Start with nothing else streaming: the banner says it waits
    r.pump();
    assert!(source.waiting() && r.host.issues.contains_key("start"));
    let server = r.server();

    r.select("some-phone"); // picked back before a browser came: Start is for the phone now
    assert!(!source.waiting() && !r.host.issues.contains_key("start"));
    assert!(server.stopped.load(Ordering::SeqCst) && r.host.stopped == [SOURCE_ID]);
}

#[test]
fn adding_a_camera_next_to_a_phone_shows_the_code_until_its_device_joins() {
    let mut r = Rig::new();
    r.host.streams.push("some-phone".into());
    r.select(SOURCE_ID); // + put the panels on it: its own page, with the code
    let source = r.source(SOURCE_ID);
    assert!(!source.prepare(true));
    r.pump();
    let server = r.server();
    assert!(server.started.load(Ordering::SeqCst) && r.card()["shown"] == true && r.card()["qr-size"].as_u64() > Some(0));
    r.select("some-phone"); // the phone's tile clicked: its settings, without the code
    r.changed();
    assert!(!server.stopped.load(Ordering::SeqCst) && r.card()["shown"] == false); // still waiting
    assert!(source.waiting() && !r.host.issues.contains_key("start")); // its tile says so, not a banner

    r.arrive(SOURCE_ID, "");
    assert!(r.host.starts == [SOURCE_ID] && r.card()["shown"] == false);
    assert!(!source.waiting() && r.host.stopped.is_empty(), "the waiting tile is the stream's now");
}

#[test]
fn another_cameras_device_leaves_a_waiting_tile_waiting() {
    let mut r = Rig::new();
    r.host.streams.push("some-phone".into());
    r.select(SOURCE_ID);
    let second = r.add();
    assert!(!r.source(&second).prepare(true));
    r.pump();
    r.arrive(SOURCE_ID, "");
    assert_eq!(r.host.starts, [SOURCE_ID]);
    assert!(r.source(&second).waiting());
}

#[test]
fn closing_the_waiting_tile_or_the_banner_hides_the_code() {
    let mut r = Rig::new();
    r.host.streams.push("some-phone".into());
    let source = r.source(SOURCE_ID);
    source.prepare(true);
    r.pump();
    source.cancel_wait(); // the tile's X
    r.pump();
    assert!(r.card()["shown"] == false && r.server().stopped.load(Ordering::SeqCst) && !source.waiting());

    // The banner goes through the plugin as the window runs it, with nothing else streaming
    let (maker, servers) = fake_servers(plain_stats);
    let mut plugin = BrowserCameraPlugin::new(maker, || vec!["192.168.1.20".into()]);
    let mut host = telescope_core::testing::FakeHost::new();
    plugin.setup(&mut host);
    let source = plugin.cameras[0].clone();
    let wait = |plugin: &mut BrowserCameraPlugin, host: &mut telescope_core::testing::FakeHost| {
        source.prepare(true);
        for (token, data) in host.take_posted() {
            plugin.on_event(host, &Event::Posted { owner: NAME.into(), token, data });
        }
    };
    let shown = |host: &telescope_core::testing::FakeHost| {
        let last = host.calls.iter().rfind(|c| c.starts_with("set_ui_props card ") && c.contains("\"shown\"")).unwrap();
        last.contains("\"shown\":true")
    };
    let last_stopped = |servers: &Servers| servers.lock().unwrap().last().unwrap().0.stopped.load(Ordering::SeqCst);

    wait(&mut plugin, &mut host);
    assert!(!last_stopped(&servers));
    let cancel = host.issues.iter().find(|(k, _)| k == "start").unwrap().1.actions[0].clone();
    assert_eq!(cancel.label, "Cancel");
    let IssueDoes::Plugin { id } = cancel.does else { panic!("{:?}", cancel.does) };
    plugin.on_issue_action(&mut host, "start", &id); // Cancel
    assert!(!shown(&host) && last_stopped(&servers) && !host.issues.iter().any(|(k, _)| k == "start"));

    wait(&mut plugin, &mut host);
    assert!(host.issues.iter().find(|(k, _)| k == "start").unwrap().1.tell_dismiss);
    plugin.on_issue_action(&mut host, "start", "dismiss"); // the banner's X
    assert!(!shown(&host) && last_stopped(&servers));
}

/// The Link row and the two under "Other links", as the card names them.
fn rows(card: &Value) -> [String; 3] {
    ["link-short", "ip-short", "away-short"].map(|k| card[k].as_str().unwrap().to_string())
}

#[test]
fn the_link_is_the_computers_name_and_the_address_only_where_that_fails() {
    let names = FakeNames::default();
    let shared = names.clone();
    let mut r = Rig::on(&["192.168.1.20"], plain_stats, |p| p.with_names(shared));
    r.select(SOURCE_ID);
    let token = r.server().token(SOURCE_ID).unwrap();
    assert_eq!(rows(&r.card()), ["192.168.1.20:7481", "", ""], "nothing to put under Other links");
    r.plugin.ui(&mut r.host, "copy", &[]);
    assert_eq!(r.host.copied, format!("https://192.168.1.20:7481/#{token}"));
    r.select("some-phone");
    assert!(r.running(), "a copied link may be bookmarked any moment");

    *names.local.lock().unwrap() = Some("studio.local".into());
    r.select(SOURCE_ID);
    let card = r.card();
    assert_eq!(rows(&card), ["studio.local:7481", "192.168.1.20:7481", ""]);
    assert!(card["url"].as_str().unwrap().starts_with("https://192.168.1.20:"), "the code keeps the address");
    r.plugin.ui(&mut r.host, "copy", &[]);
    assert_eq!(r.host.copied, format!("https://studio.local:7481/#{token}"));
    r.plugin.ui(&mut r.host, "copy-address", &[]);
    assert_eq!(r.host.copied, format!("https://192.168.1.20:7481/#{token}"));

    names.taken.store(true, Ordering::SeqCst);
    let card = r.card();
    assert_eq!(rows(&card), ["192.168.1.20:7481", "", ""]);
    assert!(card["link-problem"].as_str().unwrap().contains("renamed"));
    r.plugin.ui(&mut r.host, "copy", &[]);
    assert_eq!(r.host.copied, format!("https://192.168.1.20:7481/#{token}"));
}

#[test]
fn a_tailscale_name_is_under_other_links() {
    let names = FakeNames::default();
    let shared = names.clone();
    let mut r = Rig::on(&["192.168.1.20"], plain_stats, |p| p.with_names(shared));
    r.select(SOURCE_ID);
    let server = r.server();
    *names.tailscale.lock().unwrap() = Some("studio.tail123.ts.net".into());
    r.plugin.on_server_changed(&mut r.host);
    assert_eq!(*server.names.lock().unwrap(), ["studio.tail123.ts.net"]);
    assert_eq!(rows(&r.card()), ["192.168.1.20:7481", "", "studio.tail123.ts.net:7481"]);
    r.plugin.ui(&mut r.host, "copy-away", &[]);
    assert_eq!(r.host.copied, format!("https://studio.tail123.ts.net:7481/#{}", server.token(SOURCE_ID).unwrap()));

    r.select("some-phone");
    r.forget(SOURCE_ID);
    assert!(!names.running.load(Ordering::SeqCst), "the name is only answered for while a camera needs it");
}

#[test]
fn a_taken_port_is_said_and_taken_back_later() {
    let names = FakeNames::default();
    *names.local.lock().unwrap() = Some("studio.local".into());
    let mut r = Rig::built(|| ServerStats::new(41234, 7481, true, "Browser camera"), |p| p.with_names(names));
    r.select(SOURCE_ID);
    let card = r.card();
    assert!(card["link-problem"].as_str().unwrap().contains("port 7481"), "{}", card["link-problem"]);
    assert_eq!(card["ip-short"], "192.168.1.20:41234");
    assert_eq!(card["link-short"], "studio.local:41234", "every link on the card opens now");
    assert!(r.host.timers.iter().any(|t| t == TIMER_WATCH));
    r.plugin.hear(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: TIMER_WATCH.into() });
    assert_eq!(r.server().reclaimed.load(Ordering::SeqCst), 1);
    assert_eq!(*r.server().addresses.lock().unwrap(), ["192.168.1.20", "100.64.0.3"], "the certificate follows them");
    assert_eq!(r.host.timers.iter().filter(|t| *t == TIMER_WATCH).count(), 2, "and looks again after that");
}

#[test]
fn a_picked_address_is_back_after_its_network_was_away() {
    let addresses = Arc::new(Mutex::new(vec!["192.168.1.20".to_string(), "10.0.0.5".to_string()]));
    let now = addresses.clone();
    let mut r = Rig::of(move || now.lock().unwrap().clone(), plain_stats, |plugin| plugin);
    r.select(SOURCE_ID);
    r.plugin.ui(&mut r.host, "address-picked", &[json!(1)]);
    let watch = Event::TimerFired { owner: NAME.into(), token: TIMER_WATCH.into() };
    let wifi = addresses.lock().unwrap().remove(1);
    r.plugin.hear(&mut r.host, &watch);
    assert!(r.card()["url"].as_str().unwrap().starts_with("https://192.168.1.20:"), "the other one meanwhile");
    assert_eq!(r.plugin.get_config()["address"], "10.0.0.5");
    addresses.lock().unwrap().push(wifi);
    r.plugin.hear(&mut r.host, &watch);
    assert!(r.card()["url"].as_str().unwrap().starts_with("https://10.0.0.5:"));
}

#[test]
fn the_card_shows_the_camera_the_panels_show() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    feed.note_hello(gen, on("Firefox on Android"), "Not allowed");
    feed.note_rtc(gen, "VP8", "");
    feed.note_sent(gen, Sent { width: Some(1280), height: Some(720), fps: Some(24), limit: "cpu".into() });
    r.plugin.on_server_changed(&mut r.host);
    let card = r.card();
    assert_eq!(card["shown"], true);
    assert_eq!(card["status-text"], "Firefox on Android, VP8, 1280×720 at 24 fps");
    assert_eq!(card["status-kind"], "status_warn");
    assert!(card["status-tip"].as_str().unwrap().contains("processor"));
    assert_eq!(card["mic-text"], "No microphone: Not allowed");

    feed.note_sent(gen, Sent { width: Some(1280), height: Some(720), fps: Some(30), limit: String::new() });
    r.plugin.on_server_changed(&mut r.host);
    assert!(r.card()["status-kind"] == "status_ok" && r.card()["status-tip"] == "");

    feed.note_rtc(gen, "", "This computer couldn't set up the video connection.");
    r.plugin.on_server_changed(&mut r.host);
    assert_eq!(r.card()["status-text"], "This computer couldn't set up the video connection.");
    assert_eq!(r.card()["status-kind"], "status_err");

    let second = r.add();
    r.select(&second);
    assert_eq!(r.card()["status-text"], "Waiting for a browser");
}

#[test]
fn sending_text_says_codec_size_and_rate_once_known() {
    let sized = |w, h, fps| Sent { width: Some(w), height: Some(h), fps, limit: String::new() };
    assert_eq!(sending_text("", &Sent::default()), "");
    assert_eq!(sending_text("H264", &Sent::default()), ", H.264");
    assert_eq!(sending_text("H264", &sized(1920, 1080, None)), ", H.264, 1920×1080");
    assert_eq!(sending_text("XYZ", &sized(640, 480, Some(15))), ", 640×480 at 15 fps");
}

#[test]
fn capture_settings_go_to_every_page_and_stream() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let (feed, _) = r.arrive(SOURCE_ID, "");
    let second = r.add();
    r.arrive(&second, "");
    r.plugin.ui(&mut r.host, "fps-picked", &[json!(0)]);
    r.plugin.ui(&mut r.host, "size-picked", &[json!(2)]);
    assert_eq!(r.host.outputs, [(SOURCE_ID.to_string(), 15), (second.clone(), 15)]);
    let cfg = feed.page_config().1;
    assert_eq!((cfg["width"].clone(), cfg["height"].clone(), cfg["fps"].clone()), (json!(1920), json!(1080), json!(15)));
    let third = r.add();
    assert_eq!(r.plugin.hub.feed(&third).unwrap().page_config().1["fps"], 15);
    let cfg = r.plugin.get_config();
    assert_eq!((cfg["size"].clone(), cfg["fps"].clone(), cfg["address"].clone()), (json!("1080p"), json!(15), json!("192.168.1.20")));
}

#[test]
fn config_falls_back_on_bad_values() {
    let mut r = Rig::new();
    r.plugin.set_config(&json!({"size": "8k", "fps": 120, "address": 5, "known": {"x": {"name": 3}},
                                "cameras": [{"id": "phone-1"}, {"id": "browser:"}, {"id": "browser:../x"}, 4]})).unwrap();
    assert_eq!(r.plugin.get_config(), json!({"size": "720p", "fps": 30, "address": "", "cameras": []}));
}

#[test]
fn a_server_that_cant_be_made_says_why_and_start_fails() {
    let mut r = Rig::new();
    r.plugin.make_server = Box::new(|_, _| Err("no certificate".into()));
    r.select(SOURCE_ID);
    assert!(r.card()["status-text"].as_str().unwrap().contains("no certificate"));
    assert!(!r.source(SOURCE_ID).prepare(true));
    r.pump();
    assert!(r.host.issues["start"].text.contains("no certificate") && !r.source(SOURCE_ID).waiting());
}

#[test]
fn a_server_that_wont_start_says_why_and_start_fails() {
    struct Refuses;
    impl Serving for Refuses {
        fn start(&self) -> Result<(), String> {
            Err("port in use".into())
        }
        fn stop(&self) {}
        fn port(&self) -> u16 {
            0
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
    let mut r = Rig::new();
    r.plugin.make_server = Box::new(|_, _| Ok(Box::new(Refuses) as Box<dyn Serving>));
    r.select(SOURCE_ID);
    assert!(r.card()["status-text"].as_str().unwrap().contains("port in use"));
    assert!(!r.source(SOURCE_ID).prepare(true));
    r.pump();
    assert!(r.host.issues["start"].text.contains("port in use"));
}

#[test]
fn diagnostics_say_how_far_browsers_got_but_never_name_the_device_or_link() {
    let names = FakeNames::default();
    *names.local.lock().unwrap() = Some("studio.local".into());
    let mut r = Rig::built(plain_stats, |p| p.with_names(names));
    r.select(SOURCE_ID);
    let stats = r.stats();
    stats.note(Step::Connections);
    stats.note(Step::TlsFailed);
    let (feed, gen) = r.arrive(SOURCE_ID, "");
    feed.note_hello(gen, on("Safari on iPhone"), "");
    feed.note_rtc(gen, "H264", "");
    feed.note_sent(gen, Sent { width: Some(1280), height: Some(720), fps: Some(30), limit: "bandwidth".into() });
    let diag: HashMap<String, String> = r.plugin.diagnostics().into_iter().collect();
    assert_eq!(diag["Browser camera"], "1 browser connected, sending H.264, 1280×720 at 30 fps (held back: bandwidth)");
    assert_eq!(diag["Browser camera links"], "1 cameras, 1 in use");
    assert_eq!(diag["Browser camera name"], "answered by Telescope");
    assert_eq!(diag["Browser camera port"], "7481");
    assert!(diag["Browser camera reached"].starts_with("1 connections, 1 certificate refusals, 0 page loads"));
    let all = format!("{diag:?}");
    assert!(!all.contains("iPhone") && !all.contains("studio") && !all.contains(&r.server().token(SOURCE_ID).unwrap()));

    let mut r = Rig::with(|| ServerStats::new(41234, 7481, true, "Browser camera"));
    r.select(SOURCE_ID);
    let diag: HashMap<String, String> = r.plugin.diagnostics().into_iter().collect();
    assert_eq!(diag["Browser camera port"], "41234 (7481 was taken)");
}

#[test]
fn waiting_hint_points_at_the_step_that_failed() {
    let stats = plain_stats();
    let t0 = stats.started;
    let late = t0 + HINT_AFTER + Duration::from_secs(1);
    assert_eq!(waiting_hint(Some(&stats), false, false, t0 + Duration::from_secs(5)), ""); // still scanning, probably
    assert!(waiting_hint(Some(&stats), false, false, late).contains("firewall allows port 7481"));
    assert!(!waiting_hint(Some(&stats), false, false, late).contains("Other links"));
    assert!(waiting_hint(Some(&stats), false, true, late).contains("under Other links"), "with another address to pick");
    assert_eq!(waiting_hint(Some(&stats), true, false, late), "");
    stats.note(Step::Connections);
    assert_eq!(waiting_hint(Some(&stats), false, false, late), "");
    stats.note(Step::TlsFailed);
    assert!(waiting_hint(Some(&stats), false, false, t0 + Duration::from_secs(1)).contains("certificate"));
    stats.note(Step::Pages);
    assert_eq!(waiting_hint(Some(&stats), false, false, late), ""); // on the page now
}

#[test]
fn card_shows_the_firewall_hint_once_the_wait_is_long() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    assert_eq!(r.host.card["hint-text"], "");
    assert_eq!(r.host.timers, [TIMER_HINT, TIMER_WATCH]);
    let mut stats = plain_stats();
    stats.started -= HINT_AFTER;
    *r.server().aged.lock().unwrap() = Some(Arc::new(stats));
    r.plugin.hear(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: TIMER_HINT.into() }); // what the timer does
    assert!(r.host.card["hint-text"].as_str().unwrap().contains("port 7481"), "{}", r.host.card["hint-text"]);
}

#[test]
fn feed_drops_frames_from_a_replaced_browser() {
    let feed = BrowserFeed::new();
    let old = feed.connect();
    let new = feed.connect();
    feed.put_video(old, Codec::H264, b"old".to_vec(), 0, 0);
    assert!(feed.next_frame(new, Duration::from_millis(10)).is_none());
    feed.put_video(new, Codec::H264, b"new".to_vec(), 0, 0);
    let frame = feed.next_frame(new, Duration::from_millis(10)).unwrap();
    assert_eq!((frame.seq, frame.data), (1, b"new".to_vec()));
}

#[test]
fn falling_behind_points_at_its_own_resolution_and_frame_rate() {
    let mut r = Rig::new();
    let behind = |r: &mut Rig, on: bool| r.plugin.hear(&mut r.host, &Event::StreamBehind { source_id: SOURCE_ID.into(), behind: on });
    behind(&mut r, true);
    assert!(!r.host.issues.contains_key("behind")); // a phone is picked: Stream output says what helps
    r.select(SOURCE_ID);
    behind(&mut r, true);
    let issue = &r.host.issues["behind"];
    assert!(issue.title == "Can't keep up" && issue.text.contains("Browser camera card") && issue.kind == "warn");
    r.plugin.set_capture(&mut r.host, Some("480p"), Some(15));
    behind(&mut r, true);
    assert_eq!(r.host.issues["behind"].text, "The device's browser can't send any faster.");
    behind(&mut r, false);
    assert!(!r.host.issues.contains_key("behind"));
}

#[test]
fn a_camera_stopped_here_leaves_room_for_another() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let cameras: Vec<String> = [SOURCE_ID.to_string()].into_iter().chain((0..9).map(|_| r.add())).collect();
    for id in &cameras[..9] {
        r.arrive(id, "");
    }
    r.changed();
    assert_eq!(r.host.stream_count(), 9);
    assert!(r.plugin.hub.join(&cameras[9]).is_none());
    r.stop(SOURCE_ID);
    assert!(r.plugin.hub.join(&cameras[9]).is_some());
}

#[test]
fn browsers_let_in_during_a_start_dont_outnumber_the_cameras() {
    let mut r = Rig::new();
    r.host.streams = (0..7).map(|n| format!("phone-{n}")).collect();
    r.host.starting = true; // an eighth phone waking takes the eighth place
    r.select(SOURCE_ID);
    let second = r.add();
    r.arrive(SOURCE_ID, ""); // the last camera
    assert!(r.plugin.hub.join(&second).is_none());
}

#[test]
fn the_microphone_plugin_reaches_a_browsers_mic_and_hears_why_there_is_none() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let mics = r.plugin.mics();
    let (feed, gen) = r.arrive(SOURCE_ID, "Chrome on Android");
    assert!(mics.has(SOURCE_ID) && mics.has("browser:abc") && !mics.has("some-phone"));
    assert!(mics.open("some-phone").is_none());
    assert_eq!(mics.key(SOURCE_ID), "browser:/audio");

    let mut mic = mics.open(SOURCE_ID).unwrap().unwrap();
    assert_eq!(feed.page_config().1["audio"], true); // the page starts sending
    feed.put_audio(gen, &[1, 0, 2, 0]);
    assert_eq!(mic.read().unwrap().data, [1, 0, 2, 0]);
    drop(mic);
    assert_eq!(feed.page_config().1["audio"], false);

    feed.note_hello(gen, on("Chrome on Android"), "Not allowed");
    assert_eq!(mics.open(SOURCE_ID).unwrap().err().as_deref(), Some("Not allowed"));
    assert!(mics.open("browser:left-long-ago").unwrap().is_err());
}

#[test]
fn the_card_compiles_and_has_every_property_the_plugin_sets() {
    let source = include_str!("../../ui/browser_camera.slint");
    let mut compiler = slint_interpreter::Compiler::default();
    compiler.set_library_paths([(telescope_ui_kit::LIBRARY.to_string(), telescope_ui_kit::library_path())].into_iter().collect());
    let result = spin(compiler.build_from_source(source.to_string(), "browser_camera.slint".into()));
    let errors: Vec<String> = result.diagnostics().filter(|d| d.level() == slint_interpreter::DiagnosticLevel::Error)
        .map(|d| d.to_string()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    let def = result.component("BrowserCameraCard").unwrap();
    let names: Vec<String> = def.properties().map(|(n, _)| n.replace('_', "-")).collect();
    let mut r = Rig::new();
    for key in r.card().as_object().unwrap().keys() {
        assert!(names.contains(key), "browser_camera.slint has no {key}");
    }
}

fn spin<F: std::future::Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

#[test]
fn a_stream_that_lost_its_place_reaches_the_browser_for_a_keyframe() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    let (feed, _) = r.arrive(SOURCE_ID, "Pixel");
    let client = r.source(SOURCE_ID).control_client().unwrap();
    client.send(&json!({"action": "torch", "value": 1})).unwrap();
    assert!(!feed.take_keyframe_wish());
    client.send(&json!({"action": "keyframe"})).unwrap();
    assert!(feed.take_keyframe_wish() && !feed.take_keyframe_wish());
}

#[test]
fn a_browser_stays_off_the_graphics_card() {
    let r = Rig::new();
    assert!(!r.source(SOURCE_ID).card_decoding());
}

#[test]
fn reset_puts_size_and_fps_back_and_keeps_the_address_and_cameras() {
    let mut r = Rig::new();
    r.select(SOURCE_ID);
    r.add();
    r.plugin.ui(&mut r.host, "fps-picked", &[json!(0)]);
    r.plugin.ui(&mut r.host, "size-picked", &[json!(2)]);
    assert_eq!(r.host.card["reset-shown"], true);
    let before = r.plugin.get_config();
    r.plugin.ui(&mut r.host, "reset-clicked", &[]);
    let cfg = r.plugin.get_config();
    assert_eq!((cfg["size"].clone(), cfg["fps"].clone()), (json!("720p"), json!(30)));
    assert_eq!((cfg["address"].clone(), cfg["cameras"].clone()), (before["address"].clone(), before["cameras"].clone()));
    assert_eq!(r.host.card["reset-shown"], false);
}

#[test]
fn the_declared_settings_round_trip() {
    let mut r = Rig::new();
    telescope_core::testing::settings_round_trip(&mut r.plugin, &mut telescope_core::testing::FakeHost::new());
}

#[test]
fn a_camera_is_called_by_the_first_device_that_opens_its_link_until_the_link_changes() {
    let mut r = Rig::new();
    let (second, third) = (r.add(), r.add());
    let name = |r: &Rig, id: &str| r.source(id).name();
    r.select(SOURCE_ID);
    r.arrive(SOURCE_ID, "");
    assert_eq!(name(&r, SOURCE_ID), "Browser camera", "a page that hasn't said what it is");
    r.arrive(SOURCE_ID, "Firefox on Android");
    r.arrive(&second, "Firefox on Android");
    assert_eq!((name(&r, SOURCE_ID), name(&r, &second), name(&r, &third)), ("Firefox on Android".into(), "Firefox on Android (2)".into(), "Browser camera 3".into()));
    // Another device on the same link doesn't rename it
    r.arrive(SOURCE_ID, "Safari on iPhone");
    assert_eq!(name(&r, SOURCE_ID), "Firefox on Android");

    // The next start has the same names, also for the first camera, which was offered before the settings were in
    let saved = r.plugin.config();
    let mut next = Rig::new();
    next.plugin.load(&saved);
    next.plugin.ready(&mut next.host);
    assert_eq!((name(&next, SOURCE_ID), name(&next, &second)), ("Firefox on Android".into(), "Firefox on Android (2)".into()));

    r.select(SOURCE_ID);
    r.plugin.new_link(&mut r.host);
    assert_eq!(name(&r, SOURCE_ID), "Browser camera");
    r.arrive(SOURCE_ID, "Safari on iPhone");
    assert_eq!(name(&r, SOURCE_ID), "Safari on iPhone");
}

#[test]
fn a_model_people_know_is_in_the_name_and_a_code_only_tells_two_apart() {
    let device = |model: &str| Device { browser: "Chrome".into(), system: "Android".into(), model: model.into() };
    assert_eq!((device("Slab 4 Pro").shown(), device("Slab 4 Pro").hints()), ("Chrome on Slab 4 Pro".into(), vec![]));
    assert_eq!((device("SM-A000B").shown(), device("SM-A000B").hints()), ("Chrome on Android".into(), vec!["SM-A000B".to_string()]));
    assert_eq!((device("").shown(), device("").hints()), ("Chrome on Android".into(), vec![]));
    assert_eq!(Device::default().shown(), "");
    assert_eq!(Named::read(&json!({"browser": "<b>Fire\u{202e}fox", "system": "x".repeat(900)})).unwrap().device.browser, "bFirefox");
    assert_eq!(Named::read(&json!({"browser": 7})), None);
}

/// "Firefox on Android" as the page says it.
fn on(device: &str) -> Device {
    let (browser, system) = device.split_once(" on ").unwrap_or((device, ""));
    Device { browser: browser.into(), system: system.into(), model: String::new() }
}
