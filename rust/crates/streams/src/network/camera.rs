//! Talking to a camera that has Telescope's camera API: one thread per connection asks how it is and sends what people change. Nothing else
//! waits for the camera, so one that is slow or gone never holds up the picture or the window.

use super::camera_api::{group_of, BadAnswer, Camera, MAX_ANSWER, PATH};
use super::client::{Client, HttpError, Stop};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::control_groups::GROUPS;
use telescope_core::i18n::tr;
use telescope_core::media::FeedStopper;
use telescope_core::names::clean_name;
use telescope_core::source::{ControlClient, CONTROLS, MISSING_CONTROLS};
use url::Url;

/// How patient Telescope is with a camera.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Asking {
    /// How long one request may take from its start to the last byte of the answer.
    pub answer: Duration,
    /// How often the camera is asked again, for what was changed on it.
    pub every: Duration,
}

impl Default for Asking {
    fn default() -> Self {
        Self { answer: Duration::from_secs(5), every: Duration::from_secs(3) }
    }
}

/// While the camera is still on its way to a value, like a zoom with a motor.
const ASK_MOVING: Duration = Duration::from_millis(300);
/// By then it's there, or going somewhere else.
const MOVING_TIME: Duration = Duration::from_secs(10);
/// So many requests in a row without an answer, and the card says so.
const SILENT_AFTER: u32 = 2;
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
    /// No answer at all.
    Http(HttpError),
    /// It wants a key, or another one than it got.
    Key,
    /// Whatever answered has no camera API.
    NotACamera,
    TooNew,
    /// What the camera itself says is wrong, cleaned.
    Said(String),
    /// It names no video, or one on another device.
    NoVideo,
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Trouble::Http(error) => error.fmt(f),
            Trouble::Key => write!(f, "the camera wants a key"),
            Trouble::NotACamera => write!(f, "the answer isn't the camera API's"),
            Trouble::TooNew => write!(f, "the camera API is a later version"),
            Trouble::Said(_) => write!(f, "the camera answered with an error"),
            Trouble::NoVideo => write!(f, "no usable video address"),
        }
    }
}

impl From<HttpError> for Trouble {
    fn from(e: HttpError) -> Self {
        Trouble::Http(e)
    }
}

/// One request: how the camera is, or `changes` to it. Both are answered with how it is then.
fn ask(client: &Client, api: &Url, changes: Option<&[(String, Value)]>, time: Duration) -> Result<Camera, Trouble> {
    let changed = changes.is_some();
    let changes = changes.map(|changes| Value::Object(changes.iter().cloned().collect::<Map<_, _>>()).to_string());
    let answer = client.ask_camera(api, changes, time, MAX_ANSWER)?;
    match answer.status {
        401 if !answer.wants_login => Err(Trouble::Key),
        200..=299 => match Camera::read(&answer.body) {
            // Many devices only say OK to a change
            Err(BadAnswer::NotACamera) if changed => ask(client, api, None, time),
            read => read.map_err(|bad| if bad == BadAnswer::TooNew { Trouble::TooNew } else { Trouble::NotACamera }),
        },
        status => {
            let said = serde_json::from_slice::<Value>(&answer.body).ok().and_then(|v| Some(clean_name(v.get("error")?.as_str()?)));
            Err(said.filter(|s| !s.is_empty() && !answer.wants_login && status != 404).map_or(Trouble::NotACamera, Trouble::Said))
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
    /// What was set from here and isn't there yet, with where it was last.
    moving: BTreeMap<String, Value>,
    /// Requests in a row that got no answer.
    unanswered: u32,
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
    asking: Asking,
}

/// One connection to the camera, over when this is dropped.
pub(super) struct Connection {
    control: Arc<Control>,
    number: u64,
    /// Ends a request the camera hasn't answered yet.
    stop: Stop,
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
        self.stop.stop();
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

/// The same value, or a number as near as rounding gets.
fn is_close(a: &Value, b: &Value) -> bool {
    a == b || a.as_f64().zip(b.as_f64()).is_some_and(|(a, b)| (a - b).abs() <= 0.005 * a.abs().max(b.abs()))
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
        self.moving.contains_key(name) || self.sent.get(name).is_some_and(|at| at.elapsed() < OWN_CHANGE)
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
        let before = std::mem::take(&mut self.moving);
        for name in ours.iter().map(|(name, _)| name).chain(before.keys().filter(|name| ours.iter().all(|(o, _)| o != *name))) {
            let (Some(wanted), Some(now)) = (self.wanted.get(name), camera.value(name)) else { continue };
            let there = is_close(&now, wanted);
            let new = ours.iter().any(|(o, _)| o == name);
            let waits = self.sent.get(name).is_some_and(|at| at.elapsed() < MOVING_TIME);
            if !there && waits && (new || before.get(name) != Some(&now)) {
                self.moving.insert(name.clone(), now);
                continue;
            }
            // It ended up somewhere else, which the card has to show
            if !there {
                self.moved_by_camera(name);
                self.tell = true;
            }
            // As near as the camera got is what it is asked for from now on
            self.wanted.insert(name.clone(), now);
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

    /// The card takes the control's group from the camera, as it only does for one the camera changed itself.
    fn moved_by_camera(&mut self, name: &str) {
        if let Some(group) = group_of(name) {
            *self.revs.entry(group).or_default() += 1;
            self.by_camera.insert(group, true);
        }
    }

    /// The camera turned these changes down: they're no longer wanted, and the card goes back to what the camera has.
    fn turned_down(&mut self, ours: &[(String, Value)], why: String) {
        for (name, _) in ours {
            self.wanted.remove(name);
            self.held.retain(|g| Some(*g) != group_of(name));
            self.moved_by_camera(name);
        }
        (self.refused, self.tell) = (why, true);
    }

    fn state(&self) -> Option<Value> {
        if let Some(refused) = self.wants_key {
            return Some(json!({MISSING_CONTROLS: CONTROLS, "needs_key": true, "key_refused": refused}));
        }
        // One on its way is shown where it goes
        let mut state = self.now.as_ref()?.with(self.moving.keys().filter_map(|name| self.wanted.get_key_value(name))).to_state();
        state["revs"] = json!(self.revs);
        state["origin"] = self.by_camera.iter().map(|(g, camera)| (g.to_string(), Value::from(if *camera { "phone" } else { "computer" }))).collect::<Map<_, _>>().into();
        let silent = self.unanswered >= SILENT_AFTER;
        state["refused_text"] = if silent { tr("The camera isn't answering. Your changes don't reach it.").into() } else { json!(self.refused) };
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
    #[cfg(test)]
    pub fn asking(asking: Asking) -> Self {
        Self { asking, ..Self::default() }
    }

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
        inner.moving.clear();
        inner.refused.clear();
        (inner.told, inner.watched_at, inner.last) = (false, None, None);
    }

    /// The key that got the last answer.
    pub fn key(&self) -> String {
        self.lock().key.clone()
    }

    /// Connects to the camera `client` is for and waits for its first answer, however long it takes someone to enter a key it wants (`asks_key`
    /// is called once then). The connection asks and tells on until it's dropped.
    pub fn connect(self: &Arc<Self>, client: &Client, origin: &Url, key: String, asks_key: impl Fn(), met: Met) -> Result<(Connection, Camera), Trouble> {
        let mut inner = self.lock();
        inner.connection += 1;
        let number = inner.connection;
        (inner.connected, inner.key, inner.wants_key, inner.outcome, inner.now, inner.ask_at) = (true, key, None, None, None, None);
        inner.pending.clear();
        inner.moving.clear();
        inner.unanswered = 0;
        drop(inner);
        let connection = Connection { control: self.clone(), number, stop: client.stopper() };
        self.changed.notify_all();
        let api = origin.join(PATH).map_err(|_| Trouble::NotACamera)?;
        let (control, asking) = (self.clone(), client.clone());
        std::thread::Builder::new().name("camera-control".into()).spawn(move || control.run(number, &asking, &api, &met))
            .map_err(|e| HttpError::Unreachable(e.to_string()))?;
        let mut asked = false;
        let mut inner = self.lock();
        loop {
            if client.stopped() {
                return Err(HttpError::Stopped.into());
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
                    return Ok((connection, camera));
                }
                _ => inner = self.changed.wait_timeout(inner, STOP_POLL).unwrap_or_else(|e| e.into_inner()).0,
            }
        }
    }

    fn run(&self, number: u64, client: &Client, api: &Url, met: &Met) {
        while let Some(step) = self.wait(number) {
            match step {
                Step::Ask(key) => {
                    client.use_key(&key);
                    self.answered(number, ask(client, api, None, self.asking.answer), &[], met);
                }
                Step::Change(key, changes) => {
                    client.use_key(&key);
                    self.answered(number, ask(client, api, Some(&changes), self.asking.answer), &changes, met);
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
                Err(time) => self.changed.wait_timeout(inner, time.unwrap_or(self.asking.every)).unwrap_or_else(|e| e.into_inner()).0,
            };
        }
    }

    fn answered(&self, number: u64, answer: Result<Camera, Trouble>, ours: &[(String, Value)], met: &Met) {
        let mut inner = self.lock();
        if !inner.connected || inner.connection != number {
            return;
        }
        let first = !matches!(inner.outcome, Some(Ok(())));
        let was_silent = inner.unanswered >= SILENT_AFTER;
        inner.unanswered = if matches!(answer, Err(Trouble::Http(_))) { inner.unanswered.saturating_add(1) } else { 0 };
        inner.tell |= was_silent != (inner.unanswered >= SILENT_AFTER);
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
            Err(Trouble::Said(text)) if !ours.is_empty() => inner.turned_down(ours, text),
            Err(_) => inner.check = true,
        }
        inner.ask_at = Some(Instant::now() + if inner.moving.is_empty() { self.asking.every } else { ASK_MOVING });
        drop(inner);
        self.changed.notify_all();
    }
}

/// What the stream's plugins talk to.
pub(super) struct Card(pub(super) Arc<Control>);

impl ControlClient for Card {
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
