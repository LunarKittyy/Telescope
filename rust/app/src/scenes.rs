//! telescope-rs scenes OUT [ids] [--scale 1 1.5] (or --list): every card, dialog and Settings page from the Rust window, drawn offscreen
//! as OUT/<scale>x/<id>.png. Each scene is the real window with stand-ins for the phone
//! and the virtual camera.

mod many;

use serde_json::{json, Value};
use std::sync::Arc;
use telescope_core::load::{Load, Part, PartLoad};
use telescope_core::link::{FoundPhone, Link, NetworkPairing, PairAnswer, PairRefused, PairingOffer, PhoneStatus, Resolution, RoutePreference, RoutePrefs, Unreachable, UsbNote};
use telescope_core::frame::PixelFormat;
use telescope_core::host::HostShell;
use telescope_core::i18n::{tr, Fields};
use telescope_core::output::{Outputs, Slot, VideoOutput};
use telescope_core::services::Services;
use telescope_core::source::{PairedPhone, RouteSpec, SourceAbout};
use telescope_core::link::PhoneSession;
use telescope_system::updates::{Asset, InstallResult, Manifest};
use telescope_system::shortcuts::{RemoteActions, ShortcutsPlugin};
use telescope_system::updates_plugin::{Backend, UpdatesPlugin};
use telescope_shell::scenes::{main_window_config, Page, Scene, Setup, CARD_WIDTH, WIDTH_THREE_COL, WIDTH_TWO_COL};

/// translation_scenes_connection.WIFI_IP and USB_SERIAL.
const WIFI_IP: &str = "192.168.1.20";
const USB_SERIAL: &str = "R5CT123ABC";

/// The phone as a scene needs it: every check answers `answer` (None: never answers, like a patched _check_status).
#[derive(Default)]
struct SceneLink {
    answer: Option<Resolution>,
    adb: bool,
    /// This computer is on a network, so pairing offers an address.
    network: bool,
    /// A phone pairs as soon as Add a source is open (translation_scenes.add_phone_done).
    pairs: bool,
    /// The phone takes photos, with a flagship lens's abilities (the Photos and Phototrap cards).
    stills: bool,
    /// The phones on a cable: (adb's state, model).
    cable: &'static [(&'static str, &'static str)],
    /// A phone on the network, by its name.
    found: Option<&'static str>,
    /// Linux's direct cable link, and how far Add a source gets with it.
    aoa: Option<CableScene>,
    /// This many phones are paired: the first ones of CAMERA_PHONES, or for more than those ones with long names (the Cameras window).
    paired: usize,
}

const CAMERA_PHONES: [(&str, &str); 9] = [("phone-1", "Pixel 8"), ("phone-2", "Desk phone"), ("phone-3", "Old phone"), ("phone-4", "Kitchen phone"), ("phone-5", "Door"),
    ("phone-6", "Tablet"), ("phone-7", "Stage left"), ("phone-8", "Stage right"), ("phone-9", "Balcony")];

/// How a phone on the cable without USB debugging goes in Add a source.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CableScene {
    /// The computer isn't set up: the step, its password question up, and no way to ask.
    SetUp,
    SetUpAsking,
    SetUpFailed,
    NoPhones,
    Pick,
    /// The phone asks whether to open Telescope, for a moment and for a while.
    Opening,
    OpeningSlow,
    NotInFront,
    Code,
    Accept,
    Declined,
    NotOpened,
    OldApp,
    Done,
}

const CABLE_SCENES: [(&str, CableScene); 14] = {
    use CableScene::*;
    [("cable-set-up", SetUp), ("cable-set-up-asking", SetUpAsking), ("cable-set-up-failed", SetUpFailed), ("cable-no-phones", NoPhones),
     ("cable-pick", Pick), ("cable-opening", Opening), ("cable-opening-slow", OpeningSlow), ("cable-not-in-front", NotInFront), ("cable-code", Code),
     ("cable-accept", Accept), ("cable-declined", Declined), ("cable-not-opened", NotOpened), ("cable-old-app", OldApp), ("cable-done", Done)]
};

/// translation_scenes_connection.pairing_dialog's Server: a fixed payload, and nobody ever pairs.
struct SceneOffer {
    network: bool,
    pairs: std::sync::atomic::AtomicBool,
}

/// A phone scans the code Add a source shows (`scenes --play`'s phone-pairs cue).
static PHONE_SCANS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The site clip's phone is a Pixel 9 Pro where the other scenes have a Pixel 8.
static SITE_PHONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn site_phone_name() -> &'static str {
    if SITE_PHONE.load(std::sync::atomic::Ordering::Relaxed) { "Pixel 9 Pro" } else { "Pixel 8" }
}

impl PairingOffer for SceneOffer {
    /// As long as a real one, so the code has as many squares, with nothing in it that pairs.
    fn payload(&self) -> String {
        json!({"version": 4, "port": 7479, "pairing_port": 7479, "candidates": [{"ip": WIFI_IP, "interface": "Wi-Fi", "kind": "lan"}],
               "nonce": "example-nonce-example", "token": "example-token-example-token-example", "computer_id": "example-computer",
               "computer_name": "Studio PC"}).to_string()
    }
    fn port(&self) -> u16 {
        7479
    }
    fn addresses(&self) -> Vec<String> {
        if self.network { vec![WIFI_IP.into()] } else { Vec::new() }
    }
    fn offer_over_usb(&self, _package: &str) -> usize {
        0
    }
    fn poll(&self) -> Option<PairedPhone> {
        let scans = PHONE_SCANS.swap(false, std::sync::atomic::Ordering::Relaxed);
        (self.pairs.swap(false, std::sync::atomic::Ordering::Relaxed) || scans).then(|| PairedPhone {
            id: "phone-1".into(),
            name: site_phone_name().into(),
            token: "token".into(),
            ips: Vec::new(),
            active_ip: None,
            cert_sha256: String::new(),
        })
    }
}

impl Link for SceneLink {
    fn phones(&self) -> Vec<PairedPhone> {
        let named: Vec<(String, String)> = match CAMERA_PHONES.get(..self.paired) {
            Some(few) => few.iter().map(|(id, name)| (id.to_string(), name.to_string())).collect(),
            None => (0..self.paired).map(|i| (format!("phone-{}", i + 1), many::name(i))).collect(),
        };
        named.into_iter().map(|(id, name)| PairedPhone { id, name, token: "token".into(), ips: Vec::new(), active_ip: None, cert_sha256: String::new() }).collect()
    }
    fn new_identity(&self) -> (String, String) {
        ("computer-id".into(), telescope_link::connection::default_computer_name())
    }
    fn resolve(&self, _phone: &PairedPhone, _prefs: RoutePrefs) -> Result<Box<dyn PhoneSession>, Unreachable> {
        Err(Unreachable::NoAnswer)
    }
    fn pair(&self, _cid: &str, _name: &str) -> Result<Arc<dyn PairingOffer>, String> {
        Ok(Arc::new(SceneOffer { network: self.network, pairs: self.pairs.into() }))
    }
    fn check(&self, _phone: &PairedPhone, _preference: RoutePreference) -> Resolution {
        match &self.answer {
            Some(res) => res.clone(),
            None => loop {
                std::thread::park();
            },
        }
    }
    fn adb_available(&self) -> bool {
        self.adb
    }
    fn usb_devices(&self) -> Vec<telescope_core::link::UsbDevice> {
        self.cable.iter().enumerate().map(|(i, (state, model))| telescope_core::link::UsbDevice {
            serial: format!("{USB_SERIAL}{i}"), state: (*state).into(), model: (*model).into(),
        }).collect()
    }
    fn found_phones(&self) -> Vec<FoundPhone> {
        self.found.iter().map(|name| FoundPhone { id: "found".into(), name: (*name).into(), address: WIFI_IP.into() }).collect()
    }
    fn ask_to_pair(&self, phone: &FoundPhone, _cid: &str, _name: &str) -> Result<Arc<dyn NetworkPairing>, PairRefused> {
        // The name says how it goes
        if phone.name == "Pixel 8" { Ok(Arc::new(SceneAsked(None))) } else { Err(PairRefused::Unavailable) }
    }
    fn has_cable_link(&self) -> bool {
        self.aoa.is_some()
    }
    fn cable_access(&self) -> Option<telescope_core::link::CableAccess> {
        use telescope_core::link::CableAccess::{Allowed, NoRule};
        self.aoa.map(|scene| if matches!(scene, CableScene::SetUp | CableScene::SetUpAsking | CableScene::SetUpFailed) { NoRule } else { Allowed })
    }
    fn cable_phones(&self) -> Vec<telescope_core::link::CablePhone> {
        let phone = |i: u32, name: &str| telescope_core::link::CablePhone { serial: format!("{USB_SERIAL}{i}"), name: name.into() };
        if self.aoa == Some(CableScene::NoPhones) { Vec::new() } else { vec![phone(1, "Fairphone 5"), phone(0, "Google Pixel 8")] }
    }
    fn link_cable(&self, _serial: &str, _pairing: bool, _give_up: Arc<std::sync::atomic::AtomicBool>) -> Result<(), telescope_core::link::CableRefused> {
        match self.aoa {
            Some(CableScene::Opening | CableScene::OpeningSlow) => loop {
                std::thread::park();
            },
            Some(CableScene::NotOpened) => Err(telescope_core::link::CableRefused::NoAnswer),
            _ => Ok(()),
        }
    }
    fn usb_hello(&self, _serial: &str) -> Option<telescope_core::link::UsbHello> {
        self.aoa.map(|scene| telescope_core::link::UsbHello {
            phone_id: "phone-1".into(), name: "Pixel 8".into(), pairable: scene != CableScene::NotInFront, cert_sha256: "ab".repeat(32),
            protocol: telescope_link::session_client::SESSION_PROTOCOL - i64::from(scene == CableScene::OldApp),
        })
    }
    fn ask_over_cable(&self, _serial: &str, _hello: &telescope_core::link::UsbHello, _cid: &str, _name: &str) -> Result<Arc<dyn NetworkPairing>, PairRefused> {
        let phone = PairedPhone { id: "phone-1".into(), name: "Pixel 8".into(), token: "token".into(), ips: Vec::new(), active_ip: None, cert_sha256: "ab".repeat(32) };
        Ok(Arc::new(SceneAsked(match self.aoa {
            Some(CableScene::Declined) => Some(PairAnswer::Declined),
            Some(CableScene::Done) => Some(PairAnswer::Accepted { phone }),
            _ => None,
        })))
    }
    fn stills(&self) -> Option<Arc<dyn telescope_core::link::PhoneStills>> {
        self.stills.then(|| Arc::new(ScenePhoneStills) as Arc<dyn telescope_core::link::PhoneStills>)
    }
    fn bundled_apk(&self) -> Option<String> {
        Some("telescope.apk".into())
    }
}

/// A pair request the phone shows its code for, and what it answers a moment later (None: nothing).
struct SceneAsked(Option<PairAnswer>);

impl NetworkPairing for SceneAsked {
    fn code(&self) -> String {
        "123456".into()
    }
    fn confirm(&self) -> bool {
        true
    }
    fn wait(&self) -> PairAnswer {
        match &self.0 {
            Some(answer) => {
                std::thread::sleep(std::time::Duration::from_millis(400));
                answer.clone()
            }
            None => loop {
                std::thread::park();
            },
        }
    }
    fn cancel(&self) {}
}

/// translation_scenes.quiet_system's Linux: v4l2loopback set up, but the Get set up card's check never answers (the
/// scenes patch check_virtual_camera out), so it says Checking… like the Qt renders.
struct SceneOutputs;

impl Outputs for SceneOutputs {
    fn slots(&self) -> Vec<Slot> {
        // Only onboarding asks off the UI thread
        while std::thread::current().name() != Some("main") {
            std::thread::park();
        }
        vec![Slot { slot: 0, name: "Telescope".into(), device: "/dev/video11".into() }]
    }
    fn formats(&self) -> Vec<PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no virtual camera in scenes".into())
    }
}

/// A computer whose USB link isn't set up: the password question stays up (asks), or there's no way to show one.
struct RuleOutputs {
    asks: bool,
}

impl Outputs for RuleOutputs {
    fn slots(&self) -> Vec<Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no virtual camera in scenes".into())
    }
    fn set_up(&self, _action: telescope_core::output::SetupAction, _progress: &dyn Fn(&str)) -> telescope_core::output::SetupResult {
        if self.asks {
            loop {
                std::thread::park();
            }
        }
        telescope_core::output::SetupResult { ok: false, message: tr(telescope_outputs::linux_setup::NO_PROMPT),
            command: Some(format!("echo '{}' | sudo tee {} > /dev/null && sudo udevadm control --reload-rules", telescope_core::accessory::RULE, telescope_core::accessory::RULE_PATH)) }
    }
}

/// A computer whose virtual camera is set up and answers at once, for the site clip's Get set up card.
struct ReadyOutputs;

impl Outputs for ReadyOutputs {
    fn slots(&self) -> Vec<Slot> {
        vec![Slot { slot: 0, name: "Telescope".into(), device: "/dev/video11".into() }]
    }
    fn formats(&self) -> Vec<PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no virtual camera in scenes".into())
    }
}

/// A computer whose four virtual cameras are all set up, for the Cameras window.
struct FourOutputs(u32);

impl Outputs for FourOutputs {
    fn slots(&self) -> Vec<Slot> {
        (0..self.0).map(|n| Slot { slot: n, name: self.slot_label(n), device: format!("/dev/video{}", 11 + n) }).collect()
    }
    fn slot_label(&self, slot: u32) -> String {
        if slot == 0 { "Telescope".into() } else { format!("Telescope #{}", slot + 1) }
    }
    fn formats(&self) -> Vec<PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no virtual camera in scenes".into())
    }
}

/// A computer without the virtual camera yet, whose setup check says status (the Get set up card's Linux states).
struct StatusOutputs(telescope_core::output::SetupStatus);

impl Outputs for StatusOutputs {
    fn slots(&self) -> Vec<Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no virtual camera in scenes".into())
    }
    fn setup_status(&self) -> telescope_core::output::SetupStatus {
        self.0.clone()
    }
}

/// PipeWire output with nobody on the other end.
struct NoPrograms;

impl telescope_outputs::spout_send::Backend for NoPrograms {
    fn open(&self, _name: &str, _width: u32, _height: u32) -> Result<Box<dyn telescope_outputs::spout_send::Sender>, String> {
        Err("nothing is sent in scenes".into())
    }
}

fn send_backend(changes: &Changes) -> Option<Arc<dyn telescope_outputs::spout_send::Backend>> {
    if changes.all { Some(Arc::new(ScenePrograms)) } else if changes.one_picture { Some(Arc::new(NoPrograms)) } else { None }
}

/// The firewall Add a source finds in the way, and what comes of Allow on Windows.
#[derive(Clone, Copy, Default, PartialEq)]
enum SceneFirewall {
    #[default]
    Nothing,
    /// On, its rules unreadable.
    Ufw,
    /// Running with the pairing port shut.
    Firewalld,
    /// Windows Firewall on a Public network. Allow: None never comes back (the admin prompt is up), else its exit code.
    Windows(Option<i32>),
}

impl telescope_link::firewall::System for SceneFirewall {
    fn run(&self, _program: &str, args: &[String], limit: Option<std::time::Duration>) -> Option<(i32, String)> {
        match self {
            SceneFirewall::Firewalld => Some(match args.first().map(String::as_str) {
                Some("is-active") => (0, "active".into()),
                Some("--system") => (0, "b false".into()),
                _ => (0, String::new()),
            }),
            // Only Allow has no time limit: it waits for the person
            SceneFirewall::Windows(_) if limit.is_some() => Some((0, "network=4 on=1 allow=0 block=0".into())),
            SceneFirewall::Windows(Some(code)) => Some((*code, String::new())),
            SceneFirewall::Windows(None) => loop {
                std::thread::park();
            },
            _ => None,
        }
    }
    fn read(&self, _path: &str) -> Option<String> {
        (*self == SceneFirewall::Ufw).then(|| "ENABLED=yes".into())
    }
}

/// How getting adb from Google goes in a scene.
#[derive(Clone, Copy, Default, PartialEq)]
enum Download {
    #[default]
    Fails,
    /// Still under way.
    Runs,
}

impl Download {
    fn job(self) -> telescope_link::adb_download::DownloadJob {
        Arc::new(move |say| {
            if self == Download::Fails {
                return Err(tr("Couldn't reach Google. Check the internet connection and try again."));
            }
            say(&tr("Downloading adb {version} from Google…").field("version", "37.0.1"));
            loop {
                std::thread::park();
            }
        })
    }
}

/// What Setup's checks find: translation_scenes_setup.fake_linux's machine, with v4l2loopback not loaded.
struct SetupOutputs {
    /// The camera's module is loaded and stays on.
    loaded: bool,
}

impl Outputs for SetupOutputs {
    fn slots(&self) -> Vec<Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no virtual camera in scenes".into())
    }
    fn setup_status(&self) -> telescope_core::output::SetupStatus {
        telescope_core::output::SetupStatus { ready: self.loaded, loaded: self.loaded, obs_node: self.loaded, persisted: self.loaded, ..Default::default() }
    }
}

/// translation_scenes_setup.advanced's phone app: adb is found, and no apk came with this copy.
struct SetupLink;

impl Link for SetupLink {
    fn new_identity(&self) -> (String, String) {
        (String::new(), String::new())
    }
    fn resolve(&self, _phone: &PairedPhone, _prefs: RoutePrefs) -> Result<Box<dyn PhoneSession>, Unreachable> {
        Err(Unreachable::NoAnswer)
    }
    fn pair(&self, _cid: &str, _name: &str) -> Result<Arc<dyn PairingOffer>, String> {
        Err("no pairing here".into())
    }
    fn cable_access(&self) -> Option<telescope_core::link::CableAccess> {
        Some(telescope_core::link::CableAccess::NoRule)
    }
    fn adb_available(&self) -> bool {
        true
    }
}

/// translation_scenes_setup.about makes the log file; the other scenes have none, so no Open log.
static HAS_LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Setup as the scenes have it.
fn setup_plugin(loaded: bool, card: Option<&str>) -> telescope_setup::setup::SetupPlugin {
    let locale = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../locale"));
    let mut plugin = telescope_setup::setup::SetupPlugin::new(Arc::new(SetupOutputs { loaded }), Arc::new(SetupLink), Arc::new(telescope_media::FfmpegMedia),
                                                              &telescope_system::version::display_version(),
                                                              telescope_setup::setup::Language::found(&[locale]));
    plugin.log_path = HAS_LOG.load(std::sync::atomic::Ordering::Relaxed).then(|| "/tmp/telescope.log".into());
    // translation_scenes' hardware_device: the scene's own card or none, so the picture doesn't depend on this computer
    plugin.panel.hw_looked = true;
    plugin.show_graphics_card(card, false);
    plugin
}

struct NoTunnels;

impl telescope_link::connection::Tunnels for NoTunnels {
    fn acquire(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
        None
    }
    fn release(&self, _serial: &str, _remote_port: u16) {}
}

/// translation_scenes._MicBackend: a virtual mic that's always there and never sets anything up.
struct SceneMic;

impl telescope_audio::backend::MicBackend for SceneMic {
    fn pick_name(&self) -> String {
        "Microphone".into()
    }
    fn problem(&self) -> Option<telescope_audio::backend::Problem> {
        None
    }
    fn prepare(&self) -> String {
        String::new()
    }
    fn open_sink(&self) -> telescope_audio::worker::OpenSink {
        Arc::new(|| Err("no virtual microphone in scenes".into()))
    }
    fn teardown(&self) {}
}

/// The sound of network:1, which arrived already.
struct SceneSound;

impl telescope_core::audio::SourceAudio for SceneSound {
    fn open(&self, _source_id: &str) -> Option<Result<Box<dyn telescope_core::audio::AudioFeed>, String>> {
        None
    }
    fn has(&self, source_id: &str) -> bool {
        source_id == "network:1"
    }
    fn mic_of(&self, source_id: &str) -> Option<telescope_core::audio::MicOf> {
        self.has(source_id).then_some(telescope_core::audio::MicOf::Stream)
    }
    fn key(&self, _source_id: &str) -> String {
        String::new()
    }
}

/// The audio worker of a mic that hears something: loud at first, then quieter, which leaves the peak marker above the bars.
struct SceneMicWorker {
    status: telescope_audio::worker::OnStatus,
    peaked: std::cell::Cell<bool>,
}

impl telescope_audio::plugin::MicWorker for SceneMicWorker {
    fn start(&mut self) {
        (self.status)("ok", "");
    }
    fn stop(&mut self) {}
    fn hand_over(&self, _url: &str, _open: telescope_audio::worker::Opener) {}
    fn set_gain(&self, _gain: f32) {}
    fn set_muted(&self, _on: bool) {}
    fn set_limit(&self, _on: bool) {}
    fn set_auto_level(&self, _on: bool) {}
    fn set_noise_reduction(&self, _on: bool) {}
    fn take_level(&self) -> (f32, f32, bool) {
        if self.peaked.replace(true) { (0.2, 0.08, false) } else { (0.5, 0.2, false) }
    }
}

/// A Nikon D5100 in M mode as it was probed (libgphoto2's settings, in the Nikon driver's own wording with its decimal commas), run
/// through the real mapping to the card's controls.
#[cfg(target_os = "linux")]
struct SceneRig;

#[cfg(target_os = "linux")]
impl telescope_outputs::webcam_capture::gphoto_lib::Rig for SceneRig {
    fn preview(&mut self) -> Result<Vec<u8>, String> {
        Err("no live view in scenes".into())
    }
    fn read(&mut self, name: &str) -> Option<telescope_outputs::webcam_capture::gphoto_lib::Setting> {
        use telescope_outputs::webcam_capture::gphoto_lib::{Kind, Setting};
        let choice = |value: &str, list: &[&str]| Setting { kind: Kind::Choice, readonly: false, value: value.into(), choices: list.iter().map(|s| s.to_string()).collect() };
        Some(match name {
            "autofocusdrive" => Setting { kind: Kind::Toggle, readonly: false, value: "0".into(), choices: Vec::new() },
            "manualfocusdrive" => Setting { kind: Kind::Range { min: -32767.0, max: 32767.0, step: 1.0 }, readonly: false, value: "0".into(), choices: Vec::new() },
            "f-number" => choice("f/5,6", &["f/3,5", "f/4", "f/4,5", "f/5", "f/5,6", "f/6,3", "f/7,1", "f/8", "f/9", "f/10", "f/11", "f/13", "f/14", "f/16", "f/18", "f/20", "f/22"]),
            "exposurecompensation" => choice("0", &["-5", "-4,666", "-4,333", "-4", "-3,666", "-3,333", "-3", "-2,666", "-2,333", "-2", "-1,666", "-1,333", "-1", "-0,666",
                                                    "-0,333", "0", "0,333", "0,666", "1", "1,333", "1,666", "2", "2,333", "2,666", "3", "3,333", "3,666", "4", "4,333", "4,666", "5"]),
            "whitebalance" => choice("Automatic", &["Automatic", "Daylight", "Fluorescent", "Tungsten", "Flash", "Cloudy", "Shade", "Preset"]),
            _ => return None,
        })
    }
    fn write(&mut self, _name: &str, _value: &str) -> Result<(), String> {
        Ok(())
    }
    fn restart_live_view(&mut self) {}
    fn close(&mut self) {}
}

/// The D5100's settings for the Webcam card; a set is taken and shown, as the camera would.
#[cfg(target_os = "linux")]
struct SceneDslr(Vec<telescope_outputs::webcam_controls::Control>);

#[cfg(target_os = "linux")]
impl telescope_outputs::webcam_controls::Controls for SceneDslr {
    fn list(&mut self) -> Vec<telescope_outputs::webcam_controls::Control> {
        self.0.clone()
    }
    fn set(&mut self, name: &str, value: i64) -> bool {
        if let Some(c) = self.0.iter_mut().find(|c| c.name == name && c.kind == "menu") {
            c.value = value;
        }
        true
    }
}

/// What the Photos card asks a stream's camera: a fixed answer for what it can take, and no photo ever taken.
struct SceneStills(serde_json::Value);

impl telescope_core::source::SourceStills for SceneStills {
    fn caps(&self) -> Option<serde_json::Value> {
        Some(self.0.clone())
    }
    fn busy(&self) -> bool {
        false
    }
    fn take(&self, _: &serde_json::Value, _: &str, _: Box<dyn Fn(serde_json::Value) + Send>, _: Box<dyn FnOnce(serde_json::Value) + Send>, _: Box<dyn Fn() -> bool + Send>) -> bool {
        false
    }
    fn set_on_change(&self, _: Box<dyn Fn() + Send + Sync>) {}
}

/// A phone's photo service as the Photos and Phototrap cards see it: a flagship lens, no photo ever taken.
struct ScenePhoneStills;

impl telescope_core::link::PhoneStills for ScenePhoneStills {
    fn note_state(&self, _: Option<&str>, _: &serde_json::Value) {}
    fn note_lens(&self, _: Option<&str>, _: &serde_json::Value) {}
    fn caps(&self, _: Option<&str>) -> Option<serde_json::Value> {
        Some(phone_stills())
    }
    fn busy(&self, _: Option<&str>) -> bool {
        false
    }
    fn take(&self, _: Option<&str>, _: &str, _: &PairedPhone, _: &serde_json::Value, _: &str, _: Box<dyn Fn(serde_json::Value) + Send>, _: Box<dyn FnOnce(serde_json::Value) + Send>,
            _: Box<dyn Fn() -> bool + Send>) -> bool {
        false
    }
    fn shutdown(&self) {}
}

/// What a Nikon D5100 in M mode offers the Photos card (probe/allconfig_M.txt): its ISO and shutter speed lists as the camera words them.
fn dslr_stills() -> serde_json::Value {
    let iso = ["100", "125", "160", "200", "250", "320", "400", "500", "640", "800", "1000", "1250", "1600", "2000", "2500", "3200", "4000", "5000", "6400", "8000", "10000", "12800", "25600"];
    let shutter = ["0,0002s", "0,0003s", "0,0004s", "0,0005s", "0,0006s", "0,0008s", "0,0010s", "0,0012s", "0,0015s", "0,0020s", "0,0025s", "0,0031s", "0,0040s", "0,0050s",
                   "0,0062s", "0,0080s", "0,0100s", "0,0125s", "0,0166s", "0,0200s", "0,0250s", "0,0333s", "0,0400s", "0,0500s", "0,0666s", "0,0769s", "0,1000s", "0,1250s",
                   "0,1666s", "0,2000s", "0,2500s", "0,3333s", "0,4000s", "0,5000s", "0,6250s", "0,7692s", "1,0000s", "1,3000s", "1,6000s", "2,0000s", "2,5000s", "3,0000s",
                   "4,0000s", "5,0000s", "6,0000s", "8,0000s", "10,0000s", "13,0000s", "15,0000s", "20,0000s", "25,0000s", "30,0000s"];
    // The gphoto code is Linux's: elsewhere the camera's own words stand in for the labels
    #[cfg(target_os = "linux")]
    let labels: Vec<String> = shutter.iter().map(|s| telescope_outputs::webcam_capture::gphoto_stills::shutter_label(s).unwrap()).collect();
    #[cfg(not(target_os = "linux"))]
    let labels: Vec<String> = shutter.iter().map(|s| s.to_string()).collect();
    json!({"formats": ["jpeg", "raw"], "camera": true, "burst_max": 1,
           "iso": {"values": iso, "labels": iso, "current": 6},
           "shutter": {"values": shutter.to_vec(), "labels": labels, "current": 20}})
}

/// A flagship phone's lens: every mode, shot and extra the Photos card has.
fn phone_stills() -> serde_json::Value {
    json!({"formats": ["jpeg", "heic", "ultrahdr", "raw"], "size": [4080, 3072], "max_res": [8160, 6144], "max_res_raw": true,
           "extensions": ["night", "hdr", "bokeh"], "exposure_max_ns": 30_000_000_000i64, "bracketing": true, "focus_bracketing": true,
           "noise_reduction_hq": true, "sharpening_hq": true, "hot_pixel_hq": true, "distortion": true, "burst_max": 60,
           "exposure_min_ns": 62_500, "iso_min": 50, "iso_max": 6400})
}

/// A webcam with the settings a good USB one offers, for the Webcam card.
struct SceneUsb;

impl telescope_outputs::webcam_controls::Controls for SceneUsb {
    fn list(&mut self) -> Vec<telescope_outputs::webcam_controls::Control> {
        use telescope_outputs::webcam_controls::Control;
        let mut time = Control::new("exposure_time", "int", 3, 2047, 1, 250, 250);
        time.unit = "100us".into();
        time.inactive = true;
        let mut kelvin = Control::new("white_balance", "int", 2000, 6500, 1, 4000, 4000);
        kelvin.unit = "kelvin".into();
        kelvin.inactive = true;
        let mut flicker = Control::new("anti_flicker", "menu", 0, 2, 1, 1, 1);
        flicker.menu = vec![0, 1, 2];
        vec![Control::new("exposure_auto", "bool", 0, 1, 1, 1, 1), time, Control::new("gain", "int", 0, 255, 1, 0, 0), flicker,
             Control::new("white_balance_auto", "bool", 0, 1, 1, 1, 1), kelvin, Control::new("saturation", "int", 0, 255, 1, 128, 128),
             Control::new("contrast", "int", 0, 255, 1, 128, 128), Control::new("focus_auto", "bool", 0, 1, 1, 1, 1)]
    }
    fn set(&mut self, _name: &str, _value: i64) -> bool {
        true
    }
}

#[cfg(target_os = "linux")]
fn dslr_controls() -> Box<dyn telescope_outputs::webcam_controls::Controls> {
    Box::new(SceneDslr(telescope_outputs::webcam_capture::gphoto_lib::read_controls(&mut SceneRig)))
}

/// DSLRs are Linux's for now, so a scene of one has no settings to show elsewhere.
#[cfg(not(target_os = "linux"))]
fn dslr_controls() -> Box<dyn telescope_outputs::webcam_controls::Controls> {
    Box::new(SceneUsb)
}

/// A webcam plugged in whose card a scene shows: the D5100 on a USB cable, or a webcam.
#[derive(Clone, Copy, PartialEq)]
enum Webcam {
    Dslr,
    Usb,
}

impl Webcam {
    fn key(self) -> &'static str {
        if self == Webcam::Dslr { "gphoto2-d5100" } else { "usb-brio" }
    }

    fn plugin(self) -> telescope_outputs::webcam::WebcamPlugin {
        use telescope_outputs::webcam::{System, WebcamPlugin};
        use telescope_outputs::webcams::{Device, Mode};
        let dslr = self == Webcam::Dslr;
        let device = if dslr {
            Device { key: self.key().into(), name: "Nikon DSC D5100".into(), location: "gphoto2:usb:001,004".into(), modes: Vec::new() }
        } else {
            let modes = vec![Mode::new("MJPG", 1280, 720, &[30.0, 60.0]), Mode::new("MJPG", 1920, 1080, &[30.0]), Mode::new("MJPG", 640, 480, &[30.0])];
            Device { key: self.key().into(), name: "Brio 100".into(), location: "/dev/video0".into(), modes }
        };
        let system = System { opener: Arc::new(|_, _| Err((false, "no camera in scenes".into()))), users: Arc::new(|_| String::new()), exists: Arc::new(|_| true) };
        let controls: telescope_outputs::webcam::ControlsFor = Box::new(move |_| {
            Some(if dslr { dslr_controls() } else { Box::new(SceneUsb) })
        });
        WebcamPlugin::new(Box::new(move || Ok(vec![device.clone()])), controls, system)
    }
}

/// Four presets with a few cards each, the first in use.
fn example_presets() -> Value {
    json!({"in_use": "Talking", "presets": [
        {"name": "Talking", "camera": {"exp_manual": false, "wb_manual": true, "wb_kelvin": 5500}, "stream": {"resolution": "1920 x 1080", "fps": 30},
         "transforms": {"zoom": 1.4, "flip_h": true}, "background": {"mode": "blur"}, "microphone": {"enabled": true, "gain_db": 6}},
        {"name": "Hands on the desk", "camera": {"exp_manual": false}, "transforms": {"zoom": 2.0, "rotation": "180"}},
        {"name": "Whiteboard", "camera": {"exp_manual": true, "iso": 200, "shutter_ns": 16666667}, "transforms": {"zoom": 1.0}, "colour_grading": {"on": true}},
        {"name": "Evening", "camera": {"exp_manual": false}, "colour_grading": {"on": true}}]})
}

/// What a scene changes in the plugins services() loads.
#[derive(Clone, Copy, Default)]
struct Changes {
    /// The Webcam plugin is there with this camera plugged in (and picked, by the scene).
    webcam: Option<Webcam>,
    /// RNNoise's library isn't there (translation_scenes_audio.rnnoise_problem).
    no_rnnoise: bool,
    /// Stream output is there, on a computer that can't decode H.264 (translation_scenes_camera.stream_no_pyav).
    no_h264: bool,
    /// The Stats card is there, which the window scenes leave out because its Tab stops move what they walk to.
    stats: bool,
    /// The MCP server is there, on the program's own handle (mcp_scene).
    mcp: bool,
    /// The On Air sign is there, with a web server that only pretends to listen.
    on_air: bool,
    /// The 3D and Browser camera plugins are there, with nothing that serves their pages.
    links: bool,
    /// Every plugin with a source of its own is there (Browser camera, scrcpy, Moblin), with no server, adb or cables.
    sources: bool,
    /// The virtual camera's module is loaded, for its Settings page.
    module_ready: bool,
    /// There is a graphics card that can decode.
    graphics: bool,
    /// How many addresses the computer has for the On Air page (0: two).
    addresses: usize,
    /// Shortcuts work everywhere, with nothing asked of this computer's desktop.
    hotkeys: bool,
    /// The optional cards the window scenes leave out are there too (run_card draws one of them).
    every_card: bool,
    /// The plugins no other change adds are there as well, for the list of all of them.
    all: bool,
    /// The Wait screen and Startup plugins are there, which put their cards on the Streaming page.
    streaming: bool,
    /// The virtual camera is set up and the Get set up card's check answers (site clip).
    vcam_ready: bool,
    /// Every virtual camera is set up (the Cameras window).
    four_cameras: Option<u32>,
    /// Several cameras in one picture is there.
    one_picture: bool,
    /// The virtual camera isn't there and its setup check says this (the Get set up card's Linux states).
    vcam_status: Option<fn() -> telescope_core::output::SetupStatus>,
    /// The firewall that keeps phones out (the firewall line in Add a source).
    firewall: SceneFirewall,
    /// Whether the password question for the USB link comes up and stays, or can't (Add a source's cable step).
    rule_asks: bool,
    /// How getting adb goes (the USB line in Add a source).
    download: Download,
}

/// Global shortcuts that all work as they do through the Linux desktops' portal, though nothing listens for them.
#[derive(Default)]
struct SceneHotkeys(Vec<telescope_system::hotkeys::Hotkey>);

impl telescope_system::hotkeys::HotkeyBackend for SceneHotkeys {
    fn name(&self) -> &'static str {
        "scene"
    }
    fn apply(&mut self, hotkeys: &[telescope_system::hotkeys::Hotkey]) {
        self.0 = hotkeys.to_vec();
    }
    fn status(&self, id: &str) -> Option<telescope_system::hotkeys::HotkeyStatus> {
        let hotkey = self.0.iter().find(|h| h.id == id)?;
        Some(telescope_system::hotkeys::HotkeyStatus::new(true, tr("Everywhere: {keys}").field("keys", &hotkey.keys)))
    }
    fn system_picks_keys(&self) -> bool {
        true
    }
}

/// An autostart entry that is never written.
struct SceneAutostart;

impl telescope_core::system::Autostart for SceneAutostart {
    fn enabled(&self) -> bool {
        false
    }
    fn set_enabled(&self, _on: bool, _minimized: bool) -> Result<(), String> {
        Ok(())
    }
}

/// A web that makes a certificate out of nothing and a server that never listens, for the On Air page's scenes.
struct SceneWeb {
    addresses: usize,
}

struct SceneServer(Arc<telescope_core::web::ServerStats>);

impl telescope_core::web::WebServer for SceneServer {
    fn port(&self) -> u16 {
        7482
    }
    fn stats(&self) -> Arc<telescope_core::web::ServerStats> {
        self.0.clone()
    }
    fn stop(&self) {}
}

impl telescope_core::web::Web for SceneWeb {
    fn addresses(&self) -> Vec<String> {
        if self.addresses == 0 { vec!["192.0.2.25".into(), "198.51.100.7".into()] } else { (1..=self.addresses).map(|i| format!("192.0.2.{i}")).collect() }
    }
    fn certificate(&self, _folder: &std::path::Path, _hosts: &[String]) -> Result<telescope_core::web::Certificate, String> {
        Ok(telescope_core::web::Certificate { cert: Default::default(), key: Default::default() })
    }
    fn serve(&self, _certificate: &telescope_core::web::Certificate, serve: &telescope_core::web::Serve, _handler: Arc<dyn telescope_core::web::PageHandler>) -> Result<Box<dyn telescope_core::web::WebServer>, String> {
        Ok(Box::new(SceneServer(Arc::new(telescope_core::web::ServerStats::new(7482, serve.port, false, &serve.label)))))
    }
}

fn services(link: SceneLink) -> Arc<Services> {
    services_with(link, Changes::default())
}

fn services_with(link: SceneLink, changes: Changes) -> Arc<Services> {
    HAS_LOG.store(false, std::sync::atomic::Ordering::Relaxed);
    let link: Arc<dyn Link> = Arc::new(link);
    let connection = link.clone();
    Arc::new(Services {
        tray: None,
        link,
        media: Arc::new(telescope_media::FfmpegMedia),
        outputs: match &changes.vcam_status {
            Some(status) => Arc::new(StatusOutputs(status())),
            None if changes.four_cameras.is_some() => Arc::new(FourOutputs(changes.four_cameras.unwrap_or(4))),
            None if changes.vcam_ready => Arc::new(ReadyOutputs),
            None => Arc::new(SceneOutputs),
        },
        audio: None,
        notifier: None,
        autostart: None,
        plugin_problems: Default::default(),
        plugin_admin: None,
        vision: None,
        plugins: Box::new(move || {
            let shared = telescope_link::shared::Shared::new(Arc::new(NoTunnels));
            let pictures = telescope_effects::shared::picture_reader(Arc::new(telescope_media::FfmpegMedia));
            let more_pictures = pictures.clone();
            let denoise: Box<dyn Fn() -> String + Send> = if changes.no_rnnoise {
                Box::new(|| telescope_audio::denoise::problem_text(&("missing", String::new())))
            } else {
                Box::new(String::new)
            };
            // The effects as main.rs has them; the ones that reach this computer's desktop or cameras are left out
            let stats = changes.stats.then(|| Box::new(telescope_setup::stats::StatsPlugin::new()) as Box<dyn telescope_core::plugin::Plugin>);
            let mut plugins = vec![
                Box::new(setup_plugin(changes.module_ready, changes.graphics.then_some("vaapi"))) as Box<dyn telescope_core::plugin::Plugin>,
                Box::new(telescope_setup::monitoring::MonitoringPlugin::new()),
                Box::new(telescope_outputs::spout_send::SpoutSendPlugin::new(send_backend(&changes))),
                Box::new(telescope_link::plugin::ConnectionPlugin::new(connection.clone(), shared)
                    .with_firewall(Arc::new(changes.firewall)).with_downloader(telescope_link::adb_download::AdbDownloader::new(changes.download.job()))
                    .with_outputs(Arc::new(RuleOutputs { asks: changes.rule_asks }))),
                Box::new(telescope_streams::lenslink::LensLinkPlugin::new(None).without_discovery()),
                Box::new(telescope_streams::network::NetworkStreamPlugin::new(Arc::new(telescope_media::FfmpegMedia), None)
                    // A documentation address for where an SRT or RTMP app sends to
                    .with_web(Arc::new(telescope_core::testing::FakeWeb { addresses: vec!["192.0.2.10".into()].into(), ..Default::default() }))),
                Box::new(telescope_effects::chroma_key::ChromaKeyPlugin::with_reader(pictures)),
                Box::new(telescope_effects::face_exposure::FaceExposurePlugin::new()),
                Box::new(telescope_effects::framing::FramingPlugin::new()),
                Box::new(telescope_effects::fun_pack::FunPackPlugin::new()),
                Box::new(telescope_effects::colour_grading::ColourGradingPlugin::new()),
                Box::new(telescope_effects::filters::FiltersPlugin::new()),
                Box::new(telescope_effects::transforms::TransformsPlugin::new()),
                Box::new(telescope_effects::desk::DeskPlugin::new()),
                Box::new(telescope_effects::name_tag::NameTagPlugin::new()),
                Box::new(telescope_effects::notes::NotesPlugin::new()),
                Box::new(telescope_audio::plugin::MicrophonePlugin::new(Arc::new(SceneMic), None)
                    .with_parts(Box::new(|_, _, _, status| Box::new(SceneMicWorker { status, peaked: Default::default() })), Box::new(|job| job()), denoise).with_source_audio(Arc::new(SceneSound))),
                Box::new(UpdatesPlugin::new(Arc::new(NoUpdates), "stable")),
                // No global shortcuts: the scenes stay away from this computer's desktop
                Box::new(ShortcutsPlugin::with_backend(RemoteActions::default(), Box::new(move |_| changes.hotkeys.then(|| Box::new(SceneHotkeys::default()) as Box<dyn telescope_system::hotkeys::HotkeyBackend>)))),
                Box::new(telescope_effects::photos::PhotosPlugin::new()),
                Box::new(telescope_effects::phototrap::PhototrapPlugin::new()),
                Box::new(telescope_effects::qr_reader::QrReaderPlugin::new()),
            ];
            if changes.no_h264 {
                plugins.push(Box::new(telescope_outputs::stream_output::StreamOutputPlugin::new(false)));
            }
            plugins.extend(stats);
            if changes.mcp {
                plugins.push(Box::new(telescope_system::mcp::McpPlugin::new(telescope_system::mcp::McpHandle::global())));
            }
            if changes.sources {
                let nothing = Box::new(|_, _| Err("no pages in a scene".to_string()));
                plugins.push(Box::new(telescope_link::browser::plugin::BrowserCameraPlugin::new(nothing, Vec::new)));
                plugins.push(Box::new(telescope_streams::scrcpy::ScrcpyPlugin::new(telescope_streams::scrcpy::Adb { find: || None, serve: || () }, std::env::temp_dir())));
                plugins.push(Box::new(telescope_streams::mobcam::MobcamPlugin::new(Arc::new(telescope_media::FfmpegMedia), false).without_discovery()));
            }
            if changes.every_card {
                plugins.push(Box::new(telescope_outputs::stream_output::StreamOutputPlugin::new(true)));
                plugins.push(Box::new(telescope_effects::cinema::CinemaPlugin::new()));
                plugins.push(Box::new(telescope_effects::background::BackgroundPlugin::with_reader(more_pictures)));
                plugins.push(Box::new(telescope_effects::stargazer::StargazerPlugin::new()));
            }
            if changes.streaming {
                plugins.push(Box::new(telescope_outputs::wait_screen_plugin::WaitScreenPlugin::new(Arc::new(SceneOutputs))));
                plugins.push(Box::new(telescope_system::startup::StartupPlugin::new(Arc::new(SceneAutostart))));
            }
            if changes.on_air {
                plugins.push(Box::new(telescope_effects::on_air_plugin::OnAirPlugin::new(Arc::new(SceneWeb { addresses: changes.addresses }))));
            }
            if changes.links {
                let nothing = Box::new(|_, _| Err("no pages in a scene".to_string()));
                plugins.push(Box::new(telescope_effects::stereo_plugin::StereoPlugin::new()));
                plugins.push(Box::new(telescope_link::browser::plugin::BrowserCameraPlugin::new(nothing, Vec::new)));
            }
            if changes.all {
                use telescope_outputs::webcam::{System, WebcamPlugin};
                plugins.push(Box::new(WebcamPlugin::new(Box::new(|| Ok(Vec::new())), Box::new(|_| None), System::default())));
                plugins.push(Box::new(telescope_outputs::spout::SpoutPlugin::new(Some(Arc::new(ScenePrograms)))));
                plugins.push(Box::new(telescope_effects::privacy_blur::PrivacyBlurPlugin::new()));
                plugins.push(Box::new(telescope_effects::stereo_plugin::StereoPlugin::new()));
                plugins.push(Box::new(telescope_effects::composite_plugin::CompositePlugin::new()));
                plugins.push(Box::new(telescope_setup::adjustments::AdjustmentsPlugin::new(Arc::new(telescope_media::FfmpegMedia))));
            }
            if changes.one_picture {
                plugins.push(Box::new(telescope_effects::composite_plugin::CompositePlugin::new()));
            }
            plugins.extend(changes.webcam.map(|w| Box::new(w.plugin()) as Box<dyn telescope_core::plugin::Plugin>));
            plugins
        }),
    })
}

thread_local! {
    /// The AI apps a scene has connected, kept for as long as it is drawn.
    static MCP_CLIENTS: std::cell::RefCell<Vec<telescope_system::mcp::Client>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// What the MCP scenes have an AI app do before they are drawn.
#[derive(Clone, Copy)]
enum Mcp {
    /// Switched on, nothing connected.
    Nobody,
    /// Connected and at rest.
    Connected,
    /// Connected and a moment after it looked at something.
    Reading,
    /// Connected and a moment after it changed settings (so there is something to undo).
    Changing,
    /// Connected, at rest, with its changes there to undo.
    Undoable,
    /// Read only, with a refused change among what it did.
    ReadOnly,
}

/// Runs tool calls as an AI app's connection would, on a thread of their own while the window's thread keeps processing.
fn drive(w: &std::rc::Rc<telescope_shell::window::Window>, session: u64, calls: &[(&str, Value)]) {
    let handle = telescope_system::mcp::McpHandle::global();
    for (tool, args) in calls {
        let (handle, tool, args) = (handle.clone(), tool.to_string(), args.clone());
        let asked = std::thread::spawn(move || handle.call_as(session, &tool, args));
        while !asked.is_finished() {
            w.process();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let _ = asked.join();
    }
    w.process();
}

/// The Cameras window with this many of the phones picked, as arrange_cameras leaves it.
fn cameras_window(how: u8, cameras: usize, (width, height): (f32, f32)) -> Setup {
    let mut config = main_window_config(true);
    config["plugin_configs"]["connection"]["phones"] =
        CAMERA_PHONES.map(|(id, name)| json!({"id": id, "name": name, "token": "token", "ips": [], "active_ip": null})).into();
    if cameras > 1 {
        config["cameras"] = CAMERA_PHONES[..cameras].iter().enumerate().map(|(n, (id, name))| json!({"source": id, "output": n, "name": name})).collect();
    }
    // 5 and up: only the first virtual camera is set up
    let changes = Changes { four_cameras: Some(if how > 4 { 1 } else { 4 }), links: true, ..Changes::default() };
    Setup {
        page: Page::Dialog { frame: "DialogFrame".into(), owner: "CamerasDialog".into() },
        then: Some(Box::new(move |w| telescope_shell::scenes::arrange_cameras(w, how))),
        // The third one is gone since it was picked
        ..Setup::window(Some(services_with(SceneLink { paired: if how == 2 { 2 } else { cameras.max(4) }, ..quiet() }, changes)), config, width, height)
    }
}

/// The Cameras window with cameras past the four virtual ones: eight picked, of which `running` stream and one has nothing that shows it.
fn nine_cameras(running: usize, size: (f32, f32)) -> Setup {
    let mut setup = cameras_window(0, 8, size);
    let changes = Changes { four_cameras: Some(4), links: true, one_picture: true, ..Changes::default() };
    setup.services = Some(services_with(SceneLink { paired: 9, ..quiet() }, changes));
    setup.then = Some(Box::new(move |w| telescope_shell::scenes::arrange_cameras(w, if running == 0 { 0 } else { 3 })));
    setup
}

/// One picture's editor with nine cameras in a grid.
fn nine_in_one_picture() -> Setup {
    let mut setup = picture_editor(Vec::new, (WIDTH_THREE_COL, 900.0));
    let streams: Vec<telescope_effects::composite::Stream> = CAMERA_PHONES.iter().map(|(id, name)| (id.to_string(), name.to_string(), 16.0 / 9.0)).collect();
    let layout = |name: String, tiles| telescope_effects::composite::layout_dict(&telescope_effects::composite::Layout::named(&name, tiles));
    let layouts = json!([layout(tr("Grid"), telescope_effects::composite::grid(&streams, 16.0 / 9.0)), layout(tr("Big and small"), telescope_effects::composite::big_and_small(&streams, 16.0 / 9.0))]);
    setup.config["plugin_configs"]["composite"] = json!({"on": true, "layout": layouts[0], "layouts": layouts});
    setup.config["cameras"] = CAMERA_PHONES.iter().enumerate().map(|(n, (id, name))| json!({"source": id, "output": n, "name": name})).collect();
    let changes = Changes { four_cameras: Some(4), links: true, one_picture: true, hotkeys: true, ..Changes::default() };
    setup.services = Some(services_with(SceneLink { paired: 9, ..quiet() }, changes));
    setup
}

/// The row of tiles with this many streams.
fn tile_row(count: usize, (width, height): (f32, f32)) -> Setup {
    Setup {
        page: Page::WindowTop,
        then: Some(Box::new(move |w| telescope_shell::scenes::pretend_tiles(w, &CAMERA_PHONES.map(|(_, name)| name)[..count]))),
        ..Setup::window(Some(services(quiet())), main_window_config(true), width, height)
    }
}

/// Three saved layouts of One picture, the first of them on Telescope, for these cameras in the Cameras window.
fn picture_config() -> Value {
    let phone = |n: usize| (CAMERA_PHONES[n].0, CAMERA_PHONES[n].1);
    let tile = |n: usize, x: f64, y: f64, w: f64, h: f64| json!({"source_id": phone(n).0, "name": phone(n).1, "x": x, "y": y, "w": w, "h": h, "radius": 14});
    let layouts = json!([
        {"name": tr("Big and small"), "tiles": [tile(0, 0.0, 0.0, 1.0, 1.0), tile(1, 0.71, 0.69, 0.26, 0.26)]},
        {"name": tr("Side by side"), "tiles": [tile(0, 0.02, 0.14, 0.47, 0.72), tile(1, 0.51, 0.14, 0.47, 0.72)]},
        {"name": "Desk", "tiles": [tile(1, 0.0, 0.0, 1.0, 1.0), tile(0, 0.03, 0.69, 0.26, 0.26)]},
    ]);
    json!({"on": true, "layout": layouts[0], "layouts": layouts})
}

/// cameras_window with One picture on Telescope, two cameras only in it and one on its own virtual camera.
fn picture_window(then: impl Fn(&std::rc::Rc<telescope_shell::window::Window>) + 'static, (width, height): (f32, f32)) -> Setup {
    let mut setup = cameras_window(0, 1, (width, height));
    setup.config["plugin_configs"]["composite"] = picture_config();
    setup.config["cameras"] = json!([
        {"source": CAMERA_PHONES[0].0, "output": 0, "name": CAMERA_PHONES[0].1},
        {"source": CAMERA_PHONES[1].0, "name": CAMERA_PHONES[1].1},
        {"source": CAMERA_PHONES[2].0, "output": 1, "name": CAMERA_PHONES[2].1},
    ]);
    let changes = Changes { four_cameras: Some(4), links: true, one_picture: true, hotkeys: true, ..Changes::default() };
    setup.services = Some(services_with(SceneLink { paired: 4, ..quiet() }, changes));
    setup.then = Some(Box::new(then));
    setup
}

fn cameras_with_picture(how: u8) -> Setup {
    picture_window(move |w| telescope_shell::scenes::arrange_cameras(w, how), (WIDTH_THREE_COL, 900.0))
}

fn picture_editor(did: fn() -> Vec<(&'static str, Vec<Value>)>, size: (f32, f32)) -> Setup {
    picture_window(move |w| {
        telescope_shell::scenes::edit_picture(w, "composite", &did(), Some((0.84, 0.8)));
        // The layouts' small pictures are drawn on a thread of their own
        (0..100).take_while(|_| !telescope_shell::scenes::layouts_drawn(w, "composite")).for_each(|_| wait(w, 50));
    }, size)
}

/// The window right after a shortcut that could do nothing, streaming or not.
fn refused_key(live: bool, (width, height): (f32, f32)) -> Setup {
    let said = if live { tr("This lens has no flash to use as a torch") } else { tr("Not streaming") };
    Setup {
        page: Page::WindowTop,
        then: Some(Box::new(move |w| {
            telescope_shell::scenes::hold_still(w);
            if live {
                start_stream(w, "phone:a", None);
                w.emit(telescope_core::event::Event::StreamConnected { source_id: "phone:a".into() });
                w.process();
                telescope_shell::scenes::show_live(w, "30", "7.8 Mbps");
            }
            let mut state = w.state.borrow_mut();
            telescope_shell::host::Ctx { state: &mut state, me: "shortcuts".into() }.tell(&format!("{}: {said}", tr("Torch")));
            drop(state);
            w.process();
            wait(w, 400);
        })),
        ..Setup::window(Some(services_with(quiet(), Changes::default())), main_window_config(true), width, height)
    }
}

/// The window with Presets, Sources, Lens outlines and Pop out hidden, or with everything there: while `editing` or not.
fn edit_buttons(hidden: bool, editing: bool, width: f32) -> Setup {
    let mut setup = whats_on(&["background", "framing", "microphone"], width, "", false);
    let before = setup.then.take();
    if hidden {
        setup.config["hidden_parts"] = json!(["presets", "connection.sources", "preview.lenses", "preview.pop_out"]);
    }
    setup.then = Some(Box::new(move |w| {
        if let Some(before) = before {
            before(w);
        }
        telescope_shell::scenes::show_picture(w);
        w.state.borrow_mut().load = Some(Load { percent: 45, limit: Part::Card, parts: vec![PartLoad { part: Part::Card, percent: 45 }] });
        w.process();
        if editing {
            w.edit_buttons();
        }
        wait(w, 900);
    }));
    setup
}

/// The window while `effects` are on, with the active cards' "list" or right-click "menu" open, with them "hidden" or beside more "pins", and as with several cameras or not.
fn whats_on(effects: &'static [&'static str], width: f32, open: &'static str, several: bool) -> Setup {
    let mut config = main_window_config(true);
    let settings = json!({
        "background": {"mode": "blur"}, "colour_grading": {"on": true, "temperature": 20}, "filters": {"on": true, "clarity": 30}, "fun_pack": {"effect": "vhs"},
        "framing": {"on": true}, "face_exposure": {"on": true}, "privacy_blur": {"on": true}, "cinema": {"zebras": true}, "qr_reader": {"on": true},
        "name_tag": {"on": true, "name": "Alex"}, "microphone": {"enabled": true},
    });
    let on: serde_json::Map<String, Value> = effects.iter().map(|name| (name.to_string(), settings[*name].clone())).collect();
    for (name, value) in &on {
        config["plugin_configs"][name] = value.clone();
    }
    config["plugin_configs"]["onboarding"] = json!({"streamed": true});
    config["selected_device"] = json!("phone-1");
    config["devices"] = json!({"phone-1": {"plugin_configs": on}});
    let mut names: Vec<&str> = effects.to_vec();
    names.push("photos");
    Setup {
        page: Page::WindowTop,
        every_optional: false,
        then: Some(Box::new(move |w| {
            telescope_shell::scenes::hold_still(w);
            start_stream(w, "phone-1", None);
            telescope_shell::scenes::show_live(w, "30", "7.8 Mbps");
            w.process();
            if several {
                telescope_shell::scenes::show_several_cameras(w, "Pixel 8");
            }
            wait(w, 100);
            match open {
                "list" => { let _ = w.ui.invoke("open-whats-on", &[]); }
                "hidden" => w.hide_part(telescope_core::config::ACTIVE_CARDS, true),
                "pins" => {
                    let stat = |id: &str, name: &str, icon: &str, value: &str| telescope_core::bar::BarStat::new(&format!("stats.{id}"), name, icon, value);
                    let stats = [stat("cpu", "Processor", "chip", "38%"), stat("memory", "Memory", "memory", "255 MB"), stat("temperature", "Phone temperature", "thermometer", "41.5 °C")];
                    let mut st = w.state.borrow_mut();
                    st.bar.offer("stats", &stats);
                    stats.iter().rev().for_each(|s| { st.bar.pin(&s.id, true); });
                    drop(st);
                    w.process();
                }
                "menu" => {
                    telescope_shell::scenes::on_active_cards(w, true, (width, 900.0));
                    wait(w, 400);
                    telescope_shell::scenes::on_active_cards(w, false, (width, 900.0));
                    wait(w, 1000);
                }
                _ => {}
            }
            wait(w, 400);
        })),
        ..Setup::window(Some(services_with(quiet(), Changes { every_card: true, all: true, vcam_ready: true, ..Changes::default() })), with_plugins_on(config, &names), width, 900.0)
    }
}

/// The window with the MCP server on, after an AI app (named Claude Desktop) did what state says.
fn mcp_scene(state: Mcp, page: Page, width: f32) -> Setup {
    MCP_CLIENTS.with(|c| c.borrow_mut().clear());
    let mut config = main_window_config(true);
    config["plugin_configs"]["mcp"] = json!({"access": if matches!(state, Mcp::ReadOnly) { "read_only" } else { "read_and_change" }});
    Setup {
        page,
        then: Some(Box::new(move |w| {
            let handle = telescope_system::mcp::McpHandle::global();
            if matches!(state, Mcp::Nobody) {
                return;
            }
            let Ok(client) = handle.open_client() else { return };
            let session = client.session();
            handle.name_client(session, "Claude Desktop");
            MCP_CLIENTS.with(|c| c.borrow_mut().push(client));
            w.process();
            let look = ("get", json!({"ids": ["colour_grading.contrast", "colour_grading.temperature"]}));
            let change = ("set", json!({"changes": {"colour_grading.contrast": 1.2, "colour_grading.temperature": -14, "colour_grading.vibrance": 18}}));
            match state {
                Mcp::Nobody | Mcp::Connected => {}
                Mcp::Reading => drive(w, session, &[("status", json!({})), look]),
                Mcp::Changing | Mcp::Undoable => drive(w, session, &[("status", json!({})), look, change]),
                Mcp::ReadOnly => {
                    drive(w, session, &[("status", json!({})), ("describe", json!({"plugin": "colour_grading"})), look]);
                    drive(w, session, &[("set", json!({"changes": {"colour_grading.contrast": 1.4}}))]);
                }
            }
            // The outline would fade while the picture is still being drawn
            w.keep_touches();
            if matches!(state, Mcp::Connected | Mcp::Undoable | Mcp::ReadOnly) {
                let calm = telescope_core::Event::TimerFired { owner: "mcp".into(), token: "calm".into() };
                w.state.borrow_mut().deliver_to("mcp", &calm);
                w.process();
            }
        })),
        every_optional: false,
        ..Setup::window(Some(services_with(quiet(), Changes { mcp: true, ..Changes::default() })), with_plugins_on(config, &["mcp", "colour_grading"]), width, 900.0)
    }
}

fn with_plugins_on(mut config: Value, on: &[&str]) -> Value {
    config["plugins"] = json!({"on": on});
    config
}

/// translation_scenes_window.turned_off on the wide window, started through load_plugins (loaded_window).
fn turned_off(names: &[&str]) -> Setup {
    let mut config = main_window_config(true);
    config["plugins"] = json!({"off": names});
    Setup { every_optional: false, ..Setup::window(Some(services(quiet())), config, WIDTH_THREE_COL, 900.0) }
}

/// A computer that can't hold the 1080p60 picked and gets 720p30.
fn lighter_stream(w: &std::rc::Rc<telescope_shell::window::Window>) {
    use telescope_core::Event;
    let sent = Event::CameraSizeTrimmed { source_id: "phone-1".into(), trimmed: true, width: 1280, height: 720, picked_width: 1920, picked_height: 1080, fps: 30, picked_fps: 60, slow: true, for_main: false };
    start_stream(w, "phone-1", None);
    w.emit(sent);
    let mut snapshot = example_stats();
    snapshot.app.balance.on_card = true;
    w.emit(Event::StatsUpdated { snapshot });
    wait(w, 600);
    telescope_shell::scenes::hold_still(w);
}

/// A phone on slow Wi-Fi whose H.265 encoder ran late, so it gets H.264 for a while.
fn h265_rests(w: &std::rc::Rc<telescope_shell::window::Window>) {
    use telescope_core::Event;
    start_stream(w, "phone-1", None);
    w.emit(Event::H265Rests { source_id: "phone-1".into(), why: "late".into() });
    w.emit(Event::PhonePolled { source_id: "phone-1".into(), session: 0, shown: true, state: json!({"h265_helps": true}) });
    let mut snapshot = example_stats();
    snapshot.app.balance.on_card = true;
    w.emit(Event::StatsUpdated { snapshot });
    wait(w, 600);
    telescope_shell::scenes::hold_still(w);
}

/// Several cameras in different states with the Adjusting list open: `more` has the fourth camera and all the rows there can be.
fn adjusting_cameras(w: &std::rc::Rc<telescope_shell::window::Window>, more: bool, window: (f32, f32)) {
    use telescope_core::host::RunningCamera;
    use telescope_core::Event;
    let cameras = [("phone-1", "My phone", "phone", "android", ""), ("phone-2", "Tripod", "phone", "android", ""), ("phone-3", "The phone by the front door", "phone", "android", "rose"), ("webcam:1", "HD Webcam", "video", "webcam", "")];
    let cameras = &cameras[..if more { 4 } else { 3 }];
    start_stream(w, "phone-1", None);
    w.state.borrow_mut().streams.running = cameras.iter()
        .map(|(id, name, icon, system, colour)| RunningCamera { source_id: (*id).into(), name: (*name).into(), icon: (*icon).into(), system: (*system).into(), colour: (*colour).into() }).collect();
    let mut snapshot = example_stats();
    snapshot.app.balance.on_card = !more;
    let rates = [30, 20, 24, 30];
    snapshot.sources = cameras.iter().zip(rates).map(|((id, ..), fps)| {
        let mut source = snapshot.sources[0].clone();
        (source.source_id, source.target_fps, source.now.delivered_fps) = ((*id).into(), fps, fps as f32);
        source.series.drop_totals.clear();
        source
    }).collect();
    snapshot.app.effort = telescope_core::effort::EffortSnapshot { level: 2, auto_level: 2, auto: true, heads: more, ..Default::default() };
    w.emit(Event::StatsUpdated { snapshot: snapshot.clone() });
    let says = |id: &str, state: Value| w.emit(Event::PhonePolled { source_id: id.into(), session: 1, shown: id == "phone-1", state });
    says("phone-2", json!({"bitrate": 8e6, "heat_fps": 20}));
    says("phone-3", json!({"bitrate": 8e6}));
    says("phone-3", json!({"bitrate": 2.4e6, "dynamic_fps": 24}));
    if more {
        for id in ["phone-1", "phone-2", "phone-3"] {
            w.emit(Event::CameraSizeTrimmed { source_id: id.into(), trimmed: true, width: 1280, height: 720, picked_width: 1920, picked_height: 1080, fps: 30, picked_fps: 60, slow: true, for_main: id != "phone-1" });
        }
        w.emit(Event::CameraSizeTrimmed { source_id: "webcam:1".into(), trimmed: true, width: 1920, height: 1080, picked_width: 3840, picked_height: 2160, fps: 30, picked_fps: 30, slow: false, for_main: false });
    }
    w.emit(Event::StatsUpdated { snapshot });
    wait(w, 600);
    // The narrow window's chip has only the number
    let count = if more { "10".to_string() } else { tr("Adjusting · {n}").field("n", 4) };
    assert!(telescope_shell::scenes::click(w, &count, window), "no {count} to click");
    wait(w, 600);
    telescope_shell::scenes::hold_still(w);
}

/// The main window with these cameras, the one on a slow link set to Dynamic.
fn adjusting(more: bool, width: f32, height: f32) -> Setup {
    let mut config = main_window_config(true);
    let phone = |id: &str, name: &str| json!({"id": id, "name": name, "token": "token", "ips": [], "active_ip": null});
    config["plugin_configs"]["connection"]["phones"] = json!([phone("phone-1", "My phone"), phone("phone-2", "Tripod"), phone("phone-3", "The phone by the front door")]);
    config["plugin_configs"]["connection"]["source_colours"] = json!({"phone-3": "rose"});
    config["devices"]["phone-3"] = json!({"plugin_configs": {"stream_output": {"bitrate_mbps": -1}}});
    Setup {
        then: Some(Box::new(move |w| adjusting_cameras(w, more, (width, height)))),
        // At the small window's own height, where the list has to scroll
        page: if more { Page::WindowTop } else { Page::Window },
        ..Setup::window(Some(services_with(quiet(), Changes { all: true, ..Changes::default() })), config, width, height)
    }
}

/// What a stream that dropped a few frames over a Wi-Fi link looks like to the Stats card.
fn example_stats() -> telescope_core::stats::Snapshot {
    use telescope_core::stats::{DropReason, Hub};
    let hub = Hub::new();
    hub.want("scene", true);
    let now = telescope_core::time::monotonic_ns();
    hub.snapshot_at(now, Some(0), Some(0));
    let stats = hub.register("phone-1", 0);
    stats.set_link("https://192.168.1.20:8443/v1/video.udp", false);
    stats.set_target_fps(30);
    // A minute of a stream that was steady, stumbled from 40 s in
    let mut last = None;
    for second in 1..=60u64 {
        let rough = (40..=58).contains(&second);
        stats.received(if rough { 17 } else { 29 + second % 2 }, if rough { 300_000 } else { 560_000 });
        stats.decoded(if rough { 16 } else { 29 });
        for _ in 0..if rough { 15 } else { 29 } {
            stats.delivered();
        }
        if rough {
            stats.repeated();
            stats.dropped(DropReason::LostOnLink, 2);
            stats.dropped(DropReason::WaitingForKeyframe, 1);
        }
        stats.steps().timer("colour").add(2_000_000);
        stats.steps().timer("privacy_blur").add(7_000_000);
        hub.hooks().timer("monitoring").add(400_000);
        let cpu = 380_000_000 * second + if rough { 250_000_000 } else { 0 };
        last = Some(hub.snapshot_at(now + second * 1_000_000_000, Some(cpu), Some((240 + second / 4) << 20)));
    }
    last.expect("a snapshot")
}

/// Never checks: the scenes show the card before its first check.
struct NoUpdates;

impl Backend for NoUpdates {
    fn fetch(&self, _channel: &str) -> Result<Option<Manifest>, String> {
        Ok(None)
    }
    fn install(&self, _m: &Manifest, _a: &Asset, _p: telescope_system::updates_plugin::Progress, _c: &dyn Fn() -> bool, _s: &dyn Fn() -> bool) -> Result<(i64, InstallResult), String> {
        Err(String::new())
    }
    fn blocker(&self) -> Option<String> {
        None
    }
    fn is_newer(&self, _m: Option<&Manifest>) -> bool {
        false
    }
    fn was_rolled_back(&self, _m: Option<&Manifest>) -> bool {
        false
    }
    fn forget_rolled_back(&self) {}
    fn relaunch(&self, _argv: &[String]) -> std::io::Result<()> {
        Ok(())
    }
    fn open_url(&self, _url: &str) {}
    fn threaded(&self) -> bool {
        false
    }
}

fn quiet() -> SceneLink {
    SceneLink { answer: None, adb: true, network: true, pairs: false, stills: false, cable: &[], found: None, aoa: None, paired: 0 }
}

fn res(status: PhoneStatus, route: Option<&str>, note: Option<UsbNote>) -> Resolution {
    let route = match route {
        Some("wifi") => Some(RouteSpec::Network { address: WIFI_IP.into() }),
        Some("usb") => Some(RouteSpec::Usb { serial: USB_SERIAL.into() }),
        _ => None,
    };
    Resolution { route, usb_note: note, ..Resolution::new(status) }
}

/// translation_scenes_connection.card_states: id, the check's answer, the route setting, adb there, as on Windows.
fn card_states() -> Vec<(&'static str, Resolution, &'static str, bool, bool)> {
    use PhoneStatus::*;
    use UsbNote::*;
    vec![
        ("ready", res(Ready, Some("wifi"), Some(NoCable)), "auto", true, false),
        ("ready-usb", res(Ready, Some("usb"), None), "auto", true, false),
        ("cable-unauthorized", res(Ready, Some("wifi"), Some(Unauthorized)), "auto", true, false),
        ("cable-other-phone", res(Ready, Some("wifi"), Some(OtherPhone)), "auto", true, false),
        ("cable-app-closed", res(Ready, Some("wifi"), Some(AppClosed)), "auto", true, false),
        ("unreachable", res(Unreachable, None, None), "auto", true, false),
        ("not-paired", res(NotPaired, None, None), "auto", true, false),
        ("not-paired-old", Resolution { before_tls: true, ..res(NotPaired, None, None) }, "auto", true, false),
        ("local-only", res(LocalOnly, None, None), "auto", true, false),
        ("local-only-windows", res(LocalOnly, None, None), "auto", false, true),
        ("usb-unknown", res(UsbNeedsAttention, None, None), "usb", true, false),
        ("usb-no-adb", res(UsbNeedsAttention, None, Some(NoAdb)), "usb", false, false),
        ("usb-no-adb-windows", res(UsbNeedsAttention, None, Some(NoAdb)), "usb", false, true),
        ("usb-no-cable", res(UsbNeedsAttention, None, Some(NoCable)), "usb", true, false),
        ("usb-unauthorized", res(UsbNeedsAttention, None, Some(Unauthorized)), "usb", true, false),
        ("usb-other-phone", res(UsbNeedsAttention, None, Some(OtherPhone)), "usb", true, false),
        ("usb-app-closed", res(UsbNeedsAttention, None, Some(AppClosed)), "usb", true, false),
        ("phone-outdated", res(PhoneOutdated, Some("wifi"), None), "auto", true, false),
        ("phone-outdated-usb", res(PhoneOutdated, Some("usb"), None), "auto", true, false),
        ("desktop-outdated", res(DesktopOutdated, Some("wifi"), None), "auto", true, false),
    ]
}

fn with_route(mut config: Value, route: &str) -> Value {
    config["plugin_configs"]["connection"]["route"] = json!(route);
    config
}

/// The Add a source dialog as translation_scenes.add_phone and pairing_dialog show it: (id, adb, on a network).
const ADD_PHONE: &[(&str, bool, bool)] = &[("dialog-add-phone", false, true), ("dialog-add-phone-usb", true, true),
                                            ("dialog-add-phone-no-network", true, false)];

/// The window with nothing paired on a computer called Studio PC, and the Add a source dialog open.
fn add_phone(adb: bool, network: bool) -> Setup {
    add_phone_pairing(adb, network, false)
}

/// Runs the event loop for a while, for what plugins do on timers (Add a source polls for a pairing every 250 ms). Only the timers' clock goes
/// on where every thread sleeps past the end.
fn wait(w: &std::rc::Rc<telescope_shell::window::Window>, ms: u64) {
    const STEP: std::time::Duration = std::time::Duration::from_millis(10);
    let mut left = std::time::Duration::from_millis(ms);
    while !left.is_zero() {
        let start = std::time::Instant::now();
        telescope_shell::offscreen::pump();
        w.process();
        let skipped = if telescope_shell::offscreen::all_asleep(left) {
            telescope_shell::offscreen::skip(STEP);
            STEP
        } else {
            std::thread::sleep(STEP);
            std::time::Duration::ZERO
        };
        left = left.saturating_sub(start.elapsed() + skipped);
    }
}

fn phone_link(adb: bool, network: bool, pairs: bool) -> SceneLink {
    SceneLink { answer: Some(Resolution::new(PhoneStatus::Unreachable)), adb, network, pairs, stills: false, cable: &[], found: None, aoa: None, paired: 0 }
}

fn add_phone_pairing(adb: bool, network: bool, pairs: bool) -> Setup {
    // The very first phone closes the dialog, so one that pairs here is the second
    let mut config = main_window_config(pairs);
    config["plugin_configs"]["connection"]["computer_id"] = json!("computer-id");
    config["plugin_configs"]["connection"]["computer_name"] = json!("Studio PC");
    let link = phone_link(adb, network, pairs);
    Setup {
        page: Page::Dialog { frame: "DialogFrame".into(), owner: "ConnectionCard".into() },
        then: Some(Box::new(move |w| {
            w.call_ui("connection", "card", "add-source");
            w.call_ui_with("connection", "card", "add-kind-picked", &[json!("phone")]);
            if pairs {
                wait(w, 600);
            }
        })),
        ..Setup::window(Some(services(link)), config, WIDTH_THREE_COL, 900.0)
    }
}

/// The smallest the main window goes (doc.rs's least-width and least-height).
const SMALLEST: (f32, f32) = (560.0, 520.0);

/// One state of Add a source's phone step: what is in the way and what was clicked.
#[derive(Clone, Copy, Default)]
struct PhoneStep {
    id: &'static str,
    windows: bool,
    adb: bool,
    firewall: SceneFirewall,
    /// Allow was clicked.
    allow: bool,
    /// How often the USB line's button was clicked (get adb, then agree).
    usb_clicks: u32,
    download: Download,
    cable: &'static [(&'static str, &'static str)],
    /// The phone clicked to pair over the cable.
    picked: Option<&'static str>,
    /// The computer has the direct cable link (Linux).
    cable_link: bool,
}

const PHONE_STEPS: &[PhoneStep] = &{
    const LINUX: PhoneStep = PhoneStep { id: "", windows: false, adb: true, firewall: SceneFirewall::Nothing, allow: false, usb_clicks: 0,
                                         download: Download::Fails, cable: &[], picked: None, cable_link: false };
    const WINDOWS: PhoneStep = PhoneStep { windows: true, adb: false, ..LINUX };
    const BLOCKED: SceneFirewall = SceneFirewall::Windows(None);
    [
        PhoneStep { id: "pair-ready", ..LINUX },
        PhoneStep { id: "pair-ready-cable", cable_link: true, ..LINUX },
        PhoneStep { id: "pair-firewall", firewall: BLOCKED, adb: true, ..WINDOWS },
        PhoneStep { id: "pair-firewall-no-adb", firewall: BLOCKED, ..WINDOWS },
        PhoneStep { id: "pair-firewall-asking", firewall: BLOCKED, allow: true, ..WINDOWS },
        PhoneStep { id: "pair-firewall-refused", firewall: SceneFirewall::Windows(Some(2)), allow: true, ..WINDOWS },
        PhoneStep { id: "pair-firewall-failed", firewall: SceneFirewall::Windows(Some(1)), allow: true, ..WINDOWS },
        PhoneStep { id: "pair-firewall-licence", firewall: BLOCKED, usb_clicks: 1, ..WINDOWS },
        PhoneStep { id: "pair-ufw", firewall: SceneFirewall::Ufw, ..LINUX },
        PhoneStep { id: "pair-firewalld", firewall: SceneFirewall::Firewalld, ..LINUX },
        PhoneStep { id: "pair-firewalld-no-adb", firewall: SceneFirewall::Firewalld, adb: false, ..LINUX },
        PhoneStep { id: "pair-no-adb", ..WINDOWS },
        PhoneStep { id: "pair-adb-licence", usb_clicks: 1, ..WINDOWS },
        PhoneStep { id: "pair-adb-downloading", usb_clicks: 2, download: Download::Runs, ..WINDOWS },
        PhoneStep { id: "pair-adb-failed", usb_clicks: 2, ..WINDOWS },
        PhoneStep { id: "pair-usb-phone", cable: &[("device", "Pixel 8")], ..LINUX },
        PhoneStep { id: "pair-usb-phones", cable: &[("device", "Pixel 8"), ("device", "Galaxy S24 Ultra")], picked: Some("R5CT123ABC0"), ..LINUX },
        PhoneStep { id: "pair-usb-not-allowed", cable: &[("unauthorized", "")], ..LINUX },
    ]
};

fn phone_step(step: PhoneStep, small: bool) -> Setup {
    let mut setup = add_phone(step.adb, true);
    let link = SceneLink { cable: step.cable, aoa: step.cable_link.then_some(CableScene::NoPhones), ..phone_link(step.adb, true, false) };
    setup.services = Some(services_with(link, Changes { firewall: step.firewall, download: step.download, ..Changes::default() }));
    if small {
        (setup.page, setup.width, setup.height) = (Page::WindowTop, SMALLEST.0, SMALLEST.1);
    }
    setup.then = Some(Box::new(move |w| {
        telescope_link::platform::set_windows(Some(step.windows));
        w.call_ui("connection", "card", "add-source");
        w.call_ui_with("connection", "card", "add-kind-picked", &[json!("phone")]);
        wait(w, 200);
        if step.firewall == SceneFirewall::Ufw {
            // It's named only once pairing is slow
            telescope_shell::offscreen::skip(std::time::Duration::from_secs(16));
            wait(w, 200);
        }
        if step.allow {
            w.call_ui("connection", "card", "firewall-clicked");
            wait(w, 200);
        }
        for _ in 0..step.usb_clicks {
            w.call_ui("connection", "card", "usb-action-clicked");
            wait(w, 200);
        }
        if let Some(serial) = step.picked {
            w.call_ui_with("connection", "card", "pick", &[json!(serial)]);
            wait(w, 200);
        }
        telescope_link::platform::set_windows(None);
    }));
    setup
}

/// Add a source on its cable step.
fn cable_step(scene: CableScene, small: bool) -> Setup {
    // The very first phone closes the dialog, so the one that pairs here is the second
    let mut setup = add_phone_pairing(false, true, scene == CableScene::Done);
    if scene == CableScene::Done {
        setup.config["plugin_configs"]["connection"]["phones"][0]["id"] = json!("phone-2");
        setup.config["plugin_configs"]["connection"]["selected_phone"] = json!("phone-2");
    }
    let link = SceneLink { aoa: Some(scene), ..phone_link(false, true, false) };
    setup.services = Some(services_with(link, Changes { rule_asks: scene == CableScene::SetUpAsking, ..Changes::default() }));
    if small {
        (setup.page, setup.width, setup.height) = (Page::WindowTop, SMALLEST.0, SMALLEST.1);
    }
    setup.then = Some(Box::new(move |w| {
        use CableScene::*;
        w.call_ui("connection", "card", "add-source");
        w.call_ui_with("connection", "card", "add-kind-picked", &[json!(telescope_link::cable_pair::KIND)]);
        wait(w, 300);
        match scene {
            SetUpAsking | SetUpFailed => w.call_ui("connection", "card", "usb-action-clicked"),
            SetUp | NoPhones | Pick => true,
            _ => w.call_ui_with("connection", "card", "pick", &[json!(format!("{USB_SERIAL}0"))]),
        };
        wait(w, 300);
        if matches!(scene, Accept | Done) {
            w.call_ui("connection", "card", "add-confirm");
        }
        if scene == OpeningSlow {
            wait(w, 11_000);
        }
        wait(w, 600);
    }));
    setup
}

/// Pairing a phone found on the network from the Sources tab: its code up, or the phone not taking the request.
fn found_phone(name: &'static str, small: bool) -> Setup {
    let mut setup = add_phone(true, true);
    setup.services = Some(services(SceneLink { found: Some(name), ..phone_link(true, true, false) }));
    setup.page = Page::SettingsDialog { tab: "sources".into(), call: ("connection".into(), "sources".into(), "add-source".into()),
                                        then: vec![("add-found".into(), vec![json!("phone-found:found")])], frame: String::new() };
    (setup.width, setup.height) = if small { (720.0, 480.0) } else { SETTINGS_SIZE };
    // The Sources tab looks for phones now and then
    setup.then = Some(Box::new(move |w| {
        telescope_shell::offscreen::skip(std::time::Duration::from_secs(6));
        wait(w, 300);
    }));
    setup
}

/// Add a source on its first screen, or on one system's list ("android"), with every source plugin on and on Linux, where a phone can be
/// added with nothing but its cable. appearance is what Settings saves for it.
fn add_source(system: &'static str, appearance: Value, small: bool) -> Setup {
    add_source_with(system, appearance, small, None)
}

/// Add a source with a phone (the name) found on the network, and when `system` is "phone", open on the Telescope app step.
fn add_source_with(system: &'static str, appearance: Value, small: bool, found: Option<&'static str>) -> Setup {
    let mut setup = add_phone(false, true);
    let link = SceneLink { aoa: Some(CableScene::Pick), found, ..phone_link(false, true, false) };
    setup.services = Some(services_with(link, Changes { sources: true, ..Changes::default() }));
    setup.config["plugin_configs"]["setup"] = appearance;
    if small {
        (setup.page, setup.width, setup.height) = (Page::WindowTop, SMALLEST.0, SMALLEST.1);
    }
    setup.then = Some(Box::new(move |w| {
        if found.is_some() {
            // The phones are looked for now and then
            telescope_shell::offscreen::skip(std::time::Duration::from_secs(6));
            wait(w, 300);
        }
        w.call_ui("connection", "card", "add-source");
        if system == "phone" {
            w.call_ui_with("connection", "card", "add-kind-picked", &[json!("phone")]);
        } else if !system.is_empty() {
            w.call_ui_with("connection", "card", "add-kind-picked", &[json!(format!("system:{system}"))]);
        }
        wait(w, 200);
    }));
    setup
}

/// Both steps of Add a source in every look, in higher contrast, at the largest text and in the smallest window.
fn add_source_scenes(scenes: &mut Vec<Scene>) {
    for (page, system) in [("first", ""), ("android", "android"), ("ios", "ios")] {
        for look in ["dark", "classic", "oled", "light"] {
            scenes.push(Scene::new(format!("add-source-{page}-{look}"), move || add_source(system, json!({"look": look}), false)));
            scenes.push(Scene::new(format!("add-source-{page}-{look}-contrast"), move || add_source(system, json!({"look": look, "appearance": {"contrast": true}}), false)));
        }
        scenes.push(Scene::new(format!("add-source-{page}-large"), move || add_source(system, json!({"appearance": {"text": "large"}}), false)));
        scenes.push(Scene::new(format!("add-source-{page}-small"), move || add_source(system, json!({}), true)));
    }
    // The Telescope app step, with a phone found on the network above the code
    for look in ["dark", "classic", "oled", "light"] {
        scenes.push(Scene::new(format!("add-source-phone-found-{look}"), move || add_source_with("phone", json!({"look": look}), false, Some("Pixel 8"))));
    }
}

/// translation_scenes.adb_licence: on Windows without adb, Get adb from Google pressed. Here the question is in Add a source.
fn adb_licence() -> Setup {
    let link = SceneLink { answer: Some(Resolution::new(PhoneStatus::Unreachable)), adb: false, network: true, pairs: false, stills: false, cable: &[], found: None, aoa: None, paired: 0 };
    let mut setup = add_phone(false, true);
    setup.services = Some(services(link));
    setup.then = Some(Box::new(|w| {
        telescope_link::platform::set_windows(Some(true));
        w.call_ui("connection", "card", "add-source");
        w.call_ui_with("connection", "card", "add-kind-picked", &[json!("phone")]);
        w.call_ui("connection", "card", "usb-action-clicked");
        telescope_link::platform::set_windows(None);
    }));
    setup
}

/// The window with the mic on, as translation_scenes_audio.main_with_mic has it.
fn mic_config() -> Value {
    let mut config = main_window_config(true);
    config["selected_device"] = json!("phone-1");
    config["devices"] = json!({"phone-1": {"plugin_configs": {"microphone": {"enabled": true}}}});
    config
}

/// settings_window._SIZE.
const SETTINGS_SIZE: (f32, f32) = (940.0, 680.0);

/// translation_scenes.SETTINGS_PAGES.
const SETTINGS_PAGES: &[&str] = &["general", "streaming", "video", "audio", "devices", "shortcuts", "on_air", "plugins", "about"];

/// The window with the Get set up card in a state of its own: status is the virtual camera's when it isn't there, streamed has
/// the first stream done and only Pick Telescope in your app left.
fn checklist(status: Option<fn() -> telescope_core::output::SetupStatus>, streamed: bool) -> Setup {
    let mut config = main_window_config(streamed);
    if streamed {
        config["plugin_configs"]["onboarding"] = json!({"streamed": true, "picked": false});
    }
    let changes = Changes { vcam_ready: status.is_none(), vcam_status: status, ..Changes::default() };
    Setup {
        then: Some(Box::new(|w| wait(w, 400))),
        ..Setup::window(Some(services_with(quiet(), changes)), config, WIDTH_THREE_COL, 900.0)
    }
}

/// The Get set up card with the code a phone scans to connect.
fn connecting(found: Option<&'static str>, firewall: SceneFirewall) -> Setup {
    let changes = Changes { vcam_ready: true, firewall, ..Changes::default() };
    let mut config = main_window_config(false);
    config["plugin_configs"]["connection"]["computer_id"] = json!("computer-id");
    config["plugin_configs"]["connection"]["computer_name"] = json!("Studio PC");
    Setup {
        then: Some(Box::new(|w| wait(w, 2600))),
        ..Setup::window(Some(services_with(SceneLink { found, ..phone_link(false, true, false) }, changes)), config, WIDTH_THREE_COL, 900.0)
    }
}

/// A phone connected and nothing streamed yet: the step points at Start streaming, which glows.
fn first_start(width: f32) -> Setup {
    let changes = Changes { vcam_ready: true, ..Changes::default() };
    Setup {
        then: Some(Box::new(|w| {
            // The glow as it stands once its breaths are over
            telescope_shell::motion::set(&w.ui, telescope_shell::motion::Motion::Reduced);
            wait(w, 400);
        })),
        ..Setup::window(Some(services_with(phone_link(false, true, false), changes)), main_window_config(true), width, 900.0)
    }
}

/// The load with these parts, the fullest first.
fn show_load(w: &std::rc::Rc<telescope_shell::window::Window>, parts: &[(Part, u32)]) {
    let parts: Vec<PartLoad> = parts.iter().map(|&(part, percent)| PartLoad { part, percent }).collect();
    let mut snapshot = telescope_core::stats::Snapshot::default();
    snapshot.app.load = Some(Load { percent: parts[0].percent, limit: parts[0].part, parts });
    w.emit(telescope_core::event::Event::StatsUpdated { snapshot });
    w.process();
}

/// The status bar of a stream with these parts of the load, or the tooltip of its readout.
fn load_bar(parts: &'static [(Part, u32)], tip: bool) -> Setup {
    let (width, height) = (1300.0, 760.0);
    Setup {
        page: if tip { Page::ControlTip { label: "Load".into(), from: (200.0, 136.0), size: (420.0, 156.0) } } else { Page::WindowTop },
        then: Some(Box::new(move |w| {
            telescope_shell::scenes::hold_still(w);
            start_stream(w, "phone:a", None);
            w.emit(telescope_core::event::Event::StreamConnected { source_id: "phone:a".into() });
            w.process();
            telescope_shell::scenes::show_live(w, "30", "7.8 Mbps");
            show_load(w, parts);
            wait(w, 400);
        })),
        ..Setup::window(Some(services_with(quiet(), Changes::default())), main_window_config(true), width, height)
    }
}

/// The same scene in another look.
fn with_look(mut setup: Setup, look: &str) -> Setup {
    setup.config["plugin_configs"]["setup"] = json!({"look": look});
    setup
}

/// Pictures of someone's own for the picture window, the newest first; the second one's file is gone. The other window's pictures fill it up.
fn own_tiles(count: usize, wait_screen: bool) -> Vec<Value> {
    let media = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site/media");
    let files = ["pictures/lens-23.webp", "holiday.jpg", "lost/still.webp", "pictures/lens-85.webp", "desk-poster.webp", "pictures/lens-15.webp", "chroma-poster.webp"];
    let tile = |id: String, name: String, missing: bool| json!({"id": id, "name": name, "detail": "", "own": true, "missing": missing});
    let own = files.iter().map(|f| media.join(f)).map(|p| tile(format!("file:{}", p.display()), p.file_name().unwrap_or_default().to_string_lossy().into(), !p.exists()));
    let more: Vec<String> = if wait_screen { telescope_core::start::rooms::ROOMS.iter().map(|r| format!("room:{}", r.id)).collect() } else {
        telescope_core::start::wait::SCREENS.iter().take(8).map(|s| format!("wait:{}", s.id)).collect()
    };
    own.chain(more.into_iter().enumerate().map(|(i, id)| tile(id, format!("picture-{}.png", i + 1), false))).take(count).collect()
}

/// The window that picks the wait screen and Background's picture, with 2 and 15 own pictures, wide and small, dark and light.
fn picture_scenes(scenes: &mut Vec<Scene>) {
    let mut add = |kind: &str, own: usize, size: (f32, f32), words: &'static str, hover: &'static str| for look in ["dark", "light"] {
        let wait_screen = kind.starts_with("wait");
        scenes.push(Scene::new(format!("pictures-{kind}-{look}"), move || pictures_window(wait_screen, own, size, look, words, hover)));
    };
    let small = (560.0, 640.0);
    for (kind, own, size) in [("wait-2", 2, SETTINGS_SIZE), ("wait-15", 15, SETTINGS_SIZE), ("wait-2-small", 2, small), ("wait-15-small", 15, small),
        ("background-2", 2, SETTINGS_SIZE), ("background-15", 15, SETTINGS_SIZE), ("background-2-small", 2, small), ("background-15-small", 15, small)] {
        add(kind, own, size, "", "");
    }
    add("wait-words", 2, SETTINGS_SIZE, "Back in 5 minutes", "");
    add("wait-tile", 2, SETTINGS_SIZE, "", "Camp");
    add("wait-full", 15, SETTINGS_SIZE, "", "Open picture");
}

fn pictures_window(wait_screen: bool, own: usize, (width, height): (f32, f32), look: &str, words: &'static str, hover: &str) -> Setup {
    let mut tiles = own_tiles(own, wait_screen);
    let kept = tiles[own.min(4) - 1]["id"].clone();
    tiles.extend(if wait_screen { telescope_outputs::wait_screen_plugin::our_tiles() } else { telescope_effects::background::our_tiles() });
    let picked = if own > 3 { kept } else { json!(if wait_screen { "wait:camp" } else { "room:garden" }) };
    let props = json!({"pictures": tiles, "pictures-picked": picked, "pictures-own": own});
    let services = services_with(quiet(), Changes { streaming: wait_screen, every_card: !wait_screen, ..Changes::default() });
    let config = if wait_screen { main_window_config(true) } else { with_plugins_on(main_window_config(true), &["background"]) };
    let mut setup = with_look(Setup { every_optional: wait_screen, ..Setup::window(Some(services), config, width, height) }, look);
    if wait_screen {
        setup.page = Page::SettingsPress { tab: "streaming".into(), press: vec!["Choose image".into()], hover: hover.to_string() };
        setup.then = Some(Box::new(move |w| {
            telescope_shell::settings::open(w, "streaming");
            let Some(settings) = telescope_shell::settings::current() else { return };
            let mut props = props.clone();
            props["words"] = json!(words);
            settings.set_props("wait_screen", "wait-screen", &props);
        }));
    } else {
        setup.page = Page::WindowTop;
        setup.then = Some(Box::new(move |w| {
            for (k, v) in props.as_object().into_iter().flatten() {
                w.set_card_property("background", "card", k, v);
            }
            w.set_card_property("background", "card", "mode", &json!(2));
            telescope_shell::scenes::open_popups(w, width, height);
            if let Err(e) = telescope_shell::scenes::press_named(&w.ui, "Choose picture", false) { eprintln!("{e}"); }
            telescope_shell::scenes::point_away(&w.ui);
            telescope_shell::scenes::open_popups(w, width, height);
        }));
    }
    setup
}

/// Every scene this app can draw so far.
pub fn all() -> Vec<Scene> {
    crate::pictures::install(false);
    let mut scenes = vec![
        Scene::new("main-empty", || Setup::window(Some(services(quiet())), main_window_config(false), WIDTH_THREE_COL, 900.0)),
        // The Get set up card's Linux states: no module with its install command, one Secure Boot refuses, and only picking an app left
        Scene::new("checklist-install", || checklist(Some(|| telescope_core::output::SetupStatus {
            install_command: "sudo apt install v4l2loopback-dkms".into(), ..Default::default()
        }), false)),
        Scene::new("checklist-secure-boot", || checklist(Some(|| telescope_core::output::SetupStatus {
            installed: true, secure_boot: "not_enrolled".into(), enrol_command: "sudo mokutil --import /var/lib/dkms/mok.pub".into(), ..Default::default()
        }), false)),
        Scene::new("checklist-secure-boot-light", || with_look(checklist(Some(|| telescope_core::output::SetupStatus {
            installed: true, secure_boot: "not_enrolled".into(), enrol_command: "sudo mokutil --import /var/lib/dkms/mok.pub".into(), ..Default::default()
        }), false), "light")),
        Scene::new("checklist-install-light", || with_look(checklist(Some(|| telescope_core::output::SetupStatus {
            install_command: "sudo apt install v4l2loopback-dkms".into(), ..Default::default()
        }), false), "light")),
        Scene::new("checklist-pick-app", || checklist(None, true)),
        // A first start with the code to scan: alone, with the phone found nearby and with a firewall in the way
        Scene::new("checklist-connect", || connecting(None, SceneFirewall::Nothing)),
        Scene::new("checklist-connect-light", || with_look(connecting(None, SceneFirewall::Nothing), "light")),
        Scene::new("checklist-start", || first_start(WIDTH_THREE_COL)),
        Scene::new("checklist-start-light", || with_look(first_start(WIDTH_THREE_COL), "light")),
        Scene::new("checklist-start-oled", || with_look(first_start(WIDTH_THREE_COL), "oled")),
        Scene::new("checklist-start-narrow", || first_start(620.0)),
        Scene::new("checklist-connect-nearby", || connecting(Some("Pixel 8"), SceneFirewall::Nothing)),
        Scene::new("checklist-connect-firewall", || connecting(None, SceneFirewall::Firewalld)),
        Scene::new("checklist-secure-boot-narrow", || Setup { width: SMALLEST.0, ..checklist(Some(|| telescope_core::output::SetupStatus {
            installed: true, secure_boot: "not_enrolled".into(), enrol_command: "sudo mokutil --import /var/lib/dkms/mok.pub".into(), ..Default::default()
        }), false) }),
        Scene::new("main-wide", || Setup::window(Some(services(quiet())), main_window_config(true), WIDTH_THREE_COL, 900.0)),
        Scene::new("main-medium", || Setup::window(Some(services(quiet())), main_window_config(true), WIDTH_TWO_COL, 900.0)),
        Scene::new("main-narrow", || Setup::window(Some(services(quiet())), main_window_config(true), 560.0, 900.0)),
        // The active cards in the status bar: with names, the list with several cameras, the menu that hides them, the bar without them and with more stats, and what is left in a narrow window
        Scene::new("main-whats-on", || whats_on(&["background", "framing", "microphone"], 1380.0, "", false)),
        Scene::new("main-whats-on-menu", || whats_on(&["background", "framing", "microphone"], 1380.0, "menu", false)),
        Scene::new("main-whats-on-pins", || whats_on(&["background", "framing", "microphone"], 1100.0, "pins", false)),
        Scene::new("main-whats-on-hidden", || whats_on(&["background", "framing", "microphone"], 1380.0, "hidden", false)),
        Scene::new("main-whats-on-list", || whats_on(&["background", "framing", "name_tag", "microphone", "privacy_blur"], 1380.0, "list", true)),
        Scene::new("main-whats-on-narrow", || whats_on(&["background", "colour_grading", "filters", "fun_pack", "framing", "face_exposure", "privacy_blur", "cinema", "qr_reader", "name_tag", "microphone"], 760.0, "", false)),
        Scene::new("main-edit-buttons", || edit_buttons(true, true, 1380.0)),
        Scene::new("main-edit-buttons-narrow", || edit_buttons(true, true, 760.0)),
        Scene::new("main-edit-buttons-done", || edit_buttons(true, false, 1380.0)),
        Scene::new("main-edit-buttons-before", || edit_buttons(false, false, 1380.0)),
        Scene::new("main-edit-buttons-done-narrow", || edit_buttons(true, false, 760.0)),
        Scene::new("main-edit-buttons-large", || {
            let mut setup = edit_buttons(true, true, 620.0);
            setup.config["plugin_configs"]["setup"] = json!({"appearance": {"text": "large"}});
            setup
        }),
        Scene::new("main-edit-buttons-light", || with_look(edit_buttons(true, true, 1380.0), "light")),
        Scene::new("main-edit-buttons-classic", || with_look(edit_buttons(true, true, 1380.0), "classic")),
        Scene::new("main-edit-buttons-oled", || with_look(edit_buttons(true, true, 1380.0), "oled")),
        // translation_scenes_window.banner_plugins_off*: built-ins switched off in Plugins
        Scene::new("banner-plugins-off", || turned_off(&["monitoring"])),
        Scene::new("banner-plugins-off-two", || turned_off(&["monitoring", "transforms"])),
        Scene::new("banner-plugins-off-several", || turned_off(&["monitoring", "transforms", "presets"])),
        // A paired phone on the cable, before the USB link is set up (Linux)
        Scene::new("banner-usb-link", || {
            let mut config = main_window_config(true);
            config["plugin_configs"]["onboarding"] = json!({"streamed": true, "picked": true});
            let link = SceneLink { answer: Some(res(PhoneStatus::Ready, Some("usb"), None)), ..phone_link(true, true, false) };
            Setup {
                then: Some(Box::new(|w| {
                    wait(w, 400);
                    w.emit(telescope_core::event::Event::UsbLinkPhone { plugged: true });
                    wait(w, 600);
                    telescope_shell::scenes::hold_still(w);
                })),
                ..Setup::window(Some(services_with(link, Changes { vcam_ready: true, ..Changes::default() })), config, WIDTH_THREE_COL, 900.0)
            }
        }),
        // The command banner a start without pkexec shows, with the whole command in view
        Scene::new("banner-command", || Setup {
            then: Some(Box::new(|w| {
                telescope_shell::scenes::show_banner(w, "vcam", telescope_core::ui::Issue {
                    title: "Run this in a terminal".into(),
                    text: "Telescope can't ask for your password here.".into(),
                    actions: vec![telescope_core::ui::IssueAction { label: "Copy command".into(), does: telescope_core::ui::IssueDoes::OpenUrl { url: "copy:x".into() } }],
                    kind: "warn".into(),
                    details: "echo 'options v4l2loopback devices=1 video_nr=10 card_label=\"Telescope\" exclusive_caps=1\n' | sudo tee /etc/modprobe.d/99-telescope-v4l2loopback.conf > /dev/null && echo 'v4l2loopback\n' | sudo tee /etc/modules-load.d/99-telescope-v4l2loopback.conf > /dev/null && sudo modprobe v4l2loopback devices=1 video_nr=10 card_label=\"Telescope\" exclusive_caps=1 || sudo sh -c 'rm -f /etc/modprobe.d/99-telescope-v4l2loopback.conf; false'".into(),
                    tell_dismiss: false,
                });
                wait(w, 600);
                telescope_shell::scenes::hold_still(w);
            })),
            ..Setup::window(Some(services(quiet())), main_window_config(true), WIDTH_TWO_COL, 900.0)
        }),
        // More virtual cameras on a driver that has to load again for them, while a stream and OBS hold one
        Scene::new("banner-cameras-in-use", || Setup {
            then: Some(Box::new(|w| {
                telescope_shell::scenes::show_banner(w, "vcam", telescope_core::ui::Issue {
                    title: tr("Couldn't add more virtual cameras"),
                    text: format!("{} {}", tr("Stop all streams, close {apps} and try again.").field("apps", "OBS"),
                                  tr("The v4l2loopback on this computer can only change its cameras while nothing uses them.")),
                    actions: Vec::new(), kind: "warn".into(), details: String::new(), tell_dismiss: false,
                });
                wait(w, 600);
                telescope_shell::scenes::hold_still(w);
            })),
            ..Setup::window(Some(services(quiet())), main_window_config(true), WIDTH_TWO_COL, 900.0)
        }),
        // The decoder can't keep up on the processor, with a card that could decode
        Scene::new("banner-slow-decoder", || Setup {
            then: Some(Box::new(|w| {
                use telescope_setup::adjustments::{behind_issue, SlowPart};
                telescope_shell::scenes::show_banner(w, "falling_behind", behind_issue(SlowPart::Decoder { card_off: true, h265: false }, None, None, &[]));
                wait(w, 600);
                telescope_shell::scenes::hold_still(w);
            })),
            ..Setup::window(Some(services(quiet())), main_window_config(true), WIDTH_TWO_COL, 900.0)
        }),
        // The phone sends less than was picked, said once in a banner and kept in the Adjusting list
        Scene::new("lighter-stream", || Setup {
            then: Some(Box::new(lighter_stream)),
            ..Setup::window(Some(services_with(quiet(), Changes { all: true, ..Changes::default() })), main_window_config(true), WIDTH_THREE_COL, 900.0)
        }),
        Scene::new("lighter-stream-list", || Setup {
            then: Some(Box::new(|w| {
                lighter_stream(w);
                assert!(telescope_shell::scenes::click(w, &tr("Adjusting · {n}").field("n", 1), (WIDTH_THREE_COL, 900.0)), "no Adjusting chip to click");
                wait(w, 600);
            })),
            ..Setup::window(Some(services_with(quiet(), Changes { all: true, ..Changes::default() })), main_window_config(true), WIDTH_THREE_COL, 900.0)
        }),
        // A phone that stays in H.264 for a while, with the button that tries H.265 again
        Scene::new("h265-rests-list", || Setup {
            then: Some(Box::new(|w| {
                h265_rests(w);
                assert!(telescope_shell::scenes::click(w, &tr("Adjusting · {n}").field("n", 1), (WIDTH_THREE_COL, 900.0)), "no Adjusting chip to click");
                wait(w, 600);
            })),
            ..Setup::window(Some(services_with(quiet(), Changes { all: true, ..Changes::default() })), main_window_config(true), WIDTH_THREE_COL, 900.0)
        }),
        // One of three cameras is hot and one is on a slow link, and four cameras with every row there can be in the smallest window
        Scene::new("adjusting-cameras", || adjusting(false, WIDTH_THREE_COL, 900.0)),
        Scene::new("adjusting-cameras-small", || adjusting(true, 620.0, 560.0)),
        // translation_scenes_audio.main_with_mic: the Pixel 8's settings have the mic on
        Scene::new("main-microphone", || Setup::window(Some(services(quiet())), mic_config(), WIDTH_THREE_COL, 900.0)),
    ];
    // translation_scenes_audio.mic_scene: the Microphone card alone, switched off (the worked example of a card scene)
    scenes.push(Scene::new("mic-off", || Setup {
        page: Page::Card { plugin: "microphone".into() },
        ..Setup::window(Some(services(quiet())), main_window_config(true), CARD_WIDTH, 400.0)
    }));
    // A network stream with sound and one without
    for (id, source) in [("mic-stream", "network:1"), ("mic-stream-silent", "network:2")] {
        scenes.push(Scene::new(id, move || Setup {
            page: Page::Card { plugin: "microphone".into() },
            then: Some(Box::new(move |w| w.emit(telescope_core::Event::SourceSelected { source_id: source.into() }))),
            ..Setup::window(Some(services(quiet())), main_window_config(true), CARD_WIDTH, 400.0)
        }));
    }
    // The same stream running with its sound on
    scenes.push(Scene::new("mic-stream-on", || Setup {
        page: Page::Card { plugin: "microphone".into() },
        then: Some(Box::new(|w| {
            w.emit(telescope_core::Event::SourceSelected { source_id: "network:1".into() });
            w.process();
            start_stream(w, "network:1", None);
            w.call_ui_with("microphone", "card", "toggled", &[json!(true)]);
            for _ in 0..2 {
                w.process();
                w.emit(telescope_core::Event::TimerFired { owner: "microphone".into(), token: "meter".into() });
            }
        })),
        ..Setup::window(Some(services(quiet())), main_window_config(true), CARD_WIDTH, 600.0)
    }));
    // A phone that lists its microphones, which LensLink's does
    scenes.push(Scene::new("mic-inputs", || Setup {
        page: Page::Card { plugin: "microphone".into() },
        then: Some(Box::new(|w| {
            start_stream(w, "phone-1", None);
            let mics = json!([{"id": "auto", "name": "Automatic"}, {"id": "builtin:1", "name": "Back"}, {"id": "builtin:2", "name": "Front"}]);
            let state = json!({"cameras": [], "mics": mics, "mic": "builtin:1"});
            w.emit(telescope_core::Event::PhonePolled { source_id: "phone-1".into(), session: 1, shown: true, state });
        })),
        ..Setup::window(Some(services(quiet())), mic_config(), CARD_WIDTH, 600.0)
    }));
    scenes.push(Scene::new("mic-no-rnnoise", || Setup {
        page: Page::Card { plugin: "microphone".into() },
        ..Setup::window(Some(services_with(quiet(), Changes { no_rnnoise: true, ..Changes::default() })), mic_config(), CARD_WIDTH, 400.0)
    }));
    scenes.push(Scene::new("stream-no-pyav", || Setup {
        page: Page::Card { plugin: "stream_output".into() },
        ..Setup::window(Some(services_with(quiet(), Changes { no_h264: true, ..Changes::default() })), main_window_config(true), CARD_WIDTH, 400.0)
    }));
    // The Stats card with a stream's numbers in it: some drops, a slow step and a plugin that costs a little, in both views
    for (id, view, phone) in [("stats-standard", "standard", false), ("stats-nerd", "nerd", false), ("stats-phone-standard", "standard", true), ("stats-phone-nerd", "nerd", true)] {
        scenes.push(Scene::new(id, move || {
            let mut config = main_window_config(true);
            config["plugins"] = json!({"on": ["stats"]});
            config["plugin_configs"]["stats"] = json!({"view": view});
            Setup {
                page: Page::Card { plugin: "stats".into() },
                every_optional: false,
                then: Some(Box::new(move |w| {
                    w.state.borrow_mut().bus.emit(telescope_core::Event::StatsUpdated { snapshot: example_stats() });
                    // A phone from this version, a few seconds into being asked for its own numbers
                    if phone {
                        let state = json!({
                            "codec": "h264", "h265": true, "phone_fps": 30, "camera_fps": 29.6, "battery_temp_c": 41.5, "wifi_band": "5", "wifi_rssi": -61, "wifi_mbps": 780,
                            "heat_fps": 24, "stats": {"encode_ms": 9.2, "encode_max_ms": 16.5, "queue_ms": 4.0, "encoder_fps": 29.4, "thermal": 3, "thermal_headroom": 0.97}
                        });
                        w.state.borrow_mut().bus.emit(telescope_core::Event::PhoneStateUpdated { state });
                    }
                    w.process();
                })),
                ..Setup::window(Some(services_with(quiet(), Changes { stats: true, ..Changes::default() })), config, CARD_WIDTH, 700.0)
            }
        }));
    }
    // The MCP server: its settings page and the header button in each state
    for (id, state) in [("mcp-settings", Mcp::Undoable), ("mcp-settings-read-only", Mcp::ReadOnly), ("mcp-settings-nobody", Mcp::Nobody)] {
        scenes.push(Scene::new(id, move || mcp_scene(state, Page::Settings("mcp".into()), 940.0)));
    }
    for (id, state) in [("mcp-header-nobody", Mcp::Nobody), ("mcp-header-connected", Mcp::Connected), ("mcp-header-reading", Mcp::Reading),
                        ("mcp-header-changing", Mcp::Changing), ("mcp-header-undoable", Mcp::Undoable)] {
        scenes.push(Scene::new(id, move || mcp_scene(state, Page::Window, WIDTH_THREE_COL)));
    }
    // The controls an AI app changes get an outline for a moment
    scenes.push(Scene::new("mcp-outline", || mcp_scene(Mcp::Changing, Page::Card { plugin: "colour_grading".into() }, CARD_WIDTH)));
    // The status bar says why a shortcut did nothing: idle, beside a stream's pins, and in the narrowest window
    for (id, live, size) in [("refused-key", false, (1300.0, 760.0)), ("refused-key-live", true, (1300.0, 760.0)), ("refused-key-small", true, SMALLEST)] {
        scenes.push(Scene::new(id, move || refused_key(live, size)));
    }
    // The load in the status bar, with room left and past its limit, and what its tooltip lists
    const ROOM: &[(Part, u32)] = &[(Part::Connection, 45), (Part::Card, 22), (Part::Processor, 9), (Part::Memory, 2)];
    const LATE: &[(Part, u32)] = &[(Part::Connection, 118), (Part::Card, 22), (Part::Processor, 9), (Part::Memory, 2)];
    for (id, parts, tip) in [("load", ROOM, false), ("load-late", LATE, false), ("load-tip", ROOM, true), ("load-late-tip", LATE, true)] {
        scenes.push(Scene::new(id, move || load_bar(parts, tip)));
    }
    // The Webcam card for a DSLR, a webcam, and a narrow card (where the strip of tiles wraps)
    for (id, camera, width) in [("webcam-dslr", Webcam::Dslr, CARD_WIDTH), ("webcam-dslr-narrow", Webcam::Dslr, 350.0), ("webcam-usb", Webcam::Usb, CARD_WIDTH),
                                ("webcam-usb-narrow", Webcam::Usb, 350.0)] {
        scenes.push(Scene::new(id, move || {
            let mut config = main_window_config(true);
            config["plugins"] = json!({"on": ["webcam"]});
            Setup {
                page: Page::Card { plugin: "webcam".into() },
                every_optional: false,
                then: Some(Box::new(move |w| {
                    w.state.borrow_mut().bus.emit(telescope_core::Event::SourceSelected { source_id: format!("webcam:{}", camera.key()) });
                    w.process();
                })),
                ..Setup::window(Some(services_with(quiet(), Changes { webcam: Some(camera), ..Changes::default() })), config, width, 700.0)
            }
        }));
    }
    // The shortcut editor with what the picked webcam offers
    scenes.push(Scene::new("dialog-shortcut-webcam", || Setup {
        page: Page::SettingsDialog {
            tab: "shortcuts".into(),
            call: ("shortcuts".into(), "shortcuts".into(), "add".into()),
            then: vec![("search".into(), vec![json!("Webcam")])],
            frame: "DialogFrame".into(),
        },
        then: Some(Box::new(|w| {
            w.state.borrow_mut().bus.emit(telescope_core::Event::SourceSelected { source_id: format!("webcam:{}", Webcam::Usb.key()) });
            w.process();
        })),
        ..Setup::window(Some(services_with(quiet(), Changes { webcam: Some(Webcam::Usb), ..Changes::default() })), main_window_config(true), SETTINGS_SIZE.0, SETTINGS_SIZE.1)
    }));
    // The Camera card for Android through scrcpy: a back camera with a torch and zoom, and a front one with zoom alone
    for (id, torch) in [("camera-scrcpy", Some(false)), ("camera-scrcpy-front", None)] {
        scenes.push(Scene::new(id, move || {
            let mut config = main_window_config(true);
            config["plugins"] = json!({"on": ["scrcpy"]});
            Setup {
                page: Page::Card { plugin: "camera_control".into() },
                then: Some(Box::new(move |w| {
                    let missing: Vec<&str> = telescope_core::source::CONTROLS.into_iter().filter(|c| *c != "torch" || torch.is_none()).collect();
                    let camera = json!({"missing_controls": missing, "torch": torch, "own_zoom": {"min": 0, "max": 34, "now": 11}});
                    let state = w.state.borrow_mut();
                    state.bus.emit(telescope_core::Event::StreamState { source_id: "scrcpy".into(), state: camera });
                    state.bus.emit(telescope_core::Event::SourceSelected { source_id: "scrcpy".into() });
                    drop(state);
                    w.process();
                    start_stream(w, "scrcpy", None);
                })),
                ..Setup::window(Some(services(quiet())), config, CARD_WIDTH, 700.0)
            }
        }));
    }
    // The Camera card for a camera with Telescope's camera API: one with the usual controls, one with some of its own, and one that wants its key
    let usual = json!({
        "zoom": {"value": 1.4, "min": 1, "max": 4}, "torch": {"value": false}, "exposureMode": {"value": "manual", "options": ["continuous", "manual"]},
        "exposureTime": {"value": 0.01, "min": 0.0001, "max": 0.033}, "iso": {"value": 400, "min": 100, "max": 6400},
        "aperture": {"value": 2.8, "options": [1.8, 2.8, 4, 5.6, 8]}, "exposureCompensation": {"value": 0, "min": -2, "max": 2, "step": 0.5},
        "whiteBalanceMode": {"value": "manual", "options": ["continuous", "manual"]}, "colorTemperature": {"value": 4800, "min": 2500, "max": 9000},
        "focusMode": {"value": "continuous", "options": ["continuous", "manual"]}, "focusDistance": {"value": 1.2, "min": 0.1, "max": 10},
    });
    let own = json!({
        "torch": {"value": true}, "aperture": {"value": 4, "min": 1.8, "max": 22},
        "nightLight": {"value": 40, "min": 0, "max": 100, "unit": "%", "label": "Night light"}, "pan": {"value": -15, "min": -90, "max": 90, "unit": "°"},
        "resolution": {"value": "1080p", "options": ["1080p", "720p"], "label": "Resolution"}, "wiper": {"value": false, "label": "Wiper"},
        "heater": {"value": false, "label": "Heater", "disabled": true},
    });
    let answered = |controls: serde_json::Value| telescope_streams::network::camera_state(&json!({"telescope": 1, "controls": controls})).expect("a camera");
    let wants_key = json!({"missing_controls": telescope_core::source::CONTROLS, "needs_key": true, "key_refused": true});
    let states = [("camera-api", answered(usual)), ("camera-api-own", answered(own)), ("camera-api-key", wants_key)];
    for (id, state, look) in states.into_iter().flat_map(|(id, state)| [(id.to_string(), state.clone(), "dark"), (format!("{id}-light"), state, "light")]) {
        scenes.push(Scene::new(id, move || {
            let mut config = main_window_config(true);
            config["plugins"] = json!({"on": ["scrcpy"]});
            let state = state.clone();
            let setup = Setup {
                page: Page::Card { plugin: "camera_control".into() },
                then: Some(Box::new(move |w| {
                    let whole = state.get("cameras").is_some().then(|| state.clone());
                    {
                        let window = w.state.borrow_mut();
                        window.bus.emit(telescope_core::Event::StreamState { source_id: "scrcpy".into(), state });
                        window.bus.emit(telescope_core::Event::SourceSelected { source_id: "scrcpy".into() });
                    }
                    w.process();
                    start_stream(w, "scrcpy", whole.as_ref());
                })),
                ..Setup::window(Some(services(quiet())), config, CARD_WIDTH, 700.0)
            };
            with_look(setup, look)
        }));
    }
    // The Photos card for a DSLR in M mode and for a phone, and with a narrow card (where the tiles wrap)
    for (id, dslr, width, open) in [("photos-dslr", true, CARD_WIDTH, false), ("photos-dslr-narrow", true, 350.0, false), ("photos-phone", false, CARD_WIDTH, false), ("photos-phone-narrow", false, 350.0, false),
                                    ("photos-phone-shot-open", false, CARD_WIDTH, true), ("photos-phone-shot-open-narrow", false, 350.0, true)] {
        scenes.push(Scene::new(id, move || {
            let mut config = main_window_config(true);
            config["plugins"] = json!({"on": ["photos"]});
            config["plugin_configs"]["photos"] = json!({"folder": "/home/me/Pictures/Telescope", "shots": "burst", "burst": 8, "exposure_s": 4});
            Setup {
                page: Page::Card { plugin: "photos".into() },
                every_optional: false,
                then: Some(Box::new(move |w| {
                    let source = if dslr { "webcam:gphoto2-d5100" } else { "phone:a" };
                    {
                        let mut state = w.state.borrow_mut();
                        state.streams.live.push(source.into());
                        state.streams.source_id = Some(source.into());
                        if dslr {
                            state.source_stills.push((source.into(), Arc::new(SceneStills(dslr_stills()))));
                        }
                        if dslr {
                            state.bus.emit(telescope_core::Event::SourceSelected { source_id: source.into() });
                        } else {
                            state.bus.emit(telescope_core::Event::PhonesChanged { count: 1 });
                        }
                        state.bus.emit(telescope_core::Event::StillCapsChanged { source_id: source.into() });
                    }
                    w.process();
                    if open {
                        let toggle = telescope_core::ui::UiEvent { ui: "card".into(), callback: "customize-toggled".into(), args: vec![json!(true)] };
                        w.state.borrow_mut().ui_event("photos", toggle);
                        w.process();
                    }
                })),
                ..Setup::window(Some(services(SceneLink { stills: !dslr, ..quiet() })), config, width, 700.0)
            }
        }));
    }
    // The Phototrap card with the camera row, closed and open
    for (id, width, open) in [("phototrap-shot", CARD_WIDTH, false), ("phototrap-shot-narrow", 350.0, false), ("phototrap-shot-open", CARD_WIDTH, true), ("phototrap-shot-open-narrow", 350.0, true)] {
        scenes.push(Scene::new(id, move || {
            let mut config = main_window_config(true);
            config["plugins"] = json!({"on": ["phototrap"]});
            Setup {
                page: Page::Card { plugin: "phototrap".into() },
                every_optional: false,
                then: Some(Box::new(move |w| {
                    {
                        let mut state = w.state.borrow_mut();
                        state.streams.live.push("phone:a".into());
                        state.streams.source_id = Some("phone:a".into());
                        state.bus.emit(telescope_core::Event::PhonesChanged { count: 1 });
                        state.bus.emit(telescope_core::Event::StillCapsChanged { source_id: "phone:a".into() });
                    }
                    w.process();
                    if open {
                        let toggle = telescope_core::ui::UiEvent { ui: "card".into(), callback: "customize-toggled".into(), args: vec![json!(true)] };
                        w.state.borrow_mut().ui_event("phototrap", toggle);
                        w.process();
                    }
                })),
                ..Setup::window(Some(services(SceneLink { stills: true, ..quiet() })), config, width, 700.0)
            }
        }));
    }
    // translation_scenes_audio.control_menu: right-clicks on a control with its shortcuts saved
    scenes.push(Scene::new("menu-control-mute", || {
        let mut config = mic_config();
        let mute = |id: &str, keys: &str, mode: &str| json!({"id": id, "keys": keys, "action": "microphone.mute", "params": {"mode": mode}});
        config["plugin_configs"]["shortcuts"]["bindings"] = json!([mute("a", "Ctrl+Alt+M", "toggle"), mute("b", "Ctrl+Alt+P", "hold")]);
        Setup {
            page: Page::ControlMenu { label: "Mute".into(), size: (420.0, 130.0) },
            ..Setup::window(Some(services(quiet())), config, WIDTH_THREE_COL, 900.0)
        }
    }));
    // The tooltip of a control that has a saved shortcut (its keys as caps beside the name), and of one that has none
    scenes.push(Scene::new("tip-control-mute", || {
        let mut config = mic_config();
        config["plugin_configs"]["shortcuts"]["bindings"] = json!([{"id": "a", "keys": "Ctrl+Alt+M", "action": "microphone.mute", "params": {"mode": "toggle"}}]);
        Setup {
            page: Page::ControlTip { label: "Mute".into(), from: (330.0, 40.0), size: (540.0, 170.0) },
            ..Setup::window(Some(services(quiet())), config, WIDTH_THREE_COL, 900.0)
        }
    }));
    scenes.push(Scene::new("tip-control-auto-level", || Setup {
        page: Page::ControlTip { label: "Auto level".into(), from: (330.0, 40.0), size: (540.0, 170.0) },
        ..Setup::window(Some(services(quiet())), mic_config(), WIDTH_THREE_COL, 900.0)
    }));
    scenes.push(Scene::new("menu-control-pan", || Setup {
        page: Page::ControlMenu { label: "Pan".into(), size: (300.0, 90.0) },
        ..Setup::window(Some(services(quiet())), main_window_config(true), WIDTH_THREE_COL, 900.0)
    }));
    for (id, answer, route, adb, windows) in card_states() {
        scenes.push(Scene::new(format!("connection-{id}"), move || {
            telescope_link::platform::set_windows(windows.then_some(true));
            let link = SceneLink { answer: Some(answer.clone()), adb, network: true, pairs: false, stills: false, cable: &[], found: None, aoa: None, paired: 0 };
            Setup::window(Some(services(link)), with_route(main_window_config(true), route), WIDTH_THREE_COL, 700.0)
        }));
    }
    for &(id, adb, network) in ADD_PHONE {
        scenes.push(Scene::new(id, move || add_phone(adb, network)));
    }
    add_source_scenes(&mut scenes);
    scenes.push(Scene::new("dialog-add-phone-firewall", || {
        let mut setup = add_phone(true, true);
        setup.services = Some(services_with(phone_link(true, true, false), Changes { firewall: SceneFirewall::Firewalld, ..Changes::default() }));
        let then = setup.then.take();
        setup.then = Some(Box::new(move |w| {
            if let Some(then) = then {
                then(w);
            }
            wait(w, 300);
        }));
        setup
    }));
    scenes.push(Scene::new("dialog-add-phone-done", || add_phone_pairing(true, true, true)));
    scenes.push(Scene::new("dialog-adb-licence", adb_licence));
    for (small, suffix) in [(false, ""), (true, "-small")] {
        scenes.extend(PHONE_STEPS.iter().map(|&step| Scene::new(format!("{}{suffix}", step.id), move || phone_step(step, small))));
        scenes.extend(CABLE_SCENES.iter().map(|&(id, scene)| Scene::new(format!("{id}{suffix}"), move || cable_step(scene, small))));
        for (id, name) in [("pair-found-code", "Pixel 8"), ("pair-found-refused", "Pixel 9")] {
            scenes.push(Scene::new(format!("{id}{suffix}"), move || found_phone(name, small)));
        }
    }
    // The sources refresh: the picker, the Sources tab and the Connection card for a webcam
    sources_scenes(&mut scenes);
    scenes.extend(many::scenes());
    // One picture's editor in the Cameras window: as it opens, with another layout opened, naming a new one, after a delete, after leaving changes behind, and in a small window
    let changed = || vec![("layout-clicked", vec![json!(1)])];
    let naming = || vec![("save-clicked", vec![])];
    let deleted = || vec![("layout-clicked", vec![json!(2)]), ("delete-clicked", vec![])];
    let discarded = || vec![("layout-clicked", vec![json!(1)]), ("stream-picked", vec![json!(0)]), ("radius-moved", vec![json!(30.0)]), ("layout-clicked", vec![json!(0)])];
    for (id, did, size) in [
        ("composite-editor", Vec::new as fn() -> Vec<(&'static str, Vec<Value>)>, (WIDTH_THREE_COL, 900.0)),
        ("composite-editor-unseen", changed, (WIDTH_THREE_COL, 900.0)),
        ("composite-editor-name", naming, (WIDTH_THREE_COL, 900.0)),
        ("composite-editor-deleted", deleted, (WIDTH_THREE_COL, 900.0)),
        ("composite-editor-discarded", discarded, (WIDTH_THREE_COL, 900.0)),
        ("composite-editor-narrow", Vec::new, SMALLEST),
    ] {
        scenes.push(Scene::new(id, move || picture_editor(did, size)));
    }
    // The Card order dialog as it opens, after one card moved column (restart bar up), and with every card on the left column
    for (id, how) in [("dialog-card-order", 0), ("dialog-card-order-changed", 1), ("dialog-card-order-one-rail", 2)] {
        scenes.push(Scene::new(id, move || Setup {
            page: Page::Dialog { frame: "DialogFrame".into(), owner: "CardOrderDialog".into() },
            then: Some(Box::new(move |w| telescope_shell::scenes::arrange_card_order(w, how))),
            ..Setup::window(Some(services(quiet())), main_window_config(true), WIDTH_THREE_COL, 900.0)
        }));
    }
    // The Cameras window: one camera picked, the second place's list open, and two that stream next to one that couldn't start
    for (id, how, cameras) in [("dialog-cameras", 0, 1), ("cameras-picking", 1, 1), ("cameras-running", 2, 3)] {
        scenes.push(Scene::new(id, move || cameras_window(how, cameras, (WIDTH_THREE_COL, 900.0))));
    }
    // The same with One picture on the first virtual camera, and its list open
    scenes.push(Scene::new("cameras-picture", || cameras_with_picture(0)));
    scenes.push(Scene::new("cameras-picture-picking", || cameras_with_picture(4)));
    // The places past the four virtual cameras: eight cameras of which one has nothing that shows it, streaming or not, and in the smallest window
    scenes.push(Scene::new("cameras-nine", || nine_cameras(7, (WIDTH_THREE_COL, 900.0))));
    scenes.push(Scene::new("cameras-nine-idle", || nine_cameras(0, (WIDTH_THREE_COL, 900.0))));
    scenes.push(Scene::new("cameras-nine-narrow", || nine_cameras(7, SMALLEST)));
    scenes.push(Scene::new("cameras-four", || cameras_window(0, 4, (WIDTH_THREE_COL, 900.0))));
    scenes.push(Scene::new("composite-editor-nine", nine_in_one_picture));
    // The row of tiles with nine streams, and with four as before
    scenes.push(Scene::new("tiles-nine", || tile_row(9, (WIDTH_THREE_COL, 900.0))));
    scenes.push(Scene::new("tiles-nine-narrow", || tile_row(9, SMALLEST)));
    scenes.push(Scene::new("tiles-four", || tile_row(4, (WIDTH_THREE_COL, 900.0))));
    // Two that stream with the camera off for both
    scenes.push(Scene::new("cameras-off", || {
        let mut config = mic_config();
        config["cameras_off"] = json!(true);
        config["cameras"] = CAMERA_PHONES[..2].iter().enumerate().map(|(n, (id, name))| json!({"source": id, "output": n, "name": name})).collect();
        config["plugin_configs"]["onboarding"] = json!({"streamed": true, "picked": true});
        let changes = Changes { vcam_ready: true, four_cameras: Some(4), ..Changes::default() };
        Setup {
            page: Page::WindowTop,
            every_optional: false,
            then: Some(Box::new(|w| {
                telescope_shell::scenes::hold_still(w);
                w.state.borrow_mut().streams.streaming = true;
                start_stream(w, "phone-1", None);
                w.emit(telescope_core::Event::StreamConnected { source_id: "phone-1".into() });
                w.process();
                let screen = telescope_outputs::wait_screen::default_screen(640, 360);
                telescope_shell::scenes::cover_all_cameras(w, &[CAMERA_PHONES[0].1, CAMERA_PHONES[1].1], (screen.width, screen.height, &screen.data));
                wait(w, 400);
            })),
            ..Setup::window(Some(services_with(quiet(), changes)), config, WIDTH_THREE_COL, 900.0)
        }
    }));
    // Two that stream in a window too small for tall pictures
    scenes.push(Scene::new("cameras-running-narrow", || cameras_window(2, 3, SMALLEST)));
    // Only the first virtual camera is set up, the question about the others over it, over the main window alone, and in the smallest window at the largest text
    scenes.push(Scene::new("cameras-set-up", || cameras_window(5, 3, (WIDTH_THREE_COL, 900.0))));
    scenes.push(Scene::new("cameras-set-up-tip", || {
        let label = format!("Telescope #2, {}", CAMERA_PHONES[1].1);
        Setup { page: Page::ControlTip { label, from: (40.0, 30.0), size: (560.0, 420.0) }, ..cameras_window(5, 3, (WIDTH_THREE_COL, 900.0)) }
    }));
    // Adding the others failed, and the banner about it is behind the window
    scenes.push(Scene::new("cameras-set-up-failed", || cameras_window(8, 3, (WIDTH_THREE_COL, 900.0))));
    scenes.push(Scene::new("cameras-set-up-failed-narrow", || cameras_window(8, 3, SMALLEST)));
    scenes.push(Scene::new("cameras-set-up-question", || Setup { page: Page::WindowTop, ..cameras_window(6, 3, (WIDTH_THREE_COL, 900.0)) }));
    scenes.push(Scene::new("slots-question", || Setup { page: Page::WindowTop, ..cameras_window(7, 3, (WIDTH_THREE_COL, 900.0)) }));
    scenes.push(Scene::new("cameras-set-up-question-narrow", || {
        let mut setup = Setup { page: Page::WindowTop, ..cameras_window(6, 3, SMALLEST) };
        setup.config["plugin_configs"]["setup"] = json!({"appearance": {"text": "large", "density": "comfortable", "contrast": true}});
        setup
    }));
    // Closed while streaming on a desktop without a tray
    scenes.push(Scene::new("quit-question", || Setup {
        page: Page::WindowTop,
        then: Some(Box::new(|w| {
            w.state.borrow_mut().streams.streaming = true;
            w.close_requested();
        })),
        ..Setup::window(Some(services(quiet())), main_window_config(true), WIDTH_THREE_COL, 900.0)
    }));
    // The Plugins tab with a plugin switched off, so its restart bar is up
    scenes.push(Scene::new("settings-plugins-restart", || Setup {
        page: Page::Settings("plugins".into()),
        then: Some(Box::new(|w| {
            telescope_shell::scenes::switch_plugin_off(w, "monitoring");
        })),
        ..Setup::window(Some(services(quiet())), main_window_config(true), SETTINGS_SIZE.0, SETTINGS_SIZE.1)
    }));
    // An added plugin whose update needs new permissions, and what its button asks
    for (id, asks) in [("settings-plugin-update", false), ("settings-plugin-update-asking", true)] {
        scenes.push(Scene::new(id, move || {
            let mut services = services(quiet());
            if let Some(s) = Arc::get_mut(&mut services) {
                s.plugin_admin = Some(Arc::new(many::Updating));
                let others = std::mem::replace(&mut s.plugins, Box::new(Vec::new));
                s.plugins = Box::new(move || others().into_iter().chain([Box::new(many::Updating) as Box<dyn telescope_core::plugin::Plugin>]).collect());
            }
            Setup {
                page: Page::Settings("plugins".into()),
                every_optional: false,
                then: Some(Box::new(move |w| {
                    telescope_shell::settings::open(w, "plugins");
                    let Some(settings) = telescope_shell::settings::current() else { return };
                    let _ = settings.ui.set_property("plugin-query", telescope_shell::slint_source::from_json(&json!("curtain")));
                    settings.show_panel();
                    if asks {
                        let _ = settings.ui.invoke("plugin-reviewed", &[telescope_shell::slint_source::from_json(&json!("curtain"))]);
                    }
                })),
                ..Setup::window(Some(services), main_window_config(true), SETTINGS_SIZE.0, SETTINGS_SIZE.1)
            }
        }));
    }
    // What an added plugin may do, under its row while it's off and in its tooltip once it's on
    for (id, title, asks, on, size) in [
        ("settings-plugin-off", "Curtain", &["phone", "notifications"][..], false, SETTINGS_SIZE),
        ("settings-plugin-off-all", "Curtain", &["phone", "streams", "app", "settings", "notifications"][..], false, SETTINGS_SIZE),
        ("settings-plugin-off-narrow", "Curtain for the evening stream and the desk seen from above", &["phone", "streams", "app", "settings", "notifications"][..], false, SMALLEST),
        ("settings-plugin-off-asking", "Curtain", &["phone", "notifications"][..], false, SETTINGS_SIZE),
        ("settings-plugin-on", "Curtain", &["phone", "notifications"][..], true, SETTINGS_SIZE),
    ] {
        scenes.push(Scene::new(id, move || {
            let mut services = services(quiet());
            if let Some(s) = Arc::get_mut(&mut services) {
                let asks: Vec<String> = asks.iter().map(|a| a.to_string()).collect();
                s.plugin_admin = Some(Arc::new(many::Installed(vec![telescope_core::plugin_admin::AddedPlugin {
                    name: "curtain".into(), title: title.into(), version: "1.0".into(), author: "Someone".into(), description: "Draws a curtain over the picture.".into(),
                    repo: if on { String::new() } else { "https://github.com/someone/curtain".into() }, enabled: on, asks: telescope_plugin_host::manifest::in_words(&asks), ..Default::default()
                }])));
                let others = std::mem::replace(&mut s.plugins, Box::new(Vec::new));
                s.plugins = Box::new(move || others().into_iter().chain(on.then(|| Box::new(many::Updating) as Box<dyn telescope_core::plugin::Plugin>)).collect());
            }
            Setup {
                page: Page::SettingsPress { tab: "plugins".into(), press: Vec::new(), hover: if on { format!("{title} 1.0") } else { String::new() } },
                every_optional: false,
                then: Some(Box::new(move |w| {
                    telescope_shell::settings::open(w, "plugins");
                    let Some(settings) = telescope_shell::settings::current() else { return };
                    let _ = settings.ui.set_property("plugin-query", telescope_shell::slint_source::from_json(&json!("curtain")));
                    settings.show_panel();
                    if id.ends_with("-asking") {
                        let _ = settings.ui.invoke("plugin-switched", &[telescope_shell::slint_source::from_json(&json!("curtain")), telescope_shell::slint_source::from_json(&json!(true))]);
                    }
                })),
                ..Setup::window(Some(services), main_window_config(true), size.0, size.1)
            }
        }));
    }
    // The main window as it starts with a saved custom order: microphone moved from the left column to the right, the phone card to the left
    for (id, width) in [("main-card-order-wide", WIDTH_THREE_COL), ("main-card-order-medium", WIDTH_TWO_COL), ("main-card-order-narrow", 560.0)] {
        scenes.push(Scene::new(id, move || {
            let mut config = main_window_config(true);
            config["card_layout"] = json!({"left": ["monitoring", "connection", "transforms"], "right": ["microphone", "camera_control"]});
            Setup::window(Some(services(quiet())), config, width, 900.0)
        }));
    }
    // translation_scenes.shortcut_editor: a new shortcut, nothing picked yet
    scenes.push(Scene::new("dialog-shortcut", || Setup {
        page: Page::SettingsDialog {
            tab: "shortcuts".into(),
            call: ("shortcuts".into(), "shortcuts".into(), "add".into()),
            then: Vec::new(),
            frame: "DialogFrame".into(),
        },
        ..Setup::window(Some(services(quiet())), main_window_config(true), SETTINGS_SIZE.0, SETTINGS_SIZE.1)
    }));
    // translation_scenes_audio's modifier editor scene: Mute picked and Ctrl pressed alone
    scenes.push(Scene::new("dialog-shortcut-modifier", || {
        let ctrl = vec![json!("\u{11}"), json!(true), json!(false), json!(false), json!(false)];
        Setup {
            page: Page::SettingsDialog {
                tab: "shortcuts".into(),
                call: ("shortcuts".into(), "shortcuts".into(), "add".into()),
                then: vec![("search".into(), vec![json!("Mute")]), ("control-picked".into(), vec![json!(1)]), ("key-pressed".into(), ctrl)],
                frame: "DialogFrame".into(),
            },
            ..Setup::window(Some(services(quiet())), main_window_config(true), SETTINGS_SIZE.0, SETTINGS_SIZE.1)
        }
    }));
    // A shortcut for one of several cameras: the list with one, its editor, and the editor's Camera list, with three cameras, with nine and with long names
    for (id, cameras, press) in [("shortcut-camera-list", 3, 0), ("shortcut-camera-list-long", 10, 0), ("shortcut-camera", 3, 1), ("shortcut-camera-open", 3, 2), ("shortcut-camera-long", 10, 1), ("shortcut-camera-nine", 9, 2), ("shortcut-camera-number", 3, 1)] {
        scenes.push(Scene::new(id, move || {
            let phones = SceneLink { paired: cameras, ..quiet() }.phones();
            let desk = &phones[1];
            let mut config = main_window_config(true);
            config["plugin_configs"]["connection"]["phones"] = phones.iter().map(|p| json!({"id": p.id, "name": p.name, "token": "token", "ips": [], "active_ip": null})).collect();
            config["plugin_configs"]["shortcuts"] = json!({"bindings": [
                {"id": "a", "keys": "Ctrl+Alt+T", "action": "camera.torch", "params": {"mode": "toggle", "camera": desk.id}, "camera_name": desk.name, "global": true},
                {"id": "b", "keys": "Ctrl+Alt+M", "action": "microphone.mute", "params": {"mode": "hold"}, "global": true},
                {"id": "c", "keys": "F8", "action": "transforms.flip_horizontal", "params": {}, "global": false}]});
            let mut edit = format!("Edit Torch: switch on or off ({})", desk.name);
            if id.ends_with("number") {
                config["plugin_configs"]["shortcuts"]["bindings"][0] = json!({"id": "a", "keys": "Ctrl+Alt+Z", "action": "transforms.zoom", "params": {"op": "up", "amount": 0.5, "camera": "phone-2"}, "camera_name": "Desk phone", "global": true});
                edit = "Edit Zoom: increase by 0.50× (Desk phone)".into();
            }
            let press = [edit, "Camera".to_string()][..press].to_vec();
            Setup {
                page: Page::SettingsPress { tab: "shortcuts".into(), press, hover: String::new() },
                ..Setup::window(Some(services_with(SceneLink { paired: cameras, ..quiet() }, Changes { hotkeys: true, ..Changes::default() })), config, SETTINGS_SIZE.0, SETTINGS_SIZE.1)
            }
        }));
    }
    // translation_scenes_setup's pages: the settings window on a tab as Setup leaves it
    for (id, tab) in [("setup-about", "about"), ("setup-module-not-loaded", "devices"), ("setup-module-ready", "devices")] {
        scenes.push(Scene::new(id, move || {
            let services = services_with(quiet(), Changes { module_ready: id == "setup-module-ready", ..Changes::default() });
            HAS_LOG.store(id == "setup-about", std::sync::atomic::Ordering::Relaxed);
            Setup { page: Page::Settings(tab.into()), ..Setup::window(Some(services), main_window_config(true), SETTINGS_SIZE.0, SETTINGS_SIZE.1) }
        }));
    }
    // The pages of the Settings redesign at a wide and a narrow window, for a look by eye (r2set-<page>-<2000|narrow>)
    for (tab, name) in [("streaming", "streaming"), ("about", "about"), ("on_air", "onair")] {
        for (label, size) in [("2000", (2000.0, 1000.0)), ("narrow", (720.0, 700.0))] {
            for state in ["", "-more"] {
                if state == "-more" && name == "streaming" {
                    continue;
                }
                scenes.push(Scene::new(format!("r2set-{name}{state}-{label}"), move || {
                    let services = services_with(quiet(), Changes { on_air: name == "onair", streaming: name == "streaming", ..Changes::default() });
                    // After the services, which start every scene without a log
                    HAS_LOG.store(name == "about", std::sync::atomic::Ordering::Relaxed);
                    let mut config = main_window_config(true);
                    config["plugin_configs"]["on_air"] = json!({"token": "example-token-example-to"});
                    let mut setup = Setup { page: Page::Settings(tab.into()), ..Setup::window(Some(services), config, size.0, size.1) };
                    if state == "-more" {
                        setup.then = Some(Box::new(move |w| {
                            telescope_shell::settings::open(w, tab);
                            if let Some(settings) = telescope_shell::settings::current() {
                                if name == "onair" {
                                    settings.set_props("on_air", "on_air", &json!({
                                        "webhook-url": "http://homeassistant.local:8123/api/webhook/light", "webhook-on": "{\"on_air\": true}", "webhook-off": "{\"on_air\": false}",
                                        "url-problem": "The address has to start with http:// or https://", "test-text": "Sent", "test-kind": "status_ok",
                                    }));
                                } else {
                                    settings.set_props("updates", "updates", &json!({
                                        "status-text": "Telescope 5.0.6 is out", "status-kind": "status_ok", "actions-shown": true,
                                        "update-text": "Update and restart", "update-enabled": true, "portable-shown": true,
                                    }));
                                }
                            }
                        }));
                    }
                    setup
                }));
            }
        }
    }
    // Presets and their shortcuts, as the website's guide shows them
    let with_presets = || {
        let mut config = main_window_config(true);
        config["selected_device"] = json!("phone-1");
        config["devices"] = json!({"phone-1": {"plugin_configs": {"presets": example_presets()}}});
        config["plugin_configs"]["shortcuts"] = json!({"bindings": [
            {"id": "a", "keys": "Ctrl+Alt+1", "action": "presets.apply", "params": {"name": "Talking"}, "global": true},
            {"id": "b", "keys": "Ctrl+Alt+2", "action": "presets.apply", "params": {"name": "Hands on the desk"}, "global": true},
            {"id": "c", "keys": "Ctrl+Alt+M", "action": "microphone.mute", "params": {"mode": "hold"}, "global": true},
            {"id": "d", "keys": "F8", "action": "camera.torch", "params": {}, "global": false}]});
        config
    };
    scenes.push(Scene::new("presets-menu", move || {
        let mut config = with_presets();
        config["plugin_configs"]["onboarding"] = json!({"streamed": true, "picked": true});
        Setup {
            page: Page::Picker { label: "Presets".into(), size: (640.0, 300.0) },
            ..Setup::window(Some(services_with(quiet(), Changes { vcam_ready: true, ..Changes::default() })), config, WIDTH_THREE_COL, 700.0)
        }
    }));
    scenes.push(Scene::new("banner-hiding-plugin-missing", || {
        let services = services_with(quiet(), Changes { vcam_ready: true, ..Changes::default() });
        services.plugin_problems.lock().unwrap().push(telescope_core::services::PluginProblem {
            name: "curtain".into(), title: "Curtain".into(), error: "main.lua:1: no".into(), blocked: false, hides: true,
        });
        let still = |w: &std::rc::Rc<telescope_shell::window::Window>| {
            telescope_shell::scenes::hold_still(w);
            w.process();
            wait(w, 1000);
        };
        Setup { page: Page::WindowTop, then: Some(Box::new(still)), ..Setup::window(Some(services), main_window_config(true), WIDTH_THREE_COL, 700.0) }
    }));
    scenes.push(Scene::new("banner-save-failed", || Setup {
        page: Page::WindowTop,
        then: Some(Box::new(|w| {
            let mut state = w.state.borrow_mut();
            state.file.refuse_saves(true);
            state.save_now();
            drop(state);
            telescope_shell::scenes::hold_still(w);
            w.process();
            wait(w, 1000);
        })),
        ..Setup::window(Some(services_with(quiet(), Changes::default())), main_window_config(true), WIDTH_THREE_COL, 700.0)
    }));
    // A start without the server the settings are on, and the server back
    for (id, back) in [("banner-settings-away", false), ("banner-settings-back", true)] {
        scenes.push(Scene::new(id, move || Setup {
            page: Page::WindowTop,
            then: Some(Box::new(move |w| {
                let mut state = w.state.borrow_mut();
                let away = telescope_core::away::Away::new(r"\\server\home\AppData\Telescope");
                state.away = Some(away.clone());
                state.say_settings_are_away();
                if back {
                    away.come_back();
                    state.settings_are_back();
                }
                drop(state);
                telescope_shell::scenes::hold_still(w);
                w.process();
                wait(w, 1000);
            })),
            ..Setup::window(Some(services_with(quiet(), Changes::default())), main_window_config(true), WIDTH_THREE_COL, 700.0)
        }));
    }
    // The Presets window: as it opens, in the smallest main window, with a preset deleted, and with a hundred of them
    for (id, size) in [("presets-window", (WIDTH_THREE_COL, 900.0)), ("presets-window-small", SMALLEST), ("presets-window-deleted", (WIDTH_THREE_COL, 900.0)), ("presets-window-hundred", (WIDTH_THREE_COL, 900.0))] {
        scenes.push(Scene::new(id, move || {
            let mut config = with_presets();
            if id.ends_with("hundred") {
                let mut presets = example_presets();
                presets["presets"] = (1..=100).map(|n| json!({"name": format!("Preset {n}"), "transforms": {"zoom": 1.0 + n as f64 / 50.0}})).collect();
                presets["in_use"] = json!("Preset 50");
                config["devices"]["phone-1"]["plugin_configs"]["presets"] = presets;
            }
            Setup {
                page: Page::WindowTop,
                then: Some(Box::new(move |w| {
                    w.call_ui("presets", "header", "edit-clicked");
                    if id.ends_with("deleted") {
                        w.call_ui_with("presets", "header", "remove-row", &[json!(0)]);
                    }
                    wait(w, 400);
                })),
                ..Setup::window(Some(services_with(quiet(), Changes { vcam_ready: true, hotkeys: true, every_card: true, all: true, ..Changes::default() })), config, size.0, size.1)
            }
        }));
    }
    scenes.push(Scene::new("presets-shortcuts", move || Setup {
        page: Page::Settings("shortcuts".into()),
        ..Setup::window(Some(services_with(quiet(), Changes { hotkeys: true, ..Changes::default() })), with_presets(), SETTINGS_SIZE.0, SETTINGS_SIZE.1)
    }));
    // The rest of the Settings pages and the search, the same way (r2set-<page>-<2000|narrow>)
    for tab in ["general", "video", "audio", "devices", "shortcuts", "plugins"] {
        for (label, size) in [("2000", (2000.0, 1000.0)), ("narrow", (720.0, 700.0))] {
            scenes.push(Scene::new(format!("r2set-{tab}-{label}"), move || {
                let services = services_with(quiet(), Changes { streaming: true, graphics: tab == "video", ..Changes::default() });
                let mut config = main_window_config(true);
                if tab == "plugins" {
                    config = with_photos_off(config);
                }
                if tab == "shortcuts" {
                    config["plugin_configs"]["shortcuts"] = json!({"bindings": [
                        {"id": "a", "keys": "Ctrl+Shift+M", "action": "microphone.mute", "params": {}, "global": true},
                        {"id": "b", "keys": "F8", "action": "camera.torch", "params": {}, "global": false}], "notify": true});
                }
                Setup { page: Page::Settings(tab.into()), ..Setup::window(Some(services), config, size.0, size.1) }
            }));
        }
    }
    for (label, size) in [("2000", (2000.0, 1000.0)), ("narrow", (720.0, 700.0))] {
        scenes.push(Scene::new(format!("r2set-mcp-{label}"), move || mcp_scene(Mcp::Undoable, Page::Settings("mcp".into()), size.0)));
        scenes.push(Scene::new(format!("r2set-search-{label}"), move || {
            let services = services_with(quiet(), Changes { on_air: true, streaming: true, ..Changes::default() });
            Setup { page: Page::SettingsSearch { tab: "general".into(), query: "camera".into() }, ..Setup::window(Some(services), main_window_config(true), size.0, size.1) }
        }));
    }
    for &tab in SETTINGS_PAGES.iter().filter(|t| **t != "plugins") {
        scenes.push(Scene::new(format!("settings-{tab}"), move || Setup {
            page: Page::Settings(tab.into()),
            ..Setup::window(Some(services(quiet())), main_window_config(true), SETTINGS_SIZE.0, SETTINGS_SIZE.1)
        }));
    }
    // General down to its last section, Layout
    scenes.push(Scene::new("settings-general-tall", || Setup {
        page: Page::Settings("general".into()),
        ..Setup::window(Some(services(quiet())), main_window_config(true), SETTINGS_SIZE.0, 900.0)
    }));
    scenes.push(Scene::new("settings-plugins", || {
        let changes = Changes { sources: true, every_card: true, stats: true, on_air: true, streaming: true, mcp: true, all: true, ..Changes::default() };
        Setup { page: Page::Settings("plugins".into()), ..Setup::window(Some(services_with(quiet(), changes)), with_photos_off(main_window_config(true)), SETTINGS_SIZE.0, SETTINGS_SIZE.1) }
    }));
    scenes
}

/// Every optional plugin on but Photos, which was just switched off.
fn with_photos_off(config: Value) -> Value {
    let on: Vec<&str> = telescope_shell::plugins::ORDER.iter().copied().filter(|p| *p != "photos").collect();
    with_plugins_on(config, &on)
}

/// The plugins the scene window loads and the scenes it can draw, as JSON, for parity scripts to match on the Qt side.
fn list() -> Value {
    let bus = telescope_core::EventBus::new();
    let s = services(quiet());
    let mut plugins = telescope_shell::plugins::builtins(Some(&s), &bus.sender());
    plugins.extend((s.plugins)());
    let names: Vec<String> = telescope_shell::plugins::in_order(plugins).iter().map(|p| p.info().name).collect();
    json!({"plugins": names, "scenes": all().iter().map(|s| s.id.clone()).collect::<Vec<_>>(), "options": ["controls", "width", "pictures"]})
}

/// `scenes OUT --card PLUGIN [--config JSON | --config-lines FILE] [--card-width N] [--window] [--controls] [--scale S] [--name NAME]`: one plugin's card alone
/// (as Page::Card draws it) with that plugin's settings (an event goes out first, so plugins that load settings quietly show them), for the site's clip tiles. A lines file holds one JSON settings object per
/// line and gives one picture each, NAME-000.png and on (NAME is the plugin's name unless given). A line's "_props" go straight on the card and its "_appearance" is the look it is drawn in. Dev tool, changes nothing in the app.
fn run_card(out: &str, words: &[String]) -> Result<(), String> {
    let value = |flag: &str| words.iter().position(|w| w == flag).and_then(|i| words.get(i + 1)).cloned();
    let plugin = value("--card").ok_or("--card needs a plugin name")?;
    let width = value("--card-width").map_or(Ok(CARD_WIDTH), |w| w.parse::<f32>().map_err(|_| format!("not a width: {w}")))?;
    let scale = value("--scale").map_or(Ok(1.0), |w| w.parse::<f32>().map_err(|_| format!("not a scale: {w}")))?;
    let name = value("--name").unwrap_or_else(|| plugin.clone());
    let whole_window = words.iter().any(|w| w == "--window");
    let controls = words.iter().any(|w| w == "--controls");
    let parse = |t: &str| serde_json::from_str::<Value>(t).map_err(|e| format!("settings aren't JSON: {e}"));
    let states: Vec<(String, Value)> = match (value("--config-lines"), value("--config")) {
        (Some(file), _) => {
            let text = std::fs::read_to_string(&file).map_err(|e| format!("{file}: {e}"))?;
            let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            lines.iter().enumerate().map(|(i, l)| parse(l).map(|v| (format!("{name}-{i:03}"), v))).collect::<Result<_, _>>()?
        }
        (None, Some(json)) => vec![(name, parse(&json)?)],
        (None, None) => vec![(name, json!({}))],
    };
    let scenes: Vec<Scene> = states.into_iter().map(|(id, settings)| {
        let plugin = plugin.clone();
        let (plugin2, props, phone) = (plugin.clone(), settings.get("_props").cloned(), settings.get("_state").cloned());
        Scene::new(id, move || {
            let (plugin2, props, phone) = (plugin2.clone(), props.clone(), phone.clone());
            let mut config = main_window_config(true);
            if whole_window {
                // the first-run checklist is done, so the video stage shows the preview
                config["plugin_configs"]["onboarding"] = json!({"streamed": true});
            } else {
                config["selected_device"] = json!("phone-1");
                config["devices"] = json!({"phone-1": {"plugin_configs": {plugin.as_str(): settings.clone()}}});
            }
            // a plugin that keeps one copy for the whole app reads it from here
            config["plugin_configs"][plugin.as_str()] = settings.clone();
            // "_appearance" in a settings line draws the card under that look ({"text": "large"})
            if let Some(look) = settings.get("_appearance") {
                config["plugin_configs"]["setup"] = json!({"appearance": look});
            }
            let page = if whole_window { Page::WindowTop } else { Page::Card { plugin: plugin.clone() } };
            Setup { page, then: Some(Box::new(move |w| {
                telescope_shell::scenes::hold_still(w);
                w.emit(telescope_core::event::Event::PhonesChanged { count: 1 });
                if let Some(state) = &phone {
                    streaming_phone(w, state);
                }
                card_props(w, &plugin2, &props);
            })), ..Setup::window(Some(services_with(quiet(), Changes { every_card: true, ..Changes::default() })), config, width, if whole_window { 900.0 } else { 400.0 }) }
        })
    }).collect();
    let (n, failed) = telescope_shell::scenes::render_with(&scenes, &[scale], std::path::Path::new(out), controls)?;
    for line in &failed {
        eprintln!("couldn't render {line}");
    }
    println!("{n} pictures in {out}/{scale}x");
    if failed.is_empty() { Ok(()) } else { Err(format!("{} failed", failed.len())) }
}

/// A phone streaming with this state ("_state" in a settings line): the source live and shown, and the plugins told the stream started and
/// what the phone says about itself, as a real start does.
fn streaming_phone(w: &std::rc::Rc<telescope_shell::window::Window>, state: &Value) {
    start_stream(w, "phone:a", Some(state));
}

/// What the phone says about itself, to every plugin, with no stream.
fn tell_phone_state(w: &std::rc::Rc<telescope_shell::window::Window>, state: &Value) {
    {
        let mut st = w.state.borrow_mut();
        for i in 0..st.slots.len() {
            st.call(i, |p, host| p.on_phone_state(host, state));
        }
    }
    w.process();
}

/// A source live and shown, with the plugins told and what its phone says about itself when it is one.
fn start_stream(w: &std::rc::Rc<telescope_shell::window::Window>, source: &str, state: Option<&Value>) {
    {
        let mut st = w.state.borrow_mut();
        st.streams.live.push(source.into());
        st.streams.source_id = Some(source.into());
        st.streams.running = vec![telescope_core::host::RunningCamera { source_id: source.into(), name: source.into(), ..Default::default() }];
        st.streams.phone_state = state.cloned();
        let info = telescope_core::plugin::StreamInfo { source_id: source.into(), url: "url".into(), session: 1 };
        for i in 0..st.slots.len() {
            st.call(i, |p, host| {
                p.on_stream_start(host, &info);
                if let Some(state) = state {
                    p.on_phone_state(host, state);
                }
            });
        }
    }
    w.process();
}

/// Puts properties straight on a card ("_props" in a settings line), for states settings can't reach: a plugin that shows its saved
/// settings only through its own events. Colour grading's wheel-x and wheel-y also get their wheel-colour.
fn card_props(w: &std::rc::Rc<telescope_shell::window::Window>, plugin: &str, props: &Option<Value>) {
    let Some(Value::Object(props)) = props else { return };
    let mut props = props.clone();
    if let (true, Some(x), Some(y)) = (plugin == "colour_grading", props.get("wheel-x").and_then(Value::as_array), props.get("wheel-y").and_then(Value::as_array)) {
        let colours: Vec<Value> = x.iter().zip(y).map(|(x, y)| json!(telescope_effects::colour_grading::wheel_colour(x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0), 1.6))).collect();
        props.insert("wheel-colour".into(), Value::Array(colours));
    }
    for (key, value) in &props {
        w.set_card_property(plugin, "card", key, value);
    }
}

/// `scenes OUT --setup-clip LINES [--scale S]`: the Get set up stages and the Add phone dialog as the site's setup clip shows them, in a 1300 x 760 window. The file's one line is the streaming phone's state.
fn setup_clip_scenes(line: &str) -> Result<Vec<Scene>, String> {
    let mut state: Value = serde_json::from_str(line).map_err(|e| format!("the phone's state isn't JSON: {e}"))?;
    state["name"] = json!("Pixel 9 Pro");
    SITE_PHONE.store(true, std::sync::atomic::Ordering::Relaxed);
    let window = move |id: &'static str, phone: bool, vcam: bool, stream: bool| {
        let state = state.clone();
        Scene::new(id, move || {
            let (mut config, state) = (main_window_config(phone), state.clone());
            if phone {
                config["plugin_configs"]["connection"]["phones"][0]["name"] = json!("Pixel 9 Pro");
            }
            config["plugin_configs"]["connection"]["computer_id"] = json!("computer-id");
            config["plugin_configs"]["connection"]["computer_name"] = json!("Studio PC");
            if stream {
                config["plugin_configs"]["onboarding"] = json!({"streamed": true});
            }
            let link = if phone { SceneLink { answer: Some(res(PhoneStatus::Ready, Some("wifi"), None)), adb: true, network: true, pairs: false, stills: false, cable: &[], found: None, aoa: None, paired: 0 } } else { quiet() };
            Setup { page: Page::WindowTop, then: Some(Box::new(move |w| {
                telescope_shell::scenes::hold_still(w);
                if phone {
                    w.emit(telescope_core::event::Event::PhonesChanged { count: 1 });
                }
                if stream {
                    streaming_phone(w, &state);
                    w.emit(telescope_core::event::Event::StreamConnected { source_id: "phone:a".into() });
                    w.process();
                    telescope_shell::scenes::show_live(w, "30", "7.8 Mbps");
                }
            })), ..Setup::window(Some(services_with(link, Changes { vcam_ready: vcam, ..Changes::default() })), config, 1300.0, 760.0) }
        })
    };
    Ok(vec![
        window("s1-checking", false, false, false),
        window("s2-vcam", false, true, false),
        window("s3-paired", true, true, false),
        window("s4-live", true, true, true),
        Scene::new("d-add", || add_phone(true, true)),
        Scene::new("d-paired", || add_phone_pairing(true, true, true)),
    ])
}

/// `scenes OUT --site-window LINES [--scale S]`: the wide streaming window of the site's first screen, once per line of phone state. A state with "_idle" isn't streaming yet, "_on" has settings by plugin to switch some on and "_size" is the window's.
fn site_window_scenes(lines: &str) -> Result<Vec<Scene>, String> {
    lines.lines().filter(|l| !l.trim().is_empty()).enumerate().map(|(i, line)| {
        let state: Value = serde_json::from_str(line).map_err(|e| format!("the phone's state isn't JSON: {e}"))?;
        Ok(Scene::new(format!("window-{i}"), move || {
            let (mut config, state) = (main_window_config(true), state.clone());
            config["plugin_configs"]["connection"]["phones"][0]["name"] = json!("My phone");
            config["plugin_configs"]["onboarding"] = json!({"streamed": true});
            let on = state["_on"].as_object().cloned().unwrap_or_default();
            if !on.is_empty() {
                for (plugin, settings) in &on {
                    config["plugin_configs"][plugin] = settings.clone();
                }
                config["selected_device"] = json!("phone-1");
                config["devices"] = json!({"phone-1": {"plugin_configs": on}});
                config = with_plugins_on(config, &on.keys().map(String::as_str).collect::<Vec<_>>());
            }
            let changes = Changes { vcam_ready: true, every_card: !on.is_empty(), all: !on.is_empty(), ..Changes::default() };
            let size = |i: usize, usual: f32| state["_size"][i].as_f64().map_or(usual, |v| v as f32);
            let (width, height) = (size(0, 1640.0), size(1, 740.0));
            let link = SceneLink { answer: Some(res(PhoneStatus::Ready, Some("wifi"), None)), adb: true, network: true, ..SceneLink::default() };
            Setup { page: Page::WindowTop, every_optional: on.is_empty(), then: Some(Box::new(move |w| {
                telescope_shell::scenes::hold_still(w);
                w.emit(telescope_core::event::Event::PhonesChanged { count: 1 });
                if state.get("_idle").is_some() {
                    tell_phone_state(w, &state);
                    return;
                }
                streaming_phone(w, &state);
                w.emit(telescope_core::event::Event::StreamConnected { source_id: "phone:a".into() });
                w.process();
                telescope_shell::scenes::show_live(w, "30", "7.8 Mbps");
                if state["_on"].is_object() {
                    show_load(w, &[(Part::Connection, 45), (Part::Card, 22), (Part::Processor, 9), (Part::Memory, 2)]);
                }
            })), ..Setup::window(Some(services_with(link, changes)), config, width, height) }
        }))
    }).collect()
}

/// Where how-to clips start (`scenes --play`): a computer that is set up, with no phone yet ("start-empty") or one phone paired ("start-paired"). TELESCOPE_START_LOOK picks the start animation.
fn starts() -> Vec<Scene> {
    let start = |id: &'static str, phone: bool| Scene::new(id, move || {
        SITE_PHONE.store(true, std::sync::atomic::Ordering::Relaxed);
        let mut config = main_window_config(phone);
        config["plugin_configs"]["connection"]["computer_id"] = json!("computer-id");
        config["plugin_configs"]["connection"]["computer_name"] = json!("Studio PC");
        if let Ok(look) = std::env::var("TELESCOPE_START_LOOK") {
            config["plugin_configs"]["setup"]["appearance"]["start"] = json!(look);
        }
        if phone {
            config["plugin_configs"]["connection"]["phones"][0]["name"] = json!(site_phone_name());
            config["plugin_configs"]["onboarding"] = json!({"streamed": true});
        }
        let link = SceneLink { answer: Some(res(PhoneStatus::Ready, Some("wifi"), None)), adb: true, network: true, ..SceneLink::default() };
        Setup { page: Page::WindowTop, then: Some(Box::new(|w| wait(w, 400))),
                ..Setup::window(Some(services_with(link, Changes { vcam_ready: true, sources: true, ..Changes::default() })), config, 1300.0, 760.0) }
    });
    vec![start("start-empty", false), start("start-paired", true)]
}

/// What happens outside the app in a how-to clip.
fn cue(name: &str) -> bool {
    match name {
        "phone-pairs" => PHONE_SCANS.store(true, std::sync::atomic::Ordering::Relaxed),
        name if name.starts_with("start-") => start_cue(&name[6..]),
        _ => return false,
    }
    true
}

/// A start's steps: "1" to "3" its steps, "slow", "failed", "stopped", or "live" with the first picture (1600 x 900 RGB in the file
/// TELESCOPE_START_PICTURE names, TELESCOPE_START_STATE has the phone's state).
fn start_cue(step: &str) {
    telescope_shell::window::with_window(|w| {
        let status = |text: &str| w.set("status", tr(text).field("seconds", "1"));
        match step {
            "1" => {
                w.show_streaming(1);
                status("Starting the phone's camera\u{2026}");
            }
            "2" => status("Phone's camera is opening... ({seconds}s)"),
            "3" => status("Connecting..."),
            "slow" => {
                w.set_card_property("preview", "card", "start-text", &json!(tr("Camera is opening")));
            }
            "failed" => {
                w.show_idle_button();
                status("Not streaming");
                w.set_card_property("preview", "card", "start-text", &json!(tr("Couldn't start streaming")));
            }
            "stopped" => {
                w.show_idle_button();
                status("Not streaming");
                w.set_card_property("preview", "card", "has-frame", &json!(false));
            }
            _ => {
                // Frames one after another in one file: "live" shows the first, every "next" the one after
                static AT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                let read = |name: &str| std::env::var(name).ok().and_then(|path| std::fs::read(path).ok()).unwrap_or_default();
                if step == "live" {
                    if let Ok(state) = serde_json::from_slice::<Value>(&read("TELESCOPE_START_STATE")) {
                        streaming_phone(w, &state);
                    }
                    telescope_shell::scenes::show_live(w, "30", "7.8 Mbps");
                }
                const BYTES: usize = 1600 * 900 * 3;
                let at = AT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mut picture = vec![0; BYTES];
                let file = std::env::var("TELESCOPE_START_PICTURE").ok().and_then(|path| std::fs::File::open(path).ok());
                let there = file.is_some_and(|mut f| {
                    use std::io::{Read, Seek};
                    let frames = f.metadata().map_or(1, |m| (m.len() as usize / BYTES).max(1));
                    f.seek(std::io::SeekFrom::Start((at.min(frames - 1) * BYTES) as u64)).is_ok() && f.read_exact(&mut picture).is_ok()
                });
                if there {
                    w.show_first_picture(&picture, 1600, 900);
                }
                if step == "next" {
                    return;
                }
            }
        }
        let step = match step { "failed" => -1, "stopped" => 0, "slow" => 2, "live" => 3, n => n.parse().unwrap_or(0) };
        w.set_card_property("preview", "card", "start-step", &json!(step));
    });
}

/// The scene with its window at this size, for the ones that draw a window and not a part of one.
fn resized(scene: Scene, width: f32, height: Option<f32>) -> Scene {
    let Scene { id, build } = scene;
    Scene::new(id, move || {
        let mut setup = build();
        if matches!(setup.page, Page::Window | Page::WindowTop | Page::Settings(_) | Page::SettingsSearch { .. }) {
            setup.width = width;
            setup.height = height.unwrap_or(setup.height);
        }
        setup
    })
}

/// `scenes --play ID [--size WxH] [--scale S]`: that scene's window, or one of starts(), driven by commands on stdin (telescope_shell::play).
fn run_play(words: &[String]) -> Result<(), String> {
    let value = |flag: &str| words.iter().position(|w| w == flag).and_then(|i| words.get(i + 1));
    // the how-to clips show a code people can scan
    telescope_core::version::link_newest();
    let id = value("--play").ok_or("--play needs a scene")?;
    let scale = value("--scale").map_or(Ok(2.0), |s| s.parse::<f32>().map_err(|_| format!("not a scale: {s}")))?;
    let mut scene = starts().into_iter().chain(all()).find(|s| &s.id == id).ok_or_else(|| format!("no such scene: {id}"))?;
    if let Some(size) = value("--size") {
        let (width, height) = size.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))).ok_or_else(|| format!("not a size: {size}"))?;
        scene = resized(scene, width, Some(height));
    }
    telescope_shell::play::play(&scene, scale, &cue, std::io::stdin().lock(), std::io::stdout().lock())
}

/// The 3D and Browser camera cards with the code for a link that leads nowhere, at the usual and a narrow card width.
fn link_scenes(scenes: &mut Vec<Scene>) {
    for (end, width) in [("", CARD_WIDTH), ("-narrow", 300.0)] {
        for (id, plugin, port) in [("link-headset", "stereo", 7483), ("link-browser", "browser_camera", 7481)] {
            scenes.push(Scene::new(format!("{id}{end}"), move || {
                let mut config = main_window_config(true);
                config["plugins"] = json!({"on": ["stereo"]});
                let then = move |w: &std::rc::Rc<telescope_shell::window::Window>| {
                    if plugin == "browser_camera" {
                        w.emit(telescope_core::Event::SelectSource { source_id: telescope_core::source::BROWSER_SOURCE.into() });
                    }
                    let url = format!("https://192.0.2.25:{port}/#example-token-example-to");
                    let (cells, size) = telescope_core::qr::encode(&url);
                    let props = if plugin == "stereo" {
                        json!({"on": true, "headset": true, "headset-problem": "", "headset-url-shown": true, "headset-url-text": url, "headset-qr-cells": cells,
                               "headset-qr-size": size, "headset-address-shown": true, "headset-addresses": ["192.0.2.25", "198.51.100.7"]})
                    } else {
                        json!({"status-text": tr("Waiting for a browser"), "status-kind": "status_dim", "url": url, "link-short": format!("desk.local:{port}"),
                               "ip-short": format!("192.0.2.25:{port}"), "away-short": "", "new-link-enabled": true, "qr-cells": cells, "qr-size": size})
                    };
                    card_props(w, plugin, &Some(props));
                };
                let services = services_with(quiet(), Changes { links: true, ..Changes::default() });
                Setup { page: Page::Card { plugin: plugin.into() }, then: Some(Box::new(then)), ..Setup::window(Some(services), config, width, 900.0) }
            }));
        }
    }
}

/// The command: OUT, then scene ids (all of them when none), then --scale with one or more factors (1 and 1.5), --controls to write where
/// each picture's controls are next to it, and --width N to draw the scenes that are a whole window at another width; or
/// --hidden to put each window away and back and compare it (check_hidden); or --list for what list() says; or --card (see run_card); or --play (run_play); or --setup-clip (setup_clip_scenes); or --site-window (site_window_scenes).
pub fn run(words: &[String]) -> Result<(), String> {
    if words.first().map(String::as_str) == Some("--list") {
        println!("{}", list());
        return Ok(());
    }
    if words.first().map(String::as_str) == Some("--play") {
        return run_play(words);
    }
    let Some(out) = words.first() else {
        return Err("usage: telescope-rs scenes OUT [ids] [--scale 1 1.5] [--controls] [--width 560]".into());
    };
    if words.iter().any(|w| w == "--card") {
        return run_card(out, &words[1..]);
    }
    let file_after = |flag: &str| words.iter().position(|w| w == flag).map(|i| words.get(i + 1).ok_or(format!("{flag} needs a file"))).transpose();
    let (site_window, setup_clip) = (file_after("--site-window")?, file_after("--setup-clip")?);
    if let Some(file) = site_window.or(setup_clip) {
        telescope_core::version::link_newest();
        let lines = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
        let scenes = if site_window.is_some() { site_window_scenes(&lines)? } else { setup_clip_scenes(&lines)? };
        let scale = words.iter().position(|w| w == "--scale").and_then(|i| words.get(i + 1)).and_then(|s| s.parse::<f32>().ok()).unwrap_or(2.0);
        let (n, failed) = telescope_shell::scenes::render_with(&scenes, &[scale], std::path::Path::new(out), words.iter().any(|w| w == "--controls"))?;
        for line in &failed {
            eprintln!("couldn't render {line}");
        }
        println!("{n} pictures in {out}/{scale}x");
        return if failed.is_empty() { Ok(()) } else { Err(format!("{} failed", failed.len())) };
    }
    let (mut ids, mut scales, mut in_scales, mut controls, mut check, mut hidden, mut width) = (Vec::new(), Vec::new(), false, false, false, false, None);
    let mut rest = words[1..].iter();
    while let Some(w) = rest.next() {
        if w == "--controls" {
            controls = true;
        } else if w == "--check" {
            check = true;
        } else if w == "--hidden" {
            hidden = true;
        } else if w == "--width" {
            width = Some(rest.next().and_then(|n| n.parse::<f32>().ok()).ok_or("--width needs a number")?);
        } else if w == "--scale" {
            in_scales = true;
        } else if in_scales {
            scales.push(w.parse::<f32>().map_err(|_| format!("not a scale: {w}"))?);
        } else {
            ids.push(w.clone());
        }
    }
    if scales.is_empty() {
        scales = vec![1.0, 1.5];
    }
    let mut scenes = all();
    if !ids.is_empty() {
        let unknown: Vec<&String> = ids.iter().filter(|id| !scenes.iter().any(|s| &s.id == *id)).collect();
        if !unknown.is_empty() {
            return Err(format!("no such scene: {}", unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
        }
        scenes.retain(|s| ids.contains(&s.id));
    }
    if let Some(width) = width {
        scenes = scenes.into_iter().map(|s| resized(s, width, None)).collect();
    }
    if check {
        return check_scenes(&scenes, std::path::Path::new(out));
    }
    if hidden {
        return check_hidden(&scenes, std::path::Path::new(out));
    }
    let (n, failed) = telescope_shell::scenes::render_with(&scenes, &scales, std::path::Path::new(out), controls)?;
    for line in &failed {
        eprintln!("couldn't render {line}");
    }
    println!("{n} pictures in {out}");
    if failed.is_empty() { Ok(()) } else { Err(format!("{} failed", failed.len())) }
}

/// `scenes OUT --hidden`: what isn't as it was once a scene's window was put away and built again, with both pictures in OUT.
fn check_hidden(scenes: &[Scene], out: &std::path::Path) -> Result<(), String> {
    use telescope_shell::scenes::Hidden;
    let (mut same, mut stays, mut wrong) = (0, 0, 0);
    for (id, found) in telescope_shell::scenes::check_hidden(scenes, out)? {
        match found {
            Ok(Hidden::Same) => same += 1,
            Ok(Hidden::Stays(why)) => {
                println!("{id} isn't put away: {why}");
                stays += 1;
            }
            Ok(Hidden::Changed(what)) => {
                println!("{id} CHANGED: {}", what.join("; "));
                wrong += 1;
            }
            Err(why) => {
                println!("{id} FAILED: {why}");
                wrong += 1;
            }
        }
    }
    println!("{same} came back the same, {stays} aren't put away in that state, {wrong} changed or failed");
    if wrong == 0 { Ok(()) } else { Err(format!("{wrong} scenes don't come back as they were")) }
}

/// `scenes OUT --check`: what is wrong in each scene for someone who can't see it or can't use a mouse, and OUT/<id>.txt with what Tab stops at.
fn check_scenes(scenes: &[Scene], out: &std::path::Path) -> Result<(), String> {
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut wrong = 0;
    for (id, walk) in telescope_shell::scenes::check(scenes)? {
        std::fs::write(out.join(format!("{id}.txt")), walk.stops.join("\n")).map_err(|e| e.to_string())?;
        for trouble in &walk.troubles {
            println!("{id}: {trouble}");
        }
        wrong += walk.troubles.len();
    }
    if wrong == 0 { Ok(()) } else { Err(format!("{wrong} things that can't be used with a keyboard or a screen reader")) }
}

fn browser_camera() -> telescope_core::event::SourceName {
    let about = SourceAbout { icon: "wifi".into(), description: tr("Any device with a browser"), added: true, system: "browser".into() };
    telescope_core::event::SourceName { id: telescope_core::source::BROWSER_SOURCE.into(), name: "Browser camera".into(), about }
}

/// What a plugin offers itself, by what its ids start with.
fn offered(w: &std::rc::Rc<telescope_shell::window::Window>, prefix: &str) -> Vec<telescope_core::event::SourceName> {
    w.streams.plugin_sources.borrow().iter().filter(|(id, _)| id.starts_with(prefix)).map(|(id, source)| {
        let source = source.lock().unwrap();
        telescope_core::event::SourceName { id: id.clone(), name: source.name(), about: source.about() }
    }).collect()
}

/// Phones, the Browser camera and webcams as the sources scenes have them: (config, the plugins' sources).
fn sources_setup(phones: usize, webcams: usize) -> (Value, Vec<telescope_core::event::SourceName>) {
    let mut config = main_window_config(false);
    let list: Vec<Value> = (0..phones).map(|i| {
        let name = ["Galaxy S10+", "V2413", "Pixel 8"].get(i).map_or_else(|| format!("Phone {}", i + 1), |n| n.to_string());
        json!({"id": format!("phone-{}", i + 1), "name": name, "token": "token", "ips": [format!("192.168.50.{}", 30 + i)], "active_ip": format!("192.168.50.{}", 30 + i)})
    }).collect();
    config["plugin_configs"]["connection"] = json!({"computer_id": "computer-id", "computer_name": "Studio PC", "phones": list,
        "selected_phone": if phones > 1 { "phone-2" } else { "phone-1" }});
    let mut sources = vec![browser_camera()];
    for i in 0..webcams {
        let name = ["HD USB Camera", "Integrated Camera"].get(i).map_or_else(|| format!("Camera {}", i + 1), |n| n.to_string());
        sources.push(telescope_core::event::SourceName { id: format!("webcam:cam{i}"), name, about: SourceAbout::found("video", tr("Webcam")).from_system("webcam") });
    }
    (config, sources)
}

/// Two made up programs that share a picture.
struct ScenePrograms;

impl telescope_outputs::spout::Backend for ScenePrograms {
    fn senders(&self) -> Vec<telescope_outputs::spout::Sender> {
        ["gamescope", "Blender"].map(|name| telescope_outputs::spout::Sender { key: name.into(), name: name.into(), width: 1920, height: 1080 }).into()
    }
    fn open(&self, _key: &str) -> Result<Box<dyn telescope_outputs::spout::Reader>, String> {
        Err("no pictures in a scene".into())
    }
}

impl telescope_outputs::spout_send::Backend for ScenePrograms {
    fn open(&self, _name: &str, _width: u32, _height: u32) -> Result<Box<dyn telescope_outputs::spout_send::Sender>, String> {
        Err("no pictures in a scene".into())
    }
}

/// Add a source with the plugin for other programs `on`, on its step then with or without programs `sharing`, or off.
fn add_program(look: &'static str, on: bool, sharing: bool) -> Setup {
    let mut setup = add_source("", json!({"look": look}), false);
    let link = SceneLink { aoa: Some(CableScene::Pick), ..phone_link(false, true, false) };
    setup.services = Some(services_with(link, Changes { sources: true, all: true, ..Changes::default() }));
    setup.every_optional = on;
    if on {
        setup.then = Some(Box::new(move |w| {
            wait(w, 300);
            if !sharing {
                w.emit(telescope_core::Event::PluggedKindSources { kind: "spout".into(), sources: Vec::new(), note: String::new() });
            }
            w.call_ui("connection", "card", "add-source");
            w.call_ui_with("connection", "card", "add-kind-picked", &[json!("system:program")]);
            wait(w, 200);
        }));
    }
    setup
}

/// Programs sharing a picture (PipeWire or Spout): their two cards, the plugin list and what the settings search finds for them.
fn program_scenes(scenes: &mut Vec<Scene>) {
    let changes = Changes { sources: true, every_card: true, stats: true, on_air: true, streaming: true, mcp: true, all: true, ..Changes::default() };
    for (id, plugin, source) in [("program-input", "spout", "spout:gamescope"), ("program-output", "spout_send", "phone-1")] {
        scenes.push(Scene::new(id, move || Setup {
            page: Page::Card { plugin: plugin.into() },
            then: Some(Box::new(move |w| {
                w.emit(telescope_core::Event::SourceSelected { source_id: source.into() });
            })),
            ..Setup::window(Some(services_with(quiet(), changes)), main_window_config(true), CARD_WIDTH, 400.0)
        }));
    }
    for look in ["dark", "classic", "oled", "light"] {
        scenes.push(Scene::new(format!("program-add-{look}"), move || add_program(look, false, false)));
        scenes.push(Scene::new(format!("program-add-now-{look}"), move || add_program(look, true, true)));
        scenes.push(Scene::new(format!("program-add-none-{look}"), move || add_program(look, true, false)));
    }
    scenes.push(Scene::new("program-picker", move || {
        let (config, sources) = sources_setup(2, 1);
        Setup {
            page: Page::Picker { label: "Source".into(), size: (420.0, 600.0) },
            then: Some(Box::new(move |w| {
                wait(w, 300);
                let mut all = sources.clone();
                all.extend(offered(w, "spout:"));
                w.emit(telescope_core::Event::StreamSourcesChanged { sources: all });
            })),
            ..Setup::window(Some(services_with(quiet(), changes)), config, WIDTH_THREE_COL, 700.0)
        }
    }));
    scenes.push(Scene::new("obs-camera-picker", move || {
        let (config, mut sources) = sources_setup(2, 1);
        sources.push(telescope_core::event::SourceName { id: format!("webcam:{}", telescope_outputs::webcams::OBS_KEY), name: telescope_outputs::linux_setup::OBS_LABEL.into(),
                                                         about: SourceAbout::found("video", tr("Another program")).from_system("program") });
        Setup {
            page: Page::Picker { label: "Source".into(), size: (420.0, 600.0) },
            then: Some(Box::new(move |w| w.emit(telescope_core::Event::StreamSourcesChanged { sources: sources.clone() }))),
            ..Setup::window(Some(services_with(quiet(), changes)), config, WIDTH_THREE_COL, 700.0)
        }
    }));
    scenes.push(Scene::new("program-plugins", move || Setup {
        page: Page::Settings("plugins".into()),
        ..Setup::window(Some(services_with(quiet(), changes)), with_photos_off(main_window_config(true)), SETTINGS_SIZE.0, 2100.0)
    }));
    for query in ["pipewire", "spout", "obs", "share", "virtual camera", "output"] {
        scenes.push(Scene::new(format!("program-search-{}", query.replace(' ', "-")), move || Setup {
            page: Page::SettingsSearch { tab: "general".into(), query: query.into() },
            ..Setup::window(Some(services_with(quiet(), changes)), with_photos_off(main_window_config(true)), SETTINGS_SIZE.0, SETTINGS_SIZE.1)
        }));
    }
}

fn sources_scenes(scenes: &mut Vec<Scene>) {
    for (id, phones, webcams) in [("sources-picker", 3, 2), ("sources-picker-many", 20, 100)] {
        scenes.push(Scene::new(id, move || {
            let (config, sources) = sources_setup(phones, webcams);
            Setup {
                page: Page::Picker { label: "Source".into(), size: (420.0, 600.0) },
                then: Some(Box::new(move |w| {
                    w.emit(telescope_core::Event::StreamSourcesChanged { sources: sources.clone() });
                })),
                ..Setup::window(Some(services(quiet())), config, WIDTH_THREE_COL, 700.0)
            }
        }));
    }
    for (id, phones, webcams) in [("sources-settings", 3, 2), ("sources-settings-many", 40, 60)] {
        scenes.push(Scene::new(id, move || {
            let (mut config, sources) = sources_setup(phones, webcams);
            config["plugin_configs"]["connection"]["hidden_sources"] = json!(["webcam:cam1"]);
            Setup {
                page: Page::Settings("sources".into()),
                then: Some(Box::new(move |w| {
                    w.emit(telescope_core::Event::StreamSourcesChanged { sources: sources.clone() });
                    w.emit(telescope_core::Event::FoundKindSources { kind: "found".into(), sources: vec![
                        telescope_core::event::FoundSource { id: "found:pixel".into(), name: "Pixel 8".into(), kind: "Phone with Telescope".into(), address: "192.168.50.20".into(), icon: String::new() }] });
                    telescope_shell::settings::open(w, "sources");
                })),
                ..Setup::window(Some(services(quiet())), config, 940.0, 830.0)
            }
        }));
    }
    // One of each kind of source nobody has named, with made up names
    scenes.push(Scene::new("sources-picker-kinds", || kinds_setup(Page::Picker { label: "Source".into(), size: (420.0, 640.0) }, WIDTH_THREE_COL)));
    scenes.push(Scene::new("sources-settings-kinds", || kinds_setup(Page::Settings("sources".into()), 940.0)));
    scenes.push(Scene::new("sources-settings-add", || {
        let (config, sources) = sources_setup(3, 2);
        Setup {
            page: Page::SettingsDialog { tab: "sources".into(), call: ("connection".into(), "sources".into(), "add-source".into()), then: vec![],
                                         frame: String::new() },
            then: Some(Box::new(move |w| w.emit(telescope_core::Event::StreamSourcesChanged { sources: sources.clone() }))),
            ..Setup::window(Some(services(quiet())), config, 940.0, 830.0)
        }
    }));
    source_kind_scenes(scenes);
    picture_scenes(scenes);
    source_menu_scenes(scenes);
    program_scenes(scenes);
    lenslink_scenes(scenes);
    network_scenes(scenes);
    no_video_scenes(scenes);
    scrcpy_pair_scenes(scenes);
    link_scenes(scenes);
    // The Connection card for a webcam: one status line, with and without a problem
    for (id, problem) in [("connection-webcam", false), ("connection-webcam-busy", true)] {
        scenes.push(Scene::new(id, move || {
            let (config, sources) = sources_setup(3, 2);
            Setup {
                page: Page::Card { plugin: "connection".into() },
                then: Some(Box::new(move |w| {
                    w.emit(telescope_core::Event::StreamSourcesChanged { sources: sources.clone() });
                    w.emit(telescope_core::Event::SelectSource { source_id: "webcam:cam0".into() });
                    if problem {
                        w.emit(telescope_core::Event::SourceStatus { source_id: "webcam:cam0".into(), kind: "warn".into(), text: "Firefox is using it".into(),
                            detail: "Firefox is using the webcam. Close the webcam there, then start streaming here.".into() });
                    }
                })),
                ..Setup::window(Some(services(quiet())), config, CARD_WIDTH, 400.0)
            }
        }));
    }
}

/// One source of each kind under made up names, with colours a person picked by source id.
fn one_of_each(page: Page, width: f32, height: f32, colours: Value, then: fn(&std::rc::Rc<telescope_shell::window::Window>)) -> Setup {
    let (mut config, mut sources) = sources_setup(2, 1);
    let connection = &mut config["plugin_configs"]["connection"];
    connection["phones"][0]["name"] = json!("Desk phone");
    connection["phones"][1]["name"] = json!("Kitchen phone");
    connection["source_names"] = json!({"network:1": "Garden camera", "webcam:cam0": "Monitor webcam"});
    if colours.as_object().is_some_and(|c| !c.is_empty()) {
        connection["source_colours"] = colours;
    }
    config["plugin_configs"]["lenslink"] = json!({"phones": [{"id": "lenslink:1", "name": "Piano iPhone", "address": "192.0.2.20"}]});
    config["plugin_configs"]["network_stream"] = json!({"streams": [{"id": "network:1", "protocol": "rtsp", "address": "rtsp://192.0.2.21:8554/stream"}]});
    sources.push(telescope_core::event::SourceName { id: "spout:game".into(), name: "Space game".into(), about: SourceAbout::found("monitor", "Program".into()).from_system("program") });
    Setup {
        page,
        then: Some(Box::new(move |w| {
            let mut all = sources.clone();
            all.extend(offered(w, "lenslink:"));
            all.extend(offered(w, "network:"));
            w.emit(telescope_core::Event::StreamSourcesChanged { sources: all });
            then(w);
        })),
        ..Setup::window(Some(services(quiet())), config, width, height)
    }
}

fn source_kind_scenes(scenes: &mut Vec<Scene>) {
    scenes.push(Scene::new("sources-kinds-tiles", || one_of_each(Page::WindowTop, 1000.0, 300.0, json!({}), |w| {
        let tile = |id: &str, name: &str, output: &str, focused: bool| json!({"id": id, "name": name, "icon": if focused { "phone" } else if id == "network:1" { "stream" } else { "video" },
            "system": if focused { "android" } else if id == "network:1" { "network" } else { "webcam" }, "colour": "", "output": output, "stop-label": format!("Stop streaming {name}"), "state": "Live", "kind": "status_ok",
            "focused": focused, "joined": false, "layouts": [], "layout": -1});
        let tiles = json!([tile("phone-1", "Desk phone", "to Telescope", true), tile("webcam:cam0", "Monitor webcam", "to Telescope #2", false),
                           tile("network:1", "Garden camera", "to Telescope #3", false)]);
        let _ = w.ui.set_property("tiles", telescope_shell::slint_source::from_json(&tiles));
    })));
}

/// The menu of a row in the Sources tab and what it opens, at the top of the window and at the bottom of a short one.
fn source_menu_scenes(scenes: &mut Vec<Scene>) {
    let own = || json!({"phone-2": "rose", "webcam:cam0": "yellow"});
    let pages: [(&str, f32, &[&str]); 6] = [
        ("sources-menu", 720.0, &["More for Garden camera"]),
        ("sources-menu-up", 430.0, &["More for Garden camera"]),
        ("sources-colour", 720.0, &["More for Kitchen phone", "Colour"]),
        ("sources-colour-webcam", 720.0, &["More for Monitor webcam", "Colour"]),
        ("sources-rename", 720.0, &["More for Kitchen phone", "Rename"]),
        ("sources-remove", 720.0, &["More for Kitchen phone", "Remove"]),
    ];
    let page = |press: &[&str], hover: &str| Page::SettingsPress { tab: "sources".into(), press: press.iter().map(|p| p.to_string()).collect(), hover: hover.into() };
    for (id, height, press) in pages {
        scenes.push(Scene::new(id, move || {
            one_of_each(page(press, ""), 940.0, height, own(), |_| {})
        }));
    }
    for (id, hover) in [("sources-more-tip", "More for Garden camera"), ("sources-more-tip-webcam", "More for Monitor webcam")] {
        scenes.push(Scene::new(id, move || one_of_each(page(&[], hover), 940.0, 720.0, own(), |_| {})));
    }
    scenes.push(Scene::new("sources-coloured", move || one_of_each(Page::Settings("sources".into()), 940.0, 720.0, own(), |_| {})));
}

/// One of each kind of source, under the names they give themselves.
fn kinds_setup(page: Page, width: f32) -> Setup {
    let (mut config, _) = sources_setup(1, 0);
    let plugins = &mut config["plugin_configs"];
    plugins["connection"]["phones"][0]["name"] = json!("Slab 4");
    plugins["connection"]["added_sources"] = json!(["browser", "scrcpy"]);
    plugins["browser_camera"] = json!({"cameras": [{"id": "browser:2", "number": 2}], "devices": {
        "browser": {"browser": "Firefox", "system": "Android"}, "browser:2": {"browser": "Safari", "system": "iPhone"}}});
    plugins["network_stream"] = json!({"streams": [
        {"id": "network:1", "protocol": "rtsp", "address": "rtsp://192.0.2.20/live", "named": {"title": "Back garden", "settled": true}},
        {"id": "network:2", "protocol": "rtsp", "address": "rtsp://192.0.2.21/live"},
        {"id": "network:3", "protocol": "http", "address": "http://shed-pi.local:8080/video"},
        {"id": "network:4", "protocol": "rtmp", "address": "1935", "named": {"app": "OBS", "device": "studio-laptop", "sender": "192.0.2.30", "settled": true}},
        {"id": "network:5", "protocol": "srt", "address": "9000"},
    ]});
    plugins["lenslink"] = json!({"phones": [{"id": "lenslink:1", "name": "iPhone", "address": "192.0.2.40", "announced": "iPhone"}]});
    plugins["mobcam"] = json!({"phones": [{"id": "mobcam:1", "name": "iPhone", "udid": "made-up"}]});
    plugins["scrcpy"] = json!({"device": "made-up", "phones": {"made-up": {"name": "Tablo 9"}}});
    let found = [("webcam:1", "Integrated Camera", "video", tr("Webcam")), ("webcam:2", "Integrated Camera (infrared)", "video", tr("Webcam")),
                 ("webcam:3", "Capture card", "video", tr("Webcam")), ("webcam:gphoto2-1", "Mirrorless M1", "video", tr("Camera"))];
    Setup {
        page,
        then: Some(Box::new(move |w| {
            let mut sources = offered(w, "");
            sources.sort_by(|a, b| a.id.cmp(&b.id));
            sources.extend(found.iter().map(|(id, name, icon, kind)| telescope_core::event::SourceName {
                id: (*id).into(), name: (*name).into(), about: SourceAbout::found(icon, kind.clone()).from_system("webcam") }));
            w.emit(telescope_core::Event::StreamSourcesChanged { sources });
            if width < 1000.0 {
                telescope_shell::settings::open(w, "sources");
            }
        })),
        ..Setup::window(Some(services_with(quiet(), Changes { sources: true, ..Changes::default() })), config, width, 830.0)
    }
}

/// An added iPhone and one announcing itself, both made up.
fn lenslink_setup(page: Page, width: f32, height: f32, pick: bool, call: fn(&std::rc::Rc<telescope_shell::window::Window>)) -> Setup {
    let (mut config, sources) = sources_setup(1, 1);
    config["plugin_configs"]["connection"]["computer_name"] = json!("Studio PC");
    config["plugin_configs"]["connection"]["phones"][0]["name"] = json!("My phone");
    if pick {
        config["plugin_configs"]["connection"]["selected_phone"] = json!("lenslink:1");
    }
    config["plugin_configs"]["lenslink"] = json!({"phones": [{"id": "lenslink:1", "name": "Desk iPhone", "address": "192.168.1.20"}]});
    Setup {
        page,
        then: Some(Box::new(move |w| {
            // Next to the LensLink source the plugin offers itself
            let mut all = sources.clone();
            all.extend(offered(w, "lenslink:"));
            w.emit(telescope_core::Event::StreamSourcesChanged { sources: all });
            w.emit(telescope_core::Event::FoundKindSources { kind: "lenslink".into(), sources: vec![telescope_core::event::FoundSource {
                id: "lenslink:iPad".into(), name: "iPad".into(), kind: "iPhone with LensLink".into(), address: "192.168.1.30".into(), icon: "video".into() }] });
            if pick {
                w.emit(telescope_core::Event::SelectSource { source_id: "lenslink:1".into() });
            }
            call(w);
        })),
        ..Setup::window(Some(services(quiet())), config, width, height)
    }
}

fn lenslink_scenes(scenes: &mut Vec<Scene>) {
    let dialog = || Page::Dialog { frame: "DialogFrame".into(), owner: "ConnectionCard".into() };
    scenes.push(Scene::new("lenslink-picker", || {
        lenslink_setup(Page::Picker { label: "Source".into(), size: (420.0, 360.0) }, WIDTH_THREE_COL, 700.0, true, |_| {})
    }));
    scenes.push(Scene::new("lenslink-card", || lenslink_setup(Page::Card { plugin: "connection".into() }, CARD_WIDTH, 400.0, true, |_| {})));
    scenes.push(Scene::new("lenslink-step", move || {
        lenslink_setup(dialog(), WIDTH_THREE_COL, 900.0, false, |w| {
            w.call_ui("connection", "card", "add-source");
            w.call_ui_with("connection", "card", "add-kind-picked", &[json!("lenslink")]);
        })
    }));
    scenes.push(Scene::new("lenslink-step-plugged", move || {
        lenslink_setup(dialog(), WIDTH_THREE_COL, 900.0, false, |w| {
            w.call_ui("connection", "card", "add-source");
            w.call_ui_with("connection", "card", "add-kind-picked", &[json!("lenslink")]);
            w.emit(telescope_core::Event::PluggedKindSources { kind: "lenslink".into(), note: String::new(), sources: vec![telescope_core::event::FoundSource {
                id: "lenslink:usb:1".into(), name: "iPhone".into(), kind: "iPhone with LensLink".into(), address: "USB".into(), icon: "video".into() }] });
        })
    }));
    scenes.push(Scene::new("lenslink-step-cable-note", move || {
        lenslink_setup(dialog(), WIDTH_THREE_COL, 900.0, false, |w| {
            w.call_ui("connection", "card", "add-source");
            w.call_ui_with("connection", "card", "add-kind-picked", &[json!("lenslink")]);
            w.emit(telescope_core::Event::PluggedKindSources { kind: "lenslink".into(), sources: Vec::new(),
                note: "Install Apple Devices or iTunes to use a USB cable.".into() });
        })
    }));
    scenes.push(Scene::new("lenslink-step-error", move || {
        lenslink_setup(dialog(), WIDTH_THREE_COL, 900.0, false, |w| {
            w.call_ui("connection", "card", "add-source");
            w.call_ui_with("connection", "card", "add-kind-picked", &[json!("lenslink")]);
            w.call_ui_with("connection", "card", "add-address", &[json!("desk phone")]);
        })
    }));
    scenes.push(Scene::new("lenslink-sources-tab", || {
        lenslink_setup(Page::Settings("sources".into()), 940.0, 830.0, true, |w| telescope_shell::settings::open(w, "sources"))
    }));
}

/// Three made-up streams added in Add a source.
fn network_setup(page: Page, width: f32, height: f32, call: fn(&std::rc::Rc<telescope_shell::window::Window>)) -> Setup {
    let (mut config, sources) = sources_setup(1, 1);
    config["plugin_configs"]["connection"]["computer_name"] = json!("Studio PC");
    config["plugin_configs"]["connection"]["phones"][0]["name"] = json!("My phone");
    config["plugin_configs"]["connection"]["phones"][0]["ips"] = json!(["192.0.2.30"]);
    config["plugin_configs"]["connection"]["phones"][0]["active_ip"] = json!("192.0.2.30");
    config["plugin_configs"]["network_stream"] = json!({"streams": [
        {"id": "network:1", "protocol": "rtsp", "address": "rtsp://192.0.2.20:8554/stream"},
        {"id": "network:2", "protocol": "srt", "address": "9000"},
        {"id": "network:3", "protocol": "rtmp", "address": "1935"},
    ]});
    Setup {
        page,
        then: Some(Box::new(move |w| {
            // Next to the sources the plugin offers itself
            let mut all = sources.clone();
            all.extend(offered(w, "network:"));
            all.sort_by(|a, b| a.id.cmp(&b.id));
            w.emit(telescope_core::Event::StreamSourcesChanged { sources: all });
            call(w);
        })),
        ..Setup::window(Some(services(quiet())), config, width, height)
    }
}

/// Opens the Network stream step and clicks the protocol at `choice`, with `entered` in the field and Add pressed.
fn network_step(w: &std::rc::Rc<telescope_shell::window::Window>, choice: usize, entered: &str) {
    let size = (WIDTH_THREE_COL, 900.0);
    w.call_ui("connection", "card", "add-source");
    w.call_ui_with("connection", "card", "add-kind-picked", &[json!("network")]);
    let protocol = ["RTSP", "SRT", "RTMP", "HTTP"][choice];
    if choice > 0 {
        assert!(telescope_shell::scenes::click(w, &format!("Protocol: {protocol}"), size), "no {protocol} to click");
    }
    if !entered.is_empty() {
        let label = if choice == 0 { "RTSP address" } else { "Port to listen on" };
        assert!(telescope_shell::scenes::fill_field(w, label, entered, size), "no field called {label}");
        w.call_ui_with("connection", "card", "add-address", &[json!(entered)]);
    }
}

fn network_scenes(scenes: &mut Vec<Scene>) {
    let dialog = || Page::Dialog { frame: "DialogFrame".into(), owner: "ConnectionCard".into() };
    scenes.push(Scene::new("network-step-rtsp", move || network_setup(dialog(), WIDTH_THREE_COL, 900.0, |w| network_step(w, 0, ""))));
    scenes.push(Scene::new("network-step-srt", move || network_setup(dialog(), WIDTH_THREE_COL, 900.0, |w| network_step(w, 1, ""))));
    scenes.push(Scene::new("network-step-rtmp", move || network_setup(dialog(), WIDTH_THREE_COL, 900.0, |w| network_step(w, 2, ""))));
    scenes.push(Scene::new("network-step-http", move || network_setup(dialog(), WIDTH_THREE_COL, 900.0, |w| network_step(w, 3, ""))));
    scenes.push(Scene::new("network-step-rtsp-error", move || {
        network_setup(dialog(), WIDTH_THREE_COL, 900.0, |w| network_step(w, 0, "http://192.0.2.20"))
    }));
    scenes.push(Scene::new("network-step-port-error", move || network_setup(dialog(), WIDTH_THREE_COL, 900.0, |w| network_step(w, 1, "80"))));
    // Change address on the RTSP stream and on the SRT one, from the Sources tab
    for (id, stream) in [("network-edit-rtsp", "network:1"), ("network-edit-srt", "network:2")] {
        scenes.push(Scene::new(id, move || {
            // The camera's password shows as stars
            let mut setup = network_setup(Page::Settings("sources".into()), 940.0, 830.0, |_| {});
            setup.config["plugin_configs"]["network_stream"]["streams"][0]["address"] = json!("rtsp://admin:hunter2@192.0.2.20:8554/stream");
            setup.page = Page::SettingsDialog { tab: "sources".into(), call: ("connection".into(), "sources".into(), "edit-address".into()),
                                                then: vec![("edit-address".into(), vec![json!(stream)])], frame: "DialogFrame".into() };
            setup
        }));
    }
    scenes.push(Scene::new("network-sources-tab", || {
        network_setup(Page::Settings("sources".into()), 940.0, 830.0, |w| telescope_shell::settings::open(w, "sources"))
    }));
}

/// A stream at `address` that gives no picture for this reason, in the window or on the Sources tab.
fn no_video_setup(page: Page, address: &'static str, text: &str, mends: telescope_core::source::Mends) -> Setup {
    let (width, height) = if matches!(page, Page::Settings(_)) { (940.0, 420.0) } else { (1000.0, 300.0) };
    let (mut config, sources) = sources_setup(1, 0);
    let connection = &mut config["plugin_configs"]["connection"];
    connection["phones"][0]["name"] = json!("Desk phone");
    connection["phones"][0]["ips"] = json!(["192.168.1.30"]);
    connection["phones"][0]["active_ip"] = json!("192.168.1.30");
    connection["source_names"] = json!({"network:1": "Front door"});
    connection["selected_phone"] = json!("network:1");
    config["plugin_configs"]["network_stream"] = json!({"streams": [{"id": "network:1", "protocol": address.split(':').next(), "address": address}]});
    config["plugin_configs"]["onboarding"] = json!({"streamed": true, "picked": true});
    let trouble = telescope_core::source::Trouble { text: text.into(), mends };
    Setup {
        page,
        then: Some(Box::new(move |w| {
            let mut all = sources.clone();
            all.extend(offered(w, "network:"));
            w.emit(telescope_core::Event::StreamSourcesChanged { sources: all });
            w.emit(telescope_core::Event::SelectSource { source_id: "network:1".into() });
            start_stream(w, "network:1", None);
            w.state.borrow_mut().streams.ids = vec!["network:1".into()];
            let state = telescope_core::event::StreamState { source_id: "network:1".into(), kind: "warn".into(), word: tr("No video"), text: trouble.text.clone() };
            w.emit(telescope_core::Event::StreamStates { states: vec![state] });
            let (title, text, actions) = telescope_shell::streams::no_video_issue("network:1", "Front door", trouble.clone());
            w.show_streaming(1);
            w.set_status(&trouble.text, "warn");
            telescope_shell::scenes::show_banner(w, "stopped:network:1", telescope_core::ui::Issue { title, text, actions, kind: "warn".into(), details: String::new(), tell_dismiss: false });
            wait(w, 600);
            telescope_shell::scenes::hold_still(w);
        })),
        ..Setup::window(Some(services(quiet())), config, width, height)
    }
}

fn no_video_scenes(scenes: &mut Vec<Scene>) {
    use telescope_core::source::Mends;
    let web_page = || tr("That address is a web page. Enter the address of the video itself, which often ends in /video.");
    scenes.push(Scene::new("no-video-web-page", move || no_video_setup(Page::WindowTop, "http://192.168.1.20:8080", &web_page(), Mends::Address)));
    scenes.push(Scene::new("no-video-login", || {
        no_video_setup(Page::WindowTop, "rtsp://192.168.1.20:8554/live", &tr("The camera turned down the user name or password. Check them in the stream address."), Mends::Address)
    }));
    scenes.push(Scene::new("no-video-codec", || {
        let text = tr("That stream is in {codec}, which Telescope can't read. Switch it to H.264 where it's sent from.").field("codec", "AV1");
        no_video_setup(Page::WindowTop, "http://192.168.1.20:8080/live.m3u8", &text, Mends::Person)
    }));
    scenes.push(Scene::new("no-video-sources-tab", move || no_video_setup(Page::Settings("sources".into()), "http://192.168.1.20:8080", &web_page(), Mends::Address)));
}

/// Add a source's step that pairs a phone for Wireless debugging, empty, filled in, working and refused.
fn scrcpy_pair_scenes(scenes: &mut Vec<Scene>) {
    let dialog = || Page::Dialog { frame: "DialogFrame".into(), owner: "ConnectionCard".into() };
    fn open(w: &std::rc::Rc<telescope_shell::window::Window>, fill: bool) {
        w.call_ui("connection", "card", "add-source");
        w.call_ui_with("connection", "card", "add-kind-picked", &[json!(telescope_streams::scrcpy::PAIR_KIND)]);
        if fill {
            let size = (WIDTH_THREE_COL, 900.0);
            assert!(telescope_shell::scenes::fill_field(w, "Pairing address", "192.0.2.20:37099", size), "no address field");
            assert!(telescope_shell::scenes::fill_field(w, "Pairing code", "123456", size), "no code field");
        }
    }
    fn setup(page: Page, call: fn(&std::rc::Rc<telescope_shell::window::Window>)) -> Setup {
        let (config, _) = sources_setup(1, 1);
        Setup {
            page,
            then: Some(Box::new(call)),
            ..Setup::window(Some(services_with(quiet(), Changes { sources: true, ..Changes::default() })), config, WIDTH_THREE_COL, 900.0)
        }
    }
    scenes.push(Scene::new("scrcpy-pair-step", move || setup(dialog(), |w| open(w, false))));
    scenes.push(Scene::new("scrcpy-pair-step-filled", move || setup(dialog(), |w| open(w, true))));
    scenes.push(Scene::new("scrcpy-pair-step-busy", move || {
        setup(dialog(), |w| {
            open(w, true);
            w.emit(telescope_core::Event::SourceStepBusy { kind: telescope_streams::scrcpy::PAIR_KIND.into(), text: "Pairing…".into() });
        })
    }));
    scenes.push(Scene::new("scrcpy-pair-step-error", move || {
        setup(dialog(), |w| {
            open(w, true);
            w.emit(telescope_core::Event::SourceRefused { kind: telescope_streams::scrcpy::PAIR_KIND.into(),
                text: "Wrong code or the pairing window closed on the phone. Open it again and enter the new code.".into() });
        })
    }));
}

#[cfg(test)]
mod tests {
    // The plugins listed under Extras on purpose
    const IN_EXTRAS: [&str; 9] = ["adjustments", "mcp", "monitoring", "onboarding", "presets", "setup", "shortcuts", "stats", "updates"];

    #[test]
    fn the_built_in_plugins_frame_order_is_the_one_written_down() {
        use telescope_core::frame::FrameStage;
        let bus = telescope_core::EventBus::new();
        let s = crate::services(crate::Machine::real(None), telescope_system::shortcuts::RemoteActions::default(), false);
        let mut plugins = telescope_shell::plugins::builtins(Some(&s), &bus.sender());
        plugins.extend((s.plugins)());
        let written = ["desk", "qr_reader", "background", "chroma_key", "fun_pack", "privacy_blur", "name_tag", "composite", "wait_screen"];
        let mut steps: Vec<_> = plugins.iter().map(|p| p.info()).filter(|i| written.contains(&i.name.as_str())).collect();
        assert_eq!(steps.len(), written.len());
        steps.sort_by_key(|i| (i.frame_stage, written.iter().position(|w| *w == i.name)));
        let stages: Vec<FrameStage> = steps.iter().map(|i| i.frame_stage).collect();
        assert!(stages.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(steps.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), written);
        // The window's own: its view before all of them and the colour step between fun_pack and privacy_blur
        assert!(FrameStage::View < stages[0]);
        assert!(steps[4].frame_stage < FrameStage::Colour && FrameStage::Colour < steps[5].frame_stage);
    }

    #[test]
    fn every_built_in_plugin_picks_its_category_and_icon() {
        let bus = telescope_core::EventBus::new();
        // The app's own list, as the real window loads it
        let s = crate::services(crate::Machine::real(None), telescope_system::shortcuts::RemoteActions::default(), false);
        let mut plugins = telescope_shell::plugins::builtins(Some(&s), &bus.sender());
        plugins.extend((s.plugins)());
        assert!(plugins.len() > 25, "{} plugins", plugins.len());
        for plugin in &plugins {
            let info = plugin.info();
            assert!(telescope_core::plugin::PLUGIN_CATEGORIES.iter().any(|(id, _)| *id == info.category), "{} needs a category", info.name);
            // Extras and the plug are what a plugin gets by saying nothing
            assert!(info.category != "extras" || IN_EXTRAS.contains(&info.name.as_str()), "{} needs a category, not Extras by default", info.name);
            assert_ne!(info.icon, "plug", "{} needs an icon, not the plug by default", info.name);
            // The row and the plugin's pins draw Icons.named(name)
            assert!(telescope_ui_kit::is_named(&info.icon), "{} needs an icon the kit has, not {:?}", info.name, info.icon);
        }
    }

    fn slint_text(source: &telescope_core::ui::SlintSource) -> String {
        match source {
            telescope_core::ui::SlintSource::Text(t) => t.clone(),
            telescope_core::ui::SlintSource::File(p) => std::fs::read_to_string(p).unwrap_or_default(),
        }
    }

    /// The icon a plugin's own card puts on its header, from its .slint (the first `icon: Icons.x;` after the card's component).
    fn card_icon(plugin: &mut dyn telescope_core::plugin::Plugin) -> Option<String> {
        use telescope_core::ui::SlintSource;
        let spec = plugin.card()?;
        let text = match &spec.ui.source {
            SlintSource::Text(t) => t.clone(),
            SlintSource::File(p) => std::fs::read_to_string(p).ok()?,
        };
        // The stage has no header of its own; only a standard card has one
        let at = text.find(&format!("component {} inherits Card", spec.ui.component))?;
        let rest = &text[at..];
        let icon = rest.split("icon: Icons.").nth(1)?;
        Some(icon.split(';').next()?.trim().replace('-', "_"))
    }

    #[test]
    fn every_card_takes_its_plugins_group_colour_and_a_main_card_its_icon() {
        let bus = telescope_core::EventBus::new();
        let s = crate::services(crate::Machine::real(None), telescope_system::shortcuts::RemoteActions::default(), false);
        let mut plugins = telescope_shell::plugins::builtins(Some(&s), &bus.sender());
        plugins.extend((s.plugins)());
        let mut found = 0;
        let mut wrong = Vec::new();
        let group = |g: &str| telescope_core::plugin::PLUGIN_CATEGORIES.iter().any(|(id, _)| *id == g);
        for plugin in &mut plugins {
            let info = plugin.info();
            // A card names another group's colour only as a group that exists; without one it's the app's purple instead
            let mut sources: Vec<String> = plugin.card().iter().map(|c| slint_text(&c.ui.source)).collect();
            for section in plugin.settings_sections() {
                sources.push(slint_text(&section.ui.source));
                if let Some(own) = section.ui.props.get("card-group") {
                    assert!(own.as_str().is_some_and(group), "{}: {own}", info.name);
                }
            }
            for line in sources.iter().flat_map(|t| t.lines()) {
                let Some(value) = line.trim().strip_prefix("hue: ") else { continue };
                assert!(!value.starts_with("Theme.accent"), "{}: a card with the app's purple instead of its group's colour", info.name);
                if let Some(name) = value.strip_prefix("Theme.plugin-hue(\"") {
                    assert!(group(name.split('"').next().unwrap_or("")), "{}: {value}", info.name);
                }
            }
            let Some(icon) = card_icon(plugin.as_mut()) else { continue };
            found += 1;
            if icon.trim_start_matches("v_") != info.icon.trim_start_matches("v_") {
                wrong.push(format!("{}: card {icon}, plugin {}", info.name, info.icon));
            }
        }
        assert!(found > 15, "{found} cards");
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    use super::{main_window_config, quiet, services, Scene, Setup};
    use slint_interpreter::{ComponentHandle, ComponentInstance, Value};

    fn number(ui: &ComponentInstance, name: &str) -> f64 {
        match ui.get_property(name) {
            Ok(Value::Number(n)) => n,
            other => panic!("{name} is {other:?}"),
        }
    }

    /// Presses `key` that many times in a window of this size, noting `read()` after each (what the window scrolls to says
    /// where the focus went).
    fn pressed(ui: &ComponentInstance, key: slint::platform::Key, times: usize, read: impl Fn() -> String) -> Vec<String> {
        use slint::platform::WindowEvent;
        let text: slint::SharedString = key.into();
        (0..times)
            .map(|_| {
                ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                ui.window().dispatch_event(WindowEvent::KeyReleased { text: text.clone() });
                // The page glides to what a key reached, and a fast computer presses the next one before it's there
                telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
                read()
            })
            .collect()
    }

    /// The length of the cycle: the number of presses after which the same stops come round again, three times over (the first round starts from where the window was, so it isn't counted).
    fn cycle(stops: &[String]) -> Option<usize> {
        (10..=stops.len() / 4).find(|&p| stops[p..2 * p] == stops[2 * p..3 * p] && stops[2 * p..3 * p] == stops[3 * p..4 * p])
    }

    // The columns scroll by an offset of their own and Slint skips what a plain clip hides, so Tab used to walk only the
    // controls in view: the cycle changed with the scroll, and never reached the rest
    #[test]
    fn tab_walks_the_whole_main_window_in_one_cycle_that_comes_round_the_same() {
        use slint::platform::Key;
        let size = (1240.0, 420.0);
        let scene = Scene::new("tab-main", move || Setup {
            then: Some(Box::new(move |w| {
                w.ui.window().set_size(slint::LogicalSize::new(size.0, size.1));
                telescope_shell::offscreen::draw(w.ui.window(), size.0, size.1, 1.0);
                let reads = || format!("{:?} {}", telescope_shell::input::focused_box(&w.ui), (0..3).map(|c| number(&w.ui, &format!("scroll{c}")).to_string()).collect::<Vec<_>>().join("/"));
                let (content, view) = (number(&w.ui, "content-height"), number(&w.ui, "view-height"));
                assert!(content > 3.0 * view, "the window has to be longer than its view: {content} in {view}");
                // How far down each stop is, to tell the header's from the cards'
                let tops = std::cell::RefCell::new(Vec::new());
                let forward = pressed(&w.ui, Key::Tab, 800, || {
                    tops.borrow_mut().push(telescope_shell::input::focused_box(&w.ui).map_or(0.0, |b| b.1 as f64));
                    reads()
                });
                let round = cycle(&forward).unwrap_or_else(|| panic!("Tab comes round to nothing it has been to: {forward:?}"));
                // The first pass starts with the columns at the top and the others from wherever the last one left them, which is
                // all the header's stops can show of it; from the first card on it is the same list of places each time
                let header = tops.borrow().iter().take_while(|y| **y < number(&w.ui, "view-top")).count();
                assert!((1..round).contains(&header), "the walk starts in the header and leaves it: {header} of {round}");
                let other = (header..round).find(|&i| forward[i] != forward[round + i]);
                assert!(other.is_none(), "the first pass went another way than the second: {:?}", other.map(|i| (i, &forward[i], &forward[round + i])));
                let scrolled = forward[..round].iter().filter_map(|s| s.rsplit(' ').next()?.split('/').next()?.parse::<f64>().ok()).fold(0.0, f64::max);
                assert!(scrolled > view * 3.0, "Tab brought the column up to {scrolled}, so it stayed in what was in view");
                // And back the way it came, from wherever it is: the same control, wherever it scrolled to (going back reveals it at the other edge)
                let place = || {
                    let scrolled: f64 = (0..3).map(|c| number(&w.ui, &format!("scroll{c}"))).sum();
                    format!("{:?}", telescope_shell::input::focused_box(&w.ui).map(|b| (b.0, b.1 as f64 + scrolled, b.2, b.3)))
                };
                let before = place();
                let ahead = pressed(&w.ui, Key::Tab, 1, reads).remove(0);
                pressed(&w.ui, Key::Backtab, 1, reads);
                assert_eq!(place(), before, "Shift+Tab undoes a Tab (after {ahead})");
            })),
            ..Setup::window(Some(services(quiet())), main_window_config(true), size.0, size.1)
        });
        let scenes = [scene];
        let out = telescope_core::testing::scratch_dir("tab-scenes");
        let (_, failed) = telescope_shell::scenes::render(&scenes, &[1.0], &out).unwrap();
        assert!(failed.is_empty() || failed.iter().all(|f| f.contains("nothing drawn")), "{failed:?}");
    }

    #[test]
    fn tab_walks_a_settings_page_in_one_cycle_and_scrolls_to_what_it_reaches() {
        use slint::platform::Key;
        let size = (940.0, 300.0);
        let scene = Scene::new("tab-settings", move || Setup {
            then: Some(Box::new(move |w| {
                {
                    let tab = "video";
                    telescope_shell::settings::open(w, tab);
                    let settings = telescope_shell::settings::current().expect("the settings window");
                    settings.ui.window().set_size(slint::LogicalSize::new(size.0, size.1));
                    telescope_shell::offscreen::draw(settings.ui.window(), size.0, size.1, 1.0);
                    let page = format!("page{}-offset", settings.tabs().iter().position(|t| t == tab).unwrap());
                    let reads = || format!("{:?} {}", telescope_shell::input::focused_box(&settings.ui), number(&settings.ui, &page));
                    let forward = pressed(&settings.ui, Key::Tab, 400, reads);
                    let far = forward.iter().filter_map(|s| s.rsplit(' ').next()?.parse::<f64>().ok()).fold(0.0, f64::max);
                    assert!(cycle(&forward).is_some(), "{tab}: Tab comes round to nothing it has been to: {forward:?}");
                    assert!(far > 0.0, "{tab}: Tab reached what was out of sight and left the page where it was");
                }
            })),
            ..Setup::window(Some(services(quiet())), main_window_config(true), size.0, size.1)
        });
        let out = telescope_core::testing::scratch_dir("tab-scenes");
        let (_, failed) = telescope_shell::scenes::render(&[scene], &[1.0], &out).unwrap();
        assert!(failed.is_empty() || failed.iter().all(|f| f.contains("nothing drawn")), "{failed:?}");
    }
}
