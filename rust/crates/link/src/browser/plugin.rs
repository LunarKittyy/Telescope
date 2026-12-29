//! Browser camera: stream from any device with a browser, no Telescope app on it.
//!
//! Every Browser camera is a source of its own with a link that lasts: the first is always there (Add a source puts it back
//! after it was removed) and Add a source makes more. The device that opens a camera's link streams as that camera with
//! its settings. The card shows the code to scan and the link to bookmark for the camera that is picked.
//!
//! The server runs while a browser camera is picked, waited for or streaming and from then on whenever a link has been
//! used (a device connected with it or it was copied), so a page left open connects as soon as Telescope starts. The
//! links' secrets live in a file of their own (links.rs).
//!
//! The sources run on the host's thread without the plugin to hand. What they need to know (whether the server is up,
//! which camera is waited for, the rate) is shared and what they ask for (prepare, cancel) is posted to the plugin.

use telescope_core::i18n::Fields;
use super::feed::{BrowserFeed, BrowserHub, BrowserVideo, Device, Sent};
use super::links::{Links, LINKS_FILE};
use super::names::{Names, NoNames};
use super::rtc::str_maker;
use super::server::{BrowserServer, Camera, BROWSER_PORT};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use telescope_core::names::{clean_name, tag_for, with_tag};
use telescope_core::settings::{off_default, reset_config};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use telescope_core::audio::{AudioFeed, MicOf, SourceAudio};
use telescope_core::event::{Event, KindSource, SourceKindOffer};
use telescope_core::host::{Host, OutputChange, Poster};
use telescope_core::i18n::{n_, tr};
use telescope_core::media::{Codec, Media, VideoFeed};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo};
use telescope_core::source::{ControlClient, SourceAbout, StreamSource};
use telescope_core::ui::{CardSpec, Issue, IssueAction, IssueDoes, SlintSource, UiEvent, UiSpec, Until};
use telescope_core::web::{ServerStats, Step, Web};

pub const NAME: &str = "browser_camera";
pub const SOURCE_ID: &str = telescope_core::source::BROWSER_SOURCE;
/// The ids of the cameras added after the first one start with this.
pub const BROWSER_PREFIX: &str = "browser:";
/// A browser an earlier version remembered becomes a camera of its own if it connected this recently.
pub const REMEMBER_DAYS: f64 = 60.0;
/// The most cameras Add a source makes after the first, so it can't fill the settings file.
const MAX_CAMERAS: usize = 32;
pub const SIZES: [(&str, u32, u32); 3] = [("480p", 854, 480), ("720p", 1280, 720), ("1080p", 1920, 1080)];
pub const FPS_CHOICES: [u32; 3] = [15, 24, 30];
const DEFAULT_SIZE: &str = "720p";
const DEFAULT_FPS: u32 = 30;
/// How many cameras can stream at once, virtual camera or not.
const MAX_STREAMS: i64 = telescope_core::output::MAX_STREAMS as i64;
/// Waiting this long with nothing reaching the server is worth a hint: scanning and loading the page take seconds.
pub const HINT_AFTER: Duration = Duration::from_secs(30);
/// How much of what the page sends has to arrive for the link to be fine (sources.rs has the same for a phone).
const CAMERA_LIMITED_SHARE: f32 = 0.9;
const CPU_LIMIT: &str = n_("The browser is sending less since the device's processor is too slow. Try a lower resolution or frame rate.");
const BANDWIDTH_LIMIT: &str = n_("The browser is lowering the picture to fit the connection or the bitrate for this resolution.");
const CERT_TITLE: &str = n_("Browser warns the connection isn't private?");
// Translators: Show Details, visit this website, Advanced and Proceed are what Safari and Chrome call their buttons:
// use the names those browsers show in your language
const CERT_STEPS: &str = n_("The certificate is this computer's own.\niPhone: tap Show Details, then visit this website.\nChrome: tap Advanced, then Proceed.\nKeep the page open with the screen on.");
const POST_CHANGED: &str = "changed";
const POST_PREPARE: &str = "prepare";
const POST_CANCEL: &str = "cancel";
const ISSUE_LINKS: &str = "browser-links";
const TIMER_HINT: &str = "hint";
const TIMER_WATCH: &str = "watch";
/// How often a running server looks at this computer's addresses and names again.
const WATCH_EVERY: Duration = Duration::from_secs(10);

/// What the stream says while it waits for a browser (BrowserReader.waiting_text).
pub fn waiting_text() -> String {
    tr("Waiting for the browser. Open the camera's link on the device or scan the code on the Browser camera card, then tap Start.")
}

pub fn is_browser(source_id: &str) -> bool {
    source_id == SOURCE_ID || source_id.starts_with(BROWSER_PREFIX)
}

fn codec_name(codec: &str) -> Option<&'static str> {
    match codec {
        "H264" => Some("H.264"),
        "VP8" => Some("VP8"),
        _ => None,
    }
}

/// ", H.264, 1280×720 at 30 fps" from what WebRTC settled on and the page's stats; "" before either is known.
pub fn sending_text(codec: &str, sent: &Sent) -> String {
    let mut parts: Vec<String> = codec_name(codec).map(String::from).into_iter().collect();
    if let (Some(w), Some(h)) = (sent.width.filter(|w| *w > 0), sent.height.filter(|h| *h > 0)) {
        let size = format!("{w}×{h}");
        parts.push(match sent.fps.filter(|f| *f > 0) {
            Some(fps) => tr("{size} at {fps} fps").field("size", &size).field("fps", fps.to_string()),
            None => size,
        });
    }
    parts.iter().map(|p| format!(", {p}")).collect()
}

/// What to check when no browser has connected yet, from how far browsers got; "" when there's nothing to say.
pub fn waiting_hint(stats: Option<&ServerStats>, connected: bool, others: bool, now: Instant) -> String {
    let Some(stats) = stats.filter(|_| !connected) else { return String::new() };
    if stats.count(Step::Browsers) > 0 || stats.count(Step::Pages) > 0 {
        return String::new(); // one got through before, or is on the page now
    }
    if stats.count(Step::TlsFailed) > 0 {
        return tr("A browser reached this computer but hasn't accepted its certificate yet. Tap through the warning.");
    }
    if stats.nothing_arrived() && now.saturating_duration_since(stats.started) >= HINT_AFTER {
        let hint = tr("Nothing has reached this computer yet. Check that the device is on the same network as the address in the \
                       code and that the firewall allows port {port}.").field("port", stats.port.to_string());
        return if others { format!("{hint} {}", tr("Another address can be picked under Other links.")) } else { hint };
    }
    String::new()
}

fn unix_now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

// ── What the plugin needs of the window ──────────────────────────────────────

/// The browsers' mics, for the Microphone plugin.
pub struct BrowserMics {
    hub: Arc<BrowserHub>,
}

impl SourceAudio for BrowserMics {
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn AudioFeed>, String>> {
        if !is_browser(source_id) {
            return None;
        }
        let Some(feed) = self.hub.feed(source_id) else { return Some(Err(tr("The browser disconnected."))) };
        Some(feed.open_audio().map(|mic| Box::new(mic) as Box<dyn AudioFeed>))
    }
    fn has(&self, source_id: &str) -> bool {
        is_browser(source_id)
    }
    fn mic_of(&self, source_id: &str) -> Option<MicOf> {
        self.has(source_id).then_some(MicOf::Browser)
    }
    fn key(&self, _source_id: &str) -> String {
        "browser:/audio".into()
    }
}

/// What the plugin asks of the window, so tests can stand in one that keeps its own list of streams.
pub trait BrowserHost {
    fn add_stream_source(&mut self, source: Arc<dyn StreamSource>);
    fn remove_stream_source(&mut self, source_id: &str);
    fn stream_source(&mut self, source_id: &str);
    fn stop_stream(&mut self, source_id: &str);
    fn stream_output(&self, source_id: &str) -> String;
    fn stream_count(&self) -> u32;
    fn focused_source_id(&self) -> Option<String>;
    fn has_device_settings(&self, source_id: &str) -> bool;
    fn saved_source_ids(&self, prefix: &str) -> Vec<String>;
    fn forget_device_settings(&mut self, source_id: &str);
    fn show_issue(&mut self, key: &str, issue: Issue, until: Until);
    fn clear_issue(&mut self, key: &str);
    fn is_streaming_from(&self, source_id: &str) -> bool;
    fn is_starting(&self) -> bool;
    fn set_fps(&mut self, source_id: &str, fps: u32);
    fn schedule_save(&mut self);
    fn cancel_scheduled(&mut self, token: &str);
    fn set_card(&mut self, props: &Value);
    fn emit(&mut self, event: Event);
    fn schedule(&mut self, after_ms: u64, token: &str);
    fn copy_text(&mut self, text: &str);
}

/// The real window.
pub struct Hosted<'a>(pub &'a mut dyn Host);

impl BrowserHost for Hosted<'_> {
    fn add_stream_source(&mut self, source: Arc<dyn StreamSource>) {
        self.0.add_stream_source(source)
    }
    fn remove_stream_source(&mut self, source_id: &str) {
        self.0.remove_stream_source(source_id)
    }
    fn stream_source(&mut self, source_id: &str) {
        self.0.stream_source(source_id)
    }
    fn stop_stream(&mut self, source_id: &str) {
        self.0.stop_stream(Some(source_id))
    }
    fn stream_output(&self, source_id: &str) -> String {
        self.0.stream_output(source_id)
    }
    fn stream_count(&self) -> u32 {
        self.0.stream_count()
    }
    fn focused_source_id(&self) -> Option<String> {
        self.0.focused_source_id()
    }
    fn has_device_settings(&self, source_id: &str) -> bool {
        self.0.has_device_settings(source_id)
    }
    fn saved_source_ids(&self, prefix: &str) -> Vec<String> {
        self.0.saved_source_ids(prefix)
    }
    fn forget_device_settings(&mut self, source_id: &str) {
        self.0.forget_device_settings(source_id)
    }
    fn show_issue(&mut self, key: &str, issue: Issue, until: Until) {
        self.0.show_issue(key, issue, until)
    }
    fn clear_issue(&mut self, key: &str) {
        self.0.clear_issue(Some(key), None)
    }
    fn is_streaming_from(&self, source_id: &str) -> bool {
        self.0.is_streaming_from(Some(source_id))
    }
    fn is_starting(&self) -> bool {
        self.0.is_starting()
    }
    fn set_fps(&mut self, source_id: &str, fps: u32) {
        self.0.update_stream_output(OutputChange { fps: Some(Some(fps)), ..OutputChange::default() }, Some(source_id))
    }
    fn schedule_save(&mut self) {
        self.0.schedule_save()
    }
    fn cancel_scheduled(&mut self, token: &str) {
        self.0.cancel_schedule(token)
    }
    fn set_card(&mut self, props: &Value) {
        self.0.set_ui_props("card", props)
    }
    fn emit(&mut self, event: Event) {
        self.0.emit(event)
    }
    fn schedule(&mut self, after_ms: u64, token: &str) {
        self.0.schedule(after_ms, token)
    }
    fn copy_text(&mut self, text: &str) {
        self.0.copy_text(text)
    }
}

// ── The server, however it's made ────────────────────────────────────────────

/// What the plugin does with its server (BrowserServer; tests stand one in).
pub trait Serving: Send {
    fn start(&self) -> Result<(), String>;
    fn stop(&self);
    fn port(&self) -> u16;
    /// The cameras whose links work from now on; one that's gone is cut off.
    fn set_cameras(&self, cameras: Vec<Camera>);
    /// The DNS names it's reached by, for their certificates.
    fn set_names(&self, names: &[String]);
    /// This computer's addresses now, for the certificate they get.
    fn set_addresses(&self, addresses: &[String]);
    /// Moves back to its own port once that's free; true if it did.
    fn reclaim_port(&self) -> bool;
    fn stats(&self) -> Option<Arc<ServerStats>>;
}

impl Serving for BrowserServer {
    fn start(&self) -> Result<(), String> {
        BrowserServer::start(self)
    }
    fn stop(&self) {
        BrowserServer::stop(self)
    }
    fn port(&self) -> u16 {
        BrowserServer::port(self)
    }
    fn set_cameras(&self, cameras: Vec<Camera>) {
        BrowserServer::set_cameras(self, cameras)
    }
    fn set_names(&self, names: &[String]) {
        BrowserServer::set_names(self, names)
    }
    fn set_addresses(&self, addresses: &[String]) {
        BrowserServer::set_addresses(self, addresses)
    }
    fn reclaim_port(&self) -> bool {
        BrowserServer::reclaim_port(self)
    }
    fn stats(&self) -> Option<Arc<ServerStats>> {
        BrowserServer::stats(self)
    }
}

/// Makes the server for a hub, telling on_change (from its threads) whenever a browser connects, leaves or says something.
pub type ServerMaker = Box<dyn Fn(Arc<BrowserHub>, Arc<dyn Fn() + Send + Sync>) -> Result<Box<dyn Serving>, String> + Send>;

/// A link as the card shows it: the host and port, without the scheme and the token after the slash.
pub fn short_url(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '#']).next().unwrap_or("").to_string()
}

/// The real server: this computer's certificate in `folder`, WebRTC on str0m, the mic decoded by media.
pub fn system_server(web: Arc<dyn Web>, folder: PathBuf, media: Arc<dyn Media>) -> ServerMaker {
    Box::new(move |hub, on_change| {
        let hosts = web.addresses();
        let certificate = web.certificate(&folder, &hosts)?;
        let media = media.clone();
        let opus: Arc<dyn Fn() -> Option<Box<dyn telescope_core::media::AudioDecoder>> + Send + Sync> =
            Arc::new(move || media.opus_decoder().map_err(|e| log::warn!("Browser camera: no mic: {e}")).ok());
        // Read at each offer: this computer's address can change (another network, a resume) while the server stays up
        let live = web.clone();
        let rtc = str_maker(move || live.addresses().iter().filter_map(|h| h.parse::<IpAddr>().ok()).collect(), opus);
        let server = BrowserServer::new(hub, web.clone(), certificate, move || on_change(), BROWSER_PORT, "", rtc)
            .certificates_in(folder.clone());
        Ok(Box::new(server) as Box<dyn Serving>)
    })
}

// ── The sources ──────────────────────────────────────────────────────────────

/// What the sources and the server's threads share with the plugin.
#[derive(Default)]
struct Shared {
    /// The camera Start or + asked for while nothing was connected to it: the server stays up for it.
    waiting: Mutex<Option<String>>,
    server_up: AtomicBool,
    fps: AtomicU32,
    poster: Mutex<Option<Arc<dyn Poster>>>,
}

impl Shared {
    fn post(&self, token: &str, data: Value) {
        if let Some(poster) = self.poster.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            poster.post(token, data);
        }
    }

    fn waiting(&self) -> Option<String> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_waiting(&self, id: Option<&str>) {
        *self.waiting.lock().unwrap_or_else(|e| e.into_inner()) = id.map(String::from);
    }
}

/// Stands in for the phone's control client while a browser streams: there's no phone to control or ask for state.
struct NoControl;

impl ControlClient for NoControl {
    fn send(&self, _body: &Value) -> Result<(), String> {
        Ok(())
    }
    fn state(&self) -> Result<Value, String> {
        Err("a browser has no state to ask for".into())
    }
    fn has_audio(&self) -> bool {
        true
    }
}

/// A connected browser takes one order: the stream lost its place and wants a keyframe.
struct BrowserControl(Arc<BrowserFeed>);

impl ControlClient for BrowserControl {
    fn send(&self, body: &Value) -> Result<(), String> {
        if body["action"] == "keyframe" {
            self.0.ask_keyframe();
        }
        Ok(())
    }
    fn state(&self) -> Result<Value, String> {
        NoControl.state()
    }
    fn has_audio(&self) -> bool {
        NoControl.has_audio()
    }
}

/// What a browser camera says it is.
fn about() -> SourceAbout {
    SourceAbout { icon: "wifi".into(), description: tr("Any device with a browser"), added: true, system: "browser".into() }
}

/// What a camera is called before a device has opened its link: the first plain, later ones numbered, one made from a remembered browser by that browser.
fn camera_name(number: u32, label: &str) -> String {
    match (label, number) {
        ("", 0 | 1) => tr("Browser camera"),
        ("", n) => tr("Browser camera {n}").field("n", n.to_string()),
        (label, _) => label.to_string(),
    }
}

/// The device that first opened a camera's link, which the camera is called by, as the settings file keeps it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Named {
    #[serde(flatten)]
    device: Device,
    /// What tells it from another camera called the same.
    #[serde(skip_serializing_if = "String::is_empty")]
    tag: String,
}

impl Named {
    /// As it was saved, with nothing in it that couldn't be shown.
    fn read(value: &Value) -> Option<Named> {
        let named = Named::deserialize(value).ok()?;
        let device = Device { browser: clean_name(&named.device.browser), system: clean_name(&named.device.system), model: clean_name(&named.device.model) };
        Some(Named { device, tag: clean_name(&named.tag) }).filter(|n| !n.device.shown().is_empty())
    }
}

/// One Browser camera, whether or not a device is connected to it.
pub struct BrowserSource {
    shared: Arc<Shared>,
    pub id: String,
    pub feed: Arc<BrowserFeed>,
    /// Its place among the added ones (1 is the first), 0 for one with a name of its own.
    number: u32,
    label: String,
    /// None until a device has opened its link.
    named: Mutex<Option<Named>>,
}

impl BrowserSource {
    fn named(&self) -> std::sync::MutexGuard<'_, Option<Named>> {
        self.named.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl StreamSource for BrowserSource {
    fn id(&self) -> String {
        self.id.clone()
    }
    fn name(&self) -> String {
        let named = self.named().as_ref().map(|n| with_tag(&n.device.shown(), &n.tag));
        named.filter(|_| self.label.is_empty()).unwrap_or_else(|| camera_name(self.number, &self.label))
    }
    fn about(&self) -> SourceAbout {
        about()
    }
    fn url(&self) -> String {
        "browser:".into()
    }
    fn prepare(&self, _interactive: bool) -> bool {
        if self.shared.server_up.load(Ordering::SeqCst) && (self.feed.connected() || self.feed.held()) {
            return true;
        }
        // Nothing to stream yet: the card says where to connect and the first device to do so starts it
        self.shared.set_waiting(Some(&self.id));
        self.shared.post(POST_PREPARE, json!({"id": self.id}));
        false
    }
    fn stopped_by_hand(&self) {
        // One cut off by a new link isn't held any more, and whoever opens that link goes live
        if self.feed.held() {
            self.feed.set_stopped(true);
        }
    }
    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let (codec, video) = BrowserVideo::open(self.feed.clone()).ok_or_else(waiting_text)?;
        Ok((codec, Box::new(video)))
    }
    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        Some(Box::new(BrowserControl(self.feed.clone())))
    }
    // Phones' browsers often send plain Baseline, which VA-API refuses, and that would take the card from every stream this run
    fn card_decoding(&self) -> bool {
        false
    }
    fn fps(&self) -> u32 {
        self.shared.fps.load(Ordering::SeqCst)
    }
    fn remember_changes_only(&self) -> bool {
        true
    }
    fn waiting(&self) -> bool {
        self.shared.waiting().as_deref() == Some(self.id.as_str())
    }
    fn cancel_wait(&self) {
        if self.waiting() {
            self.shared.set_waiting(None);
            self.shared.post(POST_CANCEL, json!({}));
        }
    }
    fn lost_hint(&self) -> String {
        tr("Open the Telescope page in the browser again.")
    }
    fn waiting_text(&self) -> String {
        waiting_text()
    }
    fn trouble(&self) -> Option<telescope_core::source::Trouble> {
        None // nothing but a browser that isn't there
    }
    fn camera_limited(&self, arrival: f32) -> bool {
        camera_limited(&self.feed.sent(), arrival)
    }
}

/// The page says what it sends and what holds it back: nothing holding it back and all of that arriving means the camera makes no more.
fn camera_limited(sent: &Sent, arrival: f32) -> bool {
    sent.limit.is_empty() && sent.fps.is_some_and(|fps| fps > 0 && arrival >= fps as f32 * CAMERA_LIMITED_SHARE)
}

/// A browser an earlier version remembered by the id its page kept.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub name: String,
    pub seen: f64,
}

/// An added camera's entry in the settings file.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    id: String,
    number: u32,
    label: String,
}

impl Entry {
    fn value(&self) -> Value {
        if self.label.is_empty() { json!({"id": self.id, "number": self.number}) } else { json!({"id": self.id, "name": self.label}) }
    }

    fn read(value: &Value) -> Option<Entry> {
        let id = value.get("id")?.as_str()?;
        let rest = id.strip_prefix(BROWSER_PREFIX)?;
        if rest.is_empty() || rest.len() > 40 || !rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            return None;
        }
        let label = value.get("name").and_then(Value::as_str).map_or_else(String::new, clean_name);
        let number = value.get("number").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
        Some(Entry { id: id.into(), number, label })
    }
}

// ── The plugin ───────────────────────────────────────────────────────────────

pub struct BrowserCameraPlugin {
    make_server: ServerMaker,
    /// Seconds since 1970, for how long ago a remembered browser was last seen.
    clock: Box<dyn Fn() -> f64 + Send>,
    addresses: Box<dyn Fn() -> Vec<String> + Send>,
    names: Box<dyn Names>,
    links: Links,
    pub hub: Arc<BrowserHub>,
    shared: Arc<Shared>,
    /// What stopped() was when the settings were last saved.
    saved_stopped: Vec<String>,
    /// Browsers that may still join: the host thread sets it, the server's reads and takes from it.
    room: Arc<AtomicI64>,
    /// The first camera, then the added ones.
    cameras: Vec<Arc<BrowserSource>>,
    /// The connection that started streaming, by camera, so a stop isn't undone right away.
    started: Vec<(String, u64)>,
    joining: bool,
    /// Streams changed during a join pass.
    join_again: bool,
    /// New link or removal is cutting a browser off.
    cutting: bool,
    /// Browsers an earlier version remembered, until they've become cameras.
    pub known: Vec<(String, Seen)>,
    /// A version from before added cameras saved the settings.
    from_older: bool,
    server: Option<Box<dyn Serving>>,
    /// Why the server isn't running.
    problem: String,
    /// The picked source, when it's a browser camera.
    selected_id: String,
    size: String,
    fps: u32,
    /// The address the code uses now.
    address: String,
    /// The one picked for it, or the first one taken. Kept while its network is away, to go back to.
    picked: String,
    candidates: Vec<String>,
}

impl BrowserCameraPlugin {
    pub fn new(make_server: ServerMaker, addresses: impl Fn() -> Vec<String> + Send + 'static) -> BrowserCameraPlugin {
        let room = Arc::new(AtomicI64::new(MAX_STREAMS));
        let taken = room.clone();
        let hub = Arc::new(BrowserHub::new(move |_| {
            // Server thread: whether there is room for one more
            taken.try_update(Ordering::SeqCst, Ordering::SeqCst, |r| (r > 0).then_some(r - 1)).is_ok()
        }));
        let shared = Arc::new(Shared { fps: AtomicU32::new(DEFAULT_FPS), ..Shared::default() });
        let first = Arc::new(BrowserSource { shared: shared.clone(), id: SOURCE_ID.into(), feed: hub.ensure(SOURCE_ID), number: 1,
                                             label: String::new(), named: Mutex::default() });
        BrowserCameraPlugin {
            make_server, clock: Box::new(unix_now), addresses: Box::new(addresses), names: Box::new(NoNames), links: Links::default(),
            hub, shared, room, saved_stopped: Vec::new(), cameras: vec![first], started: Vec::new(), joining: false, join_again: false, cutting: false,
            known: Vec::new(), from_older: false, server: None, problem: String::new(), selected_id: String::new(), size: DEFAULT_SIZE.into(),
            fps: DEFAULT_FPS, address: String::new(), picked: String::new(), candidates: Vec::new(),
        }
    }

    /// Keeps the links' secrets in this file.
    pub fn with_links(mut self, path: PathBuf) -> Self {
        self.links = Links::load(path);
        self
    }

    pub fn with_names(mut self, names: impl Names + 'static) -> Self {
        self.names = Box::new(names);
        self
    }

    /// Its own idea of the time, for what it forgets after a while.
    pub fn with_clock(mut self, clock: impl Fn() -> f64 + Send + 'static) -> Self {
        self.clock = Box::new(clock);
        self
    }

    /// Its browsers' mics, however many join: hand them to the Microphone plugin.
    pub fn mics(&self) -> BrowserMics {
        BrowserMics { hub: self.hub.clone() }
    }

    pub fn setup_on(&mut self, h: &mut dyn BrowserHost, poster: Option<Arc<dyn Poster>>) {
        *self.shared.poster.lock().unwrap_or_else(|e| e.into_inner()) = poster;
        h.add_stream_source(self.cameras[0].clone());
        let offer = self.offer();
        h.emit(offer);
    }

    /// Once the saved settings are in: the added cameras, the remembered browsers of an earlier version and the server if a
    /// link in use needs it.
    pub fn ready(&mut self, h: &mut dyn BrowserHost) {
        self.adopt_known(h);
        let ids: Vec<String> = self.cameras.iter().map(|c| c.id.clone()).collect();
        self.links.keep(&ids);
        self.tell_unsaved(h);
        // The first one was offered before the settings were in and may have a name now
        let first = usize::from(self.cameras[0].named().is_none());
        for camera in &self.cameras[first..] {
            h.add_stream_source(camera.clone());
        }
        let offer = self.offer();
        h.emit(offer);
        if self.needed() {
            self.start_server(h);
        }
        self.render(h);
    }

    /// An earlier version's remembered browsers with settings, and any others the settings still name (in a layout, say), become
    /// cameras of their own under the same id.
    fn adopt_known(&mut self, h: &mut dyn BrowserHost) {
        let cutoff = (self.clock)() - REMEMBER_DAYS * 86400.0;
        let mut known = std::mem::take(&mut self.known);
        let named = if std::mem::take(&mut self.from_older) { h.saved_source_ids(BROWSER_PREFIX) } else { Vec::new() };
        if known.is_empty() && named.is_empty() {
            return;
        }
        known.sort_by(|a, b| b.1.seen.total_cmp(&a.1.seen));
        let mut done = Vec::new();
        for (bid, seen) in known {
            let sid = format!("{BROWSER_PREFIX}{bid}");
            let entry = Entry::read(&json!({"id": sid, "name": seen.name}));
            let keep = seen.seen >= cutoff && (named.contains(&sid) || h.has_device_settings(&sid)); // however many: their settings mustn't vanish
            match entry.filter(|_| keep && self.camera(&sid).is_none()) {
                Some(entry) => self.push_camera(entry),
                None if self.camera(&sid).is_none() => h.forget_device_settings(&sid),
                None => {}
            }
            done.push(sid);
        }
        // Forgotten by the earlier version, or by one in between that didn't know the cameras list
        for sid in named.into_iter().filter(|sid| !done.contains(sid)) {
            let number = 1 + self.cameras.iter().map(|c| c.number).max().unwrap_or(1);
            if let Some(entry) = Entry::read(&json!({"id": sid, "number": number})).filter(|_| self.camera(&sid).is_none()) {
                self.push_camera(entry);
            }
        }
        h.schedule_save();
    }

    fn push_camera(&mut self, entry: Entry) {
        let feed = self.hub.ensure(&entry.id);
        let number = if entry.label.is_empty() { entry.number.max(2) } else { 0 };
        self.cameras.push(Arc::new(BrowserSource { shared: self.shared.clone(), id: entry.id, feed, number, label: entry.label, named: Mutex::default() }));
    }

    fn camera(&self, id: &str) -> Option<&Arc<BrowserSource>> {
        self.cameras.iter().find(|c| c.id == id)
    }

    /// Each camera a device just opened for the first time is called by that device from now on.
    fn name_cameras(&mut self, h: &mut dyn BrowserHost) {
        for camera in &self.cameras {
            let device = camera.feed.device();
            if !camera.feed.connected() || device.shown().is_empty() || !camera.label.is_empty() || camera.named().is_some() {
                continue;
            }
            let others: Vec<String> = self.cameras.iter().filter(|c| c.id != camera.id).map(|c| c.name()).collect();
            let tag = tag_for(&device.shown(), &device.hints(), |name| others.iter().any(|o| o == name));
            *camera.named() = Some(Named { device, tag });
            h.add_stream_source(camera.clone());
            h.schedule_save();
        }
    }

    /// The link is for another device now, which the camera will be called by.
    fn forget_name(&self, h: &mut dyn BrowserHost, camera: &Arc<BrowserSource>) {
        if camera.named().take().is_some() {
            h.add_stream_source(camera.clone());
            h.schedule_save();
        }
    }

    /// One nothing has connected to or bookmarked yet, which Add a source picks rather than making another.
    fn unused(&self) -> Option<&str> {
        self.cameras.iter().find(|c| c.label.is_empty() && !self.links.used(&c.id)).map(|c| c.id.as_str())
    }

    /// Its row in Add a source: picks a camera that hasn't been used yet, or has one made.
    fn offer(&self) -> Event {
        let source = self.unused().unwrap_or("").to_string();
        let sources = self.cameras[1..].iter().map(|c| KindSource { id: c.id.clone(), sub: tr("Any device with a browser") }).collect();
        Event::SourceKindOffered { offer: SourceKindOffer {
            id: SOURCE_ID.into(), title: tr("Browser camera"), sub: tr("No app needed, over Wi-Fi"), icon: "wifi".into(),
            systems: ["android", "ios", "browser"].map(Into::into).into(), instant: source.is_empty(), source, sources,
            ..SourceKindOffer::default()
        } }
    }

    fn selected(&self) -> bool {
        !self.selected_id.is_empty()
    }

    fn waiting(&self) -> bool {
        self.shared.waiting().is_some()
    }

    /// Whether the server runs even with no browser streaming: one is picked or waited for, or a link is out there.
    fn needed(&self) -> bool {
        self.selected() || self.waiting() || self.cameras.iter().any(|c| self.links.used(&c.id))
    }

    pub fn connected(&self) -> Vec<Arc<BrowserSource>> {
        self.cameras.iter().filter(|c| c.feed.connected()).cloned().collect()
    }

    fn started_gen(&self, id: &str) -> Option<u64> {
        self.started.iter().find(|(c, _)| c == id).map(|(_, g)| *g)
    }

    fn set_started(&mut self, id: &str, gen: u64) {
        self.started.retain(|(c, _)| c != id);
        self.started.push((id.into(), gen));
    }

    fn any_streaming(&self, h: &dyn BrowserHost) -> bool {
        self.cameras.iter().any(|c| h.is_streaming_from(&c.id))
    }

    /// The link to `host` for the picked camera, "" without a server or a host.
    fn link(&mut self, host: &str, port: u16) -> String {
        let Some(camera) = self.camera(&self.selected_id).map(|c| c.id.clone()) else { return String::new() };
        if host.is_empty() || self.server.is_none() {
            return String::new();
        }
        format!("https://{host}:{port}/#{}", self.links.token(&camera))
    }

    /// The link the code and the IP address row's copy use.
    fn address_link(&mut self) -> String {
        let (address, port) = (self.address.clone(), self.port());
        self.link(&address, port)
    }

    /// The one it listens on now: a link copied from the card opens, also while another program holds the usual port.
    fn port(&self) -> u16 {
        self.server.as_ref().map_or(0, |s| s.port())
    }

    /// The link to bookmark, with the computer's name in it; "" without a name or while another machine holds it.
    fn bookmark_link(&mut self) -> String {
        if self.names.taken() {
            return String::new();
        }
        let (name, port) = (self.names.local().unwrap_or_default(), self.port());
        self.link(&name, port)
    }

    /// The card's Link: the computer's name where that works, else the address.
    fn main_link(&mut self) -> String {
        Some(self.bookmark_link()).filter(|l| !l.is_empty()).unwrap_or_else(|| self.address_link())
    }

    /// The one with the Tailscale name, which works away from home.
    fn away_link(&mut self) -> String {
        let (name, port) = (self.names.tailscale().unwrap_or_default(), self.port());
        self.link(&name, port)
    }

    // ── The card ──

    pub fn props(&mut self, h: &dyn BrowserHost) -> Value {
        let url = self.address_link();
        let link = self.main_link();
        // No row for the address when the Link is that one and there is no other to pick
        let ip = if link != url || self.candidates.len() > 1 { url.clone() } else { String::new() };
        let away = self.away_link();
        let server = self.server.as_ref();
        let feed = self.camera(&self.selected_id).map(|c| c.feed.clone());
        let connected = if server.is_some() { self.connected() } else { Vec::new() };
        let mut tip = String::new();
        let (kind, text) = if server.is_none() {
            if self.problem.is_empty() { ("status_dim", tr("Off")) } else { ("status_err", self.problem.clone()) }
        } else if let Some(feed) = feed.as_ref().filter(|f| f.connected()) {
            let device = feed.device().shown();
            let rtc_error = feed.rtc_error();
            if !rtc_error.is_empty() {
                ("status_err", rtc_error)
            } else {
                let sent = feed.sent();
                let text = if device.is_empty() { tr("Connected") } else { device } + &sending_text(&feed.codec(), &sent);
                tip = match sent.limit.as_str() {
                    "cpu" => tr(CPU_LIMIT),
                    "bandwidth" => tr(BANDWIDTH_LIMIT),
                    _ => String::new(),
                };
                (if sent.limit == "cpu" { "status_warn" } else { "status_ok" }, text)
            }
        } else {
            ("status_dim", tr("Waiting for a browser"))
        };
        let lines: Vec<String> = connected.iter().map(|c| {
            let out = h.stream_output(&c.id);
            let value = if out.is_empty() { tr("not streaming") } else { out };
            let device = c.feed.device().shown();
            tr("{label}: {value}").field("label", if device.is_empty() { c.name() } else { device }).field("value", &value)
        }).collect();
        let mic = match (&server, &feed) {
            (Some(_), Some(feed)) if feed.connected() => feed.mic_error(),
            _ => String::new(),
        };
        let stats = server.and_then(|s| s.stats());
        let hint = waiting_hint(stats.as_deref(), !connected.is_empty(), self.candidates.len() > 1, Instant::now());
        let link_problem = match stats.as_deref().filter(|s| s.fell_back) {
            Some(stats) => tr("Another program uses port {port}. Bookmarks from before won't work until it's free.").field("port", stats.wanted_port.to_string()),
            None if self.names.taken() => tr("Another device on this network has this computer's name. Bookmarks with that name won't work until one of the two is renamed."),
            None => String::new(),
        };
        let (cells, size) = if url.is_empty() { (Vec::new(), 0) } else { telescope_core::qr::encode(&url) };
        json!({
            "shown": self.selected(),
            "status-text": text,
            "status-kind": kind,
            "status-tip": tip,
            "list-text": lines.join("\n"),
            "show-list": lines.len() > 1,
            "mic-text": if mic.is_empty() { String::new() } else { tr("No microphone: {problem}").field("problem", &mic) },
            "hint-text": hint,
            "link-problem": link_problem,
            "url": url,
            "qr-cells": cells,
            "qr-size": size,
            "addresses": self.candidates,
            "address-index": self.candidates.iter().position(|a| *a == self.address).map_or(-1, |i| i as i64),
            "show-addresses": server.is_some() && self.candidates.len() > 1,
            "size-index": SIZES.iter().position(|s| s.0 == self.size).unwrap_or(1),
            "fps-index": FPS_CHOICES.iter().position(|f| *f == self.fps).unwrap_or(2),
            "note-title": tr(CERT_TITLE),
            "note-text": tr(CERT_STEPS),
            "link-short": short_url(&link),
            "ip-short": short_url(&ip),
            "away-short": short_url(&away),
            "new-link-enabled": server.is_some(),
            "reset-shown": self.reset_shown(),
        })
    }

    /// The cameras somebody stopped, which stay stopped when Telescope is opened again.
    fn stopped(&self) -> Vec<String> {
        self.cameras.iter().filter(|c| c.feed.stopped()).map(|c| c.id.clone()).collect()
    }

    fn render(&mut self, h: &mut dyn BrowserHost) {
        let stopped = self.stopped();
        if stopped != self.saved_stopped {
            self.saved_stopped = stopped;
            h.schedule_save();
        }
        let props = self.props(h);
        h.set_card(&props);
    }

    fn fill_addresses(&mut self) {
        self.candidates = (self.addresses)();
        if self.picked.is_empty() {
            self.picked = self.candidates.first().cloned().unwrap_or_default();
        }
        if self.candidates.contains(&self.picked) {
            self.address = self.picked.clone();
        } else if !self.candidates.contains(&self.address) {
            self.address = self.candidates.first().cloned().unwrap_or_default();
        }
    }

    pub fn on_address_picked(&mut self, h: &mut dyn BrowserHost, i: usize) {
        let Some(ip) = self.candidates.get(i).cloned() else { return };
        if ip != self.picked {
            (self.address, self.picked) = (ip.clone(), ip);
            h.schedule_save();
            self.render(h);
        }
    }

    // ── The server ──

    pub fn on_stream_behind(&mut self, h: &mut dyn BrowserHost, sid: &str, behind: bool) {
        if !self.selected() {
            return;
        }
        if !behind {
            h.clear_issue("behind"); // whichever stream: only one the panels showed can have been behind
            return;
        }
        if sid != h.focused_source_id().unwrap_or_default() {
            return;
        }
        let text = if self.size != SIZES[0].0 || self.fps != FPS_CHOICES[0] {
            tr("Try a lower resolution or frame rate on the Browser camera card.")
        } else {
            tr("The device's browser can't send any faster.")
        };
        h.show_issue("behind", Issue { title: tr("Can't keep up"), text, kind: "warn".into(), ..issue() }, Until::Connected);
    }

    pub fn on_source_selected(&mut self, h: &mut dyn BrowserHost, sid: &str) {
        let sid = if is_browser(sid) { sid.to_string() } else { String::new() };
        if sid == self.selected_id {
            return;
        }
        let was = self.selected();
        self.selected_id = sid;
        if was && !self.selected() && self.waiting() && h.stream_count() == 0 {
            // Waiting alone was Start with a browser camera picked, and something else is picked now: Start is for that one, and
            // a browser that comes later mustn't start a stream nobody waits for
            h.clear_issue("start");
            self.stop_waiting(h);
        }
        if self.selected() {
            self.start_server(h);
        } else if was && !self.needed() && !self.any_streaming(h) {
            // one still streaming keeps going while the panels move on
            self.stop_server(h);
        }
        self.render(h);
    }

    pub fn on_streams_changed(&mut self, h: &mut dyn BrowserHost) {
        self.note_streams(h);
        self.update_room(h);
        if !self.needed() && !self.any_streaming(h) {
            self.stop_server(h);
        } else {
            self.end_wait_if_joined(h);
            self.join_waiting(h);
        }
        self.render(h);
    }

    /// Which cameras stream and what each page is told: what it streams to, or that its stream was stopped.
    fn note_streams(&mut self, h: &dyn BrowserHost) {
        for camera in &self.cameras {
            camera.feed.set_camera(&h.stream_output(&camera.id));
            let streams = h.is_streaming_from(&camera.id);
            if streams {
                camera.feed.set_stopped(false);
            }
            camera.feed.set_held(streams);
        }
    }

    fn update_room(&mut self, h: &dyn BrowserHost) {
        // One let in since the last count counts before it streams
        let waiting = self.cameras.iter().filter(|c| {
            c.feed.connected() && !h.is_streaming_from(&c.id) && !c.feed.stopped()
                && self.started_gen(&c.id) != Some(c.feed.generation()) // stopped here: it doesn't come back by itself
        }).count() as i64;
        let starting = i64::from(h.is_starting()); // a start under way has a camera coming too
        self.room.store(MAX_STREAMS - i64::from(h.stream_count()) - starting - waiting, Ordering::SeqCst);
    }

    /// A browser that just connected starts streaming, the way opening the app on a phone would. One whose camera was stopped waits until
    /// somebody starts it, here or on its page.
    fn join_waiting(&mut self, h: &mut dyn BrowserHost) {
        if self.cutting {
            return;
        }
        if self.joining {
            self.join_again = true; // a start just went through: the next browser waiting goes once this pass ends
            return;
        }
        if h.is_starting() {
            return;
        }
        self.joining = true;
        self.join_again = false;
        for camera in self.cameras.clone() {
            let (id, feed) = (&camera.id, &camera.feed);
            if !feed.connected() || feed.stopped() || self.started_gen(id) == Some(feed.generation()) {
                continue;
            }
            if h.is_streaming_from(id) {
                self.set_started(id, feed.generation());
                continue;
            }
            if i64::from(h.stream_count()) >= MAX_STREAMS {
                break;
            }
            self.set_started(id, feed.generation());
            h.clear_issue("start");
            // Waiting alone for another camera: with the banner gone nothing shows that wait any more
            if h.stream_count() == 0 && self.shared.waiting().is_some_and(|w| w != *id) {
                self.shared.set_waiting(None);
            }
            h.stream_source(id);
            self.end_wait_if_joined(h);
            break; // one at a time: the next once this one is through (streams_changed)
        }
        self.joining = false;
        if self.join_again {
            self.join_waiting(h);
        }
    }

    /// The camera that was waited for streams now. Its tile is its stream's, so nothing is stopped.
    fn end_wait_if_joined(&mut self, h: &mut dyn BrowserHost) {
        if self.shared.waiting().is_some_and(|id| h.is_streaming_from(&id)) {
            self.shared.set_waiting(None);
            h.clear_issue("start");
        }
    }

    fn server_cameras(&mut self) -> Vec<Camera> {
        let ids: Vec<String> = self.cameras.iter().map(|c| c.id.clone()).collect();
        ids.into_iter().map(|id| Camera { token: self.links.token(&id), id }).collect()
    }

    fn server_names(&self) -> Vec<String> {
        self.names.local().into_iter().chain(self.names.tailscale()).collect()
    }

    fn start_server(&mut self, h: &mut dyn BrowserHost) -> bool {
        if self.server.is_some() {
            return true;
        }
        self.problem.clear();
        self.fill_addresses();
        self.note_streams(h);
        self.update_room(h);
        let shared = self.shared.clone();
        let on_change: Arc<dyn Fn() + Send + Sync> = Arc::new(move || shared.post(POST_CHANGED, json!({})));
        let cameras = self.server_cameras();
        // An ended link that isn't saved could come back at the next start, so nothing is served until it is
        if let Some(Err(e)) = self.links.ended_unsaved().then(|| self.links.save()) {
            self.problem = tr("Couldn't start: the camera links can't be saved ({error}).").field("error", &e);
            h.show_issue(ISSUE_LINKS, Issue { title: tr("Browser camera isn't available"), text: self.problem.clone(), ..issue() }, Until::Connected);
            return false;
        }
        let server = match (self.make_server)(self.hub.clone(), on_change.clone()) {
            Ok(server) => server,
            Err(e) => {
                log::warn!("Browser camera server didn't start: {e}");
                self.problem = tr("Couldn't start: {error}").field("error", &e);
                return false;
            }
        };
        server.set_cameras(cameras);
        server.set_names(&self.server_names());
        if let Err(e) = server.start() {
            log::warn!("Browser camera server didn't start: {e}");
            self.problem = tr("Couldn't start: {error}").field("error", &e);
            return false;
        }
        h.clear_issue(ISSUE_LINKS);
        self.server = Some(server);
        self.shared.server_up.store(true, Ordering::SeqCst);
        self.names.start(on_change);
        self.names.refresh(&self.candidates);
        self.apply_capture();
        h.schedule(HINT_AFTER.as_millis() as u64, TIMER_HINT);
        h.schedule(WATCH_EVERY.as_millis() as u64, TIMER_WATCH);
        true
    }

    fn stop_server(&mut self, h: &mut dyn BrowserHost) {
        if let Some(server) = self.server.take() {
            server.stop();
            self.names.stop();
            h.cancel_scheduled(TIMER_WATCH);
        }
        self.shared.server_up.store(false, Ordering::SeqCst);
        for camera in &self.cameras {
            camera.feed.disconnect(camera.feed.generation());
        }
        self.started.clear();
    }

    /// The addresses, the names and the port can all change while it runs.
    fn watch(&mut self, h: &mut dyn BrowserHost) {
        if self.server.is_none() {
            return;
        }
        self.fill_addresses();
        self.names.refresh(&self.candidates);
        if self.links.behind() && self.links.save().is_ok() {
            h.clear_issue(ISSUE_LINKS);
        }
        let names = self.server_names();
        if let Some(server) = &self.server {
            server.set_addresses(&self.candidates);
            server.set_names(&names);
            server.reclaim_port();
        }
        h.schedule(WATCH_EVERY.as_millis() as u64, TIMER_WATCH);
        self.render(h);
    }

    /// The picked camera's old links stop working and whatever used them is cut off.
    pub fn new_link(&mut self, h: &mut dyn BrowserHost) {
        let Some(camera) = self.camera(&self.selected_id).cloned() else { return };
        self.links.renew(&camera.id);
        self.cut_off(h, &camera);
        self.forget_name(h, &camera);
        self.tell_unsaved(h);
        let offer = self.offer();
        h.emit(offer);
        self.render(h);
    }

    /// Says so when ending a link couldn't be saved: that one could be back after a restart.
    fn tell_unsaved(&mut self, h: &mut dyn BrowserHost) {
        let Some(unsaved) = self.links.take_unsaved() else { return };
        let text = if unsaved.old_remains {
            tr("The old link could work again after Telescope restarts. Delete {file} in Telescope's settings folder. Saving failed: {error}")
                .field("file", LINKS_FILE).field("error", &unsaved.error)
        } else {
            tr("The old link is gone, but the new links only work until Telescope closes unless saving works again. Saving failed: {error}").field("error", &unsaved.error)
        };
        h.show_issue(ISSUE_LINKS, Issue { title: tr("Browser camera links couldn't be saved"), text, ..issue() }, Until::Cleared);
    }

    /// Tells the server the links that work now and ends the stream of a camera whose link just stopped.
    fn cut_off(&mut self, h: &mut dyn BrowserHost, camera: &Arc<BrowserSource>) {
        self.cutting = true; // a browser still connected must not start in the place of one that was stopped
        let cameras = self.server_cameras();
        if let Some(server) = &self.server {
            server.set_cameras(cameras);
        }
        camera.feed.disconnect(camera.feed.generation());
        if h.is_streaming_from(&camera.id) {
            h.stop_stream(&camera.id);
        }
        self.started.retain(|(id, _)| *id != camera.id);
        self.cutting = false;
        self.note_streams(h);
        // Whoever opens the new link isn't held up by the end of this one
        camera.feed.set_held(false);
        camera.feed.set_stopped(false);
        self.update_room(h);
    }

    /// At Start with a camera nothing is connected to: the server has to be up, or a browser has nowhere to connect. The
    /// source said it waits already.
    pub fn prepare(&mut self, h: &mut dyn BrowserHost, id: &str) {
        let Some(camera) = self.camera(id) else { return };
        camera.feed.set_stopped(false);
        if !self.start_server(h) {
            self.shared.set_waiting(None);
            self.render(h);
            h.clear_issue(ISSUE_LINKS); // this banner says the same
            let again = IssueAction { label: tr("Try again"), does: IssueDoes::StartAgain { source_id: None, before: None } };
            h.show_issue("start", Issue { title: tr("Browser camera isn't available"), text: self.problem.clone(), actions: vec![again],
                                          ..issue() }, Until::CameraConnects(id.into()));
            return;
        }
        self.shared.set_waiting(Some(id));
        self.render(h);
        if h.stream_count() == 0 {
            // next to other streams, its tile says it's waiting
            let cancel = IssueAction { label: tr("Cancel"), does: IssueDoes::Plugin { id: POST_CANCEL.into() } };
            h.show_issue("start", Issue {
                title: tr("Waiting for a browser"),
                text: tr("Open the camera's link on the device or scan the code on the Browser camera card."),
                actions: vec![cancel], kind: "warn".into(), tell_dismiss: true, ..issue()
            }, Until::Connected);
        }
        self.join_waiting(h); // one may have connected while this was on its way
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting()
    }

    fn stop_waiting(&mut self, h: &mut dyn BrowserHost) {
        if let Some(id) = self.shared.waiting() {
            self.shared.set_waiting(None);
            if let Some(camera) = self.camera(&id) {
                camera.feed.set_stopped(true);
            }
            if !h.is_streaming_from(&id) {
                h.stop_stream(&id); // its waiting tile goes
            }
        }
    }

    /// The banner's Cancel or the tile's X: nobody's coming.
    pub fn cancel_waiting(&mut self, h: &mut dyn BrowserHost) {
        h.clear_issue("start");
        self.stop_waiting(h);
        if !self.needed() && !self.any_streaming(h) {
            self.stop_server(h);
        }
        self.render(h);
    }

    pub fn on_server_changed(&mut self, h: &mut dyn BrowserHost) {
        if self.server.is_none() {
            return;
        }
        // A name may just have turned up
        let names = self.server_names();
        if let Some(server) = &self.server {
            server.set_names(&names);
        }
        let mut first_use = false;
        for camera in &self.cameras {
            first_use |= camera.feed.connected() && self.links.set_used(&camera.id);
        }
        if first_use {
            let offer = self.offer();
            h.emit(offer);
        }
        self.name_cameras(h);
        self.note_streams(h);
        for camera in self.cameras.iter().filter(|c| c.feed.take_tapped()) {
            camera.feed.set_stopped(false);
        }
        self.update_room(h);
        self.join_waiting(h);
        self.render(h);
    }

    // ── Capture settings ──

    pub fn set_capture(&mut self, h: &mut dyn BrowserHost, size: Option<&str>, fps: Option<u32>) {
        if let Some(size) = size {
            self.size = size.into();
        }
        if let Some(fps) = fps.filter(|f| *f != self.fps) {
            self.fps = fps;
            self.shared.fps.store(fps, Ordering::SeqCst);
            // every page gets the new rate, so every stream of one does too
            for camera in &self.cameras {
                if h.is_streaming_from(&camera.id) {
                    h.set_fps(&camera.id, fps);
                }
            }
        }
        self.apply_capture();
        h.schedule_save();
    }

    /// The cameras and the address picked are not part of the card's Reset.
    const RESET_KEPT: &'static [&'static str] = &["cameras", "devices", "known", "address"];

    fn defaults() -> Value {
        json!({"size": DEFAULT_SIZE, "fps": DEFAULT_FPS, "address": "", "cameras": []})
    }

    fn reset_shown(&self) -> bool {
        off_default(&self.config(), &Self::defaults(), Self::RESET_KEPT)
    }

    fn reset(&mut self, h: &mut dyn BrowserHost) {
        let cfg = reset_config(&self.config(), &Self::defaults(), Self::RESET_KEPT);
        let size = cfg.get("size").and_then(Value::as_str).unwrap_or(DEFAULT_SIZE).to_string();
        let fps = cfg.get("fps").and_then(Value::as_u64).map_or(DEFAULT_FPS, |f| f as u32);
        self.set_capture(h, Some(&size), Some(fps));
    }

    fn apply_capture(&self) {
        let (_, w, h) = SIZES.iter().find(|s| s.0 == self.size).copied().unwrap_or(SIZES[1]);
        self.hub.set_capture(w, h, self.fps);
    }

    // ── Adding and removing cameras ──

    /// Add a source with no unused camera left: one more, with a link of its own.
    pub fn add_camera(&mut self, h: &mut dyn BrowserHost) {
        if self.cameras.len() > MAX_CAMERAS {
            let id = self.cameras[self.cameras.len() - 1].id.clone();
            h.emit(Event::SourceAdded { source_id: id });
            return;
        }
        let number = (2..).find(|n| !self.cameras.iter().any(|c| c.number == *n)).unwrap_or(2);
        let id = format!("{BROWSER_PREFIX}{}", crate::util::random_hex(6));
        self.push_camera(Entry { id: id.clone(), number, label: String::new() });
        let camera = self.cameras[self.cameras.len() - 1].clone();
        let cameras = self.server_cameras(); // makes its link
        if let Some(server) = &self.server {
            server.set_cameras(cameras);
        }
        h.add_stream_source(camera);
        h.schedule_save();
        let offer = self.offer();
        h.emit(offer);
        h.emit(Event::SourceAdded { source_id: id });
    }

    /// Removed in Sources: its links end at once and its settings go. An added camera goes with them, the first one stays to be added again.
    pub fn forget_camera(&mut self, h: &mut dyn BrowserHost, sid: &str) {
        let Some(camera) = self.camera(sid).cloned() else { return };
        if self.shared.waiting().as_deref() == Some(sid) {
            self.shared.set_waiting(None);
            h.clear_issue("start");
        }
        if sid == SOURCE_ID {
            self.links.renew(sid);
            self.cut_off(h, &camera);
            self.forget_name(h, &camera);
            h.forget_device_settings(sid);
        } else {
            self.cameras.retain(|c| c.id != sid);
            self.links.remove(sid);
            self.cut_off(h, &camera);
            h.remove_stream_source(sid);
            h.forget_device_settings(sid);
            self.hub.remove(sid);
            h.schedule_save();
        }
        self.tell_unsaved(h);
        let offer = self.offer();
        h.emit(offer);
        if !self.needed() && !self.any_streaming(h) {
            self.stop_server(h);
        }
        self.render(h);
    }

    // ── Config ──

    fn config(&self) -> Value {
        let cameras: Vec<Value> = self.cameras[1..].iter()
            .map(|c| Entry { id: c.id.clone(), number: c.number, label: c.label.clone() }.value()).collect();
        let mut out = json!({"size": self.size, "fps": self.fps, "address": self.picked, "cameras": cameras});
        let devices: Map<String, Value> = self.cameras.iter().filter_map(|c| Some((c.id.clone(), serde_json::to_value(c.named().as_ref()?).ok()?))).collect();
        if !devices.is_empty() {
            out["devices"] = Value::Object(devices);
        }
        let stopped = self.stopped();
        if !stopped.is_empty() {
            out["stopped"] = json!(stopped);
        }
        // An earlier version's list, until ready() has made cameras of it
        if !self.known.is_empty() {
            let known: Map<String, Value> = self.known.iter().map(|(bid, s)| (bid.clone(), json!({"name": s.name, "seen": s.seen}))).collect();
            out["known"] = Value::Object(known);
        }
        out
    }

    fn load(&mut self, cfg: &Value) {
        let size = cfg.get("size").and_then(Value::as_str).filter(|s| SIZES.iter().any(|z| z.0 == *s));
        self.size = size.unwrap_or(DEFAULT_SIZE).into();
        let fps = cfg.get("fps").filter(|v| !v.is_boolean()).and_then(Value::as_f64)
            .and_then(|f| FPS_CHOICES.iter().copied().find(|c| f64::from(*c) == f));
        self.fps = fps.unwrap_or(DEFAULT_FPS);
        self.shared.fps.store(self.fps, Ordering::SeqCst);
        self.picked = cfg.get("address").and_then(Value::as_str).unwrap_or("").into();
        self.address = self.picked.clone();
        self.from_older = cfg.get("cameras").is_none();
        for value in cfg.get("cameras").and_then(Value::as_array).into_iter().flatten() {
            if let Some(entry) = Entry::read(value).filter(|e| self.camera(&e.id).is_none()) {
                self.push_camera(entry);
            }
        }
        for camera in &self.cameras {
            let named = cfg.get("devices").and_then(|d| d.get(&camera.id)).and_then(Named::read);
            let mut now = camera.named();
            if now.is_none() {
                *now = named;
            }
        }
        self.known = cfg.get("known").and_then(Value::as_object).map(|known| known.iter().filter_map(|(bid, e)| {
            let name = e.get("name")?.as_str()?.to_string();
            let seen = e.get("seen").filter(|v| !v.is_boolean())?.as_f64()?;
            Some((bid.clone(), Seen { name, seen }))
        }).collect()).unwrap_or_default();
        if self.server.is_some() {
            self.fill_addresses();
        }
        self.apply_capture();
    }

    fn diagnostic_lines(&self) -> Vec<(String, String)> {
        let saved = self.cameras.iter().filter(|c| self.links.used(&c.id)).count();
        let cameras = ("Browser camera links".to_string(), format!("{} cameras, {saved} in use", self.cameras.len()));
        let Some(server) = &self.server else {
            let state = if self.problem.is_empty() { "off" } else { "not available" };
            return vec![("Browser camera".into(), state.into()), cameras];
        };
        let sending: Vec<String> = self.connected().iter().map(|s| {
            let feed = &s.feed;
            let error = feed.rtc_error();
            let sent = feed.sent();
            let what = if !error.is_empty() {
                error
            } else {
                let text = sending_text(&feed.codec(), &sent);
                if text.is_empty() { "nothing yet".into() } else { text[2..].to_string() }
            };
            if sent.limit.is_empty() { what } else { format!("{what} (held back: {})", sent.limit) }
        }).collect();
        let mut out = vec![("Browser camera".to_string(), if sending.is_empty() {
            "waiting for a browser".to_string()
        } else {
            format!("{} browser{} connected, sending {}", sending.len(), if sending.len() > 1 { "s" } else { "" }, sending.join("; "))
        }), cameras, ("Browser camera name".into(), self.names.status().into())];
        if let Some(stats) = server.stats() {
            let port = if stats.fell_back { format!("{} ({} was taken)", stats.port, stats.wanted_port) } else { stats.port.to_string() };
            out.push(("Browser camera port".into(), port));
            // How far browsers got: none at all points at the network or firewall, handshakes alone at the certificate
            out.push(("Browser camera reached".into(), format!(
                "{} connections, {} certificate refusals, {} page loads, {} old links, {} browsers",
                stats.count(Step::Connections), stats.count(Step::TlsFailed), stats.count(Step::Pages), stats.count(Step::Refused),
                stats.count(Step::Browsers))));
        }
        out
    }

    // ── What the host hands over ──

    pub fn hear(&mut self, h: &mut dyn BrowserHost, event: &Event) {
        match event {
            Event::SourceSelected { source_id } => self.on_source_selected(h, source_id),
            Event::StreamBehind { source_id, behind } => self.on_stream_behind(h, source_id, *behind),
            Event::StreamsChanged { .. } | Event::StreamStartFailed => self.on_streams_changed(h),
            Event::ForgetSourceRequested { source_id } => self.forget_camera(h, source_id),
            Event::SourceKindStepOpened { kind } if kind == SOURCE_ID => self.add_camera(h),
            Event::Posted { owner, token, data } if owner == NAME => match token.as_str() {
                POST_CHANGED => self.on_server_changed(h),
                POST_PREPARE => self.prepare(h, data.get("id").and_then(Value::as_str).unwrap_or("")),
                // The tile has gone already
                POST_CANCEL => self.cancel_waiting(h),
                _ => {}
            },
            Event::TimerFired { owner, token } if owner == NAME && token == TIMER_HINT => self.render(h),
            Event::TimerFired { owner, token } if owner == NAME && token == TIMER_WATCH => self.watch(h),
            _ => {}
        }
    }

    pub fn ui(&mut self, h: &mut dyn BrowserHost, callback: &str, args: &[Value]) {
        let i = args.first().and_then(Value::as_f64).map_or(0, |v| v.max(0.0) as usize);
        match callback {
            "new-link" => self.new_link(h),
            "reset-clicked" => self.reset(h),
            // A link taken to bookmark counts as used: the server listens for it from now on
            "copy" | "copy-address" | "copy-away" => {
                let url = match callback {
                    "copy" => self.main_link(),
                    "copy-address" => self.address_link(),
                    _ => self.away_link(),
                };
                if !url.is_empty() {
                    h.copy_text(&url);
                    let id = self.selected_id.clone();
                    if self.links.set_used(&id) {
                        let offer = self.offer();
                        h.emit(offer);
                    }
                }
            }
            "address-picked" => self.on_address_picked(h, i),
            "size-picked" => {
                if let Some((size, _, _)) = SIZES.get(i) {
                    self.set_capture(h, Some(size), None);
                }
            }
            "fps-picked" => {
                if let Some(fps) = FPS_CHOICES.get(i) {
                    self.set_capture(h, None, Some(*fps));
                }
            }
            _ => return,
        }
        self.render(h);
    }

    pub fn shutdown_on(&mut self, h: &mut dyn BrowserHost) {
        if self.links.behind() {
            let _ = self.links.save(); // one more try; save() says why in the log
        }
        self.stop_server(h);
    }
}

fn issue() -> Issue {
    Issue { title: String::new(), text: String::new(), actions: Vec::new(), kind: "err".into(), details: String::new(), tell_dismiss: false }
}

impl Plugin for BrowserCameraPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: "Browser camera".into(),
            about: "Streaming from any device's web browser, by scanning a code.".into(),
            category: "sources".into(),
            icon: "wifi".into(),
            pinned: true,
            ..Default::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        let poster = host.poster();
        self.setup_on(&mut Hosted(host), poster);
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.ready(&mut Hosted(host));
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.shutdown_on(&mut Hosted(host));
    }

    fn card(&mut self) -> Option<CardSpec> {
        Some(CardSpec {
            ui: UiSpec {
                source: SlintSource::Text(include_str!("../../ui/browser_camera.slint").into()),
                component: "BrowserCameraCard".into(),
                props: json!({"shown": false}),
            },
            // Right under Connection: it's what a person picking this came for
            region: "left".into(),
        })
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.hear(&mut Hosted(host), event);
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if event.ui == "card" {
            self.ui(&mut Hosted(host), &event.callback, &event.args);
        }
    }

    fn on_issue_action(&mut self, host: &mut dyn Host, key: &str, id: &str) {
        if key == "start" && (id == POST_CANCEL || id == "dismiss") {
            self.cancel_waiting(&mut Hosted(host));
        }
    }

    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        let sizes = [("480p", "854 by 480, the lightest"), ("720p", "1280 by 720"), ("1080p", "1920 by 1080, the sharpest")];
        vec![telescope_core::settings::SettingSpec::choice("size", "The size of the picture the browser page sends", &sizes, DEFAULT_SIZE)]
    }

    fn get_config(&self) -> Value {
        self.config()
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.load(cfg);
        // Not from a preset, which says nothing about what runs
        for id in cfg.get("stopped").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
            if let Some(camera) = self.camera(id) {
                camera.feed.set_stopped(true);
            }
        }
        self.saved_stopped = self.stopped();
        Ok(())
    }

    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.load(cfg);
        self.render(&mut Hosted(host));
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        self.diagnostic_lines()
    }
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
