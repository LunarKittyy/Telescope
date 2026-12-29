//! A LensLink phone's camera controls: the Camera card's /v1/control bodies go out as CONTROL commands over the connection the video comes in on.
//! Nothing here waits for the phone: a writer thread per connection sends what is queued, so frames and the window never do.

use super::protocol;
use super::state::{Snapshot, ANTI_FLICKER, EV_STEP, NEAR, QUALITY, STABILIZATION};
use telescope_core::socket::SocketWriter;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::control_groups::{group_of, GROUPS};
use telescope_core::source::ControlClient;

const SEND_TIME: Duration = Duration::from_secs(3);
/// Between two commands, so a dragged slider sends its newest value and not each one on the way.
const PACE: Duration = Duration::from_millis(20);
/// The most a Stop waits for its command to go out.
const STOP_TIME: Duration = Duration::from_millis(100);
/// The settings sent at the start are in the phone's state by then.
const SETTLE: Duration = Duration::from_millis(1500);
/// How long after a command a change in what it sets is still its doing.
const OWN_CHANGE: Duration = Duration::from_millis(1500);

type Watcher = Arc<dyn Fn(Value, bool) + Send + Sync>;

#[derive(Default)]
struct Inner {
    /// Counts the connections; `connected` says whether the newest is still there.
    connection: u64,
    connected: bool,
    /// Commands that go out before anything is known of the camera.
    first: VecDeque<Value>,
    /// Bodies waiting for the phone's state, which says how to put them.
    queue: VecDeque<(&'static str, Value)>,
    /// The newest body of each kind, sent again on a new connection. What the phone changed itself leaves it.
    wanted: BTreeMap<&'static str, Value>,
    /// The state on this connection.
    now: Option<Snapshot>,
    /// The last state, also from the connection before.
    last: Option<Snapshot>,
    revs: BTreeMap<&'static str, u64>,
    by_phone: BTreeMap<&'static str, bool>,
    sent: BTreeMap<&'static str, Instant>,
    /// Groups frozen where auto had them: the values that come back are the phone's.
    held: Vec<&'static str>,
    /// The next armed standby phone is asked to start its camera, once per Start.
    start: bool,
    /// Its camera runs because we asked, so a Stop here turns it off again.
    started: bool,
    /// An app is using the virtual camera this phone's picture goes to.
    on_air: bool,
    /// The writer is in the middle of a command.
    sending: bool,
    watcher: Option<Watcher>,
    /// Whether the watcher has had a whole state.
    told: bool,
    tell_at: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Control {
    inner: Mutex<Inner>,
    changed: Condvar,
    /// The name the phone said it has at its last connection.
    phone_name: Mutex<String>,
}

/// One connection's share of the controls, let go of when the feed is dropped.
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
            inner.tell_at = None;
            inner.first.clear();
            inner.queue.clear();
        }
        drop(inner);
        self.control.changed.notify_all();
    }
}

impl Connection {
    /// A STATE packet arrived.
    pub(super) fn state(&self, state: &Value) {
        let snapshot = Snapshot::parse(state);
        let mut inner = self.control.lock();
        if inner.connection == self.number {
            inner.take_in(snapshot);
            drop(inner);
            self.control.changed.notify_all();
        }
    }

    pub(super) fn set_phone_name(&self, name: String) {
        *self.control.phone_name.lock().unwrap_or_else(|e| e.into_inner()) = name;
    }

    /// Sends a command as it is, ahead of the camera's settings.
    pub(super) fn send(&self, command: Value) {
        let mut inner = self.control.lock();
        if inner.connection == self.number {
            inner.first.push_back(command);
            drop(inner);
            self.control.changed.notify_all();
        }
    }
}

impl Connection {
    /// Says who is calling, and whether the phone is on air: it forgets both with each connection.
    pub(super) fn greet(&self, usb: bool) {
        let host = telescope_core::redact::host_name().unwrap_or_default();
        let host = telescope_core::names::clean_name(host.split('.').next().unwrap_or(""));
        self.send(json!({"cmd": "identify", "host": host, "obs": "", "transport": if usb { "usb" } else { "lan" }}));
        let on_air = self.control.lock().on_air;
        if on_air {
            self.send(tally(true));
        }
    }

    /// Asks a phone in standby to start its camera, if a Start is still waiting for that.
    pub(super) fn start_camera(&self) -> bool {
        let mut inner = self.control.lock();
        let start = std::mem::take(&mut inner.start);
        inner.started |= start;
        drop(inner);
        if start {
            self.send(json!({"cmd": "start_stream"}));
        }
        start
    }

    /// The phone streams. Stopped there later, it isn't started from here again.
    pub(super) fn camera_runs(&self) {
        self.control.lock().start = false;
    }
}

fn tally(on_air: bool) -> Value {
    json!({"cmd": "tally", "program": on_air, "preview": false, "sync": "off"})
}

/// What a body is about; a newer one of the same kind replaces one still waiting. None for what LensLink has no command for.
fn kind_of(action: &str) -> Option<&'static str> {
    Some(match action {
        "auto" | "exposure" | "exposure_hold" => "exposure",
        "ae_comp" => "ae_comp",
        "wb_auto" | "wb_kelvin" | "wb_hold" | "wb_point_hold" => "wb",
        "focus_distance" => "focus_distance",
        "focus_mode" | "focus_hold" => "focus_mode",
        "zoom" => "zoom",
        "camera" => "camera",
        "torch" => "torch",
        "stabilization" => "stabilization",
        "anti_flicker" => "anti_flicker",
        "format" | "resolution" | "fps_target" => "format",
        "phone_quality" => "phone_quality",
        "mic" => "mic",
        _ => return None,
    })
}

/// The order a new connection gets them in: the lens first, since the rest is set on it.
const ORDER: [&str; 13] = ["camera", "format", "phone_quality", "mic", "stabilization", "anti_flicker", "exposure", "ae_comp", "wb", "focus_distance", "focus_mode", "zoom", "torch"];

impl Inner {
    fn take_in(&mut self, snapshot: Snapshot) {
        let first = self.now.is_none();
        self.follow_format(&snapshot);
        let changed = match &self.last {
            Some(last) => snapshot.changed(last),
            None => GROUPS.to_vec(),
        };
        for group_name in changed.into_iter().filter(|g| GROUPS.contains(g)) {
            let ours = self.wanted.iter().any(|(_, body)| group(body) == Some(group_name));
            let lately = self.sent.get(group_name).is_some_and(|at| at.elapsed() < OWN_CHANGE);
            let held = self.held.contains(&group_name);
            // A new connection's first state is from before our settings. The lens's ranges are the phone's to say whoever picked it
            let by_phone = group_name == "lens" || held || !(lately || first && ours);
            *self.revs.entry(group_name).or_default() += 1;
            self.by_phone.insert(group_name, by_phone);
            if held {
                self.held.retain(|g| *g != group_name);
                self.keep_held(group_name, &snapshot);
            } else if by_phone && !lately && !(first && ours) {
                self.wanted.retain(|_, body| group(body) != Some(group_name));
            }
        }
        if first {
            self.tell_at = Some(Instant::now() + SETTLE);
        } else if self.tell_at.is_none() {
            self.tell_at = Some(Instant::now());
        }
        self.last = Some(snapshot.clone());
        self.now = Some(snapshot);
    }

    /// A format the phone moved to by itself is what it keeps: ours isn't sent to it again.
    fn follow_format(&mut self, snapshot: &Snapshot) {
        let Some(last) = self.last.as_ref().filter(|_| self.now.is_some()) else { return };
        let lately = |key: &str| self.sent.get(key).is_some_and(|at| at.elapsed() < OWN_CHANGE);
        let (was, is) = (&last.format, &snapshot.format);
        if (was.size, was.fps) != (is.size, is.fps) && !lately("format") && !lately("lens") {
            self.wanted.remove("format");
        }
        if was.quality != is.quality && !lately("quality") {
            self.wanted.remove("phone_quality");
        }
        // A mic that drops off the list and back isn't a pick on the phone
        if last.mics.list == snapshot.mics.list && last.mics.current != snapshot.mics.current && !lately("mic") {
            self.wanted.remove("mic");
        }
    }

    /// A new connection gets the values a hold froze, not another hold.
    fn keep_held(&mut self, group: &str, now: &Snapshot) {
        match group {
            "exposure" => {
                let Some(exposure) = &now.exposure else { return };
                let half = match (exposure.iso_manual, exposure.shutter_manual) { (true, false) => "iso", (false, true) => "shutter", _ => "" };
                self.wanted.insert("exposure", json!({"action": "exposure", "half": half, "iso": exposure.iso, "shutter": exposure.shutter_ns}));
            }
            "wb" => {
                self.wanted.insert("wb", json!({"action": "wb_kelvin", "kelvin": now.kelvin, "tint": now.tint}));
            }
            _ => {
                self.wanted.insert("focus_distance", json!({"action": "focus_distance", "value": now.lens_position.map(|p| (1.0 - p) * NEAR)}));
                self.wanted.insert("focus_mode", json!({"action": "focus_mode", "value": "manual"}));
            }
        }
    }

    fn state(&self) -> Option<Value> {
        let mut state = self.now.as_ref()?.to_state();
        state["revs"] = json!(self.revs);
        state["origin"] = self.by_phone.iter().map(|(g, phone)| (g.to_string(), Value::from(if *phone { "phone" } else { "computer" }))).collect::<serde_json::Map<_, _>>().into();
        Some(state)
    }

    /// The commands that do what a body asks on this phone.
    fn commands(&self, body: &Value) -> Vec<Value> {
        let Some(now) = &self.now else { return Vec::new() };
        let number = |key: &str| body.get(key).and_then(Value::as_f64).filter(|v| v.is_finite());
        let value = body.get("value").and_then(Value::as_str).unwrap_or("");
        let half = body.get("half").and_then(Value::as_str).unwrap_or("");
        let manual = |iso: Option<f64>, shutter_ns: Option<f64>| {
            let mut command = json!({"cmd": "exposure"});
            if now.halves && !half.is_empty() {
                command["isoMode"] = if half == "iso" { "manual" } else { "auto" }.into();
                command["shutterMode"] = if half == "iso" { "auto" } else { "manual" }.into();
            } else {
                command["mode"] = "manual".into();
            }
            if let Some(iso) = iso.filter(|_| half != "shutter") {
                command["iso"] = (iso.round() as i64).into();
            }
            if let Some(ns) = shutter_ns.filter(|_| half != "iso") {
                command["shutterSeconds"] = (ns / 1e9).into();
            }
            command
        };
        let lock = |target: &str| json!({"cmd": "lock", "target": target, "on": true});
        let focus = |distance: Option<f64>| {
            let mut command = json!({"cmd": "focus", "mode": "locked"});
            if let Some(d) = distance {
                command["lensPosition"] = (((1.0 - d / NEAR).clamp(0.0, 1.0) * 1e4).round() / 1e4).into();
            }
            command
        };
        let one = |command: Value| vec![command];
        match action(body) {
            _ if !self.has_control(now, action(body)) => Vec::new(),
            "auto" => one(json!({"cmd": "exposure", "mode": "auto"})),
            "exposure" => one(manual(number("iso"), number("shutter"))),
            "exposure_hold" => match half {
                "iso" | "shutter" if now.halves && now.locks => {
                    let other = if half == "iso" { "shutterMode" } else { "isoMode" };
                    vec![lock(half), json!({"cmd": "exposure", other: "auto"})]
                }
                "" if now.locks => one(lock("exposure")),
                _ => {
                    let seen = now.exposure.clone().unwrap_or_default();
                    one(manual(seen.iso.map(|v| v as f64), seen.shutter_ns.map(|v| v as f64)))
                }
            },
            "ae_comp" => number("value").map(|steps| json!({"cmd": "exposure_bias", "value": (steps * EV_STEP * 10.0).round() / 10.0})).into_iter().collect(),
            "wb_auto" => one(json!({"cmd": "white_balance", "mode": "auto"})),
            "wb_point_hold" if now.locks => number("x").zip(number("y"))
                .map(|(x, y)| json!({"cmd": "white_balance", "mode": "calibrate", "x": x.clamp(0.0, 1.0), "y": y.clamp(0.0, 1.0)})).into_iter().collect(),
            "wb_hold" if now.locks => one(lock("whiteBalance")),
            "wb_hold" => now.kelvin.map(|k| json!({"cmd": "white_balance", "mode": "locked", "temperature": k, "tint": now.tint})).into_iter().collect(),
            "wb_kelvin" => number("kelvin")
                .map(|k| json!({"cmd": "white_balance", "mode": "locked", "temperature": k.round() as i64, "tint": number("tint").unwrap_or(0.0).round() as i64}))
                .into_iter().collect(),
            "focus_hold" if now.locks => one(lock("focus")),
            "focus_hold" => one(focus(now.lens_position.map(|p| (1.0 - p) * NEAR))),
            "focus_mode" if value == "manual" => one(focus(self.wanted.get("focus_distance").and_then(|b| b["value"].as_f64()))),
            "focus_mode" => one(json!({"cmd": "focus", "mode": "auto"})),
            // Only with the focus on Manual: the card sends the distance just before it says so
            "focus_distance" if self.wanted.get("focus_mode").is_some_and(|b| b["value"] == "manual" || b["action"] == "focus_hold") => one(focus(number("value"))),
            "zoom" => number("ratio").map(|ratio| json!({"cmd": "zoom", "value": (ratio * 1000.0).round() / 1000.0})).into_iter().collect(),
            "camera" => body["id"].as_str().filter(|id| now.has_lens(id) && now.lens.as_deref() != Some(*id))
                .map(|id| json!({"cmd": "selectLens", "label": id})).into_iter().collect(),
            "format" => self.set_format(now, body),
            "phone_quality" if QUALITY.contains(&value) && now.format.quality != Some(value) => one(json!({"cmd": "set_quality", "quality": value})),
            "mic" if now.mics.current.as_deref() != Some(value) && now.mics.list.iter().any(|(id, _)| id == value) => one(json!({"cmd": "mic", "id": value})),
            "torch" => one(json!({"cmd": "flashlight", "on": body["value"] == "1" || body["value"] == 1})),
            "stabilization" if STABILIZATION.contains(&value) => one(json!({"cmd": "stabilization", "mode": value})),
            "anti_flicker" if ANTI_FLICKER.contains(&value) => one(json!({"cmd": "anti_flicker", "mode": value})),
            _ => Vec::new(),
        }
    }

    /// Only what the phone lists and isn't at already is asked for, in one command.
    fn set_format(&self, now: &Snapshot, body: &Value) -> Vec<Value> {
        let format = &now.format;
        let number = |key: &str| body.get(key).and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok());
        let size = number("width").zip(number("height")).filter(|wanted| format.size != Some(*wanted))
            .and_then(|wanted| format.sizes.iter().find(|s| (s.width, s.height) == wanted));
        let fps = number("fps").filter(|wanted| format.fps != Some(*wanted) && format.rates.contains(wanted));
        if size.is_none() && fps.is_none() {
            return Vec::new();
        }
        let mut command = json!({"cmd": "set_format"});
        if let Some(size) = size {
            command["resolution"] = size.label.as_str().into();
        }
        if let Some(fps) = fps {
            command["fps"] = fps.into();
        }
        vec![command]
    }

    /// Nothing is sent for what the phone doesn't say it has.
    fn has_control(&self, now: &Snapshot, action: &str) -> bool {
        let missing = |name: &str| now.missing().contains(&name);
        !match kind_of(action) {
            Some("exposure") => missing("exposure"),
            Some("ae_comp") => missing("brightness"),
            Some("wb") => missing("white_balance"),
            Some("focus_mode" | "focus_distance") => missing("focus"),
            Some("zoom") => now.zoom.is_none(),
            Some("phone_quality") => now.format.quality.is_none(),
            Some(kind @ ("torch" | "stabilization" | "anti_flicker")) => missing(kind),
            _ => false,
        }
    }
}

/// The group a body changes. Only LensLink has focus_hold, wb_point_hold and the format ones, so core doesn't know them.
fn group(body: &Value) -> Option<&'static str> {
    match action(body) {
        "focus_hold" => Some("focus"),
        "wb_point_hold" => Some("wb"),
        "format" => Some("format"),
        "phone_quality" => Some("quality"),
        "mic" => Some("mic"),
        action => group_of(action),
    }
}

fn action(body: &Value) -> &str {
    body.get("action").and_then(Value::as_str).unwrap_or("")
}

enum Step {
    Send(Vec<Value>),
    Tell(Watcher, Value, bool),
}

impl Control {
    pub(super) fn phone_name(&self) -> String {
        self.phone_name.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Goes on as if 1.6 seconds had passed since the phone said `once` holds.
    #[cfg(test)]
    pub(super) fn skip_ahead(&self, once: impl Fn(&Value) -> bool) {
        let mut inner = self.lock();
        while !inner.last.as_ref().is_some_and(|last| once(&last.to_state())) {
            drop(inner);
            std::thread::sleep(Duration::from_millis(1));
            inner = self.lock();
        }
        let inner = &mut *inner;
        inner.sent.values_mut().chain(&mut inner.tell_at).for_each(|at| *at -= Duration::from_millis(1600));
        self.changed.notify_all();
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A stream is about to start: what an earlier one asked for doesn't count any more.
    pub(super) fn begin(&self) {
        let mut inner = self.lock();
        inner.wanted.clear();
        inner.queue.clear();
        inner.held.clear();
        inner.sent.clear();
        // `started` stays: a restart goes through here too, and only a Stop turns the camera off
        inner.start = true;
    }

    /// Turns the phone's camera off if it was turned on from here. The connection ends right after this, so the command gets a moment to go out.
    /// Without one the camera is still this app's to turn off after the next stream.
    pub(super) fn stop_camera(&self) {
        let mut inner = self.lock();
        inner.start = false;
        if !inner.connected || !std::mem::take(&mut inner.started) {
            return;
        }
        inner.first.push_back(json!({"cmd": "stop_stream"}));
        self.changed.notify_all();
        let _ = self.changed.wait_timeout_while(inner, STOP_TIME, |i| i.connected && (i.sending || !i.first.is_empty()));
    }

    pub(super) fn set_on_air(&self, on_air: bool) {
        let mut inner = self.lock();
        if std::mem::replace(&mut inner.on_air, on_air) != on_air && inner.connected {
            inner.first.push_back(tally(on_air));
            drop(inner);
            self.changed.notify_all();
        }
    }

    /// Follows a new connection, which gets the settings again once its state is known.
    pub(super) fn connected(self: &Arc<Self>, socket: SocketWriter) -> Connection {
        let mut inner = self.lock();
        inner.connection += 1;
        inner.connected = true;
        inner.sending = false;
        inner.now = None;
        inner.first.clear();
        inner.held.clear();
        inner.queue = ORDER.iter().filter_map(|kind| Some((*kind, inner.wanted.get(kind)?.clone()))).collect();
        let number = inner.connection;
        drop(inner);
        self.changed.notify_all();
        let control = self.clone();
        // Without the thread there are no controls, but there is a picture
        let _ = std::thread::Builder::new().name("lenslink-control".into()).spawn(move || control.write(number, &socket));
        Connection { control: self.clone(), number }
    }

    fn write(&self, number: u64, socket: &SocketWriter) {
        while let Some(step) = self.next(number) {
            match step {
                Step::Send(commands) => {
                    for command in commands {
                        if let Err(error) = socket.write_all(&protocol::control_packet(&command), Instant::now() + SEND_TIME) {
                            telescope_core::diagnostics::events().add("WARNING", &format!("LensLink: sending a command failed: {error}"));
                            return;
                        }
                    }
                    self.lock().sending = false;
                    self.changed.notify_all();
                    std::thread::sleep(PACE);
                }
                Step::Tell(watcher, state, whole) => watcher(state, whole),
            }
        }
    }

    /// Waits for something to do on this connection; None once it's gone.
    fn next(&self, number: u64) -> Option<Step> {
        let mut inner = self.lock();
        loop {
            if !inner.connected || inner.connection != number {
                return None;
            }
            if let Some(command) = inner.first.pop_front() {
                inner.sending = true;
                return Some(Step::Send(vec![command]));
            }
            while let Some((_, body)) = inner.now.is_some().then(|| inner.queue.pop_front()).flatten() {
                let commands = inner.commands(&body);
                if commands.is_empty() {
                    continue;
                }
                if let Some(group) = group(&body) {
                    inner.sent.insert(group, Instant::now());
                    // Brightness is in the exposure group but leaves a hold be
                    if action(&body) != "ae_comp" {
                        inner.held.retain(|g| *g != group);
                    }
                    if action(&body).ends_with("_hold") {
                        inner.held.push(group);
                    }
                }
                inner.sending = true;
                return Some(Step::Send(commands));
            }
            let now = Instant::now();
            let due = inner.tell_at.filter(|_| inner.watcher.is_some());
            if due.is_some_and(|at| at <= now) {
                inner.tell_at = None;
                if let (Some(watcher), Some(state)) = (inner.watcher.clone(), inner.state()) {
                    let whole = !std::mem::replace(&mut inner.told, true);
                    return Some(Step::Tell(watcher, state, whole));
                }
                continue;
            }
            inner = match due {
                Some(at) => self.changed.wait_timeout(inner, at - now).unwrap_or_else(|e| e.into_inner()).0,
                None => self.changed.wait(inner).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

/// Size and rate go to the phone together, since it checks them as a pair.
fn merged_format(before: Option<&Value>, body: &Value) -> Value {
    let mut merged = before.cloned().unwrap_or_else(|| json!({"action": "format"}));
    match action(body) {
        "resolution" => (merged["width"], merged["height"]) = (body["width"].clone(), body["height"].clone()),
        _ => merged["fps"] = body["value"].clone(),
    }
    merged
}

/// What the stream's plugins talk to.
pub(super) struct Client(pub(super) Arc<Control>);

impl ControlClient for Client {
    fn send(&self, body: &Value) -> Result<(), String> {
        let Some(kind) = kind_of(action(body)) else { return Ok(()) };
        // A phone's size and rate are only ever what someone picked, not a setting's default
        if matches!(kind, "format" | "phone_quality") && body.get("picked") != Some(&Value::Bool(true)) {
            return Ok(());
        }
        let mut inner = self.0.lock();
        let mut body = body.clone();
        if kind == "format" {
            body = merged_format(inner.wanted.get(kind), &body);
        }
        // Two in the queue keep their order, so the older one goes and the newer one is last
        inner.queue.retain(|(waiting, _)| *waiting != kind);
        inner.wanted.insert(kind, body.clone());
        if inner.connected {
            inner.queue.push_back((kind, body));
        }
        drop(inner);
        self.0.changed.notify_all();
        Ok(())
    }

    fn state(&self) -> Result<Value, String> {
        self.0.lock().state().ok_or_else(|| "the phone hasn't said how its camera is".into())
    }

    fn has_audio(&self) -> bool {
        true
    }

    fn queues(&self) -> bool {
        true
    }

    fn watch(&self, on_state: Box<dyn Fn(Value, bool) + Send + Sync>) {
        let mut inner = self.0.lock();
        inner.watcher = Some(on_state.into());
        inner.told = false;
        if inner.now.is_some() && inner.tell_at.is_none() {
            inner.tell_at = Some(Instant::now() + SETTLE);
        }
        drop(inner);
        self.0.changed.notify_all();
    }
}
