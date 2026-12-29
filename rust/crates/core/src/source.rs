//! What a stream comes from: a paired phone, or a plugin's StreamSource.

use crate::i18n::tr;
use crate::media::{Codec, Decoder, VideoFeed};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// A paired phone as plugin_configs.connection.phones keeps it in the settings file (field for field).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairedPhone {
    pub id: String,
    pub name: String,
    pub token: String,
    #[serde(default)]
    pub ips: Vec<String>,
    #[serde(default)]
    pub active_ip: Option<String>,
    #[serde(default)]
    pub cert_sha256: String,
}

/// How a phone is reached for one stream; plain data so a plugin can ask for a hand-over (HostStreams.hand_over_stream).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RouteSpec {
    /// Over the cable through adb, by the device's serial.
    Usb { serial: String },
    /// Over the network at this address (Wi-Fi, or Tailscale's 100.64/10).
    Network { address: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Phone,
    Plugin,
}

/// Talking to whatever a stream comes from while it runs, the role PhoneControlClient plays (ctrl in the Python hooks).
pub trait ControlClient: Send + Sync {
    /// One /v1/control body, e.g. {"action": "torch", "value": 1}.
    fn send(&self, body: &Value) -> Result<(), String>;
    /// The source's /v1/state.
    fn state(&self) -> Result<Value, String>;
    /// Whether there's a microphone to bring over.
    fn has_audio(&self) -> bool;
    /// send() only queues, so it's called in order on the caller's thread.
    fn queues(&self) -> bool {
        false
    }
    /// Tells `on_state` the state once the settings sent at the start are in it (with true) and after that each time it changes. Replaces the last one given.
    fn watch(&self, _on_state: Box<dyn Fn(Value, bool) + Send + Sync>) {}
}

/// The key of a state that isn't from Telescope's own phone app: the controls that phone hasn't got, by name.
pub const MISSING_CONTROLS: &str = "missing_controls";

/// Every control such a state can list as missing. One that lists `lens` is no whole phone's: it has no `cameras` and the like.
/// `lens_choice` is a camera with a single lens to show, and `iso`, `shutter` and `tint` are parts of the exposure and white balance.
pub const CONTROLS: [&str; 16] = ["lens", "exposure", "brightness", "white_balance", "focus", "stabilization", "anti_flicker", "torch", "low_light",
                                  "black_level_lock", "noise_reduction", "sharpening", "lens_choice", "iso", "shutter", "tint"];

/// The key of its `ZoomSteps`, when the camera zooms by itself in steps.
pub const OWN_ZOOM: &str = "own_zoom";

/// Browser camera in the picker, for Add a source to offer it without knowing its plugin.
pub const BROWSER_SOURCE: &str = "browser";
/// An Android phone's camera through scrcpy. It and the Browser camera are the only sources whose id has no "<prefix>:".
pub const SCRCPY_SOURCE: &str = "scrcpy";

/// What one step of a source camera's zoom multiplies the magnification by. It is scrcpy's own: a step is one control message.
pub const ZOOM_STEP: f64 = 1.0625;

/// A source camera's zoom as whole steps of ZOOM_STEP from 1×: the lowest, the highest and where it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoomSteps {
    pub min: i32,
    pub max: i32,
    pub now: i32,
}

impl ZoomSteps {
    /// The steps a camera's zoom range allows, None when it can't zoom (a range that doesn't reach a step above 1×).
    pub fn of_range(min: f64, max: f64, now: i32) -> Option<ZoomSteps> {
        if !(min.is_finite() && max.is_finite() && min > 0.0) {
            return None;
        }
        let at = |ratio: f64| ratio.ln() / ZOOM_STEP.ln();
        // A hair of room keeps a range that ends on a step
        let (low, high) = ((at(min) - 1e-9).ceil().min(0.0) as i32, (at(max) + 1e-9).floor() as i32);
        (high > 0 && high > low).then(|| ZoomSteps { min: low, max: high, now: now.clamp(low, high) })
    }

    /// The magnification a step stands for.
    pub fn ratio(step: i32) -> f64 {
        ZOOM_STEP.powi(step)
    }

    /// The step nearest a magnification.
    pub fn step_of(ratio: f64) -> i32 {
        (ratio.max(f64::MIN_POSITIVE).ln() / ZOOM_STEP.ln()).round() as i32
    }

    /// "1.4×".
    pub fn text(step: i32) -> String {
        format!("{:.1}×", Self::ratio(step))
    }
}

/// Whether an id from the settings file is a paired phone's. Only for ids whose source may not be there (yet): one that is says what it is (StreamSource::about).
pub fn is_phone_id(id: &str) -> bool {
    !id.contains(':') && id != BROWSER_SOURCE && id != SCRCPY_SOURCE
}

/// The colours a person can give a source, as the settings file and Theme.source-colour name them.
pub const SOURCE_COLOURS: [&str; 8] = ["rose", "orange", "yellow", "green", "aqua", "blue", "violet", "pink"];

/// What a source says it is, for the lists that show it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceAbout {
    /// An icon's name (Icons.named).
    pub icon: String,
    /// What it is, in a few words under its name and in the person's language.
    pub description: String,
    /// It's there because someone added or connected it, not because it was found on this computer.
    #[serde(default)]
    pub added: bool,
    /// What it comes from, whose colour its icon has until a person picks one: "android", "ios", "browser", "network", "program" or
    /// "webcam", "" for none of them.
    #[serde(default)]
    pub system: String,
}

impl SourceAbout {
    /// Something found on this computer, like a webcam.
    pub fn found(icon: &str, description: String) -> SourceAbout {
        SourceAbout { icon: icon.into(), description, ..SourceAbout::default() }
    }

    /// The same, coming from this system.
    pub fn from_system(self, system: &str) -> SourceAbout {
        SourceAbout { system: system.into(), ..self }
    }
}

/// Full-quality photos from a source that isn't a phone (a DSLR holding its own shutter), one at a time. Progress and results are
/// plain data in the shapes PhoneStills uses: progress {"state", "shots", "taken", "countdown_ms", "paused"}, result {"ok", "files",
/// "code", "error"} with error in this app's language. What the camera can take is the same JSON the phone's stills service gives,
/// plus "camera": true, "iso" and "shutter" ({"values", "labels", "current"}) where its mode allows them.
pub trait SourceStills: Send + Sync {
    /// What the camera can take right now, or None while it can't (it isn't streaming, or its mode dial says no).
    fn caps(&self) -> Option<Value>;
    fn busy(&self) -> bool;
    /// Starts a photo with these options into folder, after the ones asked for before it; false when it can't. alive() turning false (the
    /// stream stopped or restarted) ends it as interrupted. The callbacks come from its own thread.
    fn take(&self, options: &Value, folder: &str, on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
            alive: Box<dyn Fn() -> bool + Send>) -> bool;
    /// `take` that reads `hidden` right before the shutter opens (after any self-timer) and again before what it took is kept: set, it ends the
    /// photo with the code "hidden" and nothing is saved. A camera that can't promise that refuses every guarded photo, as this default does.
    fn take_unless_hidden(&self, _options: &Value, _folder: &str, _on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
                          _alive: Box<dyn Fn() -> bool + Send>, _hidden: std::sync::Arc<std::sync::atomic::AtomicBool>) -> bool {
        on_done(serde_json::json!({"ok": false, "files": [], "code": "hidden", "error": "No photo was taken while part of the picture is hidden."}));
        true
    }
    /// The photo asked for with this number as its `_request` option isn't wanted any more, not even once it's taken.
    fn let_go(&self, _request: u64) {}
    /// Called from any thread whenever caps() may have changed, and when its camera lets go. Replaces the last one given.
    fn set_on_change(&self, on_change: Box<dyn Fn() + Send + Sync>);
}

/// What it takes for a source that gives no picture to give one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mends {
    /// It may come by itself.
    Waiting,
    /// Somebody has to change something.
    Person,
    /// Somebody has to change its address (SourceAddressRequested).
    Address,
}

/// Why a source gives no picture though it isn't simply out of reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    pub text: String,
    pub mends: Mends,
}

/// Something other than a paired phone to stream from, like the Browser camera.
pub trait StreamSource: Send + Sync {
    /// Also the key its per-device settings are saved under, so it mustn't look like a phone id.
    fn id(&self) -> String;
    fn name(&self) -> String;
    /// What it is, for the lists of other plugins.
    fn about(&self) -> SourceAbout {
        SourceAbout::found("video", tr("Camera"))
    }
    /// What stream_started and on_stream_start get as the stream's URL.
    fn url(&self) -> String;
    /// On the host's thread, at Start: get ready, or show a banner and return false.
    fn prepare(&self, interactive: bool) -> bool;
    /// The person stopped its stream, whose connection is still there.
    fn stopped(&self) {}
    /// Like stopped, but only when somebody asked for it: not for a stream that ended with an error, nor at quit.
    fn stopped_by_hand(&self) {}
    /// A fresh feed of its video, and what codec it's in.
    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String>;
    /// open_feed, which `open.stop()` ends while it's still opening; a source that can't be stopped there just opens.
    fn open_feed_stoppable(&self, _open: &crate::media::OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed()
    }
    fn control_client(&self) -> Option<Box<dyn ControlClient>>;
    /// The rate the virtual camera runs at.
    fn fps(&self) -> u32;
    /// At Start with nothing streaming, another source's id to stream instead.
    fn redirect(&self) -> Option<String> {
        None
    }
    /// Its settings are only saved where they differ from the defaults.
    fn remember_changes_only(&self) -> bool {
        false
    }
    /// The virtual camera's size when Setup's canvas is Auto; None takes the first frame's.
    fn auto_canvas(&self) -> Option<(u32, u32)> {
        None
    }
    /// What to check when it can't be reached for a while, "" for the usual.
    fn lost_hint(&self) -> String {
        String::new()
    }
    /// A decoder for packets only the source itself understands (a webcam's raw frames); None: media decodes them as
    /// open_feed's codec says. Asked each time a feed opens, after open_feed.
    fn decoder(&self) -> Option<Box<dyn Decoder>> {
        None
    }
    /// prepare() said no, but something is on its way to it (a browser to connect): next to other streams, it keeps a
    /// tile until then.
    fn waiting(&self) -> bool {
        false
    }
    /// Its waiting tile was closed.
    fn cancel_wait(&self) {}
    /// Why it isn't streaming yet while the stream waits to try again (WebcamReader.waiting_text), "" for the usual.
    fn waiting_text(&self) -> String {
        String::new()
    }
    /// What waiting_text says when it's a reason and not only that nothing answers, for the banner and everything else that shows the source.
    fn trouble(&self) -> Option<Trouble> {
        Some(self.waiting_text()).filter(|text| !text.is_empty()).map(|text| Trouble { text, mends: Mends::Waiting })
    }
    /// Its H.264 may go to the graphics card when that's on.
    fn card_decoding(&self) -> bool {
        true
    }
    /// Frames reach the computer at this rate, under what was asked for, and that's all its camera makes: it isn't falling behind.
    fn camera_limited(&self, _arrival: f32) -> bool {
        false
    }
    /// Photos it can take with its own camera (a DSLR); None for the usual source with no shutter of its own.
    fn stills(&self) -> Option<std::sync::Arc<dyn SourceStills>> {
        None
    }
}

/// The Connection section, read field by field so whatever else it holds (route, udp, newer keys) is written back as it was.
#[derive(Clone, Debug, PartialEq)]
pub struct Phones {
    pub computer_id: String,
    pub computer_name: String,
    pub phones: Vec<PairedPhone>,
    pub selected_phone: Option<String>,
    rest: Map<String, Value>,
}

impl Phones {
    /// From settings["plugin_configs"]["connection"]; identity() makes up a computer id and name when there aren't any yet.
    pub fn from_section(section: Option<&Value>, identity: impl FnOnce() -> (String, String)) -> Phones {
        let mut rest = section.and_then(Value::as_object).cloned().unwrap_or_default();
        let text = |rest: &mut Map<String, Value>, key: &str| match rest.shift_remove(key) {
            Some(Value::String(s)) if !s.is_empty() => Some(s),
            _ => None,
        };
        let (id, name) = (text(&mut rest, "computer_id"), text(&mut rest, "computer_name"));
        let (computer_id, computer_name) = match (id, name) {
            (Some(id), Some(name)) => (id, name),
            (id, name) => {
                let (new_id, new_name) = identity();
                (id.unwrap_or(new_id), name.unwrap_or(new_name))
            }
        };
        let phones = rest.shift_remove("phones").and_then(|p| p.as_array().cloned()).unwrap_or_default()
            .into_iter().filter_map(|p| serde_json::from_value(p).ok()).collect();
        let selected_phone = text(&mut rest, "selected_phone");
        Phones { computer_id, computer_name, phones, selected_phone, rest }
    }

    /// The section to save, in the order Connection writes it.
    pub fn to_section(&self) -> Value {
        let mut out = Map::new();
        out.insert("computer_id".into(), json!(self.computer_id));
        out.insert("computer_name".into(), json!(self.computer_name));
        for (k, v) in &self.rest {
            out.insert(k.clone(), v.clone());
        }
        out.insert("phones".into(), serde_json::to_value(&self.phones).unwrap_or_default());
        out.insert("selected_phone".into(), self.selected_phone.clone().map_or(Value::Null, Value::String));
        Value::Object(out)
    }

    pub fn selected(&self) -> Option<&PairedPhone> {
        let id = self.selected_phone.as_deref();
        self.phones.iter().find(|p| Some(p.id.as_str()) == id).or(self.phones.first())
    }

    /// Pairing again from the same phone replaces its entry.
    pub fn add_phone(&mut self, phone: PairedPhone) {
        self.selected_phone = Some(phone.id.clone());
        self.phones.retain(|p| p.id != phone.id);
        self.phones.push(phone);
    }
}

#[cfg(test)]
mod phones_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn section_round_trips_with_unknown_keys() {
        let section = json!({"computer_id": "c", "computer_name": "desk", "route": "auto", "udp": false,
            "phones": [{"id": "p", "name": "Pixel", "token": "t", "ips": ["1.2.3.4"], "active_ip": "1.2.3.4", "cert_sha256": "aa"}],
            "selected_phone": "p"});
        let phones = Phones::from_section(Some(&section), || unreachable!());
        assert_eq!(phones.selected().unwrap().name, "Pixel");
        assert_eq!(phones.to_section(), section);
    }
}

#[cfg(test)]
mod stills_tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    /// A camera that can't look at the flag itself.
    #[derive(Default)]
    struct Plain(AtomicU32);

    impl SourceStills for Plain {
        fn caps(&self) -> Option<Value> {
            None
        }
        fn busy(&self) -> bool {
            false
        }
        fn take(&self, _: &Value, _: &str, _: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>, _: Box<dyn Fn() -> bool + Send>) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst);
            on_done(json!({"ok": true}));
            true
        }
        fn set_on_change(&self, _: Box<dyn Fn() + Send + Sync>) {}
    }

    fn ask(camera: &Plain, hidden: bool) -> Value {
        let told = Arc::new(Mutex::new(None));
        let heard = told.clone();
        let started = camera.take_unless_hidden(&json!({}), "", Box::new(|_| {}), Box::new(move |r| *heard.lock().unwrap() = Some(r)),
                                                Box::new(|| true), Arc::new(AtomicBool::new(hidden)));
        assert!(started);
        let ended = told.lock().unwrap().take();
        ended.expect("it ended")
    }

    #[test]
    fn a_camera_that_cant_guard_a_photo_refuses_it_whether_or_not_the_picture_is_hidden() {
        let camera = Plain::default();
        for hidden in [true, false] {
            let refused = ask(&camera, hidden);
            assert_eq!((refused["ok"].clone(), refused["code"].clone()), (json!(false), json!("hidden")));
            assert_eq!(refused["error"], json!("No photo was taken while part of the picture is hidden."));
        }
        assert_eq!(camera.0.load(Ordering::SeqCst), 0, "nothing was taken");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sources_id_never_passes_for_a_phones() {
        assert!(is_phone_id("9f3a1c"));
        for id in ["browser", "browser:abc", "scrcpy", "webcam:gphoto2-x", "spout:OBS", "lenslink:1", "network:2", "mobcam:camera", "new:1"] {
            assert!(!is_phone_id(id), "{id}");
        }
    }

    #[test]
    fn zoom_steps_follow_the_cameras_range() {
        let steps = |min, max, now| ZoomSteps::of_range(min, max, now);
        assert_eq!(steps(1.0, 8.0, 0), Some(ZoomSteps { min: 0, max: 34, now: 0 }));
        // Wider than 1x takes steps below it
        assert_eq!(steps(0.5, 4.0, 0).map(|s| (s.min, s.max)), Some((-11, 22)));
        // The highest step is never past the range and one that ends on a step keeps it
        assert!(ZoomSteps::ratio(steps(1.0, 8.0, 0).unwrap().max) <= 8.0);
        assert_eq!(steps(1.0, ZOOM_STEP, 0).map(|s| s.max), Some(1));
        // Nothing to zoom with
        assert_eq!(steps(1.0, 1.0, 0), None);
        assert_eq!(steps(1.0, 1.05, 0), None);
        assert_eq!(steps(0.0, 4.0, 0), None);
        assert_eq!(steps(1.0, f64::NAN, 0), None);
        // Where it is stays inside
        assert_eq!(steps(1.0, 2.0, 99).map(|s| s.now), Some(11));
    }

    #[test]
    fn a_zoom_step_and_its_magnification_agree() {
        for step in [-11, -1, 0, 1, 16, 34] {
            assert_eq!(ZoomSteps::step_of(ZoomSteps::ratio(step)), step);
        }
        assert_eq!(ZoomSteps::text(0), "1.0×");
        assert_eq!(ZoomSteps::text(11), "1.9×");
    }
}
