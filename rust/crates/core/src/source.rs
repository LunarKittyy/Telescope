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

/// A source's identity: phones are keyed by their id, plugin sources by an id that doesn't look like one ("browser:...").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInfo {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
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
}

/// Browser camera in the picker, for Add a source to offer it without knowing its plugin.
pub const BROWSER_SOURCE: &str = "browser";
/// An Android phone's camera through scrcpy, for the cards that word things differently for it.
pub const SCRCPY_SOURCE: &str = "scrcpy";

/// What a source is, told from its id: all there is to go on until sources describe themselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceType {
    /// A paired phone, whose id is its own with no prefix.
    Phone,
    /// The Browser camera or one browser that connected to it.
    Browser,
    Scrcpy,
    Webcam,
    /// A DSLR or mirrorless camera, which is listed with the webcams.
    Dslr,
    Spout,
    LensLink,
    Network,
    Mobcam,
    /// A prefix that isn't listed here.
    Other,
}

impl SourceType {
    pub fn of(id: &str) -> SourceType {
        match id.split_once(':') {
            None if id == BROWSER_SOURCE => SourceType::Browser,
            None if id == SCRCPY_SOURCE => SourceType::Scrcpy,
            None => SourceType::Phone,
            Some(("browser", _)) => SourceType::Browser,
            Some(("webcam", key)) if key.starts_with("gphoto2-") => SourceType::Dslr,
            Some(("webcam", _)) => SourceType::Webcam,
            Some(("spout", _)) => SourceType::Spout,
            Some(("lenslink", _)) => SourceType::LensLink,
            Some(("network", _)) => SourceType::Network,
            Some(("mobcam", _)) => SourceType::Mobcam,
            Some(_) => SourceType::Other,
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            SourceType::Phone | SourceType::Scrcpy | SourceType::Mobcam => "phone",
            SourceType::Browser => "wifi",
            SourceType::Spout => "monitor",
            SourceType::Network => "stream",
            SourceType::Webcam | SourceType::Dslr | SourceType::LensLink | SourceType::Other => "video",
        }
    }

    /// What it is, in a few words under its name.
    pub fn description(self) -> String {
        match self {
            SourceType::Phone => tr("Phone with Telescope"),
            SourceType::Browser => tr("Any device with a browser"),
            SourceType::Scrcpy => tr("Android phone"),
            SourceType::Webcam => tr("Webcam"),
            SourceType::Dslr | SourceType::Other => tr("Camera"),
            SourceType::Spout => tr("Spout sender"),
            SourceType::LensLink => tr("iPhone with LensLink"),
            SourceType::Network => tr("Network stream"),
            SourceType::Mobcam => tr("Phone"),
        }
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
    /// Starts a photo with these options into folder; false while one is being taken. alive() turning false (the stream stopped or
    /// restarted) ends it as interrupted. The callbacks come from its own thread.
    fn take(&self, options: &Value, folder: &str, on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
            alive: Box<dyn Fn() -> bool + Send>) -> bool;
    /// `take` that reads `hidden` right before the shutter opens (after any self-timer) and again before what it took is kept: set, it ends the
    /// photo with the code "hidden" and nothing is saved. A camera that can't promise that refuses every guarded photo, as this default does.
    fn take_unless_hidden(&self, _options: &Value, _folder: &str, _on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
                          _alive: Box<dyn Fn() -> bool + Send>, _hidden: std::sync::Arc<std::sync::atomic::AtomicBool>) -> bool {
        on_done(serde_json::json!({"ok": false, "files": [], "code": "hidden", "error": "No photo was taken while part of the picture is hidden."}));
        true
    }
    /// Called from any thread whenever caps() may have changed, and when its camera lets go. Replaces the last one given.
    fn set_on_change(&self, on_change: Box<dyn Fn() + Send + Sync>);
}

/// Something other than a paired phone to stream from, like the Browser camera.
pub trait StreamSource: Send + Sync {
    /// Also the key its per-device settings are saved under, so it mustn't look like a phone id.
    fn id(&self) -> String;
    fn name(&self) -> String;
    /// What stream_started and on_stream_start get as the stream's URL.
    fn url(&self) -> String;
    /// On the host's thread, at Start: get ready, or show a banner and return false.
    fn prepare(&self, interactive: bool) -> bool;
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
    /// What to check when it can't be reached for a while.
    fn lost_hint(&self) -> String {
        tr("Open the Telescope page in the browser again.")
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
    fn every_sources_id_says_what_it_is() {
        use SourceType as T;
        for (id, kind) in [("9f3a1c", T::Phone), ("", T::Phone), ("browser", T::Browser), ("browser:abc", T::Browser), ("scrcpy", T::Scrcpy),
                           ("webcam:usb-046d:082d-X1", T::Webcam), ("webcam:gphoto2-usb-04a9:32d1-X1", T::Dslr), ("webcam:gphoto2-wpd-x", T::Dslr),
                           ("spout:OBS", T::Spout), ("lenslink:1", T::LensLink), ("lenslink:camera", T::LensLink), ("network:2", T::Network),
                           ("mobcam:camera", T::Mobcam), ("new:1", T::Other)] {
            assert_eq!(SourceType::of(id), kind, "{id}");
        }
    }
}
