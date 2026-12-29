//! Android through scrcpy: the camera of any Android 12 or newer phone over adb, without the Telescope phone app.
//!
//! One source in the source picker. Its card says which phone adb sees, which of its cameras, the size and the frame rate,
//! kept for each phone. The scrcpy server is pushed to the phone at every start and runs only while the stream does.
//! The camera's torch and zoom work while it streams, through the server's control messages (control.rs). Everything else that's picked
//! applies by starting the camera again.
//!
//! The phone's microphone goes to the Microphone plugin through [`ScrcpyPlugin::mics`], from a second server that sends only
//! sound and runs only while the mic is on. The phone isn't recorded the rest of the time and the mic switches on and off
//! without restarting the camera.

mod adb;
mod control;
mod feed;
pub mod protocol;

pub use adb::Adb;

use crate::feed::SocketFeed;
use protocol::{Camera, Facing};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;
use telescope_core::adb::{wireless, Device};
use telescope_core::audio::{AudioFeed, SourceAudio};
use telescope_core::event::{Event, SourceKindOffer};
use telescope_core::host::{Host, Poster};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::names::clean_name;
use telescope_core::media::{Codec, OpenStop, VideoFeed};
use telescope_core::source::{ControlClient, Mends, SourceAbout, StreamSource, SCRCPY_SOURCE};
use telescope_core::ui::{CardSpec, Issue, IssueAction, IssueDoes, SlintSource, UiEvent, UiSpec, Until};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo};

pub const PLUGIN_NAME: &str = "scrcpy";
const UI: &str = include_str!("../../ui/scrcpy.slint");
const T_SCAN: &str = "scan";
const P_DEVICES: &str = "devices";
const P_CHANGED: &str = "changed";
const P_CHOSEN: &str = "chosen";
const P_NO_ADB: &str = "no_adb";
const P_PAIRED: &str = "paired";
const P_STAGE: &str = "pair_stage";
/// The Add a source step that pairs a phone for Wireless debugging.
pub const PAIR_KIND: &str = "scrcpy-pair";
/// How long after pairing the phone may take to show its Wireless debugging address.
const ADVERT_TRIES: u32 = 8;
const GET_ADB: &str = "get_adb";
/// How often the phones adb sees are listed while this source is picked or streaming.
const SCAN_MS: u64 = 2000;
const DEFAULT_FPS: u32 = 30;
/// The canvas before the phone's cameras are known.
const DEFAULT_SIZE: (u32, u32) = (1920, 1080);

/// What's picked for one phone.
#[derive(Clone, Debug, Default, PartialEq)]
struct Picked {
    /// Its model, to name it while it's away.
    name: String,
    /// Its hardware serial, to know it again over Wi-Fi under another address. "" until it has been seen.
    id: String,
    /// "back", "front" or "id:N".
    camera: Option<String>,
    size: Option<(u32, u32)>,
    fps: Option<u32>,
}

impl Picked {
    fn from_json(entry: &Map<String, Value>) -> Picked {
        let size = entry.get("size").and_then(Value::as_array).and_then(|s| match s.as_slice() {
            [w, h] => Some((u32::try_from(w.as_u64()?).ok()?, u32::try_from(h.as_u64()?).ok()?)),
            _ => None,
        });
        Picked {
            name: entry.get("name").and_then(Value::as_str).unwrap_or_default().into(),
            id: entry.get("id").and_then(Value::as_str).and_then(protocol::hardware_id).unwrap_or_default(),
            camera: entry.get("camera").and_then(Value::as_str).filter(|c| matches!(*c, "back" | "front") || c.starts_with("id:")).map(Into::into),
            size,
            fps: entry.get("fps").and_then(Value::as_u64).filter(|f| (1..=240).contains(f)).map(|f| f as u32),
        }
    }

    fn to_json(&self) -> Value {
        let mut out = Map::new();
        if !self.name.is_empty() {
            out.insert("name".into(), json!(self.name));
        }
        if !self.id.is_empty() {
            out.insert("id".into(), json!(self.id));
        }
        if let Some(camera) = &self.camera {
            out.insert("camera".into(), json!(camera));
        }
        if let Some((w, h)) = self.size {
            out.insert("size".into(), json!([w, h]));
        }
        if let Some(fps) = self.fps {
            out.insert("fps".into(), json!(fps));
        }
        Value::Object(out)
    }
}

/// The camera, size and rate a start asks for.
#[derive(Clone, Debug, PartialEq)]
struct Plan {
    camera: Option<String>,
    facing: Facing,
    size: (u32, u32),
    fps: u32,
}

/// The sizes people know, 16:9 and 4:3. A phone lists dozens of others.
const COMMON_SIZES: [(u32, u32); 9] = [(3840, 2160), (2560, 1920), (2560, 1440), (1920, 1440), (1920, 1080), (1600, 1200), (1280, 960), (1280, 720), (640, 480)];

/// The sizes the card lists: the common ones this camera has, or all that work when it has hardly any of those.
fn offered_sizes(camera: &Camera) -> Vec<(u32, u32)> {
    let all = usable_sizes(camera);
    let common: Vec<_> = all.iter().copied().filter(|s| COMMON_SIZES.contains(s)).collect();
    if common.len() < 2 { all } else { common }
}

/// What H.264 encoders take, without the thumbnails.
fn usable_sizes(camera: &Camera) -> Vec<(u32, u32)> {
    let mut sizes: Vec<(u32, u32)> = camera.sizes.iter().copied().filter(|&(w, h)| (640..=3840).contains(&w) && h <= 2160).collect();
    sizes.sort_by_key(|&(w, h)| std::cmp::Reverse((u64::from(w) * u64::from(h), w)));
    sizes.dedup();
    sizes
}

/// Full HD if the camera has it, else the largest it has up to that.
fn auto_size(sizes: &[(u32, u32)]) -> (u32, u32) {
    if sizes.contains(&DEFAULT_SIZE) {
        return DEFAULT_SIZE;
    }
    sizes.iter().copied().find(|&(w, h)| w <= 1920 && h <= 1440).or(sizes.last().copied()).unwrap_or(DEFAULT_SIZE)
}

fn camera_for<'a>(picked: &str, cameras: &'a [Camera]) -> Option<&'a Camera> {
    let facing = |wanted| cameras.iter().find(move |c| c.facing == wanted);
    match picked.strip_prefix("id:") {
        Some(id) => cameras.iter().find(|c| c.id == id),
        None => facing(if picked == "front" { Facing::Front } else { Facing::Back }),
    }
    .or_else(|| facing(Facing::Back))
    .or_else(|| cameras.first())
}

fn plan(picked: &Picked, cameras: &[Camera]) -> Plan {
    let wanted = picked.camera.as_deref().unwrap_or("back");
    let Some(camera) = camera_for(wanted, cameras) else {
        let facing = if wanted == "front" { Facing::Front } else { Facing::Back };
        return Plan { camera: None, facing, size: picked.size.unwrap_or(DEFAULT_SIZE), fps: picked.fps.unwrap_or(DEFAULT_FPS) };
    };
    let sizes = usable_sizes(camera);
    let size = picked.size.filter(|s| sizes.contains(s)).unwrap_or_else(|| auto_size(&sizes));
    let wanted_fps = picked.fps.unwrap_or(DEFAULT_FPS);
    let fps = if camera.fps.is_empty() || camera.fps.contains(&wanted_fps) {
        wanted_fps
    } else {
        camera.fps.iter().copied().filter(|&f| f <= DEFAULT_FPS).max().unwrap_or(camera.fps[0])
    };
    Plan { camera: Some(camera.id.clone()), facing: camera.facing, size, fps }
}

/// The clockwise turn that stands the picture up for this hold. Phones mount back and front sensors a quarter turn off, opposite ways.
fn upright_turn(facing: Facing, held: u32) -> u32 {
    match facing {
        Facing::Back => (90 + held) % 360,
        Facing::Front => (630 - held) % 360,
        Facing::Other => 0,
    }
}

fn server_options(plan: &Plan, held: Option<u32>) -> Vec<String> {
    let (w, h) = plan.size;
    // About 8 Mbit/s for 1080p at 30
    let bit_rate = (u64::from(w) * u64::from(h) * u64::from(plan.fps) / 8).clamp(4_000_000, 24_000_000);
    let camera = match &plan.camera {
        Some(id) => format!("camera_id={id}"),
        None => format!("camera_facing={}", if plan.facing == Facing::Front { "front" } else { "back" }),
    };
    let mut options = vec![camera, format!("camera_size={w}x{h}"), format!("camera_fps={}", plan.fps), format!("video_bit_rate={bit_rate}"),
                           // A dropped backlog is picked up again at the next keyframe
                           "video_codec_options=i-frame-interval=2".into()];
    let turn = held.map_or(0, |held| upright_turn(plan.facing, held));
    if turn != 0 {
        options.push(format!("capture_orientation={turn}"));
    }
    options
}

/// Why it isn't streaming, as far as the person can do something about it.
#[derive(Debug, PartialEq)]
enum Trouble {
    NoAdb,
    NoPhone,
    NotAllowed,
    Away(String),
    OldAndroid,
    TelescopeHasIt,
    Failed(String),
}

impl Trouble {
    fn text(&self) -> String {
        match self {
            Trouble::NoAdb => tr("adb isn't installed"),
            Trouble::NoPhone => tr("Plug in a phone with USB debugging on, or connect one with adb over Wi-Fi"),
            Trouble::NotAllowed => tr("Allow USB debugging on the phone"),
            Trouble::Away(name) => tr("Waiting for {name}").field("name", name),
            Trouble::OldAndroid => tr("The phone needs Android 12 or newer"),
            Trouble::TelescopeHasIt => tr("Telescope on the phone is using the camera. Stop it there, or pick the phone itself."),
            Trouble::Failed(_) => tr("The phone couldn't start the camera. Another app may be using it."),
        }
    }

    /// What it takes, None for a phone that just isn't there.
    fn mends(&self) -> Option<Mends> {
        match self {
            Trouble::Away(_) => None,
            Trouble::NoPhone | Trouble::Failed(_) => Some(Mends::Waiting),
            Trouble::NoAdb | Trouble::NotAllowed | Trouble::OldAndroid | Trouble::TelescopeHasIt => Some(Mends::Person),
        }
    }

    /// For the log.
    fn reason(&self) -> String {
        match self {
            Trouble::NoAdb => "adb not found".into(),
            Trouble::NoPhone => "no phone".into(),
            Trouble::NotAllowed => "USB debugging not allowed".into(),
            Trouble::Away(_) => "the picked phone isn't connected".into(),
            Trouble::OldAndroid => "Android is older than 12".into(),
            Trouble::TelescopeHasIt => "Telescope on the phone has the camera".into(),
            Trouble::Failed(why) => why.clone(),
        }
    }

    fn from_server(error: String) -> Trouble {
        if error.contains("before Android 12") { Trouble::OldAndroid } else { Trouble::Failed(error) }
    }
}

#[derive(Default)]
struct State {
    /// The picked phone's serial. None until one is picked or a stream takes the first.
    device: Option<String>,
    phones: BTreeMap<String, Picked>,
    devices: Vec<Device>,
    /// The hardware serial of each wireless phone adb lists, by adb serial.
    ids: HashMap<String, String>,
    cameras: HashMap<String, Vec<Camera>>,
    /// Why the last open failed, "" after one that worked.
    waiting: String,
    /// What it takes to get past that.
    mends: Option<Mends>,
}

impl State {
    /// The picked phone, else the first ready one.
    fn serial(&self) -> Option<String> {
        self.device.clone().or_else(|| self.listed().into_iter().find(|d| d.ready()).map(|d| d.serial.clone()))
    }

    fn picked(&self) -> Picked {
        self.serial().and_then(|s| self.phones.get(&s).cloned()).unwrap_or_default()
    }

    fn known_cameras(&self) -> &[Camera] {
        self.serial().and_then(|s| self.cameras.get(&s)).map(Vec::as_slice).unwrap_or_default()
    }

    fn plan(&self) -> Plan {
        plan(&self.picked(), self.known_cameras())
    }

    /// The picked camera, once the phone's cameras are known.
    fn camera(&self) -> Option<&Camera> {
        camera_for(self.picked().camera.as_deref().unwrap_or("back"), self.known_cameras())
    }

    fn name_of(&self, serial: &str) -> String {
        let seen = self.devices.iter().find(|d| d.serial == serial).map(|d| d.model.clone());
        let kept = self.phones.get(serial).map(|p| p.name.clone());
        seen.filter(|n| !n.is_empty()).or(kept.filter(|n| !n.is_empty())).unwrap_or_else(|| tr("Android phone"))
    }

    /// The picked phone's name, "" until one was picked or streamed from.
    fn picked_name(&self) -> String {
        self.device.as_ref().and_then(|serial| self.phones.get(serial)).map(|p| clean_name(&p.name)).unwrap_or_default()
    }

    fn set_devices(&mut self, devices: Vec<Device>) {
        // A phone that comes back may have other cameras, after an update
        self.cameras.retain(|serial, _| devices.iter().any(|d| &d.serial == serial && d.ready()));
        self.ids.retain(|serial, _| devices.iter().any(|d| &d.serial == serial));
        let kept = self.phones.values().map(|p| p.id.clone()).filter(|id| !id.is_empty());
        let hidden: Vec<String> = devices.iter().map(|d| d.serial.clone()).chain(self.ids.values().cloned()).chain(kept).collect();
        telescope_core::redact::set_hidden("adb", &hidden);
        self.devices = devices;
    }

    /// The wireless serials among these that still need their hardware id asked: they have just become ready.
    fn unknown(&self, devices: &[Device]) -> Vec<String> {
        devices.iter().filter(|d| d.ready() && d.wireless())
            .filter(|d| !self.ids.contains_key(&d.serial) || !self.is_ready(&d.serial))
            .map(|d| d.serial.clone()).collect()
    }

    fn is_ready(&self, serial: &str) -> bool {
        self.devices.iter().any(|d| d.serial == serial && d.ready())
    }

    fn id_of(&self, serial: &str) -> &str {
        let kept = || self.phones.get(serial).map(|p| p.id.as_str()).filter(|id| !id.is_empty());
        self.ids.get(serial).map(String::as_str).or_else(kept).unwrap_or_default()
    }

    /// How good a wireless entry is to stand for its phone: usable, then the picked one, then the name that outlives a port change.
    fn rank(&self, device: &Device) -> (bool, bool, bool) {
        (device.ready(), self.device.as_ref() == Some(&device.serial), !protocol::address(&device.serial))
    }

    /// The phones to offer: adb can list one wireless phone by its address and by its mDNS name, which is shown once.
    fn listed(&self) -> Vec<&Device> {
        let twin = |a: &Device, b: &Device| a.wireless() && b.wireless()
            && !self.id_of(&a.serial).is_empty() && self.id_of(&a.serial) == self.id_of(&b.serial);
        self.devices.iter().enumerate()
            .filter(|(i, d)| !self.devices.iter().enumerate()
                .any(|(j, other)| j != *i && twin(d, other) && (self.rank(other), *i) > (self.rank(d), j)))
            .map(|(_, d)| d).collect()
    }

    /// Keeps the pick on a wireless phone whose address or name changed, with its settings. True when there's something to save.
    fn follow(&mut self) -> bool {
        let Some(picked) = self.device.clone().filter(|s| wireless(s)) else { return false };
        let id = self.id_of(&picked).to_string();
        if id.is_empty() {
            return false;
        }
        if self.is_ready(&picked) {
            let kept = self.phones.entry(picked).or_default();
            let changed = kept.id != id;
            kept.id = id;
            return changed;
        }
        let same = |d: &&Device| d.ready() && d.wireless() && self.ids.get(&d.serial) == Some(&id);
        let Some(now) = self.devices.iter().filter(same).max_by_key(|d| self.rank(d)).map(|d| d.serial.clone()) else { return false };
        let mut settings = self.phones.remove(&picked).unwrap_or_default();
        // The old entry adb may still list is this phone, and is hidden as such
        self.ids.insert(picked, id.clone());
        settings.id = id;
        self.phones.insert(now.clone(), settings);
        self.device = Some(now);
        true
    }
}

struct Shared {
    adb: Adb,
    /// Where the server file is kept for adb to push.
    folder: PathBuf,
    state: Mutex<State>,
    poster: Mutex<Option<Arc<dyn Poster>>>,
    scanning: AtomicBool,
    listing: AtomicBool,
    /// Held while a phone is asked for its cameras.
    asking: Mutex<()>,
    /// Set while a pairing runs, so a second press waits.
    pairing: AtomicBool,
    /// Held while a microphone's server starts, with why the last one didn't ("" after one that did).
    mic: Mutex<String>,
    /// Where the camera's torch and zoom are.
    live: control::Live,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn post(&self, token: &str) {
        if let Some(poster) = self.poster.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            poster.post(token, Value::Null);
        }
    }

    /// Posts to the plugin if it still listens.
    fn tell(&self, token: &str, data: Value) {
        if let Some(poster) = self.poster.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            poster.post(token, data);
        }
    }

    /// Pairs with the phone's pairing address and connects to its Wireless debugging address, whose port is another one.
    fn pair_and_connect(&self, address: &str, code: &str, open: &OpenStop) -> Result<(), String> {
        if (self.adb.find)().is_none() {
            return Err(tr("Telescope can't find adb. Close this and use Get adb from the card."));
        }
        let said = self.adb.pair(address, code, open)?;
        let name = match protocol::parse_pair(&said) {
            protocol::Pairing::Paired(name) => name,
            protocol::Pairing::WrongCode => return Err(tr("Wrong code or the pairing window closed on the phone. Open it again and enter the new code.")),
            protocol::Pairing::Failed(why) => {
                telescope_core::diagnostics::events().add("INFO", &format!("scrcpy: adb pair failed: {why}"));
                return Err(tr("adb couldn't pair with the phone. Check that both are on the same network and the address is the one on the pairing screen."));
            }
        };
        // The phone takes a moment to advertise once paired
        self.tell(P_STAGE, json!({"text": tr("Connecting…")}));
        let mut seen = false;
        for _ in 0..ADVERT_TRIES {
            if open.stopped() {
                return Ok(());
            }
            if let Some(target) = self.adb.services(open).ok().and_then(|out| protocol::connect_target(&out, address, name.as_deref())) {
                seen = true;
                if self.adb.connect(&target, open).is_ok_and(|out| protocol::connected(&out)) {
                    return Ok(());
                }
            }
            std::thread::sleep(Duration::from_millis(750));
        }
        Err(if seen {
            tr("Paired, but Telescope couldn't connect. Check that Wireless debugging is still on, then try again.")
        } else {
            tr("Paired, but the phone didn't show up. Check that the phone and this computer are on the same Wi-Fi and that Wireless debugging stays on, then try again.")
        })
    }

    /// Asks adb for its phones and follows the picked one if it has another address now.
    fn refresh(&self, open: &OpenStop) -> Result<(), String> {
        let devices = self.adb.devices(open)?;
        let unknown = self.state().unknown(&devices);
        let found: Vec<(String, String)> = unknown.into_iter().filter_map(|s| self.adb.hardware_id(&s, open).map(|id| (s, id))).collect();
        let changed = {
            let mut state = self.state();
            state.ids.extend(found);
            state.set_devices(devices);
            state.follow()
        };
        if changed {
            self.post(P_CHOSEN);
        }
        Ok(())
    }

    /// Connects to a wireless phone adb lost, at its old address or else the one it announces now.
    fn bring_back(&self, serial: &str, open: &OpenStop) -> Result<(), String> {
        if protocol::address(serial) {
            self.adb.reconnect(serial, open);
            self.refresh(open)?;
        }
        let id = {
            let state = self.state();
            let lost = state.serial().filter(|s| !state.is_ready(s));
            lost.map(|s| state.id_of(&s).to_string()).filter(|id| !id.is_empty())
        };
        if let Some(address) = id.and_then(|id| self.adb.advertised(&id, open)) {
            self.adb.reconnect(&address, open);
            self.refresh(open)?;
        }
        Ok(())
    }

    /// The picked phone's cameras, asked of it once.
    fn cameras(&self, serial: &str, open: &OpenStop) -> Result<(), String> {
        // One at a time: two would push the same file, which the server deletes as it starts
        let _asking = loop {
            match self.asking.try_lock() {
                Ok(guard) => break guard,
                Err(TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
                Err(TryLockError::WouldBlock) if open.stopped() => return Err("stopped".into()),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        if self.state().cameras.get(serial).is_some_and(|c| !c.is_empty()) {
            return Ok(());
        }
        let cameras = self.adb.cameras(serial, &adb::server_file(&self.folder)?, open)?;
        self.state().cameras.insert(serial.into(), cameras);
        self.post(P_CHANGED);
        Ok(())
    }

    /// The phone to stream from, ready to use. reconnect brings back a wireless one adb lost.
    fn ready_phone(&self, reconnect: bool, open: &OpenStop) -> Result<String, Trouble> {
        if (self.adb.find)().is_none() {
            return Err(Trouble::NoAdb);
        }
        self.refresh(open).map_err(Trouble::Failed)?;
        let Some(serial) = self.state().serial() else {
            let unauthorized = self.state().devices.iter().any(|d| d.state == "unauthorized");
            return Err(if unauthorized { Trouble::NotAllowed } else { Trouble::NoPhone });
        };
        if reconnect && wireless(&serial) && !self.state().is_ready(&serial) {
            self.bring_back(&serial, open).map_err(Trouble::Failed)?;
        }
        let state = self.state();
        // It may be under another serial now
        let serial = state.serial().unwrap_or(serial);
        match state.devices.iter().find(|d| d.serial == serial).map(|d| d.state.as_str()) {
            Some("device") => Ok(serial),
            Some("unauthorized") => Err(Trouble::NotAllowed),
            _ => Err(Trouble::Away(state.name_of(&serial))),
        }
    }

    fn open(&self, open: &OpenStop) -> Result<SocketFeed<feed::ScrcpyFeed>, Trouble> {
        let serial = self.ready_phone(true, open)?;
        // The camera is left to Telescope's own stream: taking it would have the two fight over it
        if self.adb.telescope_has_camera(&serial, open) {
            return Err(Trouble::TelescopeHasIt);
        }
        let started = self.cameras(&serial, open).and_then(|()| {
            let held = self.adb.held(&serial, open);
            let (options, chosen) = {
                let mut state = self.state();
                // The first phone taken stays picked: a second one plugged in doesn't take the stream over
                let chosen = state.device.is_none();
                if chosen {
                    state.device = Some(serial.clone());
                    let name = state.name_of(&serial);
                    state.phones.entry(serial.clone()).or_default().name = name;
                }
                let plan = state.plan();
                // Another phone or camera than the last starts with its torch off and no zoom. The same one keeps both
                let phone = Some(state.id_of(&serial)).filter(|id| !id.is_empty()).unwrap_or(&serial);
                let camera = plan.camera.as_ref().map(|camera| format!("{phone}/{camera}"));
                self.live.for_camera(camera.as_deref());
                let mut options = server_options(&plan, held);
                options.extend(self.live.start_options());
                (options, chosen)
            };
            if chosen {
                self.post(P_CHOSEN);
            }
            let server = self.adb.start(&serial, &adb::server_file(&self.folder)?, &options, open)?;
            feed::ScrcpyFeed::open(server, open, &self.live)
        });
        started.map_err(|error| {
            // A wireless link can die without adb noticing and still list as connected. The next try connects afresh
            if !open.stopped() && protocol::address(&serial) && !error.contains("ERROR:") {
                self.adb.reconnect(&serial, open);
            }
            Trouble::from_server(error)
        })
    }

    /// The camera that streams or will, as the Camera card shows it.
    fn camera_state(&self) -> Value {
        let state = self.state();
        let (torch, zoom) = self.live.state();
        control::state(state.camera(), state.plan().facing, torch, zoom)
    }

    /// The picked phone's microphone, or what to say on the Microphone card.
    fn listen(&self, open: &OpenStop) -> Result<feed::ScrcpyMic, String> {
        // One at a time: two would push the same file, which the server deletes as it starts
        let mut said = self.mic.lock().unwrap_or_else(|e| e.into_inner());
        // A dropped wireless phone is the camera's to bring back: connecting it from here too would cut the other off
        let opened = self.ready_phone(false, open).and_then(|serial| {
            if self.adb.telescope_has_camera(&serial, open) {
                return Err(Trouble::TelescopeHasIt);
            }
            let server = adb::server_file(&self.folder).and_then(|local| self.adb.start_mic(&serial, &local, open));
            server.and_then(|server| feed::ScrcpyMic::open(server, open)).map_err(Trouble::Failed)
        });
        match opened {
            Ok(mic) => {
                said.clear();
                Ok(mic)
            }
            // Switched off while it opened: nothing to say
            Err(trouble) if open.stopped() => Err(trouble.text()),
            Err(trouble) => {
                // The worker tries again every few seconds: logged once for each reason
                let reason = trouble.reason();
                if *said != reason {
                    telescope_core::diagnostics::events().add("INFO", &format!("scrcpy: microphone: {reason}"));
                    *said = reason;
                }
                Err(match trouble {
                    Trouble::Failed(_) => tr("The phone couldn't start its microphone"),
                    other => other.text(),
                })
            }
        }
    }
}

/// The picked phone's microphone, for the Microphone plugin.
struct Mics(Arc<Shared>);

impl SourceAudio for Mics {
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.open_stoppable(source_id, &OpenStop::default())
    }

    fn open_stoppable(&self, source_id: &str, stop: &OpenStop) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.has(source_id).then(|| self.0.listen(stop).map(|mic| Box::new(mic) as Box<dyn AudioFeed>))
    }

    fn has(&self, source_id: &str) -> bool {
        source_id == SCRCPY_SOURCE
    }

    fn key(&self, _source_id: &str) -> String {
        // Changes with the phone, which moves a running mic over. A cabled one gets USB's shorter jitter buffer
        match self.0.state().serial() {
            Some(serial) if wireless(&serial) => format!("scrcpy://{serial}"),
            Some(serial) => format!("scrcpy://127.0.0.1/usb/{serial}"),
            None => "scrcpy://".into(),
        }
    }
}

/// The Camera card's orders to the camera: the torch and the zoom. Anything else it has no use for.
struct ScrcpyControl(Arc<Shared>);

impl ControlClient for ScrcpyControl {
    fn send(&self, body: &Value) -> Result<(), String> {
        let live = &self.0.live;
        match body.get("action").and_then(Value::as_str) {
            Some("torch") => {
                let on = match body.get("value") {
                    Some(Value::String(text)) => text == "1",
                    Some(value) => value.as_bool().unwrap_or(false) || value.as_i64() == Some(1),
                    None => return Ok(()),
                };
                live.set_torch(on)
            }
            Some("camera_zoom") => {
                let Some(step) = body.get("step").and_then(Value::as_i64).and_then(|s| i32::try_from(s).ok()) else { return Ok(()) };
                let Some(zoom) = control::zoom_steps(self.0.state().camera(), 0) else { return Ok(()) };
                live.set_zoom(step, (zoom.min, zoom.max))
            }
            _ => Ok(()),
        }
    }

    fn state(&self) -> Result<Value, String> {
        Err("the camera has no state to ask for".into())
    }

    fn has_audio(&self) -> bool {
        false
    }

    fn queues(&self) -> bool {
        true
    }
}

struct ScrcpySource(Arc<Shared>);

impl StreamSource for ScrcpySource {
    fn id(&self) -> String {
        SCRCPY_SOURCE.into()
    }

    fn name(&self) -> String {
        let phone = self.0.state().picked_name();
        if phone.is_empty() { tr("Android through scrcpy") } else { tr("{phone} through scrcpy").field("phone", phone) }
    }

    fn about(&self) -> SourceAbout {
        // Added from Add a source, as the Browser camera is: with no phone and no adb it would only be in the way
        SourceAbout { icon: "phone".into(), description: tr("Android phone"), added: true, system: "android".into() }
    }

    fn url(&self) -> String {
        "scrcpy://".into()
    }

    fn prepare(&self, _interactive: bool) -> bool {
        let found = (self.0.adb.find)().is_some();
        if !found {
            self.0.post(P_NO_ADB);
        }
        found
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let opened = self.0.open(open);
        let (waiting, mends) = match &opened {
            Err(trouble) if !open.stopped() => (trouble.text(), trouble.mends()),
            _ => (String::new(), None),
        };
        let mut state = self.0.state();
        (state.waiting, state.mends) = (waiting, mends);
        drop(state);
        self.0.post(P_CHANGED);
        match opened {
            Ok(feed) => Ok((Codec::H264, Box::new(feed))),
            Err(_) if open.stopped() => Err("scrcpy: stopped".into()),
            Err(trouble) => Err(format!("scrcpy: {}", trouble.reason())),
        }
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        Some(Box::new(ScrcpyControl(self.0.clone())))
    }

    fn fps(&self) -> u32 {
        self.0.state().plan().fps
    }

    fn auto_canvas(&self) -> Option<(u32, u32)> {
        Some(self.0.state().plan().size)
    }

    fn waiting_text(&self) -> String {
        self.0.state().waiting.clone()
    }

    fn trouble(&self) -> Option<telescope_core::source::Trouble> {
        let state = self.0.state();
        state.mends.map(|mends| telescope_core::source::Trouble { text: state.waiting.clone(), mends })
    }

    fn lost_hint(&self) -> String {
        // A stream the phone app took over hasn't lost the phone
        let taken = Trouble::TelescopeHasIt.text();
        if self.0.state().waiting == taken { taken } else { tr("Check that the phone is plugged in or on the same network.") }
    }
}

pub struct ScrcpyPlugin {
    shared: Arc<Shared>,
    picked_here: bool,
    stopped: bool,
    /// What the Camera card was last told it can change.
    announced: Value,
    /// The phones on the card, in its order.
    drawn: Vec<String>,
    /// The phone's name the source was last offered by.
    offered_as: String,
    /// Ends the listing threads' adb commands at shutdown.
    background: OpenStop,
}

impl ScrcpyPlugin {
    /// folder is where the server file is written for adb to push.
    pub fn new(adb: Adb, folder: PathBuf) -> ScrcpyPlugin {
        let shared = Shared { adb, folder, state: Mutex::default(), poster: Mutex::default(), scanning: AtomicBool::default(), listing: AtomicBool::default(), asking: Mutex::default(), pairing: AtomicBool::default(), mic: Mutex::default(), live: control::Live::default() };
        ScrcpyPlugin { shared: Arc::new(shared), picked_here: false, stopped: false, announced: Value::Null, drawn: Vec::new(), offered_as: String::new(), background: OpenStop::default() }
    }

    /// Pairs the phone and connects to it on a thread of its own, Ok(false) if one already runs; the answer comes back as a post with {"ok", "text"}.
    fn pair(&self, typed: &str) -> Result<bool, String> {
        let (address, code) = protocol::pair_input(typed)?;
        if self.shared.pairing.swap(true, Ordering::SeqCst) {
            return Ok(false);
        }
        let (shared, quit) = (self.shared.clone(), self.background.clone());
        std::thread::spawn(move || {
            let result = shared.pair_and_connect(&address, &code, &quit);
            shared.pairing.store(false, Ordering::SeqCst);
            if quit.stopped() {
                return;
            }
            let (ok, text) = match result {
                Ok(()) => (true, String::new()),
                Err(text) => (false, text),
            };
            shared.tell(P_PAIRED, json!({"ok": ok, "text": text}));
        });
        Ok(true)
    }

    /// The phone's mic, for the Microphone plugin.
    pub fn mics(&self) -> Arc<dyn SourceAudio> {
        Arc::new(Mics(self.shared.clone()))
    }

    /// Lists adb's phones on a thread of its own.
    fn scan(&self) {
        if self.shared.scanning.swap(true, Ordering::SeqCst) {
            return;
        }
        let (shared, quit) = (self.shared.clone(), self.background.clone());
        std::thread::spawn(move || {
            if (shared.adb.find)().is_none() || shared.refresh(&quit).is_err() {
                shared.state().set_devices(Vec::new());
            }
            if !quit.stopped() {
                shared.post(P_DEVICES);
            }
            shared.scanning.store(false, Ordering::SeqCst);
        });
    }

    /// Asks the picked phone for its cameras, once. The card can then offer them before a start.
    fn list_cameras(&self) {
        let serial = {
            let state = self.shared.state();
            let ready = |s: &String| state.devices.iter().any(|d| &d.serial == s && d.ready()) && !state.cameras.contains_key(s);
            state.serial().filter(ready)
        };
        let Some(serial) = serial else { return };
        if self.shared.listing.swap(true, Ordering::SeqCst) {
            return;
        }
        let (shared, quit) = (self.shared.clone(), self.background.clone());
        std::thread::spawn(move || {
            if let Err(error) = shared.cameras(&serial, &quit) {
                if quit.stopped() {
                    shared.listing.store(false, Ordering::SeqCst);
                    return;
                }
                telescope_core::diagnostics::events().add("INFO", &format!("scrcpy: couldn't list the cameras: {error}"));
                // Remembered as none, or every scan would ask again
                shared.state().cameras.insert(serial, Vec::new());
            }
            shared.listing.store(false, Ordering::SeqCst);
            shared.post(P_CHANGED);
        });
    }

    fn streaming(host: &dyn Host) -> bool {
        host.is_streaming_from(Some(SCRCPY_SOURCE))
    }

    /// Phones in the order the card lists them: adb's, then the picked one while it's away.
    fn devices(&self) -> Vec<(String, String)> {
        let state = self.shared.state();
        let mut list: Vec<(String, String)> = state.listed().into_iter().map(|d| {
            let label = if !d.ready() {
                tr("{name} (not ready)")
            } else if d.wireless() {
                tr("{name} (Wi-Fi)")
            } else {
                tr("{name} (USB)")
            };
            (d.serial.clone(), label.field("name", state.name_of(&d.serial)))
        }).collect();
        if let Some(serial) = state.device.as_ref().filter(|s| !state.devices.iter().any(|d| &d.serial == *s)) {
            list.push((serial.clone(), tr("{name} (not connected)").field("name", state.name_of(serial))));
        }
        list
    }

    /// (what's saved, what the card calls it).
    fn camera_items(&self) -> Vec<(String, String)> {
        let state = self.shared.state();
        let mut items = vec![("back".to_string(), tr("Back")), ("front".to_string(), tr("Front"))];
        for camera in state.known_cameras() {
            let label = match camera.facing {
                Facing::Back => tr("Camera {id} (back)"),
                Facing::Front => tr("Camera {id} (front)"),
                Facing::Other => tr("Camera {id}"),
            };
            items.push((format!("id:{}", camera.id), label.field("id", &camera.id)));
        }
        // Kept in the list while the phone's cameras aren't known
        if let Some(saved) = state.picked().camera.filter(|c| !items.iter().any(|(v, _)| v == c)) {
            let id = saved.trim_start_matches("id:").to_string();
            items.push((saved, tr("Camera {id}").field("id", id)));
        }
        items
    }

    fn sizes(&self) -> Vec<(u32, u32)> {
        let state = self.shared.state();
        let picked = state.picked();
        let mut sizes = state.camera().map(offered_sizes).unwrap_or_default();
        if let Some(saved) = picked.size.filter(|s| !sizes.contains(s)) {
            sizes.push(saved);
        }
        sizes
    }

    fn rates(&self) -> Vec<u32> {
        let state = self.shared.state();
        let picked = state.picked();
        let mut rates = state.camera().map(|c| c.fps.clone()).unwrap_or_default();
        if rates.is_empty() {
            rates.push(picked.fps.unwrap_or(DEFAULT_FPS));
        }
        rates.sort_unstable_by(|a, b| b.cmp(a));
        rates
    }

    fn props(&self, streaming: bool, devices: &[(String, String)]) -> Value {
        let cameras = self.camera_items();
        let sizes = self.sizes();
        let rates = self.rates();
        let found = (self.shared.adb.find)().is_some();
        let state = self.shared.state();
        let (picked, plan, serial) = (state.picked(), state.plan(), state.serial());
        let status = state.devices.iter().find(|d| Some(&d.serial) == serial.as_ref()).map(|d| d.state.as_str());
        let (kind, text, hint) = if !found {
            ("status_warn", tr("adb not found"), no_adb_text(GETS_ADB))
        } else if status == Some("unauthorized") {
            ("status_warn", tr("Not allowed yet"), tr("Allow USB debugging in the question on the phone."))
        } else if status != Some("device") && state.device.as_deref().is_some_and(wireless) {
            ("status_warn", tr("No phone"),
             tr("Turn on Wireless debugging and keep the phone on the same network as this computer. If it still doesn't show up, connect it with adb again."))
        } else if status != Some("device") {
            ("status_warn", tr("No phone"),
             tr("Turn on USB debugging on an Android 12 or newer phone and plug it in. For Wi-Fi, connect it with adb first."))
        } else if streaming && state.waiting.is_empty() {
            ("status_ok", format!("{}×{}, {} fps", plan.size.0, plan.size.1, plan.fps), String::new())
        } else if streaming {
            ("status_warn", tr("Reconnecting"), state.waiting.clone())
        } else {
            ("status_dim", tr("Not streaming"), String::new())
        };
        let items: Vec<String> = if devices.is_empty() { vec![tr("No phone")] } else { devices.iter().map(|(_, l)| l.clone()).collect() };
        let mut size_items = vec![tr("Auto")];
        size_items.extend(sizes.iter().map(|(w, h)| format!("{w}×{h}")));
        let camera = picked.camera.as_deref().unwrap_or("back");
        json!({
            "visible": self.picked_here,
            "status-text": text, "status-kind": kind, "status-tip": hint,
            "device-items": items,
            "device-current": devices.iter().position(|(s, _)| Some(s) == serial.as_ref()).unwrap_or(0),
            "has-device": !devices.is_empty(),
            "camera-items": cameras.iter().map(|(_, l)| l.clone()).collect::<Vec<_>>(),
            "camera-current": cameras.iter().position(|(v, _)| v == camera).unwrap_or(0),
            "size-items": size_items,
            "size-current": picked.size.and_then(|s| sizes.iter().position(|x| *x == s)).map_or(0, |i| i + 1),
            "fps-items": rates.iter().map(|f| format!("{f} fps")).collect::<Vec<_>>(),
            "fps-current": rates.iter().position(|f| *f == plan.fps).unwrap_or(0),
        })
    }

    /// The card's props, noting which phones it lists.
    fn draw(&mut self, streaming: bool) -> Value {
        let devices = self.devices();
        let props = self.props(streaming, &devices);
        self.drawn = devices.into_iter().map(|(serial, _)| serial).collect();
        props
    }

    fn render(&mut self, host: &mut dyn Host) {
        let props = self.draw(Self::streaming(host));
        host.set_ui_props("card", &props);
        // The Camera card shows the torch and zoom of whatever the phone's camera can do
        let state = self.shared.camera_state();
        if self.announced != state {
            self.announced = state.clone();
            host.emit(Event::StreamState { source_id: SCRCPY_SOURCE.into(), state });
        }
    }

    /// Saves a change to what's picked for the current phone, or for another one that's picked with it, and starts its camera again if it's streaming.
    fn change(&mut self, host: &mut dyn Host, change: impl FnOnce(&mut Picked), other: Option<String>) {
        {
            let mut state = self.shared.state();
            let Some(serial) = other.or_else(|| state.serial()) else { return };
            let name = state.name_of(&serial);
            state.device = Some(serial.clone());
            let phone = state.phones.entry(serial).or_default();
            phone.name = name;
            change(phone);
        }
        self.restart(host);
    }

    /// The source goes by its picked phone, so it's offered again when that changes.
    fn offer_again(&mut self, host: &mut dyn Host) {
        let name = self.shared.state().picked_name();
        if self.offered_as != name {
            self.offered_as = name;
            host.add_stream_source(Arc::new(ScrcpySource(self.shared.clone())));
        }
    }

    fn restart(&mut self, host: &mut dyn Host) {
        host.schedule_save();
        self.offer_again(host);
        if Self::streaming(host) {
            host.reconnect_source(SCRCPY_SOURCE);
        }
    }
}

/// Windows and macOS can get adb from Google in Add a source, other systems have it installed or not.
const GETS_ADB: bool = cfg!(any(windows, target_os = "macos"));

fn no_adb_text(windows: bool) -> String {
    if windows { tr("Telescope can get adb from Google for you.") } else { tr("This needs adb, which comes with Android's platform tools.") }
}

fn no_adb_issue(windows: bool) -> Issue {
    let actions = if windows { vec![IssueAction { label: tr("Get adb"), does: IssueDoes::Plugin { id: GET_ADB.into() } }] } else { Vec::new() };
    Issue { title: tr("adb isn't installed"), text: no_adb_text(windows), actions, kind: "warn".into(), details: String::new(), tell_dismiss: false }
}

/// Its second row in Add a source: pairing a phone for Wireless debugging.
fn pair_offer() -> Event {
    Event::SourceKindOffered { offer: SourceKindOffer {
        id: PAIR_KIND.into(), title: tr("Pair a phone for Wireless debugging"), sub: tr("For Android through scrcpy over Wi-Fi"), icon: "phone".into(),
        systems: vec!["android".into()],
        how_to: tr("On the phone, open Developer options, Wireless debugging and tap Pair device with pairing code. Type the address and code it shows."),
        link_text: tr("How to use scrcpy over Wi-Fi"), link_url: "https://telescope.webcam/reference/sources/#android-through-scrcpy".into(),
        field_label: tr("Pairing address"), placeholder: "192.168.1.20:37099".into(),
        code_label: tr("Pairing code"), code_placeholder: "123456".into(), action_label: tr("Pair"),
        ..SourceKindOffer::default()
    } }
}

/// Its row in Add a source, which picks the one source.
fn offer() -> Event {
    Event::SourceKindOffered { offer: SourceKindOffer {
        id: PLUGIN_NAME.into(), title: PLUGIN_NAME.into(), sub: tr("No app needed, with USB debugging"), icon: "phone".into(),
        systems: vec!["android".into()], source: SCRCPY_SOURCE.into(), ..SourceKindOffer::default()
    } }
}

impl Plugin for ScrcpyPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("Android through scrcpy").into(),
            about: n_("Stream an Android 12 or newer phone's camera over adb, without the Telescope app on it.").into(),
            category: "sources".into(),
            icon: "phone".into(),
            pinned: true,
            limited: true,
            ..PluginInfo::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.stopped = false;
        self.background = OpenStop::default();
        *self.shared.poster.lock().unwrap_or_else(|e| e.into_inner()) = host.poster();
        host.add_stream_source(Arc::new(ScrcpySource(self.shared.clone())));
        host.emit(offer());
        host.emit(pair_offer());
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        // setup() runs before the settings are loaded
        self.offer_again(host);
        host.emit(offer());
        host.emit(pair_offer());
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.stopped = true;
        self.background.stop();
        host.cancel_schedule(T_SCAN);
        host.clear_issue(Some(PLUGIN_NAME), None);
        host.remove_stream_source(SCRCPY_SOURCE);
        host.emit(Event::SourceKindRemoved { kind: PLUGIN_NAME.into() });
        host.emit(Event::SourceKindRemoved { kind: PAIR_KIND.into() });
    }

    fn card(&mut self) -> Option<CardSpec> {
        let props = self.draw(false);
        Some(CardSpec { ui: UiSpec { source: SlintSource::Text(UI.into()), component: "ScrcpyCard".into(), props }, region: "right".into() })
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        if self.stopped {
            return;
        }
        match event {
            Event::SourceAddressEntered { kind, address, .. } if kind == PAIR_KIND => match self.pair(address) {
                Ok(true) => host.emit(Event::SourceStepBusy { kind: PAIR_KIND.into(), text: tr("Pairing…") }),
                Ok(false) => {}
                Err(text) => host.emit(Event::SourceRefused { kind: PAIR_KIND.into(), text }),
            },
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_STAGE => {
                host.emit(Event::SourceStepBusy { kind: PAIR_KIND.into(), text: data["text"].as_str().unwrap_or_default().into() });
            }
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_PAIRED => {
                host.emit(Event::SourceStepBusy { kind: PAIR_KIND.into(), text: String::new() });
                if data["ok"].as_bool() == Some(true) {
                    host.emit(Event::SourceAdded { source_id: SCRCPY_SOURCE.into() });
                } else {
                    host.emit(Event::SourceRefused { kind: PAIR_KIND.into(), text: data["text"].as_str().unwrap_or_default().into() });
                }
            }
            Event::SourceSelected { source_id } => {
                self.picked_here = source_id == SCRCPY_SOURCE;
                if self.picked_here {
                    host.schedule(0, T_SCAN);
                }
                self.render(host);
            }
            Event::StreamsChanged { .. } => {
                if Self::streaming(host) {
                    host.clear_issue(Some(PLUGIN_NAME), None);
                    host.schedule(SCAN_MS, T_SCAN);
                } else {
                    // The torch and zoom are for this run only
                    self.shared.live.for_camera(None);
                }
                self.render(host);
            }
            Event::TimerFired { owner, token } if owner == PLUGIN_NAME && token == T_SCAN => {
                if self.picked_here || Self::streaming(host) {
                    self.scan();
                    host.schedule(SCAN_MS, T_SCAN);
                }
            }
            Event::Posted { owner, token, .. } if owner == PLUGIN_NAME => {
                match token.as_str() {
                    P_DEVICES => self.list_cameras(),
                    P_CHOSEN => {
                        host.schedule_save();
                        self.offer_again(host);
                    }
                    P_NO_ADB => host.show_issue(PLUGIN_NAME, no_adb_issue(GETS_ADB), Until::Connected),
                    _ => {}
                }
                self.render(host);
            }
            _ => {}
        }
    }

    fn on_issue_action(&mut self, host: &mut dyn Host, _key: &str, id: &str) {
        // The step that has the Get adb button
        if id == GET_ADB {
            host.clear_issue(Some(PLUGIN_NAME), None);
            host.emit(Event::AddPhoneRequested);
        }
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        let Some(i) = event.args.first().and_then(Value::as_u64).map(|i| i as usize) else { return };
        match event.callback.as_str() {
            "device-picked" => {
                // By the list the card shows, which a look at the phones may have changed since
                let Some(serial) = self.drawn.get(i).cloned() else { return };
                self.change(host, |_| {}, Some(serial));
                self.list_cameras();
            }
            "camera-picked" => {
                let Some((camera, _)) = self.camera_items().get(i).cloned() else { return };
                self.change(host, |p| p.camera = Some(camera), None);
            }
            "size-picked" => {
                let size = i.checked_sub(1).and_then(|i| self.sizes().get(i).copied());
                self.change(host, |p| p.size = size, None);
            }
            "fps-picked" => {
                let Some(fps) = self.rates().get(i).copied() else { return };
                self.change(host, |p| p.fps = Some(fps), None);
            }
            _ => return,
        }
        self.render(host);
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let state = self.shared.state();
        let phones: Vec<String> = state.devices.iter()
            .map(|d| format!("{} over {} ({})", d.model, if d.wireless() { "Wi-Fi" } else { "USB" }, d.state)).collect();
        let adb = if (self.shared.adb.find)().is_some() { "found" } else { "not found" };
        let phones = if phones.is_empty() { "none seen".into() } else { phones.join("; ") };
        vec![("Android through scrcpy".into(), format!("server {}, adb {adb}, phones: {phones}", protocol::VERSION))]
    }

    fn get_config(&self) -> Value {
        let state = self.shared.state();
        let phones: Map<String, Value> = state.phones.iter().map(|(serial, p)| (serial.clone(), p.to_json())).collect();
        let mut cfg = json!({"phones": phones});
        if let Some(device) = &state.device {
            cfg["device"] = json!(device);
        }
        cfg
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        let mut state = self.shared.state();
        state.device = cfg.get("device").and_then(Value::as_str).filter(|s| !s.is_empty()).map(Into::into);
        state.phones = cfg.get("phones").and_then(Value::as_object).into_iter().flatten()
            .filter_map(|(serial, entry)| Some((serial.clone(), Picked::from_json(entry.as_object()?)))).collect();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
