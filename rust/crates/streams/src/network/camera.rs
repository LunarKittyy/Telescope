//! Talking to a camera that has Telescope's camera API: one thread per connection asks how it is and sends what people change. Nothing else
//! waits for the camera, so one that is slow or gone never holds up the picture or the window.

use super::address::host_and_port;
use super::camera_api::{group_of, BadAnswer, Camera, MAX_ANSWER, PATH};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::net::{IpAddr, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::control_groups::GROUPS;
use telescope_core::media::{FeedStopper, OpenStop, Packet, FeedEnd, VideoFeed};
use telescope_core::names::clean_name;
use telescope_core::source::{ControlClient, CONTROLS, MISSING_CONTROLS};
use ureq::http::header::{AUTHORIZATION, CONTENT_TYPE, HOST, USER_AGENT, WWW_AUTHENTICATE};

/// How long one request may take from its start to the last byte of the answer.
const ANSWER_TIME: Duration = Duration::from_secs(5);
/// How often the camera is asked again, for what was changed on it.
const ASK_EVERY: Duration = Duration::from_secs(3);
/// Between two changes, so a dragged slider sends its newest value and not each one on the way.
const PACE: Duration = Duration::from_millis(30);
/// The Camera card has sent its saved settings by then, which come before the first state is told.
const SETTLE: Duration = Duration::from_millis(500);
/// How long after a change of ours a new value is still its doing.
const OWN_CHANGE: Duration = Duration::from_millis(1500);
const STOP_POLL: Duration = Duration::from_millis(50);
const MAX_KEY: usize = 256;
/// More settings than the card saves.
const MAX_WAITING: usize = 32;

/// Why a camera didn't answer as one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Trouble {
    Stopped,
    /// Nothing there, or it took too long (English, for the log).
    Unreachable(String),
    Certificate,
    /// It wants a key, or another one than it got.
    Key,
    /// Whatever answered has no camera API.
    NotACamera,
    TooNew,
    /// What the camera itself says is wrong, cleaned.
    Said(String),
}

/// A camera's address as it was typed or found, "http://camera.local:8080", and where that is.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    pub origin: String,
    /// The address its name had when this connection began. The video goes there too, so a name can't lead the two to different devices.
    ip: Option<IpAddr>,
}

impl Place {
    /// Looks its name up. A name from the network that leads to this computer is turned down.
    fn find(origin: &str) -> Result<Place, Trouble> {
        let unreachable = |why: &str| Trouble::Unreachable(why.to_string());
        let (scheme, authority) = origin.split_once("://").ok_or_else(|| unreachable("the address has no scheme"))?;
        let (host, port) = host_and_port(authority, if scheme == "https" { 443 } else { 80 }).map_err(Trouble::Unreachable)?;
        let mut place = Place { origin: origin.into(), ip: None };
        if host.parse::<IpAddr>().is_ok() {
            return Ok(place);
        }
        let found = (host, port).to_socket_addrs().map_err(|_| unreachable("the name wasn't found"))?.map(|a| a.ip().to_canonical());
        let ip = usable(host, found).ok_or_else(|| unreachable("the name leads to this computer"))?;
        // A certificate is for the name, and ties it to the camera better than an address does
        place.ip = (scheme != "https").then_some(ip);
        Ok(place)
    }

    /// An address on this camera with its name swapped for where it was found, and the name for the request to carry.
    pub fn pinned(&self, url: &str) -> (String, Option<String>) {
        let (Some(ip), Some((scheme, rest))) = (self.ip, url.split_once("://")) else { return (url.into(), None) };
        let (authority, path) = rest.split_at(rest.find(['/', '?']).unwrap_or(rest.len()));
        let (login, host) = authority.rsplit_once('@').map_or(("", authority), |(login, host)| (login, host));
        let port = host.split_once(':').map_or(String::new(), |(_, port)| format!(":{port}"));
        let ip = if ip.is_ipv6() { format!("[{ip}]") } else { ip.to_string() };
        let at = if login.is_empty() { "" } else { "@" };
        (format!("{scheme}://{login}{at}{ip}{port}{path}"), Some(host.into()))
    }
}

/// Which of the addresses a name has to use: IPv4 first, and this computer only for the name that says so.
fn usable(host: &str, found: impl Iterator<Item = IpAddr>) -> Option<IpAddr> {
    let ours = host.eq_ignore_ascii_case("localhost");
    found.filter(|ip| ours || !(ip.is_loopback() || ip.is_unspecified())).min_by_key(|ip| !ip.is_ipv4())
}

/// The key as a request carries it.
pub(super) fn bearer(key: &str) -> Option<String> {
    (!key.is_empty()).then(|| format!("Bearer {key}"))
}

fn agent() -> ureq::Agent {
    // A redirect could lead to another device, so none is followed
    ureq::Agent::config_builder().http_status_as_error(false).proxy(None).max_redirects(0).timeout_global(Some(ANSWER_TIME)).build().into()
}

/// One request: how the camera is, or `changes` to it. Both are answered with how it is then.
fn ask(agent: &ureq::Agent, place: &Place, key: &str, changes: Option<&[(String, Value)]>) -> Result<Camera, Trouble> {
    let (url, host) = place.pinned(&format!("{}{PATH}", place.origin));
    let mut headers = vec![(USER_AGENT, "Telescope".to_string())];
    headers.extend(host.map(|host| (HOST, host)));
    headers.extend(bearer(key).map(|key| (AUTHORIZATION, key)));
    let sent = match changes {
        None => headers.into_iter().fold(agent.get(url), |r, (name, value)| r.header(name, value)).call(),
        Some(changes) => {
            let body = Value::Object(changes.iter().cloned().collect::<Map<_, _>>()).to_string();
            headers.into_iter().fold(agent.post(url), |r, (name, value)| r.header(name, value)).header(CONTENT_TYPE, "application/json").send(body)
        }
    };
    let answer = sent.map_err(|e| {
        let text = e.to_string();
        if text.to_ascii_lowercase().contains("certificate") { Trouble::Certificate } else { Trouble::Unreachable(text) }
    })?;
    let status = answer.status().as_u16();
    // A web page or camera of another kind asks for a user name and password this way
    let login = answer.headers().get(WWW_AUTHENTICATE).and_then(|v| v.to_str().ok()).map(str::to_ascii_lowercase)
        .is_some_and(|how| !how.contains("bearer") && (how.contains("basic") || how.contains("digest")));
    let mut body = Vec::new();
    answer.into_body().into_reader().take(MAX_ANSWER + 1).read_to_end(&mut body).map_err(|e| Trouble::Unreachable(e.to_string()))?;
    let too_long = body.len() as u64 > MAX_ANSWER;
    match status {
        401 if !login => Err(Trouble::Key),
        200..=299 if !too_long => Camera::read(&body).map_err(|bad| match bad {
            BadAnswer::NotACamera => Trouble::NotACamera,
            BadAnswer::TooNew => Trouble::TooNew,
        }),
        _ => {
            let said = serde_json::from_slice::<Value>(&body).ok().filter(|_| !too_long && !login).and_then(|v| Some(clean_name(v.get("error")?.as_str()?)));
            Err(said.filter(|s| !s.is_empty() && status != 404).map_or(Trouble::NotACamera, Trouble::Said))
        }
    }
}

type Watcher = Arc<dyn Fn(Value, bool) + Send + Sync>;
/// Called with a camera that answered: the first time on a connection and after a new key.
type Met = Box<dyn Fn(&Camera) + Send>;

#[derive(Default)]
struct Inner {
    /// Counts the connections; `connected` says whether the newest is still there.
    connection: u64,
    connected: bool,
    /// The key this connection sends.
    key: String,
    /// The camera wants a key and waits for one; true when it turned one down.
    wants_key: Option<bool>,
    /// What the first request of this connection came to.
    outcome: Option<Result<(), Trouble>>,
    /// The camera on this connection, and as it last was, also on the one before.
    now: Option<Camera>,
    last: Option<Camera>,
    /// What the card sent before it knew the camera.
    waiting: Vec<Value>,
    /// Changes to send, the modes first.
    pending: Vec<(String, Value)>,
    /// What was set from here, set again on a camera that comes back without it. What the camera changed itself leaves it.
    wanted: BTreeMap<String, Value>,
    /// The camera may have missed something: what is wanted is compared with its next answer.
    check: bool,
    sent: BTreeMap<String, Instant>,
    /// Groups frozen where automatic had them: the values that come back are the camera's.
    held: Vec<&'static str>,
    revs: BTreeMap<&'static str, u64>,
    by_camera: BTreeMap<&'static str, bool>,
    /// What the camera answered the last change with instead of taking it.
    refused: String,
    ask_at: Option<Instant>,
    watcher: Option<Watcher>,
    watched_at: Option<Instant>,
    /// Whether the watcher has had a whole state, and whether something changed since it last heard.
    told: bool,
    tell: bool,
}

#[derive(Default)]
pub(super) struct Control {
    inner: Mutex<Inner>,
    changed: Condvar,
}

/// One connection to the camera, over when this is dropped.
pub(super) struct Connection {
    control: Arc<Control>,
    number: u64,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut inner = self.control.lock();
        if inner.connection == self.number {
            inner.connected = false;
            inner.now = None;
            inner.pending.clear();
        }
        drop(inner);
        self.control.changed.notify_all();
    }
}

enum Step {
    Ask(String),
    Change(String, Vec<(String, Value)>),
    Tell(Watcher, Value, bool),
}

fn action(body: &Value) -> &str {
    body.get("action").and_then(Value::as_str).unwrap_or("")
}

/// What the card sends of a setting nobody touched. At a start it leaves the camera as it was set on the device.
fn is_untouched(body: &Value) -> bool {
    match action(body) {
        "auto" | "wb_auto" => true,
        "focus_mode" => body["value"] != "manual",
        "ae_comp" => body["value"].as_f64() == Some(0.0),
        _ => false,
    }
}

impl Inner {
    fn put(&mut self, changes: Vec<(String, Value)>) {
        for (name, value) in changes {
            self.wanted.insert(name.clone(), value.clone());
            self.pending.retain(|(waiting, _)| *waiting != name);
            // A value set by hand means nothing to a camera still on automatic
            let at = if name.ends_with("Mode") { 0 } else { self.pending.len() };
            self.pending.insert(at, (name, value));
        }
    }

    fn take_body(&mut self, body: &Value) {
        let Some(camera) = &self.now else { return };
        let changes = camera.changes(body);
        for group in changes.iter().filter_map(|(name, _)| group_of(name)) {
            if action(body) != "ae_comp" {
                self.held.retain(|g| *g != group);
            }
            if action(body).ends_with("_hold") {
                self.held.push(group);
            }
        }
        self.put(changes);
    }

    fn lately(&self, name: &str) -> bool {
        self.sent.get(name).is_some_and(|at| at.elapsed() < OWN_CHANGE)
    }

    /// The camera answered. `ours` are the changes it answers, none for a plain question.
    fn take_in(&mut self, camera: Camera, ours: &[(String, Value)]) {
        let first = self.now.is_none();
        let changed = self.last.as_ref().map_or_else(|| vec!["exposure", "wb", "focus", "zoom", "lens"], |last| camera.changed(last));
        for group in changed.into_iter().filter(|g| GROUPS.contains(g)) {
            let of_group = |name: &String| group_of(name) == Some(group);
            let held = self.held.contains(&group);
            let lately = self.sent.keys().any(|name| of_group(name) && self.lately(name));
            *self.revs.entry(group).or_default() += 1;
            self.by_camera.insert(group, held || !(lately || first && self.wanted.keys().any(of_group)));
            if held {
                self.held.retain(|g| *g != group);
                // A camera that comes back gets the values the hold froze
                for name in ["exposureTime", "iso", "colorTemperature", "focusDistance"].map(String::from).iter().filter(|n| of_group(n)) {
                    if let Some(value) = camera.value(name) {
                        self.wanted.insert(name.clone(), value);
                    }
                }
            }
        }
        if let Some(last) = self.last.as_ref().filter(|_| !first) {
            let moved: Vec<String> = camera.moved(last).into_iter().filter(|name| !self.lately(name)).collect();
            self.wanted.retain(|name, _| !moved.contains(name));
        }
        for (name, sent) in ours {
            // As near as the camera got is what it is asked for from now on
            if self.wanted.get(name) == Some(sent) {
                if let Some(value) = camera.value(name) {
                    self.wanted.insert(name.clone(), value);
                }
            }
        }
        if std::mem::take(&mut self.check) || first {
            let left: Vec<(String, Value)> = self.wanted.iter().filter(|(name, value)| !camera.is_at(name, value)).map(|(n, v)| (n.clone(), v.clone())).collect();
            self.put(left);
        }
        if !ours.is_empty() && !std::mem::take(&mut self.refused).is_empty() || first || self.last.as_ref() != Some(&camera) {
            self.tell = true;
        }
        self.last = Some(camera.clone());
        self.now = Some(camera);
    }

    fn state(&self) -> Option<Value> {
        if let Some(refused) = self.wants_key {
            return Some(json!({MISSING_CONTROLS: CONTROLS, "needs_key": true, "key_refused": refused}));
        }
        let mut state = self.now.as_ref()?.to_state();
        state["revs"] = json!(self.revs);
        state["origin"] = self.by_camera.iter().map(|(g, camera)| (g.to_string(), Value::from(if *camera { "phone" } else { "computer" }))).collect::<Map<_, _>>().into();
        state["refused_text"] = json!(self.refused);
        Some(state)
    }

    /// What to do now, or how long there's nothing to do.
    fn next(&mut self) -> Result<Step, Option<Duration>> {
        let now = Instant::now();
        let settled = self.watched_at.map(|at| at + SETTLE);
        let heard = self.now.is_some() || self.wants_key.is_some();
        if settled.is_some_and(|at| at <= now) && heard {
            if self.now.is_some() && self.wants_key.is_none() && !self.told {
                for body in std::mem::take(&mut self.waiting).iter().filter(|body| !is_untouched(body)) {
                    self.take_body(body);
                }
            }
            if self.pending.is_empty() && self.tell {
                self.tell = false;
                if let (Some(watcher), Some(state)) = (self.watcher.clone(), self.state()) {
                    let whole = self.wants_key.is_none() && !std::mem::replace(&mut self.told, true);
                    self.told &= self.wants_key.is_none();
                    return Ok(Step::Tell(watcher, state, whole));
                }
            }
        }
        let tell_in = settled.filter(|at| self.tell && *at > now).map(|at| at - now);
        if self.wants_key.is_some() {
            return Err(tell_in);
        }
        if self.now.is_some() && !self.pending.is_empty() {
            let changes = std::mem::take(&mut self.pending);
            self.sent.extend(changes.iter().map(|(name, _)| (name.clone(), now)));
            return Ok(Step::Change(self.key.clone(), changes));
        }
        let ask_at = self.ask_at.unwrap_or(now);
        if ask_at <= now {
            return Ok(Step::Ask(self.key.clone()));
        }
        Err(Some(tell_in.map_or(ask_at - now, |time| time.min(ask_at - now))))
    }
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A stream is about to start: what an earlier one asked for doesn't count any more.
    pub fn begin(&self) {
        let mut inner = self.lock();
        inner.waiting.clear();
        inner.wanted.clear();
        inner.held.clear();
        inner.sent.clear();
        inner.refused.clear();
        (inner.told, inner.watched_at, inner.last) = (false, None, None);
    }

    /// The key that got the last answer.
    pub fn key(&self) -> String {
        self.lock().key.clone()
    }

    /// Connects to the camera at `origin` and waits for its first answer, however long it takes someone to enter a key it wants (`asks_key` is
    /// called once then). The connection asks and tells on until it's dropped.
    pub fn connect(self: &Arc<Self>, origin: &str, key: String, stop: &OpenStop, asks_key: impl Fn(), met: Met) -> Result<(Connection, Camera, Place), Trouble> {
        let mut inner = self.lock();
        inner.connection += 1;
        let number = inner.connection;
        (inner.connected, inner.key, inner.wants_key, inner.outcome, inner.now, inner.ask_at) = (true, key, None, None, None, None);
        inner.pending.clear();
        drop(inner);
        let connection = Connection { control: self.clone(), number };
        self.changed.notify_all();
        let place = Arc::new(Mutex::new(None));
        let (control, found, origin) = (self.clone(), place.clone(), origin.to_string());
        std::thread::Builder::new().name("camera-control".into()).spawn(move || {
            match Place::find(&origin) {
                Ok(place) => {
                    *found.lock().unwrap_or_else(|e| e.into_inner()) = Some(place.clone());
                    control.run(number, &place, &met);
                }
                Err(trouble) => control.answered(number, Err(trouble), &[], &met),
            }
        }).map_err(|e| Trouble::Unreachable(e.to_string()))?;
        let mut asked = false;
        let mut inner = self.lock();
        loop {
            if stop.stopped() {
                return Err(Trouble::Stopped);
            }
            if inner.wants_key.is_some() && !std::mem::replace(&mut asked, true) {
                drop(inner);
                asks_key();
                inner = self.lock();
                continue;
            }
            match (&inner.outcome, &inner.now) {
                (Some(Err(trouble)), _) => return Err(trouble.clone()),
                (Some(Ok(())), Some(camera)) => {
                    let camera = camera.clone();
                    drop(inner);
                    let place = place.lock().unwrap_or_else(|e| e.into_inner()).take().ok_or(Trouble::Stopped)?;
                    return Ok((connection, camera, place));
                }
                _ => inner = self.changed.wait_timeout(inner, STOP_POLL).unwrap_or_else(|e| e.into_inner()).0,
            }
        }
    }

    fn run(&self, number: u64, place: &Place, met: &Met) {
        let agent = agent();
        while let Some(step) = self.wait(number) {
            match step {
                Step::Ask(key) => self.answered(number, ask(&agent, place, &key, None), &[], met),
                Step::Change(key, changes) => {
                    self.answered(number, ask(&agent, place, &key, Some(&changes)), &changes, met);
                    std::thread::sleep(PACE);
                }
                Step::Tell(watcher, state, whole) => watcher(state, whole),
            }
        }
    }

    /// Waits for something to do on this connection; None once it's over.
    fn wait(&self, number: u64) -> Option<Step> {
        let mut inner = self.lock();
        loop {
            if !inner.connected || inner.connection != number {
                return None;
            }
            inner = match inner.next() {
                Ok(step) => return Some(step),
                Err(time) => self.changed.wait_timeout(inner, time.unwrap_or(ASK_EVERY)).unwrap_or_else(|e| e.into_inner()).0,
            };
        }
    }

    fn answered(&self, number: u64, answer: Result<Camera, Trouble>, ours: &[(String, Value)], met: &Met) {
        let mut inner = self.lock();
        if !inner.connected || inner.connection != number {
            return;
        }
        inner.ask_at = Some(Instant::now() + ASK_EVERY);
        let first = !matches!(inner.outcome, Some(Ok(())));
        match answer {
            Ok(camera) => {
                if first {
                    met(&camera);
                }
                inner.outcome = Some(Ok(()));
                inner.take_in(camera, ours);
            }
            Err(Trouble::Key) => {
                inner.wants_key = Some(!inner.key.is_empty());
                // The next key's first answer is a new meeting, and the card starts over with it
                (inner.outcome, inner.told, inner.tell, inner.check) = (None, false, true, true);
            }
            Err(trouble) if first => inner.outcome = Some(Err(trouble)),
            Err(Trouble::Said(text)) if !ours.is_empty() => {
                for (name, _) in ours {
                    inner.wanted.remove(name);
                }
                (inner.refused, inner.tell) = (text, true);
            }
            Err(_) => inner.check = true,
        }
        drop(inner);
        self.changed.notify_all();
    }
}

/// What the stream's plugins talk to.
pub(super) struct Client(pub(super) Arc<Control>);

impl ControlClient for Client {
    fn send(&self, body: &Value) -> Result<(), String> {
        let mut inner = self.0.lock();
        if action(body) == "camera_key" {
            let key = body.get("value").and_then(Value::as_str).unwrap_or("").trim();
            if inner.wants_key.is_some() {
                if key.is_empty() || key.len() > MAX_KEY || !key.bytes().all(|b| b.is_ascii_graphic()) {
                    (inner.wants_key, inner.tell) = (Some(true), true);
                } else {
                    (inner.key, inner.wants_key, inner.ask_at) = (key.into(), None, None);
                }
            }
        } else if inner.told {
            inner.take_body(body);
        } else {
            let same = |b: &Value| action(b) == action(body) && b.get("name") == body.get("name");
            inner.waiting.retain(|b| !same(b));
            if inner.waiting.len() < MAX_WAITING {
                inner.waiting.push(body.clone());
            }
        }
        drop(inner);
        self.0.changed.notify_all();
        Ok(())
    }

    fn state(&self) -> Result<Value, String> {
        self.0.lock().state().ok_or_else(|| "the camera hasn't said how it is".into())
    }

    fn has_audio(&self) -> bool {
        false
    }

    fn queues(&self) -> bool {
        true
    }

    fn watch(&self, on_state: Box<dyn Fn(Value, bool) + Send + Sync>) {
        let mut inner = self.0.lock();
        inner.watcher = Some(on_state.into());
        (inner.watched_at, inner.told, inner.tell) = (Some(Instant::now()), false, true);
        drop(inner);
        self.0.changed.notify_all();
    }
}

/// The camera's video, which keeps the connection to its controls for as long as it's read.
pub(super) struct WithControls {
    pub feed: Box<dyn VideoFeed>,
    pub _connection: Connection,
}

impl VideoFeed for WithControls {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        self.feed.read()
    }
    fn stopper(&self) -> Box<dyn FeedStopper> {
        self.feed.stopper()
    }
    fn decoded(&mut self) {
        self.feed.decoded();
    }
    fn decoded_flag(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        self.feed.decoded_flag()
    }
    fn skipped_frames(&self) -> Option<Arc<std::sync::atomic::AtomicU32>> {
        self.feed.skipped_frames()
    }
    fn frame_rate(&self) -> Option<telescope_core::frame_rate::SharedRate> {
        self.feed.frame_rate()
    }
    fn is_keyframe(&self, data: &[u8]) -> bool {
        self.feed.is_keyframe(data)
    }
    fn packetized(&self) -> bool {
        self.feed.packetized()
    }
    fn request_keyframe(&mut self) -> bool {
        self.feed.request_keyframe()
    }
    fn show_at_ns(&mut self) -> Option<u64> {
        self.feed.show_at_ns()
    }
    fn send_sound_to(&mut self, sink: Box<dyn telescope_core::audio::SoundSink>) {
        self.feed.send_sound_to(sink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_leads_to_this_computer_is_turned_down_and_the_video_goes_where_the_name_did() {
        let ips = |list: &[&str]| list.iter().map(|ip| ip.parse().unwrap()).collect::<Vec<IpAddr>>();
        assert_eq!(usable("camera.local", ips(&["127.0.0.1", "::1", "0.0.0.0"]).into_iter()), None);
        assert_eq!(usable("camera.local", ips(&["2001:db8::7", "127.0.0.1", "192.0.2.7"]).into_iter()), Some("192.0.2.7".parse().unwrap()));
        assert_eq!(usable("localhost", ips(&["127.0.0.1"]).into_iter()), Some("127.0.0.1".parse().unwrap()));

        let place = |ip: &str| Place { origin: "http://camera.local:81".into(), ip: ip.parse().ok() };
        assert_eq!(place("192.0.2.7").pinned("http://camera.local:81/stream?a=1"), ("http://192.0.2.7:81/stream?a=1".into(), Some("camera.local:81".into())));
        assert_eq!(place("2001:db8::7").pinned("rtsp://me:pw@camera.local/live").0, "rtsp://me:pw@[2001:db8::7]/live");
        assert_eq!(place("").pinned("https://camera.local/stream"), ("https://camera.local/stream".into(), None));
    }
}
