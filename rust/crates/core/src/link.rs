//! Reaching phones: pairing, finding a route and the session on it. The link crate implements these.

use crate::media::{Codec, VideoFeed};
use crate::source::{ControlClient, PairedPhone, RouteSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Which routes a start may try (Connection's route setting: auto, usb or wifi).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutePrefs {
    pub usb: bool,
    pub network: bool,
}

impl Default for RoutePrefs {
    fn default() -> Self {
        RoutePrefs { usb: true, network: true }
    }
}

/// Why no route was found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", content = "detail", rename_all = "snake_case")]
pub enum Unreachable {
    /// The phone answered but doesn't know this computer any more.
    NotPaired,
    /// The phone only takes connections over USB right now.
    LocalOnly,
    NoAnswer,
    /// One side is too old for the other; says which to update.
    Outdated(String),
}

/// The size and rate a stream asks the phone for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamRequest {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// The phone opens with its camera off and the mic alone.
    #[serde(default)]
    pub camera_off: bool,
    /// The video is read as H.264, which the start says so the phone opens its camera once with it.
    #[serde(default)]
    pub h264: bool,
    /// The camera may open in its slow motion mode for a rate it hasn't got otherwise; a phone without Overdrive ignores this.
    #[serde(default)]
    pub overdrive: bool,
}

/// One phone reached over one route: starting its camera, its video and its controls.
pub trait PhoneSession: ControlClient {
    fn route(&self) -> RouteSpec;
    /// For people: "USB (serial)", "Wi-Fi (192.168.1.20)".
    fn describe(&self) -> String;
    /// Starts the phone's camera and waits until it streams.
    fn start(&self, request: StreamRequest) -> Result<(), String>;
    fn stop(&self) -> Result<(), String>;
    fn open_video(&self) -> Result<(Codec, Box<dyn VideoFeed>), String>;
    /// open_video, which `open.stop()` ends while it's still connecting; a session that can't be stopped there just opens.
    fn open_video_stoppable(&self, _open: &crate::media::OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_video()
    }
    /// Lets go of what the route holds (adb forwards); the session isn't used after.
    fn release(&self);
    /// The video URL it opens ("https://127.0.0.1:40001/v1/video.h264"), which says the route and format.
    fn video_url(&self) -> String {
        String::new()
    }
    /// Where its /v1/state, /v1/control and /v1/sensors are ("https://host:port/v1").
    fn stream_base(&self) -> String {
        String::new()
    }
    /// Its camera controls; a hand-over passes them on to the next route's session.
    fn controls(&self) -> Option<std::sync::Arc<dyn PhoneControl>> {
        None
    }
    /// How this phone's clocks stand against this computer's, kept up to date by round trips to the phone for as long as the session isn't released
    /// (the first call starts them). None for a session that can't say.
    fn phone_clock(&self) -> Option<std::sync::Arc<crate::clock::PhoneClock>> {
        None
    }
    /// The phone's microphone (/v1/audio: 48 kHz mono s16le) on this route. The error is the text to show next to the
    /// Microphone card (the phone's own reason when it gives one).
    fn open_audio(&self) -> Result<Box<dyn crate::audio::AudioFeed>, String> {
        Err("not in this build".into())
    }
}

/// A pairing offer while it's open: the QR code's contents, and the phone once one pairs.
pub trait PairingOffer: Send + Sync {
    /// What the QR code holds.
    fn payload(&self) -> String;
    fn port(&self) -> u16;
    /// This computer's addresses the offer lists.
    fn addresses(&self) -> Vec<String>;
    /// Sends the offer to every phone on a USB cable that has the app with this package; how many took it.
    fn offer_over_usb(&self, package: &str) -> usize;
    /// The phone that paired, once one has.
    fn poll(&self) -> Option<PairedPhone>;
    /// Sends the offer to one phone on a cable (the one picked in Add a source), again each time it's called, since the
    /// broadcast only lands while the app is on screen. Blocking.
    fn offer_to(&self, _serial: &str, _package: &str) -> bool {
        false
    }
    /// Takes the offer back now, whoever still holds it: its credentials stop working and nothing more is sent to a
    /// phone. Never waits for adb; a thread stuck in offer_to doesn't hold this up.
    fn revoke(&self) {}
}

/// A phone with Telescope that announces itself on this network (mDNS), as the person would add it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundPhone {
    pub id: String,
    pub name: String,
    pub address: String,
}

/// Why a phone on the network didn't take a pair request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "why", content = "detail", rename_all = "snake_case")]
pub enum PairRefused {
    /// The phone isn't taking requests now: its app isn't in front, another request is up or prompts are paused. It says no
    /// more than that to a computer it doesn't know.
    Unavailable,
    /// This computer's requests wait this many seconds, after one ended without pairing.
    Wait(u32),
    /// The phone has Local only on.
    LocalOnly,
    /// Its app is older than this one.
    Outdated,
    /// Its app is newer than this one.
    Newer,
    /// Nothing answered, or something that isn't that phone did.
    Unreachable,
}

/// How a pair request stands on the phone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PairAnswer {
    /// Nobody has answered yet.
    Pending,
    /// Accepted on the phone after Codes match here: the phone to save.
    Accepted { phone: PairedPhone },
    Declined,
    /// Nobody answered in time.
    Expired,
    /// The app left the screen, or this computer cancelled.
    Cancelled,
    Failed,
}

/// A pair request a phone has taken, with the code both screens show.
pub trait NetworkPairing: Send + Sync {
    /// Six digits.
    fn code(&self) -> String;
    /// Codes match, clicked here: sends the phone the token its request committed to. The phone pairs once its own Accept
    /// is in too. Blocking.
    fn confirm(&self) -> bool;
    /// Waits a while (up to about 15 s) for the person's answer on the phone. Blocking.
    fn wait(&self) -> PairAnswer;
    /// Takes the request back on the phone. Blocking.
    fn cancel(&self);
}

/// Who answers on a plugged-in phone's session port, for pairing it over the cable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbHello {
    pub phone_id: String,
    pub name: String,
    /// The app's main screen is in front, where a pairing offer sent over adb lands.
    pub pairable: bool,
    /// The certificate it answered with: pairing over the cable only saves this one.
    #[serde(default)]
    pub cert_sha256: String,
    /// The session protocol its app speaks.
    #[serde(default)]
    pub protocol: i64,
}

/// A presence hint still requires the existing pinned HTTPS readiness check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresenceUpdate {
    Probe { phone_id: String },
    Reachable { phone_id: String, address: String, addresses: Vec<String> },
    Degraded(String),
    Restored,
}

/// Linux: an Android phone on a USB port, as it names itself there. Seen without opening it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CablePhone {
    pub serial: String,
    pub name: String,
}

/// Why a phone picked for the direct cable link didn't get one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CableRefused {
    /// The udev rule isn't set up.
    NoRule,
    /// Only whoever sits at this computer may use the cable.
    SeatOnly,
    /// This user may not open the phone in the USB mode it's in now.
    Closed,
    /// A stream runs over the cable.
    Busy,
    /// The phone's app didn't open: the question on the phone wasn't answered, or the app isn't there.
    NoAnswer,
    Unplugged,
    /// The phone has no accessory mode.
    Unsupported,
    /// Taken back by whoever asked.
    GivenUp,
    Failed,
    /// USB debugging is on and adb has the phone: it's the Telescope app's to add, which uses the cable through adb.
    Debugging,
}

/// Linux: whether the udev rules let this user open a phone for the direct cable link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CableAccess {
    Allowed,
    /// Only whoever is signed in at the computer itself may, and that doesn't seem to be this user.
    SeatOnly,
    NoRule,
}

pub trait Link: Send + Sync {
    /// Configures the background presence worker without doing network I/O on the caller.
    fn configure_presence(&self, _computer_id: &str, _version: &str, _phones: &[PairedPhone]) {}
    /// Coalesces an interaction hint for the background worker.
    fn presence_hint(&self) {}
    /// Whether this computer has a network address a phone could be reached from (none: Wi-Fi is off or unplugged).
    fn network_up(&self) -> bool { true }
    /// Whether the phone's cable link is down and the last few didn't last.
    fn cable_keeps_dropping(&self, _serial: &str) -> bool { false }
    /// Called from the presence worker when it has something for presence_updates(), so nothing has to poll for it. None unsets it.
    fn presence_wake(&self, _wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) {}
    /// Drains bounded hints without doing network I/O.
    fn presence_updates(&self) -> Vec<PresenceUpdate> { Vec::new() }
    /// The search generation of a phone that answers over presence; None while it doesn't, which leaves it to the timer.
    fn presence_generation(&self, _phone_id: &str) -> Option<u64> { None }

    /// A new computer id and this computer's name, for a settings file that has none yet (what phones know this computer by).
    fn new_identity(&self) -> (String, String);
    /// The way to this phone right now: USB first when it answers over a cable, else the network.
    fn resolve(&self, phone: &PairedPhone, prefs: RoutePrefs) -> Result<Box<dyn PhoneSession>, Unreachable>;
    /// Phones with Telescope announcing themselves on this network right now.
    fn found_phones(&self) -> Vec<FoundPhone> {
        Vec::new()
    }
    /// Asks a phone found on the network to pair with this computer: once it takes the request, both screens show a code
    /// and the person accepts on the phone. Blocking.
    fn ask_to_pair(&self, _phone: &FoundPhone, _computer_id: &str, _computer_name: &str) -> Result<std::sync::Arc<dyn NetworkPairing>, PairRefused> {
        Err(PairRefused::Unreachable)
    }
    /// Who answers on this plugged-in phone's session port; None when nothing does (the app is closed). Blocking.
    fn usb_hello(&self, _serial: &str) -> Option<UsbHello> {
        None
    }
    /// A saved phone that answers on a cable but has forgotten this computer (its token no longer works). Blocking.
    fn usb_unpaired(&self, _phone: &PairedPhone) -> bool {
        false
    }
    /// usb_unpaired over the network. None when the phone didn't answer, which says nothing either way. Blocking.
    fn network_unpaired(&self, _phone: &PairedPhone) -> Option<bool> {
        None
    }
    /// Opens a pairing offer as this computer.
    fn pair(&self, computer_id: &str, computer_name: &str) -> Result<std::sync::Arc<dyn PairingOffer>, String>;
    /// An offer for one plugged-in phone only: reached through adb reverse alone, taken only by the phone hello said
    /// (its id and certificate) and only from the tunnel.
    fn pair_over_usb(&self, _computer_id: &str, _computer_name: &str, _hello: &UsbHello) -> Result<std::sync::Arc<dyn PairingOffer>, String> {
        Err("Pairing over USB isn't available".into())
    }

    /// How this phone can be reached right now, and why not USB (RouteResolver.resolve). Blocking.
    fn check(&self, _phone: &PairedPhone, _preference: RoutePreference) -> Resolution {
        Resolution::new(PhoneStatus::Unreachable)
    }
    /// A session on a route check found, holding its adb forward until released. video_path is the format's
    /// ("/v1/video", "/v1/video.h264" or "/v1/video.udp"); controls carries a running stream's over (a hand-over).
    fn open_route(&self, _phone: &PairedPhone, _route: &RouteSpec, _video_path: &str,
                  _controls: Option<std::sync::Arc<dyn PhoneControl>>) -> Result<Box<dyn PhoneSession>, String> {
        Err("not in this build".into())
    }
    /// Starts the phone's camera unless it streams already and waits until it does; progress gets texts to show.
    /// after_stop: this computer's stop just reached the phone. The error is the text to show. Blocking.
    fn ensure_streaming(&self, _phone: &PairedPhone, _route: &RouteSpec, _opening: Option<StreamRequest>,
                        _after_stop: bool, _progress: &dyn Fn(&str, bool)) -> Result<(), String> {
        Err("not in this build".into())
    }
    /// Tells the phone to stop its camera (best effort). Blocking.
    fn stop_streaming(&self, _phone: &PairedPhone, _route: &RouteSpec) {}
    /// Asks a reachable phone to forget this computer (best effort, after it's removed). Blocking.
    fn unpair(&self, _phone: &PairedPhone) {}
    fn adb_available(&self) -> bool {
        false
    }
    /// The check the direct cable link makes before it switches a phone; None where it can't say. Touches no device. Blocking.
    fn cable_access(&self) -> Option<CableAccess> {
        None
    }
    /// Whether this build has the direct cable link at all (Linux), set up or not.
    fn has_cable_link(&self) -> bool {
        false
    }
    /// Linux: the Android phones on the USB ports, USB debugging or not. Opens none of them.
    fn cable_phones(&self) -> Vec<CablePhone> {
        Vec::new()
    }
    /// Linux: the serial numbers of paired phones that have been on this computer's cable. Only these are asked for the direct link by
    /// themselves.
    fn remember_cables(&self, _serials: Vec<String>) {}
    /// Linux: phones that answered as paired ones on a cable since the last call: phone id and the cable's serial number.
    fn learned_cables(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// Linux: asks the remembered phones that are plugged in for the link. Blocking.
    fn offer_cables(&self) {}
    /// Linux: links a phone somebody picked. pairing: its app comes to the front for the question. Blocking, for about a minute while
    /// the phone asks; give_up ends it.
    fn link_cable(&self, _serial: &str, _pairing: bool, _give_up: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Result<(), CableRefused> {
        Err(CableRefused::Failed)
    }
    /// Linux: ends the link to a phone that was picked and isn't remembered, and sends it back to its usual USB mode. Blocking.
    fn unlink_cable(&self, _serial: &str) {}
    /// Linux: ask_to_pair for the phone at the other end of the direct cable link, which said hello. Blocking.
    fn ask_over_cable(&self, _serial: &str, _hello: &UsbHello, _computer_id: &str, _computer_name: &str)
                      -> Result<std::sync::Arc<dyn NetworkPairing>, PairRefused> {
        Err(PairRefused::Unreachable)
    }
    /// Everything adb sees on a cable, with model names. Blocking.
    fn usb_devices(&self) -> Vec<UsbDevice> {
        Vec::new()
    }
    /// The phone app this build ships with, to install over USB.
    fn bundled_apk(&self) -> Option<String> {
        None
    }
    /// `adb install -r` onto one phone; the error is what to tell the user. Blocking.
    fn install_app(&self, _serial: &str, _apk: &str) -> Result<(), String> {
        Err("not in this build".into())
    }
    /// Windows: fetches adb from Google, or with own (an adb.exe or platform-tools zip) keeps that one instead; the version
    /// it got, or what to tell the user. Blocking, with progress texts.
    fn get_adb(&self, _own: Option<&str>, _progress: &dyn Fn(&str)) -> Result<String, String> {
        Err("Not in this build yet".into())
    }
    fn sensors(&self) -> Option<std::sync::Arc<dyn PhoneSensors>> {
        None
    }
    /// Full-quality photos from the phones, for the window's HostStills.
    fn stills(&self) -> Option<std::sync::Arc<dyn PhoneStills>> {
        None
    }
    /// At quit: stops LAN discovery and the adb server this app started.
    fn shutdown(&self) {}

    // The stream flow's side of the Connection plugin: the
    // window calls these, and the Connection plugin, which shares their state inside the link crate, shows what
    // comes of them (the card, and the Start banner with its fixes). source_id None is the picked phone.

    /// Checks how the phone can be reached and holds that route for its stream (a USB forward); where to open its
    /// video. Err is a reason for the log: the Connection plugin shows the banner. Blocking.
    fn start_route(&self, _source_id: Option<&str>, _format: StreamFormat) -> Result<StreamTarget, String> {
        Err("not in this build".into())
    }
    /// Checks how a phone can be reached ahead of the start_route that follows, which then takes that answer. Blocking: with several cameras to
    /// start the window asks for all of them at once, each on a thread, so those that are away are waited for together.
    fn look_for(&self, _source_id: &str) {}
    /// Drops what look_for found and no start_route took.
    fn forget_looks(&self) {}
    /// The phone and the route its stream holds, for ensure_streaming and stop_streaming (session_target).
    fn session_target(&self, _source_id: Option<&str>) -> Option<(PairedPhone, RouteSpec)> {
        None
    }
    /// The stream is over: let go of its route and forward (release_stream).
    fn release_stream(&self, _source_id: &str) {}
    /// The video URL for the stream on route while it still runs on its old one (a hand-over), or None if it's there
    /// already or can't. Blocking (a USB forward).
    fn prepare_route(&self, _source_id: &str, _route: &RouteSpec) -> Option<String> {
        None
    }
    /// The hand-over worked: the prepared route is the stream's now.
    fn commit_route(&self, _source_id: &str) {}
    /// The hand-over didn't happen; failed: that route (USB) sits out a while.
    fn drop_route(&self, _source_id: &str, _failed: bool) {}
    /// How a dropped stream's phone can be reached right now, with the Connect via choice (recovery_probe). Blocking.
    fn recovery_check(&self, _source_id: Option<&str>) -> Resolution {
        Resolution::new(PhoneStatus::Unreachable)
    }
    /// Stores a ready recovery result after the stream flow accepts its session and generation.
    fn accept_recovery(&self, _source_id: Option<&str>, _res: &Resolution) {}
    /// The phone's camera didn't turn back on: the Connection card says why until it is turned on again.
    fn camera_failed(&self, _phone_id: &str, _why: &str) {}
    /// Stores a checked version only while the phone still has the same pairing.
    fn accept_phone_version(&self, _phone: &PairedPhone, _version: &str) {}
    /// Moves the running stream onto a route recovery_check found; the new video URL, or None. Blocking.
    fn adopt_route(&self, _source_id: Option<&str>, _route: &RouteSpec) -> Option<String> {
        None
    }
    /// A dropped stream won't come back: the Connection plugin says why, as a failed Start would (show_problem).
    fn show_problem(&self, _source_id: Option<&str>, _res: &Resolution) {}
    /// The paired phones, and which source the picker shows (selected_device), as the Connection plugin has them.
    fn phones(&self) -> Vec<PairedPhone> {
        Vec::new()
    }
    fn picked_source(&self) -> Option<String> {
        None
    }
    /// The name someone gave a source that isn't a phone, in the Sources tab.
    fn source_name(&self, _source_id: &str) -> Option<String> {
        None
    }
    /// The colour someone gave a phone or another source in the Sources tab (one of source::SOURCE_COLOURS).
    fn source_colour(&self, _source_id: &str) -> Option<String> {
        None
    }
    /// Whether the eye in the Sources tab keeps this source out of the lists.
    fn source_hidden(&self, _source_id: &str) -> bool {
        false
    }
}

/// What the Stream output card picked, as far as the video path goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamFormat {
    /// Light (H.264, and this computer decodes it) rather than Heavy (MJPEG).
    pub h264: bool,
    /// A bitrate of the user's own, which stays put whatever the link carries.
    #[serde(default)]
    pub fixed: bool,
}

/// Where a phone's stream goes: the phone, the route it holds and the video URL to open (get_stream_info).
#[derive(Clone, Debug, PartialEq)]
pub struct StreamTarget {
    pub phone: PairedPhone,
    pub route: RouteSpec,
    pub video_url: String,
}

/// Connection's "Connect via" setting, as saved ("auto", "usb", "wifi").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoutePreference {
    #[default]
    Auto,
    Usb,
    Wifi,
}

impl RoutePreference {
    pub fn as_str(self) -> &'static str {
        match self {
            RoutePreference::Auto => "auto",
            RoutePreference::Usb => "usb",
            RoutePreference::Wifi => "wifi",
        }
    }

    /// The saved value, or None for anything else (which Connection reads as Auto).
    pub fn parse(value: &str) -> Option<RoutePreference> {
        match value {
            "auto" => Some(RoutePreference::Auto),
            "usb" => Some(RoutePreference::Usb),
            "wifi" => Some(RoutePreference::Wifi),
            _ => None,
        }
    }
}

/// How a phone is doing right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PhoneStatus {
    #[serde(rename = "ready")]
    Ready,
    /// The app isn't open, or the phone isn't on this network.
    #[serde(rename = "unreachable")]
    Unreachable,
    /// The phone answered but no longer accepts this computer.
    #[serde(rename = "not_paired")]
    NotPaired,
    /// Found over Wi-Fi, but the phone only allows USB.
    #[serde(rename = "local_only")]
    LocalOnly,
    /// USB forced and not usable; the usb note says why.
    #[serde(rename = "usb_attention")]
    UsbNeedsAttention,
    #[serde(rename = "phone_outdated")]
    PhoneOutdated,
    #[serde(rename = "desktop_outdated")]
    DesktopOutdated,
}

/// Why USB wasn't used, or failed when it was forced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsbNote {
    /// adb isn't installed.
    NoAdb,
    /// adb sees no device at all.
    NoCable,
    /// A device is attached but hasn't accepted USB debugging.
    Unauthorized,
    /// A device answered, but it's a different phone.
    OtherPhone,
    /// A device is attached but Telescope isn't answering on it.
    AppClosed,
}

/// What a check of one phone found (phones.Resolution).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    pub status: PhoneStatus,
    pub route: Option<RouteSpec>,
    /// Set whenever the route isn't USB (or USB failed).
    pub usb_note: Option<UsbNote>,
    pub streaming: bool,
    pub busy: bool,
    /// The other paired computer the phone's stream belongs to, if any.
    pub streaming_for: String,
    pub phone_version: String,
    /// The phone answers presence on the network (Local only turns that off).
    #[serde(default)]
    pub presence: bool,
    /// NOT_PAIRED because the pairing predates TLS, not because the phone dropped it.
    pub before_tls: bool,
    /// UNREACHABLE although a program that isn't Telescope answered on the session port.
    #[serde(default)]
    pub other_app: bool,
    /// UNREACHABLE although a Telescope app answered that isn't the one this computer paired with (reinstalled, or another build such as Telescope (dev)).
    #[serde(default)]
    pub other_telescope: bool,
    /// UNREACHABLE and this computer has no network address at all, so the phone isn't necessarily the problem.
    #[serde(default)]
    pub no_network: bool,
    /// UNREACHABLE although the phone is on the network: it turned the connection down, so the app isn't running. Not every system says so in time.
    #[serde(default)]
    pub app_closed: bool,
}

impl Resolution {
    pub fn new(status: PhoneStatus) -> Resolution {
        Resolution { status, route: None, usb_note: None, streaming: false, busy: false, streaming_for: String::new(),
                     phone_version: String::new(), presence: false, before_tls: false, other_app: false, other_telescope: false, no_network: false, app_closed: false }
    }
}

/// Something adb sees on a cable: state is "device" once USB debugging is allowed, else "unauthorized", "offline", ...
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsbDevice {
    pub serial: String,
    pub state: String,
    /// The phone's model name, or "" when adb can't say.
    pub model: String,
}

/// A stream's camera controls (PhoneControlClient): queued, coalesced by action and sent again when lost. Kept across
/// a hand-over, so what's queued and the settings it resends follow the stream onto its new route.
pub trait PhoneControl: Send + Sync {
    /// One /v1/control body, e.g. {"action": "torch", "value": 1}.
    fn send(&self, body: &Value);
    /// The phone's /v1/state, or None when it didn't answer with one; sends again any setting it doesn't show.
    fn get_state(&self) -> Option<Value>;
    /// The same without sending anything again, for a look before the phone has had time to take the settings in.
    fn peek_state(&self) -> Option<Value> { self.get_state() }
    /// How long after a stream began its state is asked for. Tests hand in a shorter one.
    fn state_after(&self) -> std::time::Duration { std::time::Duration::from_millis(1500) }
    /// The number of the last `camera` control queued (`switch` on the wire and in the frames' lens marks).
    fn switch_number(&self) -> Option<u32> { None }
    /// The same stream on a new route: its stream base ("https://host:port/v1").
    fn retarget(&self, stream_base: &str);
    /// Sends the phone every setting again, for a stream that came back.
    fn resend_settings(&self);
    fn close(&self);
    fn closed(&self) -> bool;
    /// The window took in a /v1/state: from then on a control carries the revisions it shows. A group the phone changed since the last one
    /// loses what waited to go out for it, and what is sent again for it becomes what the phone shows. A lens and zoom read
    /// before the computer's last lens or zoom command are taken out of the state first (control_groups::CommandOrder).
    fn note_state(&self, _state: &mut Value) {}
    /// Watches the phone's changes once per client, reporting full states and control refusals (see control_groups::REFUSED).
    fn watch_changes(&self, _on_change: Box<dyn Fn(Value) + Send + Sync>) {}
}

/// The shown stream's phone sensors (telescope.sensors.SensorHub): who wants which kinds, and the stream it follows.
pub trait PhoneSensors: Send + Sync {
    fn want(&self, owner: &str, kinds: &[String]);
    fn wanted(&self) -> Vec<String>;
    /// {"state", "kinds", "streaming", "reason"} for source_id (None: the stream followed).
    fn status(&self, source_id: Option<&str>) -> Value;
    /// The newest reading as SensorReading's fields, or None.
    fn reading(&self, source_id: Option<&str>) -> Option<Value>;
    /// The panels show source_id's stream (None: none), reached at stream_base with phone's pairing; phone is None
    /// for a source that isn't a phone. state: its /v1/state when one just came in ({} when it didn't answer).
    fn follow(&self, source_id: Option<&str>, stream_base: Option<&str>, phone: Option<&PairedPhone>, state: Option<&Value>);
    fn diagnostics(&self) -> Value;
    fn shutdown(&self);
    /// Called with a source id, from any thread, when its readings or status change (sensors_changed on the bus).
    fn set_on_change(&self, _on_change: Box<dyn Fn(&str) + Send + Sync>) {}
}

/// Full-quality photos on a stream's phone (stills.Stills), one at a time per phone. Progress and results are plain
/// data: progress {"state", "shots", "taken", "countdown_ms", "paused", "saved"}, result {"ok", "files", "code",
/// "error"} with error in this app's language.
pub trait PhoneStills: Send + Sync {
    /// A phone's /v1/state; only a whole one (with its cameras) says what its lenses can take.
    fn note_state(&self, source_id: Option<&str>, state: &Value);
    /// The stream moved to another lens (its /v1/state camera entry).
    fn note_lens(&self, source_id: Option<&str>, camera: &Value);
    /// What the current lens can take ({"formats", "size", "max_res", ...}), or None when it can't take photos.
    fn caps(&self, source_id: Option<&str>) -> Option<Value>;
    fn busy(&self, source_id: Option<&str>) -> bool;
    /// Starts a photo with the /v1/still options into folder, after the ones asked for before it; false when it can't. alive() turning
    /// false (the stream stopped or restarted) ends it as interrupted, with `kept` saying which photo the phone still has. The callbacks
    /// come from its own thread.
    #[allow(clippy::too_many_arguments)]
    fn take(&self, source_id: Option<&str>, stream_base: &str, phone: &PairedPhone, options: &Value, folder: &str,
            on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
            alive: Box<dyn Fn() -> bool + Send>) -> bool;
    /// `take` that reads `hidden` on the photo's thread right before the request leaves for the phone and again before a file is kept: set, it
    /// ends the photo with the code "hidden". A link that can't promise that refuses every guarded photo, as this default does.
    #[allow(clippy::too_many_arguments)]
    fn take_unless_hidden(&self, _source_id: Option<&str>, _stream_base: &str, _phone: &PairedPhone, _options: &Value, _folder: &str,
                          _on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>,
                          _alive: Box<dyn Fn() -> bool + Send>, _hidden: std::sync::Arc<std::sync::atomic::AtomicBool>) -> bool {
        on_done(serde_json::json!({"ok": false, "files": [], "code": "hidden", "error": "No photo was taken while part of the picture is hidden."}));
        true
    }
    /// Fetches the photos the phone still has from this computer, on its own thread and again every now and then while alive() says so.
    /// `on_saved` gets the plugin that asked for each and what a late photo's progress says.
    fn collect(&self, _source_id: Option<&str>, _stream_base: &str, _phone: &PairedPhone, _alive: Box<dyn Fn() -> bool + Send + Sync>,
               _on_saved: Box<dyn Fn(&str, Value) + Send>) {}
    /// A photo the phone still has isn't wanted.
    fn let_go(&self, _stream_base: &str, _phone: &PairedPhone, _id: &str) {}
    /// The picture at `path` stands in for the photo asked for with this number as its `_request` option. The photo takes its place, however late it comes.
    fn stand_in(&self, _request: u64, _path: &std::path::Path) {}
    /// At quit: every photo ends, and what the phones still have is fetched the next time they stream.
    fn shutdown(&self);
}

#[cfg(test)]
mod stills_tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};

    /// A phone link that can't look at the flag itself.
    #[derive(Default)]
    struct Plain(AtomicU32);

    impl PhoneStills for Plain {
        fn note_state(&self, _: Option<&str>, _: &Value) {}
        fn note_lens(&self, _: Option<&str>, _: &Value) {}
        fn caps(&self, _: Option<&str>) -> Option<Value> {
            None
        }
        fn busy(&self, _: Option<&str>) -> bool {
            false
        }
        fn take(&self, _: Option<&str>, _: &str, _: &PairedPhone, _: &Value, _: &str, _: Box<dyn Fn(Value) + Send>,
                on_done: Box<dyn FnOnce(Value) + Send>, _: Box<dyn Fn() -> bool + Send>) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst);
            on_done(json!({"ok": true}));
            true
        }
        fn shutdown(&self) {}
    }

    fn ask(link: &Plain, hidden: bool) -> Value {
        let phone: PairedPhone = serde_json::from_value(json!({"id": "p", "name": "Pixel", "token": "t"})).unwrap();
        let told = Arc::new(Mutex::new(None));
        let heard = told.clone();
        let started = link.take_unless_hidden(None, "", &phone, &json!({}), "", Box::new(|_| {}), Box::new(move |r| *heard.lock().unwrap() = Some(r)),
                                              Box::new(|| true), Arc::new(AtomicBool::new(hidden)));
        assert!(started);
        let ended = told.lock().unwrap().take();
        ended.expect("it ended")
    }

    #[test]
    fn a_link_that_cant_guard_a_photo_refuses_it_whether_or_not_the_picture_is_hidden() {
        let link = Plain::default();
        for hidden in [true, false] {
            let refused = ask(&link, hidden);
            assert_eq!((refused["ok"].clone(), refused["code"].clone()), (json!(false), json!("hidden")));
            assert_eq!(refused["error"], json!("No photo was taken while part of the picture is hidden."));
        }
        assert_eq!(link.0.load(Ordering::SeqCst), 0, "nothing was taken");
    }
}
