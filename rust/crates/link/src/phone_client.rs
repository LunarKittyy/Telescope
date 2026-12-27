//! A stream's camera controls: sent from a queue on a thread of their own, coalesced by action,
//! sent again on a stalling link, and checked against the phone's /v1/state so a setting it lost goes out again.

use crate::https::{Error, PhoneAuth, Request, MAX_REPLY_BYTES};
use telescope_core::py::{self, truthy};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use telescope_core::control_groups::{CommandOrder, group_of, origin_of, phone_moved, revs_of, Revs, GROUPS, REFUSED, SWITCHED, STATE_READ_TICKET};
use telescope_core::link::PhoneControl;

/// Each Next or Previous counts, so these go out one by one.
const NON_COALESCING: &[&str] = &["camera", "notes_scroll"];
/// Pace camera changes while the desktop crops the frames in between.
const PACED: &[(&str, Duration)] = &[("zoom", Duration::from_millis(100))];
/// What a phone that restarted its stream has forgotten, and gets again from resend_settings().
const SETTINGS: &[&str] = &["auto", "iso", "shutter", "exposure", "exposure_hold", "wb_auto", "wb_kelvin", "wb_hold", "ae_lock", "awb_lock", "af_lock", "ois", "focus_mode", "focus_distance", "ae_comp",
                            "nr_mode", "edge_mode", "black_level_lock", "jpeg_quality", "bitrate", "overdrive", "fps_target", "zoom", "low_light"];

/// The field get_state puts in a state it read: how many sends there were when the read began.
const ASKED: &str = "asked_after_send";

/// How long one /v1/changes request may take: the phone holds it for 20 s.
const CHANGES_WAIT: Duration = Duration::from_secs(25);
/// Between tries when the phone didn't answer /v1/changes.
const CHANGES_RETRY: Duration = Duration::from_secs(2);

/// A request lost on a stalling link is sent again, a little later each time, for this long. Every action sets a
/// value, so one that did arrive and only lost its reply does no harm arriving twice.
#[derive(Clone, Copy, Debug)]
pub struct Retry {
    pub for_: Duration,
    pub first_wait: Duration,
    pub max_wait: Duration,
}

/// How long the phone gets to say its state, and to answer an action.
const STATE_TIME: Duration = Duration::from_secs(4);
const SEND_TIME: Duration = Duration::from_secs(3);

impl Default for Retry {
    fn default() -> Self {
        Retry { for_: Duration::from_secs(15), first_wait: Duration::from_millis(250), max_wait: Duration::from_secs(2) }
    }
}

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object().and_then(|o| o.get(key))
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

/// Whether the phone runs its camera in slow motion mode for Overdrive. Its state then shows exposure, white balance and focus on
/// automatic, whatever it keeps of them for afterwards.
fn overdriven(state: &Value) -> bool {
    truthy(state_or(state, "overdrive_active", &Value::Bool(false)))
}

/// The settings Overdrive hides from the state: the locks are the only ones of these groups that go on working.
fn hidden_by_overdrive(action: &str) -> bool {
    matches!(group_of(action), Some("exposure" | "wb" | "focus")) && !matches!(action, "ae_lock" | "awb_lock" | "af_lock" | "ae_comp")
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
    let auto_on = truthy(state_or(state, "auto", &t));
    let mut first: Vec<Value> = Vec::new();
    // `exposure` sets both in one step: it counts when it was sent after the separate ones
    let combined = find("exposure").filter(|_| index("exposure") > index("iso") && index("exposure") > index("shutter") && after("exposure", "auto") && after("exposure", "exposure_hold"));
    let exp_hold = find("exposure_hold").filter(|_| after("exposure_hold", "auto") && after("exposure_hold", "exposure") && after("exposure_hold", "iso") && after("exposure_hold", "shutter"));
    if let Some(hold) = exp_hold {
        let kept = !auto_on || truthy(get(state, "ae_lock"));
        if !kept {
            first.push(hold.clone());
        }
    } else if let Some(exposure) = combined {
        let kept = !auto_on && {
            let or_zero = |k: &str| get(state, k).filter(|v| truthy(*v)).cloned().unwrap_or(Value::from(0));
            match (py::int(Some(&or_zero("iso"))), py::int(get(exposure, "iso")), py::int(Some(&or_zero("shutter_ns"))), py::int(get(exposure, "shutter"))) {
                (Some(a), Some(b), Some(c), Some(d)) => a == b && c == d,
                _ => true,
            }
        };
        if !kept {
            first.push(exposure.clone());
        }
    } else {
    match (find("iso"), find("shutter")) {
        (Some(iso), Some(shutter)) if truthy(iso) && truthy(shutter) && after("iso", "auto") && after("shutter", "auto") => {
            let kept = if auto_on {
                false
            } else {
                let or_zero = |k: &str| get(state, k).filter(|v| truthy(*v)).cloned().unwrap_or(Value::from(0));
                match (py::int(Some(&or_zero("iso"))), py::int(get(iso, "value")), py::int(Some(&or_zero("shutter_ns"))), py::int(get(shutter, "value"))) {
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
    let latest_wb = ["wb_auto", "wb_kelvin", "wb_hold"].into_iter().filter_map(|a| Some((index(a)?, a))).max().map(|(_, a)| a);
    let wb_mode = get(state, "wb_mode").and_then(Value::as_str).unwrap_or("auto");
    match latest_wb {
        Some("wb_hold") => check("wb_hold", &|_| Some(wb_mode == "hold")),
        Some("wb_kelvin") => {
            if let Some(params) = find("wb_kelvin") {
                let (kelvin, tint) = (py::float(get(params, "kelvin")), py::float(get(params, "tint")));
                let near = |a: Option<f64>, b: Option<f64>, within: f64| a.zip(b).is_some_and(|(a, b)| (a - b).abs() <= within);
                let kept = wb_mode == "kelvin" && near(py::float(get(state, "wb_kelvin")), kelvin, 1.0)
                    && near(Some(py::float(get(state, "wb_tint")).unwrap_or(0.0)), Some(tint.unwrap_or(0.0)), 1.0);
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
            let have = py::float(state_or(state, "focus_distance", &zero_f));
            check("focus_distance", &|v| Some((have? - py::float(v)?).abs() < 0.01));
        }
    }
    // Mode commands clear Camera2 locks, so a repair sends the mode first.
    for lock in ["ae_lock", "awb_lock", "af_lock"] {
        if let Some(shown) = get(state, lock) {
            let shown = truthy(shown);
            check(lock, &|v| Some(shown == is_one(v)));
        }
    }
    let int_check = |key: &str, default: &Value| {
        let have = py::int(state_or(state, key, default));
        move |v: Option<&Value>| Some(have? == py::int(v)?)
    };
    if auto_on {
        check("ae_comp", &int_check("ae_comp", &zero));
    }
    // Before the rate, which may need it
    if let Some(on) = get(state, "overdrive") {
        let on = truthy(on);
        check("overdrive", &|v| Some(on == is_one(v)));
    }
    check("fps_target", &int_check("phone_fps", &zero));
    check("jpeg_quality", &int_check("jpeg_quality", &zero));
    let ois = truthy(state_or(state, "ois", &t));
    check("ois", &|v| Some(ois == is_one(v)));
    let lock = truthy(state_or(state, "black_level_lock", &f));
    check("black_level_lock", &|v| Some(lock == is_one(v)));
    check("nr_mode", &int_check("nr_mode", &one));
    check("edge_mode", &int_check("edge_mode", &one));
    let low = truthy(state_or(state, "low_light", &f));
    check("low_light", &|v| Some(low == is_one(v)));
    first.extend(out);
    if overdriven(state) {
        first.retain(|p| !action_of(p).is_some_and(hidden_by_overdrive));
    }
    first
}

enum Item {
    /// Sent as it is, in order; the number is its place in the sends.
    Each(Value, u64),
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
    /// The number of the last `camera` control queued, which the phone's frames carry once it has carried it out.
    switch: Option<u32>,
    /// The last of each setting sent, in the order they were last sent.
    settings: Vec<(String, Value)>,
    /// action: params sent again because the phone's state didn't show them, once each.
    resent: HashMap<String, Value>,
    /// When each paced action last went out.
    paced_at: HashMap<Option<String>, Instant>,
    /// The revision of each control group in the last /v1/state the window took in (note_state); a control in the group carries it.
    seen: Revs,
    /// When each setting was last sent (its place in the sends), to tell it from what a state read before it never saw.
    setting_at: HashMap<String, u64>,
    /// Per group, the newest send a phone change has overruled: nothing at or before it is delivered or sent again.
    overruled: HashMap<&'static str, u64>,
    /// The place in the sends of the last lens switch.
    switched: u64,
    /// The reads of /v1/state started, and the newest one let through: an older one that ends later is stale.
    reads: u64,
    reads_taken: u64,
    /// The state that read brought.
    newest_state: Option<Value>,
    /// How the phone is held (0, 90, 180 or 270), from the last state read.
    held: Option<i64>,
    order: CommandOrder,
}

fn action_of(params: &Value) -> Option<&str> {
    get(params, "action").and_then(Value::as_str)
}

/// A Camera2 lock the state says is on, as the setting that holds it (an unlocked one is no setting).
fn put_lock(put: &mut dyn FnMut(&str, Value), state: &Value, key: &str) {
    if truthy(get(state, key)) {
        put(key, serde_json::json!({"action": key, "value": "1"}));
    }
}

/// What the phone's state shows of a group, as the settings that would put it back.
fn settings_from_state(group: &str, state: &Value) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut put = |action: &str, params: Value| out.push((action.to_string(), params));
    let number = |k: &str| get(state, k).filter(|v| v.is_number());
    match group {
        "exposure" => {
            let (iso, shutter) = (py::int(get(state, "iso")).filter(|v| *v > 0), py::int(get(state, "shutter_ns")).filter(|v| *v > 0));
            match (truthy(state_or(state, "auto", &Value::Bool(true))), iso, shutter) {
                (false, Some(iso), Some(shutter)) => put("exposure", serde_json::json!({"action": "exposure", "iso": iso, "shutter": shutter})),
                (true, _, _) => put("auto", serde_json::json!({"action": "auto"})),
                _ => {}
            }
            if let Some(v) = number("ae_comp") {
                put("ae_comp", serde_json::json!({"action": "ae_comp", "value": v}));
            }
            put_lock(&mut put, state, "ae_lock");
        }
        "wb" => {
            match get(state, "wb_mode").and_then(Value::as_str).unwrap_or("auto") {
            "auto" => put("wb_auto", serde_json::json!({"action": "wb_auto"})),
            "kelvin" => {
                if let Some(kelvin) = number("wb_kelvin") {
                    put("wb_kelvin", serde_json::json!({"action": "wb_kelvin", "kelvin": kelvin, "tint": number("wb_tint").cloned().unwrap_or(Value::from(0))}));
                }
            }
            "hold" => put("wb_hold", serde_json::json!({"action": "wb_hold"})),
            _ => {}
            }
            put_lock(&mut put, state, "awb_lock");
        }
        "focus" => {
            match get(state, "focus_mode").and_then(Value::as_str) {
            Some("manual") => {
                put("focus_mode", serde_json::json!({"action": "focus_mode", "value": "manual"}));
                if let Some(d) = number("focus_distance") {
                    put("focus_distance", serde_json::json!({"action": "focus_distance", "value": d}));
                }
            }
            Some("continuous" | "point") => put("focus_mode", serde_json::json!({"action": "focus_mode", "value": "continuous"})),
            _ => {}
            }
            put_lock(&mut put, state, "af_lock");
        }
        "zoom" => {
            if let Some((zoom, preview)) = telescope_core::control_groups::phone_zoom_of(state) {
                let mut body = crate::controls::zoom(zoom.ratio, zoom.crop, zoom.x, zoom.y);
                if preview > 1.0 {
                    body["preview_crop"] = Value::from(preview);
                }
                put("zoom", body);
            }
        }
        _ => {}
    }
    out
}

impl State {
    /// What was sent for a group up to `upto` (the sends a state was read after), waiting, sent again or being retried, is forgotten: the phone's
    /// value there is the one that counts. What the computer sent after the read is newer than the phone's change and stays, and so do the
    /// settings the phone only hides.
    fn drop_group(&mut self, group: &'static str, upto: u64, hidden: bool) {
        let in_group = |action: &str| group_of(action) == Some(group);
        let at = std::mem::take(&mut self.setting_at);
        self.settings.retain(|(a, _)| !in_group(a) || hidden && hidden_by_overdrive(a) || at.get(a).is_some_and(|s| *s > upto));
        self.setting_at = at;
        self.resent.retain(|a, _| !in_group(a));
        self.pending.retain(|a, (seq, _)| !a.as_deref().is_some_and(in_group) || *seq > upto);
        self.queue.retain(|item| !matches!(item, Item::Each(p, seq) if action_of(p).is_some_and(in_group) && *seq <= upto));
        let mark = self.overruled.entry(group).or_default();
        *mark = (*mark).max(upto);
    }

    /// What the phone shows of a group counts over what was sent for it up to `upto`, also from here on.
    fn take_group(&mut self, group: &'static str, state: &Value, upto: u64) {
        // What Overdrive hides the phone hasn't let go of, so what was sent for it still counts
        let hidden = overdriven(state);
        self.drop_group(group, upto, hidden);
        let shows = |action: &str| !hidden || !hidden_by_overdrive(action);
        // What the computer sent for the group after that is newer than the phone's value, and the phone's isn't taken over it
        if self.settings.iter().any(|(a, _)| group_of(a) == Some(group) && shows(a)) {
            return;
        }
        for (action, params) in settings_from_state(group, state).into_iter().filter(|(action, _)| shows(action)) {
            self.setting_at.insert(action.clone(), upto);
            self.settings.push((action, params));
        }
    }

    /// A lens switched from here takes away what the new lens can't keep, and the phone raises those groups' revisions with
    /// the lens's. What was sent for them before the switch was the old lens's, so it must not go to the new one.
    fn take_lens_resets(&mut self, state: &Value) {
        let now = revs_of(state);
        let rose = |group: &str| self.seen.get(group).zip(now.get(group)).is_some_and(|(before, now)| now > before);
        if self.switched == 0 || origin_of(state, "lens") != Some("computer") || !rose("lens") {
            return;
        }
        let reset: Vec<&'static str> = ["exposure", "wb", "focus"].into_iter().filter(|g| rose(g)).collect();
        for group in reset {
            self.take_group(group, state, self.switched);
        }
    }

    /// Whether a send is for a group the phone has changed since it was made.
    fn overruled(&self, action: Option<&str>, seq: u64) -> bool {
        action.and_then(group_of).is_some_and(|g| self.overruled.get(g).is_some_and(|mark| seq <= *mark))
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
    /// Why the phone refused the last control the real sender sent ("no_measurement"), taken by deliver.
    refusal: Arc<Mutex<Option<String>>>,
    /// Whoever hears the phone's own changes (watch_changes), also told when it refused a control.
    watcher: Mutex<Option<Arc<dyn Fn(Value) + Send + Sync>>>,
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
        let refusal: Arc<Mutex<Option<String>>> = Arc::default();
        let sender = sender.unwrap_or_else(|| {
            let (auth, refusal) = (auth.clone(), refusal.clone());
            Box::new(move |base: &str, params: &Value| {
                let (got, refused) = send_reply(&auth, base, params, SEND_TIME);
                *refusal.lock().unwrap() = refused;
                got
            })
        });
        ControlClient { inner: Arc::new(Inner {
            base: Mutex::new(base_of(stream_url)), auth, state: Mutex::new(State { order: CommandOrder::new(crate::util::random_hex(8)), ..State::default() }), queued: Condvar::new(),
            closed: AtomicBool::new(false), watching: AtomicBool::new(false), wake: (Mutex::new(false), Condvar::new()), retry, sender,
            refusal, watcher: Mutex::new(None),
        }) }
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

    pub fn note_state(&self, state: &Value) {
        let revs = revs_of(state);
        if revs.is_empty() {
            return; // a phone without revisions
        }
        let mut st = self.inner.state.lock().unwrap();
        // A state read by get_state says which sends it was read after; anything else is taken as read just now
        let upto = state.get(ASKED).and_then(Value::as_u64).unwrap_or(st.seq);
        for group in phone_moved(&st.seen, state) {
            st.take_group(group, state, upto);
        }
        st.take_lens_resets(state);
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

    /// Polls /v1/changes until closed, reporting full states on changes and control refusals as they arrive.
    pub fn watch_changes(&self, on_change: Box<dyn Fn(Value) + Send + Sync>) {
        if self.closed() || self.inner.watching.swap(true, Ordering::SeqCst) {
            return;
        }
        let on_change: Arc<dyn Fn(Value) + Send + Sync> = Arc::from(on_change);
        *self.inner.watcher.lock().unwrap() = Some(on_change.clone());
        let me = self.clone();
        let _ = std::thread::Builder::new().name("phone-changes".into()).spawn(move || me.run_changes(&*on_change));
    }

    /// The /v1/changes loop: what it last reported goes in the query, so the phone answers at once when anything differs from it.
    pub fn run_changes(&self, on_change: &dyn Fn(Value)) {
        let mut revs = Revs::new();
        // How the phone is held, once it has said: forward an orientation found here so Transforms turns without waiting for a move
        if self.inner.state.lock().unwrap().held.is_none() {
            if let Some(state) = self.get_state().filter(|s| !self.closed() && py::int(s.get("orientation")).is_some()) {
                on_change(state);
            }
        }
        let mut held: Option<i64> = self.inner.state.lock().unwrap().held;
        let mut silenced = false;
        while !self.closed() {
            let list: Vec<String> = GROUPS.iter().map(|g| revs.get(*g).copied().unwrap_or(0).to_string()).collect();
            let mut url = format!("{}/changes?revs={}", self.base(), list.join(","));
            if let Some(h) = held {
                url.push_str(&format!("&orientation={h}"));
            }
            if silenced {
                url.push_str("&mic_silenced=1");
            }
            let asked = Instant::now();
            let reply = match self.inner.auth.open(Request::get(&url, CHANGES_WAIT)) {
                Ok(mut r) => r.read_capped(MAX_REPLY_BYTES).ok().and_then(|raw| serde_json::from_slice::<Value>(&raw).ok()).filter(|v| v.get("revs").is_some()),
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
            let now_revs = revs_of(&reply);
            // A reply without it (lying flat) leaves what was last said
            let now_held = py::int(reply.get("orientation")).or(held);
            let now_silenced = reply["mic_silenced"] == true;
            if now_revs == revs && now_held == held && now_silenced == silenced {
                // The hold ran out with nothing new; one that came back at once would otherwise spin
                if asked.elapsed() < Duration::from_millis(200) && self.pause(Duration::from_secs(1)) {
                    return;
                }
                continue;
            }
            match self.get_state() {
                Some(state) if !self.closed() => {
                    revs = now_revs;
                    held = now_held;
                    silenced = now_silenced;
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
        let lens = action.as_deref() == Some("camera");
        // A pick of the lens it is on or going to asks for nothing, and would count past a zoom still on its way
        if lens && get(params, "id").and_then(Value::as_str).is_some_and(|id| st.order.is_on(id)) {
            return;
        }
        st.seq += 1;
        let seq = st.seq;
        let mut params = params.clone();
        if lens || action.as_deref() == Some("zoom") {
            let id = params.get("id").and_then(Value::as_str).filter(|_| lens);
            let switches = st.order.sent(seq, id);
            if switches {
                st.switched = seq;
            }
            // Starts where the clock says, so a number left on the phone by an earlier run isn't taken for this one's
            let number = lens.then(|| st.switch.map_or_else(|| (telescope_core::time::monotonic_ns() >> 20) as u32 | 1, |n| n.wrapping_add(1)));
            st.switch = number.or(st.switch);
            if let Some(map) = params.as_object_mut().filter(|_| lens) {
                map.insert("switch".into(), number.unwrap_or_default().to_string().into());
                // The phone starts a new lens unzoomed
                map.insert("reset_zoom".into(), "1".into());
            }
            if switches {
                // The old lens's zoom mustn't follow onto the new one, and the new one's goes right away
                let zoom = Some("zoom".to_string());
                st.pending.remove(&zoom);
                st.paced_at.remove(&zoom);
                st.settings.retain(|(a, _)| a != "zoom");
            }
        }
        let params = &params;
        if let Some(a) = &action {
            st.resent.remove(a);
            if a == "focus_point" {
                // The phone lets go of a focus hold when it takes a point: resending the hold would clear the point
                st.settings.retain(|(s, _)| s != "af_lock");
            }
            if SETTINGS.contains(&a.as_str()) {
                st.settings.retain(|(s, _)| s != a);
                let mut kept = params.clone();
                if let (true, Value::Object(kept)) = (a == "overdrive", &mut kept) {
                    kept.retain(|key, _| key == "action" || key == "value"); // the rate and size that went with it are picked anew after it
                }
                st.settings.push((a.clone(), kept));
                st.setting_at.insert(a.clone(), seq);
            }
        }
        if action.as_deref().is_some_and(|a| NON_COALESCING.contains(&a)) {
            st.queue.push_back(Item::Each(params.clone(), seq));
        } else {
            // Goes out at the latest send's place, after whatever was sent between (Manual, Auto, Manual: Manual)
            st.pending.insert(action.clone(), (seq, params.clone()));
            st.queue.push_back(Item::Latest(action, seq));
        }
        self.inner.queued.notify_one();
    }

    /// The number of the last `camera` control queued.
    pub fn switch_number(&self) -> Option<u32> {
        self.inner.state.lock().unwrap().switch
    }

    /// The phone's /v1/state, or None; sends again a setting the state doesn't show. A read that ends after a later one did is stale (its
    /// revisions and values are older than ones already taken) and gives what the later one brought: the phone answered, and nothing is rolled back or sent again.
    pub fn get_state(&self) -> Option<Value> {
        self.read_state(true)
    }

    /// get_state without sending anything again: a setting gets that once, which a look at a phone that just started would use up.
    pub fn peek_state(&self) -> Option<Value> {
        self.read_state(false)
    }

    fn read_state(&self, resync: bool) -> Option<Value> {
        self.read_state_within(STATE_TIME, resync)
    }

    fn read_state_within(&self, limit: Duration, resync: bool) -> Option<Value> {
        let (ticket, asked) = {
            let mut st = self.inner.state.lock().unwrap();
            st.reads += 1;
            (st.reads, st.seq)
        };
        let url = format!("{}/state", self.base());
        let mut state = self.inner.auth.open(Request::get(&url, limit)).ok()?.read_capped(MAX_REPLY_BYTES).ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())?;
        // Every caller reads it as an object
        if !state.is_object() {
            return None;
        }
        let mut st = self.inner.state.lock().unwrap();
        if ticket < st.reads_taken {
            log::debug!("Dropping a /v1/state read that ended after a newer one");
            return st.newest_state.clone();
        }
        st.reads_taken = ticket;
        if let Some(held) = py::int(state.get("orientation")) {
            st.held = Some(held);
        }
        state[ASKED] = Value::from(asked);
        state[STATE_READ_TICKET] = Value::from(ticket);
        st.newest_state = Some(state.clone());
        if resync && !self.closed() {
            self.resync_locked(&mut st, &state);
        }
        Some(state)
    }

    /// Sends a setting again when the phone's state doesn't show it; once per value, as the phone may clamp it.
    pub fn resync(&self, state: &Value) {
        if self.closed() {
            return;
        }
        // Chosen and queued under one lock: a value sent in between would otherwise be superseded by this older one
        let mut st = self.inner.state.lock().unwrap();
        self.resync_locked(&mut st, state);
    }

    fn resync_locked(&self, st: &mut State, state: &Value) {
        st.take_lens_resets(state);
        // A group the phone changed that the window hasn't taken in yet stays as it is on the phone
        let moved = phone_moved(&st.seen, state);
        let stale: Vec<Value> = drifted_settings(&st.settings, state).into_iter().filter(|p| {
            let action = get(p, "action").and_then(Value::as_str).map(str::to_string);
            let group = action.as_deref().and_then(group_of);
            let held = group.is_some_and(|g| moved.contains(&g));
            !held && !st.pending.contains_key(&action) && action.as_ref().and_then(|a| st.resent.get(a)) != Some(p)
        }).collect();
        for params in stale {
            let action = get(&params, "action").and_then(Value::as_str).unwrap_or("").to_string();
            log::info!("The phone doesn't show the {action} sent, sending it again");
            self.enqueue(st, &params);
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
            Item::Each(p, _) => get(&p, "action").and_then(Value::as_str).map(str::to_string),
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
            let (params, seq) = match params {
                Item::Stop => return,
                Item::Each(p, seq) => (p, seq),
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
                    (st.pending.remove(&action).unwrap().1, seq)
                }
            };
            self.deliver_from(&params, Some(seq), |wait| self.pause(wait));
        }
    }

    /// Sends until it gets through, the phone refuses it, a newer value for the same action waits, or time's up.
    pub fn deliver(&self, params: &Value) {
        self.deliver_from(params, None, |wait| self.pause(wait));
    }

    /// deliver for the send at this place in the sends: one the phone's own change has overruled since (its reply was lost, and a try
    /// now would undo that change) isn't sent again.
    fn deliver_from(&self, params: &Value, seq: Option<u64>, pause: impl Fn(Duration) -> bool) {
        let action = get(params, "action").and_then(Value::as_str).map(str::to_string);
        let number = seq.filter(|_| matches!(action.as_deref(), Some("camera" | "zoom")));
        let numbered = number.map(|n| {
            let mut wire = params.clone();
            wire["session"] = self.inner.state.lock().unwrap().order.session().into();
            wire["seq"] = n.to_string().into();
            wire
        });
        let retry = self.inner.retry;
        let deadline = Instant::now() + retry.for_;
        let mut wait = retry.first_wait;
        let superseded = || {
            let st = self.inner.state.lock().unwrap();
            st.pending.contains_key(&action) || seq.is_some_and(|seq| st.overruled(action.as_deref(), seq))
        };
        let mut retrying = false;
        loop {
            let base = self.base();
            if self.closed() || (retrying || seq.is_some()) && superseded() {
                return;
            }
            if (self.inner.sender)(&base, numbered.as_ref().unwrap_or(params)) {
                break;
            }
            if self.closed() || superseded() {
                return;
            }
            if Instant::now() + wait > deadline {
                log::warn!("Gave up sending {} to the phone", action.as_deref().unwrap_or("?"));
                if let Some(number) = number {
                    self.inner.state.lock().unwrap().order.gave_up(number);
                }
                return;
            }
            if pause(wait) {
                return;
            }
            retrying = true;
            wait = (wait * 2).min(retry.max_wait);
        }
        let watcher = self.inner.watcher.lock().unwrap().clone();
        let switch = get(params, "switch").and_then(Value::as_str).and_then(|n| n.parse::<u32>().ok());
        if let (Some(switch), Some(watcher)) = (switch, watcher.filter(|_| !self.closed())) {
            watcher(serde_json::json!({SWITCHED: switch}));
        }
        let refusal = self.inner.refusal.lock().unwrap().take();
        if let Some(number) = number {
            let order = &mut self.inner.state.lock().unwrap().order;
            // A phone that wasn't ready to take it in won't echo it
            if refusal.is_some() { order.gave_up(number) } else { order.delivered(number) }
        }
        if let Some(why) = refusal {
            self.refused(params, &why);
        }
    }

    /// A refused control is removed from the settings and reported independently of state reads.
    fn refused(&self, params: &Value, why: &str) {
        let Some(action) = action_of(params).map(str::to_string) else { return };
        log::info!("The phone refused {action}: {why}");
        {
            let mut st = self.inner.state.lock().unwrap();
            if st.settings.iter().any(|(a, p)| *a == action && p == params) {
                st.settings.retain(|(a, _)| *a != action);
            }
            st.resent.remove(&action);
        }
        let watcher = self.inner.watcher.lock().unwrap().clone();
        if let Some(watcher) = watcher.filter(|_| !self.closed()) {
            watcher(serde_json::json!({REFUSED: {"action": action, "error": why}}));
        }
    }
}

/// One POST /control; false when it may not have got there, so it's worth sending again.
pub fn send_now(auth: &PhoneAuth, base: &str, params: &Value) -> bool {
    send_reply(auth, base, params, SEND_TIME).0
}

/// send_now, and why the phone said no when its reply is {"ok": false, "error": ...}.
fn send_reply(auth: &PhoneAuth, base: &str, params: &Value, limit: Duration) -> (bool, Option<String>) {
    let body = crate::util::python_json_utf8(params);
    let url = format!("{base}/control");
    match auth.open(Request::post(&url, body.as_bytes(), limit)) {
        // A reply cut off on the way may not have been acted on either
        Ok(mut r) => match r.read_capped(MAX_REPLY_BYTES) {
            Ok(raw) => {
                let said = serde_json::from_slice::<Value>(&raw).ok();
                let why = said.as_ref().filter(|v| get(v, "ok") == Some(&Value::Bool(false))).and_then(|v| get(v, "error")).and_then(Value::as_str);
                (true, why.map(str::to_string))
            }
            Err(Error::Bad(_)) => (true, None), // an odd reply is still one it sent
            Err(e) => {
                log::debug!("Control request failed: {e}");
                (false, None)
            }
        },
        // It got there and wasn't taken: again won't change that
        Err(Error::Http(code)) => (true, Some(format!("HTTP {code}"))),
        Err(e) => {
            log::debug!("Control request failed: {e}");
            (false, None)
        }
    }
}

impl PhoneControl for ControlClient {
    fn send(&self, body: &Value) {
        ControlClient::send(self, body);
    }

    fn get_state(&self) -> Option<Value> {
        ControlClient::get_state(self)
    }

    fn peek_state(&self) -> Option<Value> {
        ControlClient::peek_state(self)
    }

    fn switch_number(&self) -> Option<u32> {
        ControlClient::switch_number(self)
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

    fn note_state(&self, state: &mut Value) {
        self.inner.state.lock().unwrap().order.screen(state);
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

    /// A body without the number lens and zoom commands carry.
    fn unnumbered(mut body: Value) -> Value {
        if let Some(map) = body.as_object_mut() {
            map.remove("seq");
            map.remove("session");
            map.remove("switch");
        }
        body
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

    #[test]
    fn an_answered_lens_switch_is_told_to_the_watcher() {
        let (client, _) = scripted(vec![false, true, true], quick());
        let heard: Arc<Mutex<Vec<Value>>> = Arc::default();
        let record = heard.clone();
        *client.inner.watcher.lock().unwrap() = Some(Arc::new(move |v| record.lock().unwrap().push(v)));
        client.deliver(&json!({"action": "camera", "id": "2", "switch": "7"}));
        client.deliver(&json!({"action": "torch", "value": 1}));
        assert_eq!(*heard.lock().unwrap(), [json!({"switched": 7})], "once, after the try that got there");
    }

    #[test]
    fn each_retry_waits_twice_as_long_as_the_one_before() {
        let tries: Arc<Mutex<Vec<Instant>>> = Arc::default();
        let record = tries.clone();
        let sender: Sender = Box::new(move |_, _| {
            let mut tries = record.lock().unwrap();
            tries.push(Instant::now());
            tries.len() == 5
        });
        let retry = Retry { for_: Duration::from_secs(5), first_wait: Duration::from_millis(2), max_wait: Duration::from_secs(1) };
        ControlClient::unstarted("http://phone/video", PhoneAuth::new("tok", ""), retry, Some(sender)).deliver(&json!({"action": "torch", "value": 1}));
        let tries = tries.lock().unwrap();
        assert_eq!(tries.len(), 5);
        // Only lower bounds, so a slow computer can't fail it
        for (i, pair) in tries.windows(2).enumerate() {
            assert!(pair[1] - pair[0] >= Duration::from_millis(2 << i), "wait {i}: {:?}", pair[1] - pair[0]);
        }
    }

    #[test]
    fn each_queued_lens_switch_has_the_next_number() {
        let (client, _) = scripted(Vec::new(), quick());
        assert_eq!(client.switch_number(), None);
        client.send(&json!({"action": "camera", "id": "2"}));
        let first = client.switch_number().unwrap();
        client.send(&json!({"action": "camera", "id": "0"}));
        client.send(&json!({"action": "torch", "value": 1}));
        assert_eq!(client.switch_number(), Some(first.wrapping_add(1)));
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
            self.server.seen.lock().unwrap().iter().map(|s| unnumbered(serde_json::from_slice(&s.body).unwrap())).collect()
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
        assert_eq!(phone.received(), [json!({"action": "camera", "id": "hold", "reset_zoom": "1"}), json!({"action": "iso", "value": 300}),
                                      json!({"action": "camera", "id": "after-iso", "reset_zoom": "1"})]);
        client.close();
    }

    #[test]
    fn zoom_goes_out_at_most_ten_times_a_second_without_holding_anything_else_back() {
        let sent: Arc<Mutex<Vec<Value>>> = Arc::default();
        let log = sent.clone();
        let sender: Sender = Box::new(move |_: &str, params: &Value| {
            log.lock().unwrap().push(params.clone());
            true
        });
        let client = ControlClient::unstarted("http://phone/video", PhoneAuth::new("tok", ""), Retry::default(), Some(sender));
        let worker = client.clone();
        let began = Instant::now();
        let thread = std::thread::spawn(move || worker.run_worker());
        // A framing that moves every frame for half a second
        for k in 0..15 {
            client.send(&json!({"action": "zoom", "crop": k}));
            if k == 1 {
                client.send(&json!({"action": "iso", "value": 100}));
            }
            std::thread::sleep(Duration::from_millis(33));
        }
        let until = Instant::now() + Duration::from_secs(30);
        while !sent.lock().unwrap().iter().any(|p| p["crop"] == 14) {
            assert!(Instant::now() < until, "the last framing never got there");
            std::thread::sleep(Duration::from_millis(5));
        }
        let took = began.elapsed();
        client.end_queue();
        thread.join().unwrap();
        let sent = sent.lock().unwrap();
        let zooms: Vec<&Value> = sent.iter().filter(|p| p["action"] == "zoom").collect();
        // Over the time it really took, which is longer on a busy computer
        assert!(zooms.len() as u128 <= took.as_millis() / 100 + 1, "{} zooms in {took:?}", zooms.len());
        assert_eq!(zooms.last().unwrap()["crop"], 14);
        let iso = sent.iter().position(|p| p["action"] == "iso").unwrap();
        assert!(iso <= 2, "a zoom that waits holds nothing else back: {sent:?}");
    }

    #[test]
    fn the_zoom_of_the_lens_before_doesnt_follow_a_lens_switch() {
        let sent: Arc<Mutex<Vec<Value>>> = Arc::default();
        let log = sent.clone();
        let sender: Sender = Box::new(move |_: &str, params: &Value| {
            log.lock().unwrap().push(unnumbered(params.clone()));
            true
        });
        let client = ControlClient::unstarted("http://phone/video", PhoneAuth::new("tok", ""), Retry::default(), Some(sender));
        let worker = client.clone();
        let thread = std::thread::spawn(move || worker.run_worker());
        client.send(&json!({"action": "zoom", "crop": 2}));
        std::thread::sleep(Duration::from_millis(20));
        client.send(&json!({"action": "zoom", "crop": 3})); // held back by the pacing
        client.send(&json!({"action": "camera", "id": "4"}));
        std::thread::sleep(Duration::from_millis(200));
        client.send(&json!({"action": "zoom", "crop": 1}));
        std::thread::sleep(Duration::from_millis(200));
        client.end_queue();
        thread.join().unwrap();
        assert_eq!(*sent.lock().unwrap(), [json!({"action": "zoom", "crop": 2}), json!({"action": "camera", "id": "4", "reset_zoom": "1"}),
                                           json!({"action": "zoom", "crop": 1})]);
    }

    /// A state of a phone that echoes `applied` as the last lens or zoom command it took in, on `lens` of "0" and "2".
    fn ordered(lens: &str, revs: (u64, u64), origin: &str, applied: u64) -> Value {
        let camera = |id: &str| json!({"id": id, "current": id == lens});
        json!({"cameras": [camera("0"), camera("2")], "revs": {"lens": revs.0, "zoom": revs.1}, "origin": {"lens": origin, "zoom": origin},
               "applied_seq": applied, "applied_session": ""})
    }

    /// The same, as a phone that took in this client's command says it.
    fn echoing(sent: &[Value], mut state: Value) -> Value {
        state["applied_session"] = sent.iter().find_map(|p| p["session"].as_str()).unwrap_or("").into();
        state
    }

    fn numbers(sent: &[Value]) -> Vec<u64> {
        sent.iter().filter_map(|p| p["seq"].as_str()?.parse().ok()).collect()
    }

    #[test]
    fn lens_and_zoom_commands_carry_the_clients_session_and_a_rising_number() {
        let (client, tries) = scripted(vec![true; 10], quick());
        client.send(&json!({"action": "camera", "id": "2"}));
        client.send(&json!({"action": "iso", "value": 100}));
        client.send(&json!({"action": "zoom", "crop": 2}));
        let sent = sent_all(&client, &tries);
        let [camera, zoom] = numbers(&sent)[..] else { panic!("{sent:?}") };
        assert!(zoom > camera && sent[1].get("seq").is_none() && sent[1].get("session").is_none(), "{sent:?}");
        assert!(sent[0]["session"].as_str().is_some_and(|s| !s.is_empty()) && sent[0]["session"] == sent[2]["session"], "{sent:?}");
        let (next, tries) = scripted(vec![true; 10], quick());
        next.send(&json!({"action": "zoom", "crop": 1}));
        assert_ne!(sent_all(&next, &tries)[0]["session"], sent[0]["session"]);
    }

    #[test]
    fn a_number_from_another_computer_doesnt_make_a_report_current() {
        let (client, tries) = scripted(vec![true; 10], quick());
        client.send(&json!({"action": "camera", "id": "2"}));
        let mut late = ordered("0", (0, 1), "phone", u64::MAX);
        late["applied_session"] = "another computer".into();
        PhoneControl::note_state(&client, &mut late);
        assert_eq!(late["origin"], json!({"lens": "computer", "zoom": "computer"}));
        let sent = sent_all(&client, &tries);
        let mut after = echoing(&sent, ordered("0", (1, 2), "phone", numbers(&sent)[0]));
        PhoneControl::note_state(&client, &mut after);
        assert_eq!(after["origin"], json!({"lens": "phone", "zoom": "phone"}));
    }

    #[test]
    fn a_command_the_phone_rejects_over_http_isnt_waited_for() {
        let (_phone, client) = state_server(500, "{}");
        client.send(&json!({"action": "camera", "id": "2"}));
        client.end_queue();
        client.run_worker();
        // It won't ever be echoed: what the phone says is how it is
        let mut state = ordered("0", (0, 1), "phone", 0);
        PhoneControl::note_state(&client, &mut state);
        assert_eq!(state["origin"], json!({"lens": "phone", "zoom": "phone"}));
    }

    #[test]
    fn a_pinch_from_before_two_picks_isnt_taken() {
        let (client, _) = scripted(vec![true; 10], quick());
        PhoneControl::note_state(&client, &mut ordered("0", (0, 0), "computer", 0));
        client.send(&json!({"action": "camera", "id": "2"}));
        client.send(&json!({"action": "camera", "id": "0"}));
        // On the lens the second pick went back to, yet from before both
        let mut late = ordered("0", (0, 1), "phone", 0);
        PhoneControl::note_state(&client, &mut late);
        assert_eq!((&late["revs"], &late["origin"]), (&json!({"lens": 0, "zoom": 0}), &json!({"lens": "computer", "zoom": "computer"})));
    }

    #[test]
    fn a_full_state_from_before_a_pick_shows_the_lens_picked() {
        let (client, _) = scripted(vec![true; 10], quick());
        PhoneControl::note_state(&client, &mut ordered("0", (0, 0), "computer", 0));
        client.send(&json!({"action": "camera", "id": "2"}));
        let mut late = ordered("0", (0, 0), "computer", 0);
        PhoneControl::note_state(&client, &mut late);
        assert_eq!(late["cameras"], ordered("2", (0, 0), "computer", 0)["cameras"]);
        assert_eq!(client.drain_queue(), [Some("camera".to_string())], "the pick still goes out");
    }

    #[test]
    fn a_switch_on_the_phone_is_heard_after_a_pick_that_was_given_up() {
        let tries: Arc<Mutex<Vec<Value>>> = Arc::default();
        let record = tries.clone();
        // The pick of "2" never gets there
        let sender: Sender = Box::new(move |_: &str, params: &Value| {
            record.lock().unwrap().push(params.clone());
            params["id"] != "2"
        });
        let retry = Retry { for_: Duration::from_millis(25), first_wait: Duration::from_millis(10), max_wait: Duration::from_millis(10) };
        let client = ControlClient::unstarted("http://phone/video", PhoneAuth::new("tok", ""), retry, Some(sender));
        PhoneControl::note_state(&client, &mut ordered("0", (0, 0), "computer", 0));
        client.send(&json!({"action": "camera", "id": "2"}));
        sent_all(&client, &tries);
        // Back to the lens the phone never left: it takes that in without moving anything
        client.send(&json!({"action": "camera", "id": "0"}));
        let sent = sent_all(&client, &tries);
        let mut switched = echoing(&sent, ordered("2", (1, 1), "phone", numbers(&sent).last().copied().unwrap_or(0)));
        PhoneControl::note_state(&client, &mut switched);
        assert_eq!(switched["origin"], json!({"lens": "phone", "zoom": "phone"}));
    }

    #[test]
    fn picking_the_current_or_pending_lens_sends_nothing() {
        let (client, tries) = scripted(vec![true; 10], quick());
        PhoneControl::note_state(&client, &mut ordered("0", (0, 0), "computer", 0));
        client.send(&json!({"action": "camera", "id": "0"}));
        assert!(sent_all(&client, &tries).is_empty(), "the lens it's on");
        client.send(&json!({"action": "camera", "id": "2"}));
        client.send(&json!({"action": "zoom", "crop": 2}));
        client.send(&json!({"action": "camera", "id": "2"}));
        let sent = sent_all(&client, &tries);
        assert_eq!(sent.iter().map(|p| p["action"].as_str().unwrap()).collect::<Vec<_>>(), ["camera", "zoom"], "the lens on its way");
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
        assert_eq!(phone.received(), [json!({"action": "camera", "id": "cam0", "reset_zoom": "1"}), json!({"action": "camera", "id": "cam1", "reset_zoom": "1"}),
                                      json!({"action": "camera", "id": "cam2", "reset_zoom": "1"})]);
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
        assert_eq!(tries.lock().unwrap().iter().cloned().map(unnumbered).collect::<Vec<_>>(), settings);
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
        assert_eq!(client.get_state(), Some(json!({"battery": 81, ASKED: 0, STATE_READ_TICKET: 1})));
        let seen = server.seen.lock().unwrap();
        assert_eq!((seen[0].path.as_str(), seen[0].auth.as_deref()), ("/state", Some("Bearer tok123")));
        drop(seen);
        // Python's read_count: the decoded reply above is the body, read through to its end
        let silent = silent_phone();
        let started = Instant::now();
        assert_eq!(ControlClient::unstarted(&format!("{}/video", silent.base(false)), PhoneAuth::new("tok", ""), quick(), None).read_state_within(Duration::from_millis(300), false), None);
        took_about(started, 0.3);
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
        assert!(!send_reply(&PhoneAuth::new("tok", ""), &silent.base(false), &json!({"action": "iso", "value": 100}), Duration::from_millis(300)).0);
        took_about(started, 0.3);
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

    /// The phone in slow motion mode for Overdrive: exposure, white balance and focus show as automatic, whatever it keeps for later.
    fn in_overdrive(rev: u64) -> Value {
        let mut phone = grouped(json!({"exposure": rev, "wb": rev, "focus": rev, "zoom": 0, "lens": 0}),
                                json!({"exposure": "phone", "wb": "phone", "focus": "phone", "zoom": "computer", "lens": "computer"}));
        for (key, value) in [("overdrive", true), ("overdrive_active", true), ("ae_lock", false), ("awb_lock", false), ("af_lock", false)] {
            phone[key] = json!(value);
        }
        phone
    }

    #[test]
    fn what_overdrive_hides_is_neither_sent_again_nor_forgotten() {
        let (client, tries) = scripted(vec![true; 20], quick());
        let by_hand = [json!({"action": "exposure", "iso": 800, "shutter": 8_000_000}), json!({"action": "wb_kelvin", "kelvin": 4500, "tint": 10}),
                       json!({"action": "focus_mode", "value": "manual"}), json!({"action": "focus_distance", "value": 2.5})];
        client.note_state(&grouped(json!({"exposure": 0, "wb": 0, "focus": 0, "zoom": 0, "lens": 0}), json!({})));
        for p in &by_hand {
            client.send(p);
        }
        client.send(&json!({"action": "ae_lock", "value": "1"}));
        sent_all(&client, &tries);
        let phone = in_overdrive(1);
        client.resync(&phone);
        client.note_state(&phone);
        client.resync(&phone);
        assert!(client.drain_queue().is_empty(), "sending the manual exposure again would let go of a hold");
        assert_eq!(client.settings()[..4], by_hand, "a phone that starts again in Overdrive has to get them for afterwards");
        let mut held = in_overdrive(2);
        held["ae_lock"] = json!(true);
        client.note_state(&held);
        assert_eq!(client.settings().last(), Some(&json!({"action": "ae_lock", "value": "1"})));
        held["ae_lock"] = json!(false);
        client.resync(&held);
        assert_eq!(client.drain_queue(), [Some("ae_lock".to_string())], "the locks work there, so a lost one is noticed");
    }

    #[test]
    fn a_phone_that_lost_overdrive_gets_the_switch_back_without_an_old_size() {
        let (client, tries) = scripted(vec![true; 20], quick());
        client.send(&json!({"action": "overdrive", "value": 1, "fps": 60, "width": 1280, "height": 720}));
        client.send(&json!({"action": "fps_target", "value": 120}));
        assert_eq!(sent_all(&client, &tries)[0]["width"], 1280);
        let kept = [json!({"action": "overdrive", "value": 1}), json!({"action": "fps_target", "value": 120})];
        assert_eq!(client.settings(), kept);
        assert_eq!(drifted_settings(&settings(&kept), &with(json!({"overdrive": false}))), kept);
        assert!(drifted_settings(&settings(&kept), &with(json!({"overdrive": true, "phone_fps": 120}))).is_empty());
        // It failed there: the switch still says on, and nothing makes the phone try again
        assert!(drifted_settings(&settings(&kept), &with(json!({"overdrive": true, "overdrive_error_code": "refused", "phone_fps": 120}))).is_empty());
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
        // A peek sends nothing, and leaves the one time to a real read
        assert_eq!(client.peek_state().unwrap()["phone_fps"], json!(1));
        client.end_queue();
        client.run_worker();
        assert!(tries.lock().unwrap().is_empty());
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
    fn a_lost_low_light_is_found() {
        let s = settings(&[json!({"action": "low_light", "value": "1"})]);
        assert_eq!(drifted_settings(&s, &state()), [json!({"action": "low_light", "value": "1"})]);
        assert!(drifted_settings(&s, &with(json!({"low_light": true}))).is_empty());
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
    fn a_control_carries_no_revision() {
        let (client, tries) = scripted(vec![true; 10], quick());
        client.note_state(&grouped(json!({"exposure": 4, "wb": 2, "focus": 0, "zoom": 0, "lens": 0}), json!({"exposure": "computer"})));
        client.send(&json!({"action": "iso", "value": 200}));
        client.send(&json!({"action": "wb_kelvin", "kelvin": 5000, "tint": 0}));
        client.send(&json!({"action": "bitrate", "value": 5_000_000}));
        assert_eq!(sent_all(&client, &tries), [json!({"action": "iso", "value": 200}), json!({"action": "wb_kelvin", "kelvin": 5000, "tint": 0}),
                                               json!({"action": "bitrate", "value": 5_000_000})]);
    }

    #[test]
    fn a_lens_switch_doesnt_send_the_new_lens_what_the_phone_reset() {
        let (client, _tries) = scripted(vec![true; 20], quick());
        for p in [json!({"action": "exposure", "iso": 800, "shutter": 8_000_000}), json!({"action": "focus_mode", "value": "manual"}),
                  json!({"action": "wb_kelvin", "kelvin": 4500, "tint": 0}), json!({"action": "camera", "id": "fixed"})] {
            client.send(&p);
        }
        client.note_state(&quiet(1, "computer"));
        client.forget_pending();
        client.drain_queue();
        // The new lens has no manual exposure or focus, and keeps the white balance
        let mut switched = grouped(json!({"exposure": 2, "wb": 0, "focus": 1, "zoom": 0, "lens": 1}),
                                   json!({"exposure": "computer", "focus": "computer", "lens": "computer"}));
        for (key, value) in [("auto", json!(true)), ("focus_mode", json!("continuous")), ("wb_mode", json!("kelvin")),
                             ("wb_kelvin", json!(4500)), ("wb_tint", json!(0)), ("wb_manual", json!(true))] {
            switched[key] = value;
        }
        client.resync(&switched);
        assert!(client.drain_queue().is_empty(), "nothing of the old lens's goes to the new one");
        let kept: Vec<String> = client.settings().iter().map(|p| p["action"].as_str().unwrap().to_string()).collect();
        assert_eq!(kept, ["wb_kelvin", "auto", "ae_comp", "focus_mode"]);
        // What is picked on the new lens is sent like anything else, however old the state
        client.send(&json!({"action": "focus_mode", "value": "manual"}));
        client.note_state(&switched);
        assert!(client.settings().contains(&json!({"action": "focus_mode", "value": "manual"})));
    }

    #[test]
    fn resync_skips_a_group_the_phone_changed_that_isnt_taken_in_yet() {
        let (client, _tries) = scripted(vec![true; 10], quick());
        client.send(&json!({"action": "jpeg_quality", "value": 90}));
        client.send(&json!({"action": "ae_comp", "value": 3}));
        client.forget_pending();
        client.drain_queue();
        let mut moved = quiet(2, "phone");
        moved["ae_comp"] = json!(1);
        moved["phone_fps"] = json!(30);
        client.resync(&moved);
        assert_eq!(client.drain_queue(), [Some("jpeg_quality".to_string())], "the desktop-only setting went again, the phone's group didn't");
        client.forget_pending();
        client.note_state(&moved);
        client.resync(&moved);
        assert!(client.drain_queue().is_empty(), "taken in: its settings are what the phone shows now");
    }

    #[test]
    fn taking_in_a_phone_change_leaves_desktop_only_settings_and_other_groups_alone() {
        let (client, tries) = scripted(vec![true; 20], quick());
        let wb = json!({"action": "wb_kelvin", "kelvin": 4500, "tint": 10});
        let desktop = [json!({"action": "bitrate", "value": -1}), json!({"action": "nr_mode", "value": 2}), json!({"action": "ois", "value": "0"})];
        for p in [json!({"action": "exposure", "iso": 800, "shutter": 8_000_000}), wb.clone(), json!({"action": "ae_comp", "value": 2})]
            .into_iter().chain(desktop.clone()) {
            client.send(&p);
        }
        client.note_state(&quiet(1, "computer"));
        sent_all(&client, &tries);
        client.send(&json!({"action": "shutter", "value": 12_000_000}));
        let mut phone = quiet(2, "phone");
        phone["auto"] = json!(false);
        phone["iso"] = json!(200);
        phone["shutter_ns"] = json!(4_000_000);
        phone["ae_comp"] = json!(-1);
        client.note_state(&phone);
        assert_eq!(client.settings(), [wb, desktop[0].clone(), desktop[1].clone(), desktop[2].clone(),
                                       json!({"action": "exposure", "iso": 200, "shutter": 4_000_000}), json!({"action": "ae_comp", "value": -1})]);
        assert!(sent_all(&client, &tries).is_empty(), "what waited for the group is gone");

        client.send(&json!({"action": "focus_point", "x": 0.3, "y": 0.4}));
        client.send(&json!({"action": "camera", "id": "wide"}));
        let switched = with(json!({"revs": {"exposure": 2, "wb": 1, "focus": 1, "lens": 1},
                                  "origin": {"wb": "phone", "focus": "phone", "lens": "phone"}, "wb_mode": "auto"}));
        client.note_state(&switched);
        assert!(sent_all(&client, &tries).is_empty(), "the phone's lens and focus edits replace the queued ones");
        client.resend_settings();
        assert_eq!(sent_all(&client, &tries), [
            desktop[0].clone(), desktop[1].clone(), desktop[2].clone(),
            json!({"action": "exposure", "iso": 200, "shutter": 4_000_000}), json!({"action": "ae_comp", "value": -1}),
            json!({"action": "wb_auto"}), json!({"action": "focus_mode", "value": "continuous"}),
        ]);
        // The next value carries the revision it was taken in at
        client.send(&json!({"action": "iso", "value": 300}));
        assert_eq!(sent_all(&client, &tries), [json!({"action": "iso", "value": 300})]);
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
    fn changes_poll_reports_revision_and_orientation_changes() {
        let reply = |wb, orientation| json!({"revs": {"exposure": 1, "wb": wb, "focus": 0, "zoom": 0, "lens": 0}, "orientation": orientation});
        let first = reply(0, 180);
        let turn = reply(0, 90);
        let wb = reply(1, 90);
        let unchanged = json!({"revs": first["revs"]});
        let changes = Mutex::new(VecDeque::from([first.clone(), unchanged, turn.clone(), wb.clone()]));
        let start = json!({"revs": null, "orientation": 180});
        let states = Mutex::new(VecDeque::from([json!({"orientation": 180}), first.clone(), turn.clone(), wb.clone()]));
        let server = serve(None, Arc::new(move |req| {
            let script = if req.path.starts_with("/changes") { &changes } else { &states };
            let body = script.lock().unwrap().pop_front().expect("an expected poll request");
            (200, "application/json".into(), body.to_string().into_bytes())
        }));
        let client = ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok", ""), quick(), None);
        let heard = Mutex::new(Vec::new());
        client.run_changes(&|state| {
            let mut heard = heard.lock().unwrap();
            heard.push(json!({"revs": state["revs"], "orientation": state["orientation"]}));
            if heard.len() == 4 {
                client.close();
            }
        });
        assert_eq!(heard.into_inner().unwrap(), [start, first, turn, wb]);
        let asked: Vec<String> = server.seen.lock().unwrap().iter().map(|s| s.path.clone()).collect();
        assert_eq!(asked, ["/state", "/changes?revs=0,0,0,0,0&orientation=180", "/state",
                           "/changes?revs=1,0,0,0,0&orientation=180", "/changes?revs=1,0,0,0,0&orientation=180", "/state",
                           "/changes?revs=1,0,0,0,0&orientation=90", "/state"]);
    }

    #[test]
    fn the_changes_poll_reports_the_mic_being_silenced_and_its_end() {
        let revs = json!({"exposure": 0, "wb": 0, "focus": 0, "zoom": 0, "lens": 0});
        let changes = Mutex::new(VecDeque::from([json!({"revs": revs, "mic_silenced": true}), json!({"revs": revs})]));
        let states = Mutex::new(VecDeque::from([json!({}), json!({"mic_silenced": true}), json!({"mic_silenced": false})]));
        let server = serve(None, Arc::new(move |req| {
            let script = if req.path.starts_with("/changes") { &changes } else { &states };
            (200, "application/json".into(), script.lock().unwrap().pop_front().expect("an expected poll request").to_string().into_bytes())
        }));
        let client = ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok", ""), quick(), None);
        let heard = Mutex::new(Vec::new());
        client.run_changes(&|state| {
            heard.lock().unwrap().push(state["mic_silenced"] == true);
            if state["mic_silenced"] == false {
                client.close();
            }
        });
        assert_eq!(heard.into_inner().unwrap(), [true, false]);
        let asked: Vec<String> = server.seen.lock().unwrap().iter().map(|s| s.path.clone()).filter(|p| p.starts_with("/changes")).collect();
        assert_eq!(asked, ["/changes?revs=0,0,0,0,0", "/changes?revs=0,0,0,0,0&mic_silenced=1"]);
    }

    #[test]
    fn the_changes_poll_runs_once_per_client_and_stops_when_closed() {
        let (client, server) = changing(vec![json!({"revs": {"exposure": 1}})], quiet(1, "phone"));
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

    #[test]
    fn a_focus_point_replaces_the_remembered_hold() {
        let (client, tries) = scripted(vec![true; 6], quick());
        client.send(&json!({"action": "af_lock", "value": "1"}));
        client.send(&json!({"action": "focus_point", "x": 0.3, "y": 0.4}));
        sent_all(&client, &tries);
        // The phone cleared the lock when it took the point
        let mut phone = with(json!({"af_lock": false}));
        phone["cameras"] = json!([{"id": "wide"}]);
        assert!(drifted_settings(&settings(&client.settings()), &phone).is_empty(), "the lock would clear the point");
    }

    #[test]
    fn replay_restores_the_phones_locks_after_their_modes_and_keeps_released_locks_off() {
        for (group, modes, action, fields) in [
            ("exposure", vec![json!({"action": "auto"}), json!({"action": "ae_comp", "value": 0})], "ae_lock", json!({"auto": true})),
            ("wb", vec![json!({"action": "wb_auto"})], "awb_lock", json!({"wb_mode": "auto"})),
            ("focus", vec![json!({"action": "focus_mode", "value": "continuous"})], "af_lock", json!({"focus_mode": "continuous"})),
        ] {
            let lock = json!({"action": action, "value": "1"});
            let unlocked = json!({"action": action, "value": "0"});
            let other_lock = json!({"action": if group == "focus" { "ae_lock" } else { "af_lock" }, "value": "1"});
            let (client, tries) = scripted(vec![true; 12], quick());
            client.send(&other_lock);
            client.send(&unlocked);
            assert_eq!(sent_all(&client, &tries), [other_lock.clone(), unlocked]);

            let mut phone = with(fields);
            phone["revs"] = json!({group: 1});
            phone["origin"] = json!({group: "phone"});
            phone[action] = json!(true);
            client.note_state(&phone);
            client.resend_settings();
            let held: Vec<_> = modes.iter().cloned().chain([lock.clone()]).collect();
            assert_eq!(sent_all(&client, &tries), [vec![other_lock.clone()], held.clone()].concat(), "{group}");

            let s = settings(&held);
            assert!(drifted_settings(&s, &state()).is_empty());
            assert!(drifted_settings(&s, &phone).is_empty());
            phone[action] = json!(false);
            let mut lost = phone.clone();
            let expected = match group {
                "wb" => {
                    lost["wb_manual"] = json!(true);
                    held
                }
                "focus" => {
                    lost["focus_mode"] = json!("manual");
                    held
                }
                _ => vec![lock],
            };
            assert_eq!(drifted_settings(&s, &lost), expected, "{group}");
            phone["revs"][group] = json!(2);
            client.note_state(&phone);
            client.resend_settings();
            assert_eq!(sent_all(&client, &tries), [vec![other_lock], modes].concat(), "{group}");
        }
    }

    // ── Snapshots that are older than the sends, retries and reads that came after ──

    /// A state read after `n` sends, as get_state hands it over.
    fn read_after(mut state: Value, n: u64) -> Value {
        state[ASKED] = json!(n);
        state
    }

    #[test]
    fn a_snapshot_read_before_an_edit_doesnt_delete_it() {
        let (client, tries) = scripted(vec![true; 10], quick());
        client.note_state(&quiet(1, "computer"));
        client.send(&json!({"action": "iso", "value": 100})); // the first send
        // The read began after that one; the director then queues a newer edit while the answer is on its way
        client.send(&json!({"action": "iso", "value": 300}));
        let mut phone = quiet(2, "phone");
        phone["auto"] = json!(false);
        phone["iso"] = json!(200);
        phone["shutter_ns"] = json!(4_000_000);
        client.note_state(&read_after(phone, 1));
        assert_eq!(client.settings(), [json!({"action": "iso", "value": 300})], "the newer edit is the setting, the phone's change doesn't replace it");
        assert_eq!(sent_all(&client, &tries), [json!({"action": "iso", "value": 300})]);
    }

    #[test]
    fn a_snapshot_read_after_an_edit_replaces_it() {
        let (client, tries) = scripted(vec![true; 10], quick());
        client.note_state(&quiet(1, "computer"));
        client.send(&json!({"action": "iso", "value": 100}));
        let mut phone = quiet(2, "phone");
        phone["auto"] = json!(false);
        phone["iso"] = json!(200);
        phone["shutter_ns"] = json!(4_000_000);
        client.note_state(&read_after(phone, 1));
        assert!(client.settings().contains(&json!({"action": "exposure", "iso": 200, "shutter": 4_000_000})) && !client.settings().contains(&json!({"action": "iso", "value": 100})));
        assert!(sent_all(&client, &tries).is_empty());
    }

    #[test]
    fn a_retry_after_backoff_respects_which_group_the_phone_changed() {
        use std::sync::mpsc;

        for group in ["exposure", "wb"] {
            let (client, tries) = scripted(vec![false, true, true, true], quick());
            let command = json!({"action": "iso", "value": 100});
            client.note_state(&quiet(1, "computer"));
            client.send(&command);
            client.drain_queue();
            client.forget_pending();
            let (waiting, backoff) = mpsc::channel();
            let (resume, resumed) = mpsc::channel();
            std::thread::scope(|scope| {
                let (client, command) = (&client, &command);
                scope.spawn(move || client.deliver_from(command, Some(1), |_| {
                    waiting.send(()).unwrap();
                    resumed.recv_timeout(Duration::from_secs(5)).unwrap();
                    false
                }));
                backoff.recv_timeout(Duration::from_secs(5)).unwrap();
                let mut phone = grouped(json!({"exposure": 1, "wb": 0}), json!({group: "phone"}));
                phone["revs"][group] = json!(2);
                phone["auto"] = json!(false);
                phone["iso"] = json!(200);
                phone["shutter_ns"] = json!(4_000_000);
                phone["wb_mode"] = json!("auto");
                client.note_state(&read_after(phone, 1));
                resume.send(()).unwrap();
            });
            let expected = if group == "exposure" { vec![command.clone()] } else { vec![command.clone(), command.clone()] };
            assert_eq!(*tries.lock().unwrap(), expected, "{group}");
            tries.lock().unwrap().clear();
            client.resend_settings();
            let replay = if group == "exposure" {
                vec![json!({"action": "exposure", "iso": 200, "shutter": 4_000_000}), json!({"action": "ae_comp", "value": 0})]
            } else {
                vec![command, json!({"action": "wb_auto"})]
            };
            assert_eq!(sent_all(&client, &tries), replay, "{group}");
        }
    }

    #[test]
    fn state_reads_taken_in_order_carry_tickets_and_a_late_older_reply_gives_the_newest() {
        use std::sync::mpsc;
        let (asked, first_asked) = mpsc::channel();
        let (release, first_release) = mpsc::channel();
        let first_release = Mutex::new(first_release);
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let server = serve(None, Arc::new(move |_| {
            let read = reads.fetch_add(1, Ordering::SeqCst);
            let mut body = quiet((read + 1) as u64, if read == 0 { "computer" } else { "phone" });
            body["ae_comp"] = json!(if read == 0 { 0 } else { 3 });
            if read == 0 {
                asked.send(()).unwrap();
                first_release.lock().unwrap().recv_timeout(Duration::from_secs(30)).unwrap();
            }
            (200, "application/json".into(), body.to_string().into_bytes())
        }));
        let client = ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok", ""), quick(), None);
        client.send(&json!({"action": "ae_comp", "value": 3}));
        client.drain_queue();
        client.forget_pending();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| client.get_state());
            first_asked.recv_timeout(Duration::from_secs(30)).unwrap();
            for ticket in [2, 3] {
                let state = client.get_state().unwrap();
                assert_eq!((state[STATE_READ_TICKET].as_u64(), state["ae_comp"].as_i64()), (Some(ticket), Some(3)));
            }
            release.send(()).unwrap();
            let late = first.join().unwrap().expect("the phone answered");
            assert_eq!((late[STATE_READ_TICKET].as_u64(), late["ae_comp"].as_i64()), (Some(3), Some(3)), "what the newest read brought");
        });
        assert!(client.drain_queue().is_empty(), "the late state sent nothing over what the newer ones showed");
    }

    #[test]
    fn a_read_overtaken_by_a_newer_one_doesnt_look_like_a_phone_that_is_gone() {
        use std::sync::mpsc;
        let (asked, first_asked) = mpsc::channel();
        let (release, first_release) = mpsc::channel();
        let first_release = Mutex::new(first_release);
        let reads = std::sync::atomic::AtomicUsize::new(0);
        let server = serve(None, Arc::new(move |_| {
            if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                asked.send(()).unwrap();
                first_release.lock().unwrap().recv_timeout(Duration::from_secs(30)).unwrap();
            }
            (200, "application/json".into(), br#"{"battery": 81}"#.to_vec())
        }));
        let client = ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok", ""), quick(), None);
        std::thread::scope(|scope| {
            // What check_alive asks: did the phone answer
            let alive = scope.spawn(|| client.get_state().is_some());
            first_asked.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(client.get_state().is_some());
            release.send(()).unwrap();
            assert!(alive.join().unwrap(), "the phone answered with 200 and still counts as a miss");
        });
    }

    // ── White balance Hold ──

    #[test]
    fn a_held_white_balance_is_the_setting_the_state_is_checked_against() {
        let s = settings(&[json!({"action": "wb_auto"}), json!({"action": "wb_hold"})]);
        assert!(drifted_settings(&s, &with(json!({"wb_mode": "hold", "wb_manual": true}))).is_empty(), "held, so nothing sends the earlier Auto again");
        assert_eq!(drifted_settings(&s, &with(json!({"wb_mode": "auto", "wb_manual": false}))), [json!({"action": "wb_hold"})]);
        let phone_held = settings(&[json!({"action": "wb_kelvin", "kelvin": 4500, "tint": 0}), json!({"action": "wb_hold"})]);
        assert!(drifted_settings(&phone_held, &with(json!({"wb_mode": "hold", "wb_manual": true}))).is_empty());
    }

    /// A phone that answers a `wb_hold` with `reply`, every other control with ok, and /v1/state with `state`.
    fn answering(reply: Value, state: Value) -> (ControlClient, Server) {
        let server = serve(None, Arc::new(move |req| {
            let hold = String::from_utf8_lossy(&req.body).contains("wb_hold");
            let body = if !req.path.ends_with("/control") { state.clone() } else if hold { reply.clone() } else { json!({"ok": true}) };
            (200, "application/json".into(), body.to_string().into_bytes())
        }));
        let client = ControlClient::unstarted(&format!("{}/video", server.base(false)), PhoneAuth::new("tok", ""), quick(), None);
        (client, server)
    }

    #[test]
    fn a_hold_the_phone_refused_isnt_kept_and_the_listener_hears_it() {
        let (client, _server) = answering(json!({"ok": false, "error": "no_measurement"}), Value::Null);
        let (tx, rx) = std::sync::mpsc::channel();
        *client.inner.watcher.lock().unwrap() = Some(Arc::new(move |state| { let _ = tx.send(state); }));
        client.send(&json!({"action": "wb_auto"}));
        client.send(&json!({"action": "wb_hold"}));
        client.end_queue();
        client.run_worker();
        let heard = rx.recv_timeout(Duration::from_secs(5)).expect("told it was refused");
        assert_eq!(heard, json!({REFUSED: {"action": "wb_hold", "error": "no_measurement"}}));
        assert_eq!(client.settings(), [json!({"action": "wb_auto"})], "the earlier white balance is the setting again");
    }

    #[test]
    fn a_hold_the_phone_took_stays_the_setting() {
        let (client, _server) = answering(json!({"ok": true}), with(json!({"wb_mode": "hold", "wb_manual": true})));
        let (tx, rx) = std::sync::mpsc::channel();
        *client.inner.watcher.lock().unwrap() = Some(Arc::new(move |state| { let _ = tx.send(state); }));
        client.send(&json!({"action": "wb_auto"}));
        client.send(&json!({"action": "wb_hold"}));
        client.end_queue();
        client.run_worker();
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        assert_eq!(client.settings(), [json!({"action": "wb_auto"}), json!({"action": "wb_hold"})]);
        client.resync(&with(json!({"wb_mode": "hold", "wb_manual": true})));
        assert!(client.drain_queue().is_empty(), "resync leaves the held white balance alone");
    }
}
