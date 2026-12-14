//! A stream's camera controls: sent from a queue on a thread of their own, coalesced by action,
//! sent again on a stalling link, and checked against the phone's /v1/state so a setting it lost goes out again.

use crate::https::{Error, PhoneAuth, Request, MAX_REPLY_BYTES};
use crate::session_client::truthy;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};
use telescope_core::control_groups::{group_of, is_locked, locked_in, phone_moved, revs_of, Revs, GROUPS};
use telescope_core::link::PhoneControl;

/// Each Next or Previous counts, so these go out one by one.
const NON_COALESCING: &[&str] = &["camera", "notes_scroll"];
/// Actions that go out at most once in this long, the latest value: each `zoom` makes the camera rebuild its repeating request, which at
/// 30 a second costs a third of a phone core and twice the skipped frames, and the crop this computer does covers the moves in between.
const PACED: &[(&str, Duration)] = &[("zoom", Duration::from_millis(100))];
/// What a phone that restarted its stream has forgotten, and gets again from resend_settings().
const SETTINGS: &[&str] = &["auto", "iso", "shutter", "exposure", "wb_auto", "wb_gains", "wb_kelvin", "ois", "focus_mode", "focus_distance", "ae_comp",
                            "nr_mode", "edge_mode", "black_level_lock", "jpeg_quality", "bitrate", "fps_target", "zoom", "low_light"];

/// How long one /v1/changes request may take: the phone holds it for 20 s.
const CHANGES_WAIT: Duration = Duration::from_secs(25);
/// Between tries when the phone didn't answer /v1/changes, and when it doesn't know it.
const CHANGES_RETRY: Duration = Duration::from_secs(2);
const CHANGES_ABSENT: Duration = Duration::from_secs(30);

/// A request lost on a stalling link is sent again, a little later each time, for this long. Every action sets a
/// value, so one that did arrive and only lost its reply does no harm arriving twice.
#[derive(Clone, Copy, Debug)]
pub struct Retry {
    pub for_: Duration,
    pub first_wait: Duration,
    pub max_wait: Duration,
}

impl Default for Retry {
    fn default() -> Self {
        Retry { for_: Duration::from_secs(15), first_wait: Duration::from_millis(250), max_wait: Duration::from_secs(2) }
    }
}

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object().and_then(|o| o.get(key))
}

/// int(value) as Python reads it; None where Python raises.
fn py_int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::String(s) => s.trim().replace('_', "").parse().ok(),
        _ => None,
    }
}

fn py_float(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// str(value) == "1", how the switches' values are read.
fn is_one(v: Option<&Value>) -> bool {
    match v {
        Some(Value::String(s)) => s == "1",
        Some(Value::Number(n)) => !n.is_f64() && n.as_i64() == Some(1),
        _ => false,
    }
}

/// state.get(key, default): the default only when the key is missing.
fn state_or<'a>(state: &'a Value, key: &str, default: &'a Value) -> &'a Value {
    get(state, key).unwrap_or(default)
}

/// The sent settings (action and params, in the order sent) that the phone's /v1/state doesn't show.
pub fn drifted_settings(settings: &[(String, Value)], state: &Value) -> Vec<Value> {
    if get(state, "cameras").is_none() {
        return Vec::new(); // not a whole state
    }
    let find = |action: &str| settings.iter().find(|(a, _)| a == action).map(|(_, p)| p);
    let index = |action: &str| settings.iter().position(|(a, _)| a == action);
    let after = |a: &str, b: &str| index(b).is_none() || index(a) > index(b);
    let mut out: Vec<Value> = Vec::new();
    // matches says whether the state shows the value; None is a value or state it can't read, which says nothing
    let mut check = |action: &str, matches: &dyn Fn(Option<&Value>) -> Option<bool>| {
        if let Some(params) = find(action) {
            if matches(get(params, "value")) == Some(false) {
                out.push(params.clone());
            }
        }
    };
    let (t, f, zero, one) = (Value::Bool(true), Value::Bool(false), Value::from(0), Value::from(1));
    let auto_on = truthy(Some(state_or(state, "auto", &t)));
    let mut first: Vec<Value> = Vec::new();
    // `exposure` sets both in one step: it counts when it was sent after the separate ones
    let combined = find("exposure").filter(|_| index("exposure") > index("iso") && index("exposure") > index("shutter") && after("exposure", "auto"));
    if let Some(exposure) = combined {
        let kept = !auto_on && {
            let or_zero = |k: &str| get(state, k).filter(|v| truthy(Some(v))).cloned().unwrap_or(Value::from(0));
            match (py_int(Some(&or_zero("iso"))), py_int(get(exposure, "iso")), py_int(Some(&or_zero("shutter_ns"))), py_int(get(exposure, "shutter"))) {
                (Some(a), Some(b), Some(c), Some(d)) => a == b && c == d,
                _ => true,
            }
        };
        if !kept {
            first.push(exposure.clone());
        }
    } else {
    match (find("iso"), find("shutter")) {
        (Some(iso), Some(shutter)) if truthy(Some(iso)) && truthy(Some(shutter)) && after("iso", "auto") && after("shutter", "auto") => {
            let kept = if auto_on {
                false
            } else {
                let or_zero = |k: &str| get(state, k).filter(|v| truthy(Some(v))).cloned().unwrap_or(Value::from(0));
                match (py_int(Some(&or_zero("iso"))), py_int(get(iso, "value")), py_int(Some(&or_zero("shutter_ns"))), py_int(get(shutter, "value"))) {
                    (Some(a), Some(b), Some(c), Some(d)) => a == b && c == d,
                    _ => true,
                }
            };
            if !kept {
                first.extend([iso.clone(), shutter.clone()]);
            }
        }
        _ => {
            if let Some(auto) = find("auto").filter(|_| !auto_on) {
                first.push(auto.clone());
            }
        }
    }
    }
    let wb_manual = truthy(get(state, "wb_manual"));
    let latest_wb = ["wb_auto", "wb_gains", "wb_kelvin"].into_iter().filter_map(|a| Some((index(a)?, a))).max().map(|(_, a)| a);
    match latest_wb {
        Some("wb_gains") => check("wb_gains", &|_| Some(wb_manual)),
        Some("wb_kelvin") => {
            // A phone that says its mode shows the Kelvin it was given; an older one only whether it's manual
            let shown = get(state, "wb_mode").and_then(Value::as_str).map(|m| (m == "kelvin", py_float(get(state, "wb_kelvin")), py_float(get(state, "wb_tint"))));
            if let Some(params) = find("wb_kelvin") {
                let (kelvin, tint) = (py_float(get(params, "kelvin")), py_float(get(params, "tint")));
                let near = |a: Option<f64>, b: Option<f64>, within: f64| a.zip(b).is_some_and(|(a, b)| (a - b).abs() <= within);
                let kept = match shown {
                    Some((true, k, t)) => near(k, kelvin, 1.0) && near(Some(t.unwrap_or(0.0)), Some(tint.unwrap_or(0.0)), 1.0),
                    Some((false, _, _)) => false,
                    None => wb_manual,
                };
                if !kept {
                    first.push(params.clone());
                }
            }
        }
        _ => check("wb_auto", &|_| Some(!wb_manual)),
    }
    let focus = get(state, "focus_mode").and_then(Value::as_str).filter(|f| *f == "continuous" || *f == "manual");
    if let Some(focus) = focus {
        check("focus_mode", &|v| Some(v == Some(&Value::from(focus))));
        if focus == "manual" {
            let zero_f = Value::from(0.0);
            let have = py_float(Some(state_or(state, "focus_distance", &zero_f)));
            check("focus_distance", &|v| Some((have? - py_float(v)?).abs() < 0.01));
        }
    }
    let int_check = |key: &str, default: &Value| {
        let have = py_int(Some(state_or(state, key, default)));
        move |v: Option<&Value>| Some(have? == py_int(v)?)
    };
    if auto_on {
        check("ae_comp", &int_check("ae_comp", &zero));
    }
    check("fps_target", &int_check("phone_fps", &zero));
    check("jpeg_quality", &int_check("jpeg_quality", &zero));
    let ois = truthy(Some(state_or(state, "ois", &t)));
    check("ois", &|v| Some(ois == is_one(v)));
    let lock = truthy(Some(state_or(state, "black_level_lock", &f)));
    check("black_level_lock", &|v| Some(lock == is_one(v)));
    check("nr_mode", &int_check("nr_mode", &one));
    check("edge_mode", &int_check("edge_mode", &one));
    if truthy(get(state, "low_light_toggle")) {
        // An older phone doesn't know it: sending it again wouldn't change that
        let low = truthy(Some(state_or(state, "low_light", &f)));
        check("low_light", &|v| Some(low == is_one(v)));
    }
    first.extend(out);
    first
}

enum Item {
    /// Sent as it is, in order.
    Each(Value),
    /// The latest value for this action, if seq is still its place in the queue.
    Latest(Option<String>, u64),
    Stop,
}

#[derive(Default)]
struct State {
    queue: VecDeque<Item>,
    /// action: (place in the queue, params), the latest of each.
    pending: HashMap<Option<String>, (u64, Value)>,
    seq: u64,
    /// The last of each setting sent, in the order they were last sent.
    settings: Vec<(String, Value)>,
    /// action: params sent again because the phone's state didn't show them, once each.
    resent: HashMap<String, Value>,
    /// When each paced action last went out.
    paced_at: HashMap<Option<String>, Instant>,
    /// The revision of each control group in the last /v1/state the window took in (note_state); a control in the group carries it.
    seen: Revs,
}

fn action_of(params: &Value) -> Option<&str> {
    get(params, "action").and_then(Value::as_str)
}

/// What the phone's state shows of a group, as the settings that would put it back.
fn settings_from_state(group: &str, state: &Value) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut put = |action: &str, params: Value| out.push((action.to_string(), params));
    let number = |k: &str| get(state, k).filter(|v| v.is_number());
    match group {
        "exposure" => {
            let (iso, shutter) = (py_int(get(state, "iso")).filter(|v| *v > 0), py_int(get(state, "shutter_ns")).filter(|v| *v > 0));
            match (truthy(Some(state_or(state, "auto", &Value::Bool(true)))), iso, shutter) {
                (false, Some(iso), Some(shutter)) => put("exposure", serde_json::json!({"action": "exposure", "iso": iso, "shutter": shutter})),
                (true, _, _) => put("auto", serde_json::json!({"action": "auto"})),
                _ => {}
            }
            if let Some(v) = number("ae_comp") {
                put("ae_comp", serde_json::json!({"action": "ae_comp", "value": v}));
            }
        }
        "wb" => match get(state, "wb_mode").and_then(Value::as_str) {
            Some("auto") => put("wb_auto", serde_json::json!({"action": "wb_auto"})),
            Some("kelvin") => {
                if let Some(kelvin) = number("wb_kelvin") {
                    put("wb_kelvin", serde_json::json!({"action": "wb_kelvin", "kelvin": kelvin, "tint": number("wb_tint").cloned().unwrap_or(Value::from(0))}));
                }
            }
            // A held or raw white balance can't be sent again from what the state says
            _ => {}
        },
        "focus" => match get(state, "focus_mode").and_then(Value::as_str) {
            Some("manual") => {
                put("focus_mode", serde_json::json!({"action": "focus_mode", "value": "manual"}));
                if let Some(d) = number("focus_distance") {
                    put("focus_distance", serde_json::json!({"action": "focus_distance", "value": d}));
                }
            }
            Some("continuous" | "point") => put("focus_mode", serde_json::json!({"action": "focus_mode", "value": "continuous"})),
            _ => {}
        },
        "zoom" => {
            if let (Some(ratio), Some(crop), Some(x), Some(y)) = (number("zoom_ratio"), number("zoom_crop"), number("zoom_x"), number("zoom_y")) {
                put("zoom", serde_json::json!({"action": "zoom", "ratio": ratio, "crop": crop, "x": x, "y": y}));
            }
        }
        _ => {}
    }
    out
}

impl State {
    /// What waits to go out for a group, and what's sent again for it, is forgotten: the phone's value there is the one that counts.
    fn drop_group(&mut self, group: &str) {
        let in_group = |action: &str| group_of(action) == Some(group);
        self.settings.retain(|(a, _)| !in_group(a));
        self.resent.retain(|a, _| !in_group(a));
        self.pending.retain(|a, _| !a.as_deref().is_some_and(in_group));
        self.queue.retain(|item| !matches!(item, Item::Each(p) if action_of(p).is_some_and(in_group)));
    }

    /// A control with the revision of its group the window last saw, unless it names one itself.
    fn stamped(&self, params: &Value) -> Value {
        let mut out = params.clone();
        if let (Some(rev), Value::Object(o)) = (action_of(params).and_then(group_of).and_then(|g| self.seen.get(g)), &mut out) {
            o.entry("rev").or_insert(Value::from(*rev));
        }
        out
    }

    /// How long a paced action has to wait before it may go out again; None when it may now.
    fn too_soon(&self, action: &Option<String>) -> Option<Duration> {
        let gap = PACED.iter().find(|(a, _)| action.as_deref() == Some(*a))?.1;
        gap.checked_sub(self.paced_at.get(action)?.elapsed()).filter(|d| !d.is_zero())
    }
}

pub type Sender = Box<dyn Fn(&str, &Value) -> bool + Send + Sync>;

struct Inner {
    base: Mutex<String>,
    auth: PhoneAuth,
    state: Mutex<State>,
    queued: Condvar,
    closed: AtomicBool,
    /// The /v1/changes long poll runs.
    watching: AtomicBool,
    /// Wakes a wait between tries when it's closed.
    wake: (Mutex<bool>, Condvar),
    retry: Retry,
    sender: Sender,
}

/// Sends authenticated camera-control requests from a queue on its own thread, coalesced by action.
#[derive(Clone)]
pub struct ControlClient {
    inner: Arc<Inner>,
}

/// The base its requests go to: the stream URL without its "/video..." (rsplit, like Python).
pub fn base_of(stream_url: &str) -> String {
    match stream_url.rfind("/video") {
        Some(i) => stream_url[..i].to_string(),
        None => stream_url.to_string(),
    }
}

impl ControlClient {
    pub fn new(stream_url: &str, auth: PhoneAuth) -> ControlClient {
        let client = ControlClient::unstarted(stream_url, auth, Retry::default(), None);
        let worker = client.clone();
        std::thread::Builder::new().name("phone-control".into()).spawn(move || worker.run_worker()).expect("control thread");
        client
    }

    /// One whose worker the caller runs (tests), with its own retry timing and sender.
    pub fn unstarted(stream_url: &str, auth: PhoneAuth, retry: Retry, sender: Option<Sender>) -> ControlClient {
        let inner = Arc::new_cyclic(|me: &Weak<Inner>| {
            let sender = sender.unwrap_or_else(|| {
                let (auth, me) = (auth.clone(), me.clone());
                Box::new(move |base: &str, params: &Value| match send_reply(&auth, base, params) {
                    Sent::Lost => false,
                    Sent::Reply(reply) => {
                        if let (Some(reply), Some(inner)) = (reply, me.upgrade()) {
                            ControlClient { inner }.refused(params, &reply);
                        }
                        true
                    }
                })
            });
            Inner {
                base: Mutex::new(base_of(stream_url)), auth, state: Mutex::default(), queued: Condvar::new(),
                closed: AtomicBool::new(false), watching: AtomicBool::new(false), wake: (Mutex::new(false), Condvar::new()), retry, sender,
            }
        });
        ControlClient { inner }
    }

    pub fn base(&self) -> String {
        self.inner.base.lock().unwrap().clone()
    }

    /// The same stream on a new route (cable pulled: Wi-Fi): what's queued, and what resend_settings() sends, goes there.
    pub fn retarget_url(&self, stream_url: &str) {
        *self.inner.base.lock().unwrap() = base_of(stream_url);
    }

    pub fn send(&self, params: &Value) {
        if self.closed() {
            return;
        }
        let mut st = self.inner.state.lock().unwrap();
        self.enqueue(&mut st, params);
    }

    /// The phone said no to a control it got: its group is locked there, or moved there since the revision the control carried. What waits to go
    /// out for the group is dropped, and the window's next state from the phone (the /v1/changes poll brings it) says what the phone shows.
    pub fn refused(&self, params: &Value, reply: &Value) {
        let error = reply.get("error").and_then(Value::as_str).unwrap_or("");
        if reply.get("ok") != Some(&Value::Bool(false)) || !matches!(error, "locked" | "stale") {
            return;
        }
        let named = reply.get("group").and_then(Value::as_str).and_then(|g| GROUPS.iter().copied().find(|x| *x == g));
        let Some(group) = named.or_else(|| action_of(params).and_then(group_of)) else { return };
        log::info!("The phone refused {} ({error}), dropping what's waiting for {group}", action_of(params).unwrap_or("?"));
        self.inner.state.lock().unwrap().drop_group(group);
    }

    /// The window took in this /v1/state: controls carry its revisions from now on. A group the phone changed since the last state loses what
    /// waited to go out for it, and what's sent again for it is what the phone shows.
    pub fn note_state(&self, state: &Value) {
        let revs = revs_of(state);
        if revs.is_empty() {
            return; // a phone without revisions
        }
        let mut st = self.inner.state.lock().unwrap();
        for group in phone_moved(&st.seen, state) {
            st.drop_group(group);
            st.settings.extend(settings_from_state(group, state));
        }
        st.seen = revs;
    }

    /// The group revisions controls carry now (tests).
    pub fn seen(&self) -> Revs {
        self.inner.state.lock().unwrap().seen.clone()
    }

    /// Waits this long, or until closed: true when closed.
    fn pause(&self, wait: Duration) -> bool {
        let (lock, cv) = &self.inner.wake;
        *cv.wait_timeout_while(lock.lock().unwrap(), wait, |closed| !*closed).unwrap().0
    }

    /// Asks the phone what changed, over and over until closed, and hands `on_change` the whole /v1/state each time a revision or a lock moved.
    /// The first ask also tells the phone this computer is the one listening.
    pub fn watch_changes(&self, on_change: Box<dyn Fn(Value) + Send + Sync>) {
        if self.closed() || self.inner.watching.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        let _ = std::thread::Builder::new().name("phone-changes".into()).spawn(move || me.run_changes(&*on_change));
    }

    /// The /v1/changes loop: what it last reported goes in the query, so the phone answers at once when anything differs from it.
    pub fn run_changes(&self, on_change: &dyn Fn(Value)) {
        let (mut revs, mut locked): (Revs, Vec<String>) = (Revs::new(), Vec::new());
        while !self.closed() {
            let list: Vec<String> = GROUPS.iter().map(|g| revs.get(*g).copied().unwrap_or(0).to_string()).collect();
            let url = format!("{}/changes?revs={}&locks={}", self.base(), list.join(","), locked.join(","));
            let asked = Instant::now();
            let reply = match self.inner.auth.open(Request::get(&url, CHANGES_WAIT)) {
                Ok(mut r) => r.read_capped(MAX_REPLY_BYTES).ok().and_then(|raw| serde_json::from_slice::<Value>(&raw).ok()).filter(|v| v.get("revs").is_some()),
                Err(Error::Http(code)) => {
                    log::debug!("The phone doesn't take /v1/changes: HTTP {code}");
                    if self.pause(CHANGES_ABSENT) {
                        return;
                    }
                    continue;
                }
                Err(e) => {
                    log::debug!("Asking the phone what changed failed: {e}");
                    None
                }
            };
            let Some(reply) = reply else {
                if self.pause(CHANGES_RETRY) {
                    return;
                }
                continue;
            };
            let (now_revs, mut now_locked) = (revs_of(&reply), locked_in(&reply));
            now_locked.sort();
            if (&now_revs, &now_locked) == (&revs, &locked) {
                // The hold ran out with nothing new; one that came back at once would otherwise spin
                if asked.elapsed() < Duration::from_millis(200) && self.pause(Duration::from_secs(1)) {
                    return;
                }
                continue;
            }
            match self.get_state() {
                Some(state) if !self.closed() => {
                    (revs, locked) = (now_revs, now_locked);
                    on_change(state);
                }
                _ => {
                    if self.pause(CHANGES_RETRY) {
                        return;
                    }
                }
            }
        }
    }

    /// send with the state already locked, so a resend decided under that lock can't land after a newer value.
    fn enqueue(&self, st: &mut State, params: &Value) {
        let action = get(params, "action").and_then(Value::as_str).map(str::to_string);
        if let Some(a) = &action {
            st.resent.remove(a);
            if SETTINGS.contains(&a.as_str()) {
                st.settings.retain(|(s, _)| s != a);
                st.settings.push((a.clone(), params.clone()));
            }
        }
        let out = st.stamped(params);
        if action.as_deref().is_some_and(|a| NON_COALESCING.contains(&a)) {
            st.queue.push_back(Item::Each(out));
        } else {
            // Goes out at the latest send's place, after whatever was sent between (Manual, Auto, Manual: Manual)
            st.seq += 1;
            let seq = st.seq;
            st.pending.insert(action.clone(), (seq, out));
            st.queue.push_back(Item::Latest(action, seq));
        }
        self.inner.queued.notify_one();
    }

    /// The phone's /v1/state, or None; sends again a setting the state doesn't show.
    pub fn get_state(&self) -> Option<Value> {
        let url = format!("{}/state", self.base());
        let state = self.inner.auth.open(Request::get(&url, Duration::from_secs(4))).ok()?.read_capped(MAX_REPLY_BYTES).ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())?;
        // Every caller reads it as an object
        if !state.is_object() {
            return None;
        }
        self.resync(&state);
        Some(state)
    }

    /// Sends a setting again when the phone's state doesn't show it; once per value, as the phone may clamp it.
    pub fn resync(&self, state: &Value) {
        if self.closed() {
            return;
        }
        // Chosen and queued under one lock: a value sent in between would otherwise be superseded by this older one
        let mut st = self.inner.state.lock().unwrap();
        // A locked group stays as it is on the phone, and so does one the phone changed that the window hasn't taken in yet
        let moved = phone_moved(&st.seen, state);
        let stale: Vec<Value> = drifted_settings(&st.settings, state).into_iter().filter(|p| {
            let action = get(p, "action").and_then(Value::as_str).map(str::to_string);
            let group = action.as_deref().and_then(group_of);
            let held = group.is_some_and(|g| is_locked(state, g) || moved.contains(&g));
            !held && !st.pending.contains_key(&action) && action.as_ref().and_then(|a| st.resent.get(a)) != Some(p)
        }).collect();
        for params in stale {
            let action = get(&params, "action").and_then(Value::as_str).unwrap_or("").to_string();
            log::info!("The phone doesn't show the {action} sent, sending it again");
            self.enqueue(&mut st, &params);
            st.resent.insert(action, params);
        }
    }

    /// Sends the phone every setting again, for a stream that came back while the panels showed another.
    pub fn resend_settings(&self) {
        if self.closed() {
            return;
        }
        let mut st = self.inner.state.lock().unwrap();
        let settings: Vec<Value> = st.settings.iter().map(|(_, p)| p.clone()).collect();
        for params in settings {
            self.enqueue(&mut st, &params);
        }
    }

    /// The settings resend_settings() would send, in order.
    pub fn settings(&self) -> Vec<Value> {
        self.inner.state.lock().unwrap().settings.iter().map(|(_, p)| p.clone()).collect()
    }

    pub fn closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// Stops taking requests and drops queued ones (the stream is over).
    pub fn close(&self) {
        if self.inner.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        *self.inner.wake.0.lock().unwrap() = true;
        self.inner.wake.1.notify_all();
        let mut st = self.inner.state.lock().unwrap();
        st.pending.clear();
        st.queue.clear();
        st.queue.push_back(Item::Stop);
        self.inner.queued.notify_all();
    }

    /// Takes everything queued now without sending it (tests).
    pub fn drain_queue(&self) -> Vec<Option<String>> {
        let mut st = self.inner.state.lock().unwrap();
        st.queue.drain(..).map(|item| match item {
            Item::Each(p) => get(&p, "action").and_then(Value::as_str).map(str::to_string),
            Item::Latest(a, _) => a,
            Item::Stop => None,
        }).collect()
    }

    /// Forgets which actions wait in the queue, as if they'd all gone out (tests).
    pub fn forget_pending(&self) {
        self.inner.state.lock().unwrap().pending.clear();
    }

    /// Puts the end marker in the queue, so run_worker() returns once it gets there (tests).
    pub fn end_queue(&self) {
        self.inner.state.lock().unwrap().queue.push_back(Item::Stop);
        self.inner.queued.notify_all();
    }

    /// The worker: takes the queue in order until it's closed.
    pub fn run_worker(&self) {
        loop {
            let params = {
                let mut st = self.inner.state.lock().unwrap();
                loop {
                    if let Some(item) = st.queue.pop_front() {
                        break item;
                    }
                    st = self.inner.queued.wait(st).unwrap();
                }
            };
            let params = match params {
                Item::Stop => return,
                Item::Each(p) => p,
                Item::Latest(action, seq) => {
                    let mut st = self.inner.state.lock().unwrap();
                    // Sent already, or a newer value waits further back
                    if !matches!(st.pending.get(&action), Some((queued, _)) if *queued == seq) {
                        continue;
                    }
                    if let Some(wait) = st.too_soon(&action) {
                        // Too soon after the last: whatever else waits goes first, and with nothing else this waits (a newer value replaces it meanwhile)
                        if st.queue.is_empty() {
                            st = self.inner.queued.wait_timeout(st, wait).unwrap().0;
                        }
                        st.queue.push_back(Item::Latest(action, seq));
                        continue;
                    }
                    if PACED.iter().any(|(a, _)| action.as_deref() == Some(*a)) {
                        st.paced_at.insert(action.clone(), Instant::now());
                    }
                    st.pending.remove(&action).unwrap().1
                }
            };
            self.deliver(&params);
        }
    }

    /// Sends until it gets through, the phone refuses it, a newer value for the same action waits, or time's up.
    pub fn deliver(&self, params: &Value) {
        let action = get(params, "action").and_then(Value::as_str).map(str::to_string);
        let retry = self.inner.retry;
        let deadline = Instant::now() + retry.for_;
        let mut wait = retry.first_wait;
        while !(self.inner.sender)(&self.base(), params) {
            let superseded = self.inner.state.lock().unwrap().pending.contains_key(&action);
            if self.closed() || superseded {
                return;
            }
            if Instant::now() + wait > deadline {
                log::warn!("Gave up sending {} to the phone", action.as_deref().unwrap_or("?"));
                return;
            }
            let (lock, cv) = &self.inner.wake;
            let closed = cv.wait_timeout_while(lock.lock().unwrap(), wait, |closed| !*closed).unwrap().0;
            if *closed {
                return; // closed: this phone, or this session with it, is done
            }
            wait = (wait * 2).min(retry.max_wait);
        }
    }
}

/// How a POST /control went.
pub enum Sent {
    /// It may not have got there, so it's worth sending again.
    Lost,
    /// It got there. The reply, when it was JSON.
    Reply(Option<Value>),
}

/// One POST /control and what the phone answered.
pub fn send_reply(auth: &PhoneAuth, base: &str, params: &Value) -> Sent {
    let body = crate::util::python_json_utf8(params);
    let url = format!("{base}/control");
    match auth.open(Request::post(&url, body.as_bytes(), Duration::from_secs(3))) {
        // A reply cut off on the way may not have been acted on either
        Ok(mut r) => match r.read_capped(MAX_REPLY_BYTES) {
            Ok(raw) => Sent::Reply(serde_json::from_slice(&raw).ok()),
            Err(e) => {
                log::debug!("Control request failed: {e}");
                Sent::Lost
            }
        },
        Err(Error::Http(code)) => {
            log::debug!("The phone refused a control request: HTTP {code}"); // it got there: again won't change that
            Sent::Reply(None)
        }
        Err(e) => {
            log::debug!("Control request failed: {e}");
            Sent::Lost
        }
    }
}

/// One POST /control; false when it may not have got there, so it's worth sending again.
pub fn send_now(auth: &PhoneAuth, base: &str, params: &Value) -> bool {
    matches!(send_reply(auth, base, params), Sent::Reply(_))
}

impl PhoneControl for ControlClient {
    fn send(&self, body: &Value) {
        ControlClient::send(self, body);
    }

    fn get_state(&self) -> Option<Value> {
        ControlClient::get_state(self)
    }

    fn retarget(&self, stream_base: &str) {
        *self.inner.base.lock().unwrap() = stream_base.to_string();
    }

    fn resend_settings(&self) {
        ControlClient::resend_settings(self);
    }

    fn close(&self) {
        ControlClient::close(self);
    }

    fn closed(&self) -> bool {
        ControlClient::closed(self)
    }

    fn note_state(&self, state: &Value) {
        ControlClient::note_state(self, state);
    }

    fn watch_changes(&self, on_change: Box<dyn Fn(Value) + Send + Sync>) {
        ControlClient::watch_changes(self, on_change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::https::testing::*;
    use serde_json::json;
    use std::sync::Mutex;

    fn quick() -> Retry {
        Retry { for_: Duration::from_secs(15), first_wait: Duration::from_millis(10), max_wait: Duration::from_millis(20) }
    }

    /// A client whose sends are recorded and go by a script: true got there, false was lost on the way.
    fn scripted(outcomes: Vec<bool>, retry: Retry) -> (ControlClient, Arc<Mutex<Vec<Value>>>) {
        let tries: Arc<Mutex<Vec<Value>>> = Arc::default();
        let (record, script) = (tries.clone(), Mutex::new(VecDeque::from(outcomes)));
        let sender: Sender = Box::new(move |_base, params| {
            record.lock().unwrap().push(params.clone());
            script.lock().unwrap().pop_front().unwrap_or(false)
        });
        (ControlClient::unstarted("http://phone/video", PhoneAuth::new("tok", ""), retry, Some(sender)), tries)
    }

    /// A phone recording each control; reply gates its answers.
    struct Recorder {
        server: Server,
        gate: Arc<(Mutex<bool>, Condvar)>,
    }

    impl Recorder {
        fn new() -> Recorder {
            let gate: Arc<(Mutex<bool>, Condvar)> = Arc::new((Mutex::new(true), Condvar::new()));
            let g = gate.clone();
            let server = serve(None, Arc::new(move |_req| {
                let (lock, cv) = &*g;
                let _open = cv.wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(5), |open| !*open).unwrap();
                (200, "application/json".into(), b"{}".to_vec())
            }));
            Recorder { server, gate }
        }

        fn hold(&self, held: bool) {
            *self.gate.0.lock().unwrap() = !held;
            self.gate.1.notify_all();
        }

        fn received(&self) -> Vec<Value> {
            self.server.seen.lock().unwrap().iter().map(|s| serde_json::from_slice(&s.body).unwrap()).collect()
        }

        fn wait_for(&self, n: usize) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while self.received().len() < n {
                assert!(Instant::now() < deadline, "{:?}", self.received());
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn client(&self, token: &str) -> ControlClient {
            ControlClient::new(&format!("{}/video", self.server.base(false)), PhoneAuth::new(token, ""))
        }
    }

    #[test]
    fn rapid_updates_coalesce_to_latest_value() {
        let phone = Recorder::new();
        let client = phone.client("tok");
        phone.hold(true);
        client.send(&json!({"action": "camera", "id": "hold"}));
        phone.wait_for(1);
        for v in [100, 200, 300] {
            client.send(&json!({"action": "iso", "value": v}));
        }
        client.send(&json!({"action": "camera", "id": "after-iso"}));
        phone.hold(false);
        phone.wait_for(3);
        assert_eq!(phone.received(), [json!({"action": "camera", "id": "hold"}), json!({"action": "iso", "value": 300}),
                                      json!({"action": "camera", "id": "after-iso"})]);
        client.close();
    }

    #[test]
    fn zoom_goes_out_at_most_ten_times_a_second_without_holding_anything_else_back() {
        let sent: Arc<Mutex<Vec<(Instant, Value)>>> = Arc::default();
        let log = sent.clone();
        let sender: Sender = Box::new(move |_: &str, params: &Value| {
            log.lock().unwrap().push((Instant::now(), params.clone()));
            true
        });
        let client = ControlClient::unstarted("http://phone/video", PhoneAuth::new("tok", ""), Retry::default(), Some(sender));
        let worker = client.clone();
        let thread = std::thread::spawn(move || worker.run_worker());
        // A framing that moves every frame for half a second
        for k in 0..15 {
            client.send(&json!({"action": "zoom", "crop": k}));
            if k == 1 {
                client.send(&json!({"action": "iso", "value": 100}));
            }
            std::thread::sleep(Duration::from_millis(33));
        }
        std::thread::sleep(Duration::from_millis(250));
        client.end_queue();
        thread.join().unwrap();
        let sent = sent.lock().unwrap();
        let zooms: Vec<&(Instant, Value)> = sent.iter().filter(|(_, p)| p["action"] == "zoom").collect();
        assert!(zooms.windows(2).all(|w| w[1].0 - w[0].0 >= Duration::from_millis(95)), "{sent:?}");
        assert!(zooms.len() <= 6, "{} zooms", zooms.len());
        assert_eq!(zooms.last().unwrap().1["crop"], 14, "the last framing gets there");
        let iso = sent.iter().position(|(_, p)| p["action"] == "iso").unwrap();
        assert!(iso <= 2, "a zoom that waits holds nothing else back: {sent:?}");
    }

    #[test]
    fn non_coalescing_actions_preserve_order() {
        let phone = Recorder::new();
        let client = phone.client("tok");
        phone.hold(true);
        client.send(&json!({"action": "camera", "id": "cam0"}));
        phone.wait_for(1);
        client.send(&json!({"action": "camera", "id": "cam1"}));
        client.send(&json!({"action": "camera", "id": "cam2"}));
        phone.hold(false);
        phone.wait_for(3);
        assert_eq!(phone.received(), [json!({"action": "camera", "id": "cam0"}), json!({"action": "camera", "id": "cam1"}),
                                      json!({"action": "camera", "id": "cam2"})]);
        client.close();
    }

    #[test]
    fn every_next_or_previous_reaches_the_phone() {
        let phone = Recorder::new();
        let client = phone.client("tok");
        phone.hold(true);
        client.send(&json!({"action": "camera", "id": "hold"}));
        phone.wait_for(1);
        for by in [1, 1, -1] {
            client.send(&json!({"action": "notes_scroll", "by": by}));
        }
        phone.hold(false);
        phone.wait_for(4);
        let by: Vec<Value> = phone.received()[1..].iter().map(|r| r["by"].clone()).collect();
        assert_eq!(by, [json!(1), json!(1), json!(-1)]);
        client.close();
    }

    #[test]
    fn requests_carry_bearer_token() {
        let phone = Recorder::new();
        let client = phone.client("secret-tok");
        client.send(&json!({"action": "iso", "value": 100}));
        phone.wait_for(1);
        assert_eq!(phone.server.seen.lock().unwrap()[0].auth.as_deref(), Some("Bearer secret-tok"));
        client.close();
    }

    #[test]
    fn close_stops_accepting_new_requests() {
        let phone = Recorder::new();
        let client = phone.client("tok");
        assert!(!client.closed());
        client.close();
        assert!(client.closed());
        // the worker's thread lets go of the client when it ends
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&client.inner) > 1 {
            assert!(Instant::now() < deadline, "the worker still runs");
            std::thread::sleep(Duration::from_millis(5));
        }
        client.send(&json!({"action": "iso", "value": 1}));
        assert!(client.drain_queue().is_empty());
        assert!(phone.received().is_empty());
    }

    #[test]
    fn close_cancels_queued_and_pending_requests() {
        let (client, tries) = scripted(vec![], quick());
        client.send(&json!({"action": "iso", "value": 100}));
        client.send(&json!({"action": "camera", "id": "cam0"}));
        client.close();
        client.run_worker();
        assert!(tries.lock().unwrap().is_empty());
    }

    #[test]
    fn resend_settings_sends_the_last_of_each_in_the_order_last_sent() {
        let (client, tries) = scripted(vec![true; 10], quick());
        client.send(&json!({"action": "iso", "value": 100}));
        client.send(&json!({"action": "wb_auto"}));
        client.send(&json!({"action": "torch", "value": "1"})); // a one-off, not a setting the phone keeps
        client.send(&json!({"action": "auto"})); // back to auto exposure after the manual ISO
        client.send(&json!({"action": "zoom", "value": 2.0}));
        let settings = [json!({"action": "iso", "value": 100}), json!({"action": "wb_auto"}), json!({"action": "auto"}), json!({"action": "zoom", "value": 2.0})];
        assert_eq!(client.settings(), settings);
        client.drain_queue();
        client.forget_pending();
        client.resend_settings();
        client.end_queue();
        client.run_worker();
        assert_eq!(*tries.lock().unwrap(), settings);
    }

    #[test]
    fn base_url_strips_only_trailing_video_component() {
        let auth = PhoneAuth::new("tok", "");
        assert_eq!(ControlClient::unstarted("http://phone/video", auth.clone(), quick(), None).base(), "http://phone");
        assert_eq!(ControlClient::unstarted("http://video-host/path/video", auth, quick(), None).base(), "http://video-host/path");
    }

    fn state_server(status: u16, body: &'static str) -> (Server, ControlClient) {
        let server = serve(None, Arc::new(move |_| (status, "application/json".into(), body.as_bytes().to_vec())));
        let client = ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok123", ""), quick(), None);
        (server, client)
    }

    /// A phone that takes requests and never answers, to time how long a client waits.
    fn silent_phone() -> Server {
        serve(None, Arc::new(|_| {
            std::thread::sleep(Duration::from_secs(8));
            (200, "application/json".into(), Vec::new())
        }))
    }

    fn took_about(started: Instant, seconds: f64) {
        let took = started.elapsed().as_secs_f64();
        assert!((seconds - 0.1..seconds + 0.9).contains(&took), "{took}");
    }

    #[test]
    fn get_state_decodes_json_and_sends_auth_header() {
        let (server, client) = state_server(200, r#"{"battery": 81}"#);
        assert_eq!(client.get_state(), Some(json!({"battery": 81})));
        let seen = server.seen.lock().unwrap();
        assert_eq!((seen[0].path.as_str(), seen[0].auth.as_deref()), ("/state", Some("Bearer tok123")));
        drop(seen);
        // Python's read_count: the decoded reply above is the body, read through to its end
        let silent = silent_phone();
        let started = Instant::now();
        assert_eq!(ControlClient::unstarted(&format!("{}/video", silent.base(false)), PhoneAuth::new("tok", ""), quick(), None).get_state(), None);
        took_about(started, 4.0);
    }

    #[test]
    fn get_state_returns_none_on_transport_or_json_error() {
        let offline = ControlClient::unstarted("http://127.0.0.1:1/video", PhoneAuth::new("tok", ""), quick(), None);
        assert_eq!(offline.get_state(), None);
        assert_eq!(state_server(200, "not-json").1.get_state(), None);
    }

    #[test]
    fn get_state_returns_none_for_json_that_is_not_an_object() {
        assert_eq!(state_server(200, "[1, 2]").1.get_state(), None);
    }

    #[test]
    fn send_now_posts_json_body_with_auth_header() {
        let (server, _) = state_server(200, "ok");
        assert!(send_now(&PhoneAuth::new("tok123", ""), &server.base(false), &json!({"action": "camera", "id": "wide angle"})));
        let seen = server.seen.lock().unwrap();
        assert_eq!((seen[0].method.as_str(), seen[0].path.as_str(), seen[0].auth.as_deref()), ("POST", "/control", Some("Bearer tok123")));
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].content_type.as_deref(), Some("application/json"));
        assert_eq!(serde_json::from_slice::<Value>(&seen[0].body).unwrap(), json!({"action": "camera", "id": "wide angle"}));
        drop(seen);
        // Python's read_count: a_reply_cut_off_mid_body_is_worth_sending_again shows the reply is read to its end
        let silent = silent_phone();
        let started = Instant::now();
        assert!(!send_now(&PhoneAuth::new("tok", ""), &silent.base(false), &json!({"action": "iso", "value": 100})));
        took_about(started, 3.0);
    }

    #[test]
    fn send_now_sends_text_as_utf8_not_escapes() {
        let (server, _) = state_server(200, "ok");
        send_now(&PhoneAuth::new("tok", ""), &server.base(false), &json!({"action": "notes", "text": "Привет"}));
        let body = server.seen.lock().unwrap()[0].body.clone();
        assert!(String::from_utf8(body).unwrap().contains("Привет"));
    }

    #[test]
    fn send_now_swallows_transport_errors() {
        assert!(!send_now(&PhoneAuth::new("tok", ""), "http://127.0.0.1:1", &json!({"action": "iso", "value": 100})));
    }

    #[test]
    fn a_reply_cut_off_mid_body_is_worth_sending_again() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"ok\"");
        });
        assert!(!send_now(&PhoneAuth::new("tok", ""), &format!("http://127.0.0.1:{port}/v1"), &json!({"action": "iso", "value": 100})));
    }

    #[test]
    fn close_is_idempotent() {
        let (client, _) = scripted(vec![], quick());
        client.close();
        client.close();
        assert!(client.closed());
        assert_eq!(client.drain_queue(), [None], "the one Stop");
    }

    #[test]
    fn worker_skips_stale_pending_key() {
        let (client, tries) = scripted(vec![], quick());
        client.inner.state.lock().unwrap().queue.push_back(Item::Latest(Some("iso".into()), 1));
        client.end_queue();
        client.run_worker();
        assert!(tries.lock().unwrap().is_empty());
    }

    #[test]
    fn a_request_lost_on_a_stalling_link_is_sent_again_until_it_gets_through() {
        let (client, tries) = scripted(vec![false, false, true], quick());
        client.deliver(&json!({"action": "iso", "value": 100}));
        assert_eq!(*tries.lock().unwrap(), vec![json!({"action": "iso", "value": 100}); 3]);
    }

    #[test]
    fn a_lost_request_gives_way_to_a_newer_value() {
        let (client, tries) = scripted(vec![false], quick());
        client.send(&json!({"action": "iso", "value": 200}));
        client.deliver(&json!({"action": "iso", "value": 100}));
        assert_eq!(*tries.lock().unwrap(), [json!({"action": "iso", "value": 100})]);
    }

    #[test]
    fn a_lost_request_gives_up_in_the_end() {
        let (client, tries) = scripted(vec![], Retry { for_: Duration::from_millis(100), ..quick() });
        client.deliver(&json!({"action": "iso", "value": 100}));
        let n = tries.lock().unwrap().len();
        assert!((2..20).contains(&n), "{n}");
    }

    #[test]
    fn close_ends_the_retries() {
        let slot: Arc<Mutex<Option<ControlClient>>> = Arc::default();
        let (tries, s) = (Arc::new(Mutex::new(0)), slot.clone());
        let count = tries.clone();
        let sender: Sender = Box::new(move |_, _| {
            *count.lock().unwrap() += 1;
            if let Some(c) = s.lock().unwrap().as_ref() {
                c.close(); // Stop, while the first try hangs on a stalled link
            }
            false
        });
        let client = ControlClient::unstarted("http://phone/video", PhoneAuth::new("tok", ""),
                                              Retry { first_wait: Duration::from_secs(5), ..quick() }, Some(sender));
        *slot.lock().unwrap() = Some(client.clone());
        let started = Instant::now();
        client.deliver(&json!({"action": "camera", "id": "0"}));
        assert!(*tries.lock().unwrap() == 1 && started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_request_the_phone_refused_is_not_sent_again() {
        let (server, client) = state_server(400, "bad value");
        client.deliver(&json!({"action": "iso", "value": -5}));
        assert_eq!(server.seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_stalled_link_still_delivers_the_setting() {
        let phone = Recorder::new();
        let auth = PhoneAuth::new("tok", "");
        let first = AtomicBool::new(true);
        let real = auth.clone();
        let sender: Sender = Box::new(move |base, params| !first.swap(false, Ordering::SeqCst) && send_now(&real, base, params));
        let client = ControlClient::unstarted(&format!("{}/video", phone.server.base(false)), auth, quick(), Some(sender));
        let worker = client.clone();
        std::thread::spawn(move || worker.run_worker());
        client.send(&json!({"action": "iso", "value": 100}));
        phone.wait_for(1);
        assert_eq!(phone.received(), [json!({"action": "iso", "value": 100})]);
        client.close();
    }

    #[test]
    fn a_value_sent_again_goes_after_what_was_sent_between() {
        let (client, tries) = scripted(vec![true; 10], quick());
        client.send(&json!({"action": "iso", "value": 100}));
        client.send(&json!({"action": "shutter", "value": 10_000_000}));
        client.send(&json!({"action": "auto"}));
        client.send(&json!({"action": "iso", "value": 200}));
        client.send(&json!({"action": "shutter", "value": 20_000_000}));
        client.end_queue();
        client.run_worker();
        assert_eq!(*tries.lock().unwrap(), [json!({"action": "auto"}), json!({"action": "iso", "value": 200}),
                                            json!({"action": "shutter", "value": 20_000_000})]);
    }

    #[test]
    fn a_new_route_takes_the_queue_and_the_settings_along() {
        let tries: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let record = tries.clone();
        let sender: Sender = Box::new(move |base, params| {
            record.lock().unwrap().push((base.to_string(), params.clone()));
            true
        });
        let client = ControlClient::unstarted("http://127.0.0.1:40001/v1/video", PhoneAuth::new("tok", ""), quick(), Some(sender));
        client.send(&json!({"action": "iso", "value": 500}));
        client.retarget_url("https://192.168.1.20:8080/v1/video");
        assert_eq!(client.base(), "https://192.168.1.20:8080/v1");
        // The ISO waiting in the queue, then the one sent again, both go to the new route
        let sent = ("https://192.168.1.20:8080/v1".to_string(), json!({"action": "iso", "value": 500}));
        client.end_queue();
        client.run_worker();
        assert_eq!(*tries.lock().unwrap(), std::slice::from_ref(&sent));
        client.resend_settings();
        client.end_queue();
        client.run_worker();
        assert_eq!(*tries.lock().unwrap(), [sent.clone(), sent]);
    }

    fn state() -> Value {
        json!({"cameras": [], "auto": true, "wb_manual": false, "focus_mode": "continuous", "focus_distance": 0.0,
               "ae_comp": 0, "phone_fps": 30, "jpeg_quality": 85, "ois": true, "black_level_lock": false, "nr_mode": 1, "edge_mode": 1})
    }

    fn with(extra: Value) -> Value {
        let mut s = state();
        for (k, v) in extra.as_object().unwrap() {
            s[k] = v.clone();
        }
        s
    }

    fn settings(list: &[Value]) -> Vec<(String, Value)> {
        list.iter().map(|p| (p["action"].as_str().unwrap().to_string(), p.clone())).collect()
    }

    #[test]
    fn settings_the_phone_kept_are_left_alone() {
        let s = settings(&[json!({"action": "auto"}), json!({"action": "fps_target", "value": 30}), json!({"action": "ois", "value": "1"}),
                           json!({"action": "nr_mode", "value": 1})]);
        assert!(drifted_settings(&s, &state()).is_empty());
        assert!(drifted_settings(&s, &json!({"battery": 50})).is_empty());
    }

    #[test]
    fn settings_the_phone_lost_are_found() {
        let fps = json!({"action": "fps_target", "value": 30});
        let (iso, shutter) = (json!({"action": "iso", "value": 400}), json!({"action": "shutter", "value": 10_000_000}));
        let lost = with(json!({"phone_fps": 1, "auto": false, "iso": -1, "shutter_ns": i64::MIN}));
        assert_eq!(drifted_settings(&settings(&[json!({"action": "auto"}), fps.clone()]), &lost), [json!({"action": "auto"}), fps]);
        let manual = settings(&[json!({"action": "auto"}), iso.clone(), shutter.clone()]);
        assert_eq!(drifted_settings(&manual, &lost), [iso, shutter]);
        let mut kept = lost.clone();
        kept["iso"] = json!(400);
        kept["shutter_ns"] = json!(10_000_000);
        assert!(drifted_settings(&manual, &kept).is_empty());
    }

    #[test]
    fn point_focus_isnt_taken_for_a_lost_focus_mode() {
        let s = settings(&[json!({"action": "focus_mode", "value": "continuous"})]);
        assert!(drifted_settings(&s, &with(json!({"focus_mode": "point"}))).is_empty());
        assert_eq!(drifted_settings(&s, &with(json!({"focus_mode": "manual"}))), [json!({"action": "focus_mode", "value": "continuous"})]);
    }

    /// A client polling a phone that always answers this state, and whose controls are recorded instead of sent.
    fn polling(body: &'static str) -> (ControlClient, Server, Arc<Mutex<Vec<Value>>>) {
        let server = serve(None, Arc::new(move |_| (200, "application/json".into(), body.as_bytes().to_vec())));
        let tries: Arc<Mutex<Vec<Value>>> = Arc::default();
        let record = tries.clone();
        let sender: Sender = Box::new(move |_, params| {
            record.lock().unwrap().push(params.clone());
            true
        });
        (ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok", ""), quick(), Some(sender)), server, tries)
    }

    #[test]
    fn a_state_that_doesnt_show_a_setting_sends_it_again_once() {
        let body: &'static str = Box::leak(with(json!({"phone_fps": 1})).to_string().into_boxed_str());
        let (client, _server, tries) = polling(body);
        client.send(&json!({"action": "fps_target", "value": 30}));
        client.end_queue();
        client.run_worker();
        tries.lock().unwrap().clear();
        for _ in 0..3 {
            assert_eq!(client.get_state().unwrap()["phone_fps"], json!(1));
            client.end_queue();
            client.run_worker();
        }
        // the phone may clamp it: no loop
        assert_eq!(*tries.lock().unwrap(), [json!({"action": "fps_target", "value": 30})]);
    }

    #[test]
    fn picking_the_value_again_sends_it_again() {
        let body: &'static str = Box::leak(state().to_string().into_boxed_str());
        let (client, _server, _) = polling(body);
        client.send(&json!({"action": "jpeg_quality", "value": 90}));
        client.forget_pending();
        client.get_state(); // 85 on the phone: sent again
        client.forget_pending();
        client.get_state(); // still 85: left alone
        client.send(&json!({"action": "jpeg_quality", "value": 90}));
        client.forget_pending();
        client.get_state(); // a new pick: one more try
        assert_eq!(client.drain_queue(), vec![Some("jpeg_quality".to_string()); 4]);
    }

    #[test]
    fn low_light_is_checked_only_on_a_phone_that_takes_it() {
        let s = settings(&[json!({"action": "low_light", "value": "1"})]);
        assert!(drifted_settings(&s, &state()).is_empty());
        let newer = with(json!({"low_light_toggle": true}));
        assert_eq!(drifted_settings(&s, &newer), [json!({"action": "low_light", "value": "1"})]);
        assert!(drifted_settings(&s, &with(json!({"low_light_toggle": true, "low_light": true}))).is_empty());
    }

    // ── Revisions, locks and /v1/changes ──

    fn grouped(revs: Value, origin: Value) -> Value {
        with(json!({"revs": revs, "origin": origin}))
    }

    fn quiet(exposure: u64, origin: &str) -> Value {
        grouped(json!({"exposure": exposure, "wb": 0, "focus": 0, "zoom": 0, "lens": 0}),
                json!({"exposure": origin, "wb": "computer", "focus": "computer", "zoom": "computer", "lens": "computer"}))
    }

    /// The controls a client sends, recorded; the worker isn't run, so they stay queued until sent_all.
    fn sent_all(client: &ControlClient, tries: &Arc<Mutex<Vec<Value>>>) -> Vec<Value> {
        client.end_queue();
        client.run_worker();
        std::mem::take(&mut *tries.lock().unwrap())
    }

    #[test]
    fn a_control_carries_the_revision_of_its_group_and_a_desktop_only_one_none() {
        let (client, tries) = scripted(vec![true; 10], quick());
        client.send(&json!({"action": "iso", "value": 100})); // before any state: nothing to carry
        client.note_state(&grouped(json!({"exposure": 4, "wb": 2, "focus": 0, "zoom": 0, "lens": 0}), json!({"exposure": "computer"})));
        client.send(&json!({"action": "iso", "value": 200}));
        client.send(&json!({"action": "wb_kelvin", "kelvin": 5000, "tint": 0}));
        client.send(&json!({"action": "bitrate", "value": 5_000_000}));
        client.send(&json!({"action": "camera", "id": "1", "rev": 1})); // a script's own revision stays
        let sent = sent_all(&client, &tries);
        assert_eq!(sent, [json!({"action": "iso", "value": 200, "rev": 4}), json!({"action": "wb_kelvin", "kelvin": 5000, "tint": 0, "rev": 2}),
                          json!({"action": "bitrate", "value": 5_000_000}), json!({"action": "camera", "id": "1", "rev": 1})]);
        // What is sent again is stamped fresh: the settings hold the values as the person gave them
        assert_eq!(client.settings()[0], json!({"action": "iso", "value": 200}));
    }

    /// A phone that refuses what it gets with `reply`, and keeps a record of what came.
    fn refusing(reply: &'static str) -> (ControlClient, Server) {
        let server = serve(None, Arc::new(move |_| (200, "application/json".into(), reply.as_bytes().to_vec())));
        let client = ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok", ""), quick(), None);
        (client, server)
    }

    fn deliver_one(client: &ControlClient, params: Value) {
        client.send(&params);
        client.end_queue();
        client.run_worker();
    }

    #[test]
    fn a_locked_or_stale_reply_drops_the_group_from_the_settings_the_resend_and_the_queue() {
        for reply in [r#"{"ok": false, "error": "locked", "group": "wb"}"#, r#"{"ok": false, "error": "stale", "group": "wb", "rev": 7}"#] {
            let (client, server) = refusing(reply);
            client.send(&json!({"action": "wb_gains", "r": 1.0, "ge": 1.0, "go": 1.0, "b": 1.0}));
            client.send(&json!({"action": "ois", "value": "1"}));
            client.send(&json!({"action": "iso", "value": 100}));
            client.drain_queue();
            client.forget_pending();
            client.send(&json!({"action": "camera", "id": "0"}));
            client.send(&json!({"action": "wb_auto"}));
            client.send(&json!({"action": "wb_kelvin", "kelvin": 4000, "tint": 0}));
            // The refusal comes for the first one out of the queue
            client.inner.state.lock().unwrap().queue.push_front(Item::Each(json!({"action": "wb_hold"})));
            client.end_queue();
            client.run_worker();
            let settings: Vec<String> = client.settings().iter().map(|p| p["action"].as_str().unwrap().to_string()).collect();
            assert_eq!(settings, ["ois", "iso"], "{reply}: the other groups and the desktop-only settings stay");
            // What was queued for the group went with it; the lens switch is another group and did go out
            let got: Vec<String> = server.seen.lock().unwrap().iter().map(|s| serde_json::from_slice::<Value>(&s.body).unwrap()["action"].as_str().unwrap().to_string()).collect();
            assert_eq!(got, ["wb_hold", "camera"], "{reply}");
        }
    }

    #[test]
    fn a_refused_value_is_not_sent_again_when_the_state_comes() {
        let (client, _server) = refusing(r#"{"ok": false, "error": "locked", "group": "exposure"}"#);
        deliver_one(&client, json!({"action": "ae_comp", "value": 2}));
        assert!(client.settings().is_empty());
        client.resync(&with(json!({"ae_comp": 0})));
        assert!(client.drain_queue().is_empty());
    }

    #[test]
    fn resync_skips_a_locked_group_and_one_the_phone_changed_that_isnt_taken_in_yet() {
        let (client, _tries) = scripted(vec![true; 10], quick());
        client.send(&json!({"action": "jpeg_quality", "value": 90}));
        client.send(&json!({"action": "ae_comp", "value": 3}));
        client.forget_pending();
        client.drain_queue();
        let mut locked = with(json!({"phone_fps": 30, "locked": ["exposure"]}));
        locked["ae_comp"] = json!(0);
        client.resync(&locked);
        assert_eq!(client.drain_queue(), [Some("jpeg_quality".to_string())], "the desktop-only setting went again, the locked group didn't");
        client.forget_pending();
        let mut moved = quiet(2, "phone");
        moved["ae_comp"] = json!(1);
        client.resync(&moved);
        assert!(client.drain_queue().is_empty(), "the phone's own change isn't undone before the window took it in");
        client.note_state(&moved);
        client.resync(&moved);
        assert!(client.drain_queue().is_empty(), "taken in: its settings are what the phone shows now");
    }

    #[test]
    fn taking_in_a_phone_change_leaves_desktop_only_settings_and_other_groups_alone() {
        let (client, tries) = scripted(vec![true; 20], quick());
        for p in [json!({"action": "exposure", "iso": 800, "shutter": 8_000_000}), json!({"action": "wb_kelvin", "kelvin": 4500, "tint": 10}),
                  json!({"action": "bitrate", "value": -1}), json!({"action": "nr_mode", "value": 2}), json!({"action": "ae_comp", "value": 2})] {
            client.send(&p);
        }
        client.note_state(&quiet(1, "computer"));
        sent_all(&client, &tries);
        client.send(&json!({"action": "iso", "value": 100})); // waits in the queue, from before the phone's change
        let mut phone = quiet(2, "phone");
        phone["auto"] = json!(false);
        phone["iso"] = json!(200);
        phone["shutter_ns"] = json!(4_000_000);
        phone["ae_comp"] = json!(-1);
        client.note_state(&phone);
        assert_eq!(client.settings(), [json!({"action": "wb_kelvin", "kelvin": 4500, "tint": 10}), json!({"action": "bitrate", "value": -1}),
                                       json!({"action": "nr_mode", "value": 2}),
                                       json!({"action": "exposure", "iso": 200, "shutter": 4_000_000}), json!({"action": "ae_comp", "value": -1})]);
        assert!(sent_all(&client, &tries).is_empty(), "what waited for the group is gone");
        // The next value carries the revision it was taken in at
        client.send(&json!({"action": "iso", "value": 300}));
        assert_eq!(sent_all(&client, &tries), [json!({"action": "iso", "value": 300, "rev": 2})]);
    }

    #[test]
    fn the_exposure_sent_in_one_step_is_checked_against_the_state() {
        let exposure = json!({"action": "exposure", "iso": 400, "shutter": 10_000_000});
        let s = settings(&[json!({"action": "auto"}), exposure.clone()]);
        let manual = with(json!({"auto": false, "iso": 400, "shutter_ns": 10_000_000}));
        assert!(drifted_settings(&s, &manual).is_empty());
        assert_eq!(drifted_settings(&s, &with(json!({"auto": false, "iso": 100, "shutter_ns": 10_000_000}))), std::slice::from_ref(&exposure));
        assert_eq!(drifted_settings(&s, &state()), [exposure]);
    }

    #[test]
    fn kelvin_is_checked_against_the_phones_white_balance_mode() {
        let kelvin = json!({"action": "wb_kelvin", "kelvin": 4500, "tint": 10});
        let s = settings(std::slice::from_ref(&kelvin));
        let shown = with(json!({"wb_mode": "kelvin", "wb_kelvin": 4500, "wb_tint": 10.0, "wb_manual": true}));
        assert!(drifted_settings(&s, &shown).is_empty());
        assert_eq!(drifted_settings(&s, &with(json!({"wb_mode": "auto", "wb_manual": false}))), std::slice::from_ref(&kelvin));
        assert_eq!(drifted_settings(&s, &with(json!({"wb_mode": "kelvin", "wb_kelvin": 6000, "wb_tint": 10, "wb_manual": true}))), [kelvin]);
    }

    /// A phone that answers /v1/changes from a script and /v1/state with `state`.
    fn changing(script: Vec<Value>, state: Value) -> (ControlClient, Server) {
        let script = Mutex::new(VecDeque::from(script));
        let server = serve(None, Arc::new(move |req| {
            let reply = if req.path.starts_with("/changes") { script.lock().unwrap().pop_front().unwrap_or(json!({"revs": {}})) } else { state.clone() };
            (200, "application/json".into(), reply.to_string().into_bytes())
        }));
        let client = ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok", ""), quick(), None);
        (client, server)
    }

    #[test]
    fn the_changes_poll_asks_with_what_it_last_reported_and_hands_over_the_state_when_it_moved() {
        let first = json!({"revs": {"exposure": 1, "wb": 0, "focus": 0, "zoom": 0, "lens": 0}, "origin": {}, "locked": []});
        let same = first.clone();
        let locked = json!({"revs": {"exposure": 1, "wb": 0, "focus": 0, "zoom": 0, "lens": 0}, "origin": {}, "locked": ["wb", "focus"]});
        let (client, server) = changing(vec![first, same, locked], quiet(1, "phone"));
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let (record, stop) = (heard.clone(), client.clone());
        let n = Mutex::new(0);
        client.run_changes(&move |state| {
            record.lock().unwrap().push(state);
            *n.lock().unwrap() += 1;
            if *n.lock().unwrap() == 2 {
                stop.close();
            }
        });
        assert_eq!(heard.lock().unwrap().len(), 2, "one for the revision and one for the lock; the answer that changed nothing handed over none");
        let asked: Vec<String> = server.seen.lock().unwrap().iter().filter(|s| s.path.starts_with("/changes")).map(|s| s.path.clone()).collect();
        assert_eq!(asked, ["/changes?revs=0,0,0,0,0&locks=", "/changes?revs=1,0,0,0,0&locks=", "/changes?revs=1,0,0,0,0&locks="]);
    }

    #[test]
    fn the_changes_poll_runs_once_per_client_and_stops_when_closed() {
        let (client, server) = changing(vec![json!({"revs": {"exposure": 1}, "locked": []})], quiet(1, "phone"));
        let (tx, rx) = std::sync::mpsc::channel();
        client.watch_changes(Box::new(move |s| { let _ = tx.send(s); }));
        client.watch_changes(Box::new(|_| panic!("a second poll")));
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        client.close();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = 0;
        loop {
            std::thread::sleep(Duration::from_millis(100));
            let now = server.seen.lock().unwrap().len();
            if now == last || Instant::now() > deadline {
                break;
            }
            last = now;
        }
        let after = server.seen.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(server.seen.lock().unwrap().len(), after, "nothing more is asked once closed");
    }
}
