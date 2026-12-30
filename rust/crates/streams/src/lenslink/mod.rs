pub mod discovery;
mod control;
mod feed;
mod protocol;
mod state;

use crate::added::Added;
use crate::mic::{self, Kind, Mics};
use crate::cable::{self, unused, Cabled, Cables};
use telescope_core::socket::DeadlineSocket;
use crate::usbmux;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::audio::{MicOf, SourceAudio};
use telescope_core::event::{Event, FoundSource, KindSource, SourceKindOffer};
use telescope_core::host::Poster;
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::media::{Codec, OpenStop, VideoFeed};
use telescope_core::names::{clean_name, given_name};
use telescope_core::plugin::ConfigRejected;
use telescope_core::source::{ControlClient, Mends, SourceAbout, StreamSource, Trouble};
use telescope_core::{Host, Plugin, PluginInfo};

pub const PORT: u16 = 9979;
pub const PLUGIN_NAME: &str = "lenslink";
/// The kind in Add a source; its sources' and found phones' ids start with "lenslink:".
pub const KIND: &str = "lenslink";
/// The dev launcher's source.
const SOURCE_ID: &str = "lenslink:camera";
const APP_URL: &str = "https://github.com/MyNamesEMurray/LensLink";
const P_FOUND: &str = "found";
const P_USB: &str = "usb";
/// Posted with the name a phone added by its address said it has.
const P_NAMED: &str = "named";

/// Where the phone is: at an address, wherever it announces itself on the network at each connection, or on the end of a USB cable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Address(SocketAddr),
    Discover,
    Usb,
}

/// How long a connection waits for more phones after the first announcement.
const FIND_MORE_TIME: Duration = Duration::from_millis(500);
const CONNECT_TIME: Duration = Duration::from_secs(3);
/// How often a connection looks again for an added phone that isn't announcing itself yet.
const SEEN_POLL: Duration = Duration::from_millis(100);

/// A phone added as a source, as the settings file keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    id: String,
    /// "" for a typed one's generated name, which is put in the person's language where it's shown.
    #[serde(default)]
    name: String,
    /// The generated name carries the address, to tell it from the first.
    #[serde(default)]
    numbered: bool,
    /// The last address it was at; None for one added over its cable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    address: Option<IpAddr>,
    /// The name it announces itself by, so a new address is followed; "" when the address was typed.
    #[serde(default)]
    announced: String,
    /// The udid of one added over its cable, which stays the same for that phone. Personal: never shown or logged.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    udid: String,
}

impl crate::added::Saved for Saved {
    fn id(&self) -> &str {
        &self.id
    }
}

impl Saved {
    fn shown_name(&self) -> String {
        match (self.name.is_empty(), self.address.filter(|_| self.numbered)) {
            (false, _) => cable::phone_name(&self.name, "LensLink"),
            (true, None) => tr("LensLink Camera"),
            (true, Some(address)) => format!("{} ({address})", tr("LensLink Camera")),
        }
    }

    fn cabled(&self) -> bool {
        !self.udid.is_empty()
    }
}

/// The phone's microphone, sent as SCREEN_AUDIO packets (48 kHz stereo s16le) while "Send phone mic to OBS" is on.
fn mic_kind(usb: bool) -> &'static Kind {
    const WIFI: Kind = Kind { key: "lenslink://wifi/audio", mic_of: MicOf::Phone, once_heard: false, silent: no_audio };
    const USB: Kind = Kind { key: "lenslink://127.0.0.1/audio", ..WIFI };
    if usb { &USB } else { &WIFI }
}

fn no_audio(picture: bool) -> String {
    if picture { tr("Turn on Send phone mic to OBS in LensLink") } else { tr("Start the camera in LensLink") }
}

/// The phones announcing themselves now, shared with the sources.
type Seen = Arc<Mutex<Vec<discovery::Found>>>;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct LensLinkPlugin {
    added: Added<Saved, Target>,
    seen: Seen,
    /// Stops the thread watching for announcements.
    watching: Option<telescope_core::lan::Listening>,
    discover: bool,
    /// Each source's phone mic.
    mics: Mics,
    /// Each source's camera controls, which outlive a source offered again.
    controls: Mutex<BTreeMap<String, Arc<control::Control>>>,
    /// The phones on USB cables.
    cable: Cabled,
    watch_usb: bool,
    /// The source whose picture is in Telescope's own virtual camera, and whether an app is using that.
    in_camera: String,
    watched: bool,
    /// Reaches this plugin from the streams' threads, once it's set up.
    poster: Option<Arc<dyn Poster>>,
    /// The added phones as they were offered, by id.
    sources: Mutex<BTreeMap<String, Arc<LensLinkSource>>>,
}

impl LensLinkPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(dev: Option<Target>) -> Self {
        Self {
            added: Added::new("phones", KIND, SOURCE_ID, dev), seen: Seen::default(), watching: None, discover: true, mics: Mics::default(), controls: Mutex::default(),
            cable: Cabled::new(KIND, Cables::default()), watch_usb: true, in_camera: String::new(), watched: false, poster: None, sources: Mutex::default(),
        }
    }

    /// Without looking at the network or for cables (tests).
    pub fn without_discovery(mut self) -> Self {
        self.discover = false;
        self.watch_usb = false;
        self
    }

    /// Without looking at the network, but following cables (tests).
    #[cfg(test)]
    pub(crate) fn without_network(mut self) -> Self {
        self.discover = false;
        self
    }

    /// Sharing one watcher of the cables with the other plugins that follow them.
    pub fn with_cables(mut self, cables: Cables) -> Self {
        self.cable.cables = cables;
        self
    }

    /// Following the cables of this stand-in service.
    #[cfg(test)]
    fn with_usb(mut self, daemon: usbmux::Daemon) -> Self {
        (self.cable.cables, self.watch_usb) = (Cables::of(daemon), true);
        self
    }

    /// The phones' mics, for the Microphone plugin.
    pub fn mics(&self) -> Arc<dyn SourceAudio> {
        Arc::new(self.mics.clone())
    }

    fn control_of(&self, source_id: &str) -> Arc<control::Control> {
        locked(&self.controls).entry(source_id.into()).or_default().clone()
    }

    fn source(&self, saved: &Saved) -> Arc<LensLinkSource> {
        let control = self.control_of(&saved.id);
        let source = LensLinkSource::saved(saved, self.seen.clone(), self.mics.of(&saved.id, mic_kind(saved.cabled())), self.cable.cables.daemon().clone());
        let source = Arc::new(LensLinkSource { control, poster: self.poster.clone(), ..source });
        locked(&self.sources).insert(saved.id.clone(), source.clone());
        source
    }

    /// A phone added by its address said its name: it goes by that from now on.
    fn name_found(&mut self, host: &mut dyn Host, source_id: &str, name: &str) {
        let name = self.unused_name(name);
        let Some(saved) = self.added.saved.iter_mut().find(|s| s.id == source_id && s.name.is_empty()) else { return };
        saved.name = name;
        if let Some(source) = locked(&self.sources).get(source_id).cloned() {
            *locked(&source.found) = saved.shown_name();
            host.add_stream_source(source);
        }
        host.schedule_save();
        self.announce(host);
    }

    /// Where a saved Wi-Fi phone is now: what it announces, else where it was.
    fn address_of(&self, saved: &Saved) -> Option<IpAddr> {
        saved.address.map(|last| current_address(last, &saved.announced, &locked(&self.seen)))
    }

    fn offer(&self) -> SourceKindOffer {
        let with_ip = |at: String| tr("iPhone with LensLink \u{b7} {ip}").field("ip", at);
        let at = |s: &Saved| self.address_of(s).map_or_else(|| "USB".into(), |ip| ip.to_string());
        let mut sources: Vec<KindSource> = self.added.saved.iter().map(|s| KindSource { id: s.id.clone(), sub: with_ip(at(s)) }).collect();
        match self.added.dev {
            Some(Target::Address(a)) => sources.push(KindSource { id: SOURCE_ID.into(), sub: with_ip(a.ip().to_string()) }),
            Some(Target::Discover | Target::Usb) => sources.push(KindSource { id: SOURCE_ID.into(), sub: tr("iPhone with LensLink") }),
            None => {}
        }
        SourceKindOffer {
            id: KIND.into(),
            title: "LensLink".into(),
            sub: tr("Over Wi-Fi or USB"),
            systems: vec!["ios".into()],
            source: String::new(),
            icon: "video".into(),
            how_to: tr("Install LensLink on the iPhone and start its camera."),
            card_hint: tr("Open LensLink on the iPhone and start the camera."),
            link_text: tr("Get LensLink"),
            link_url: APP_URL.into(),
            field_label: tr("iPhone's IP address"),
            placeholder: "192.168.1.20".into(),
            sources,
            choices: Vec::new(),
            ..SourceKindOffer::default()
        }
    }

    /// The phones announcing themselves that aren't added yet.
    fn found(&self) -> Vec<FoundSource> {
        locked(&self.seen).iter()
            .filter(|f| !self.added.saved.iter().any(|s| s.announced == f.name || (s.announced.is_empty() && s.address == Some(f.address))))
            .map(|f| FoundSource {
                id: format!("{KIND}:{}", f.name),
                name: f.name.clone(),
                kind: tr("iPhone with LensLink"),
                address: f.address.to_string(),
                icon: "video".into(),
            })
            .collect()
    }

    /// The on-air light of the phone an app is watching.
    fn light_up(&self) {
        for (source_id, control) in locked(&self.controls).iter() {
            control.set_on_air(self.watched && *source_id == self.in_camera);
        }
    }

    fn announce(&mut self, host: &mut dyn Host) {
        // Phone names and udids stay out of Copy diagnostics
        let mut names: Vec<String> = self.added.saved.iter().map(|s| s.announced.clone()).chain(locked(&self.seen).iter().map(|f| f.name.clone())).collect();
        names.extend(self.added.saved.iter().flat_map(|s| [s.name.clone(), s.udid.clone()]));
        names.retain(|n| !n.is_empty() && n != "iPhone");
        telescope_core::redact::set_hidden("lenslink", &names);
        host.emit(Event::SourceKindOffered { offer: self.offer() });
        host.emit(Event::FoundKindSources { kind: KIND.into(), sources: self.found() });
        let plugged = self.cable.rows(&tr("iPhone with LensLink"), "video", |udid| self.added.saved.iter().any(|s| s.udid == udid));
        host.emit(Event::PluggedKindSources { kind: KIND.into(), sources: plugged, note: self.cable.note() });
        self.cable.report(host, self.added.saved.iter().filter(|s| s.cabled()).map(|s| (s.id.as_str(), s.udid.as_str())));
    }

    /// Offers every source there is; one offered before carries on.
    fn register(&self, host: &mut dyn Host) {
        if let Some(target) = self.added.dev {
            let control = self.control_of(SOURCE_ID);
            host.add_stream_source(Arc::new(LensLinkSource { control, ..LensLinkSource::with_target(target, self.mics.of(SOURCE_ID, mic_kind(target == Target::Usb))) }));
        }
        for saved in &self.added.saved {
            host.add_stream_source(self.source(saved));
        }
    }

    fn add(&mut self, host: &mut dyn Host, mut saved: Saved) {
        saved.id = crate::new_source_id(KIND);
        let (source, source_id) = (self.source(&saved), saved.id.clone());
        self.added.add(host, saved, source);
        self.announce(host);
        host.emit(Event::SourceAdded { source_id });
    }

    /// name, numbered when an added phone has it already.
    fn unused_name(&self, name: &str) -> String {
        unused(name, |name| self.added.saved.iter().any(|s| s.name == name))
    }

    fn add_typed(&mut self, host: &mut dyn Host, text: &str) {
        let Some(address) = typed_address(text) else {
            let text = tr("Enter the iPhone's IP address, like 192.168.1.20.");
            return host.emit(Event::SourceRefused { kind: KIND.into(), text });
        };
        // A followed phone that isn't announcing has no address of its own now: its old one may be another phone's
        let at = |s: &Saved| s.announced.is_empty() && s.address == Some(address) || locked(&self.seen).iter().any(|f| f.name == s.announced && address == f.address);
        if let Some(there) = self.added.saved.iter().find(|s| at(s)) {
            return host.emit(Event::SourceAdded { source_id: there.id.clone() });
        }
        let numbered = self.added.saved.iter().any(|s| s.name.is_empty());
        self.add(host, Saved { id: String::new(), name: String::new(), numbered, address: Some(address), announced: String::new(), udid: String::new() });
    }

    fn add_found(&mut self, host: &mut dyn Host, source_id: &str) {
        if let Some(phone) = self.cable.phone(source_id) {
            if let Some(there) = self.added.saved.iter().find(|s| s.udid == phone.device.udid) {
                return host.emit(Event::SourceAdded { source_id: there.id.clone() });
            }
            let name = self.unused_name(phone.shown_name());
            return self.add(host, Saved { id: String::new(), name, numbered: false, address: None, announced: String::new(), udid: phone.device.udid });
        }
        let found = source_id.strip_prefix("lenslink:").and_then(|name| locked(&self.seen).iter().find(|f| f.name == name).cloned());
        if let Some(found) = found {
            let name = self.unused_name(&found.name);
            self.add(host, Saved { id: String::new(), name, numbered: false, address: Some(found.address), announced: found.name, udid: String::new() });
        }
    }

    fn forget(&mut self, host: &mut dyn Host, source_id: &str) {
        if self.added.forget(host, source_id) {
            self.mics.remove(source_id);
            locked(&self.controls).remove(source_id);
            locked(&self.sources).remove(source_id);
            self.cable.forget(host, source_id);
            self.announce(host);
        }
    }

    fn start_watching(&mut self, host: &mut dyn Host) {
        let Some(poster) = host.poster().filter(|_| self.discover) else { return };
        self.watching = discovery::watch(move |found| poster.post(P_FOUND, json!(found)));
    }

}

/// An address someone typed, if a phone can be at it.
fn typed_address(text: &str) -> Option<IpAddr> {
    let address = text.trim().parse::<IpAddr>().ok()?.to_canonical();
    let unusable = address.is_unspecified() || address.is_multicast() || match address {
        IpAddr::V4(a) => a.is_broadcast(),
        // Without the interface's number there's no reaching it
        IpAddr::V6(a) => a.is_unicast_link_local(),
    };
    (!unusable).then_some(address)
}

/// A saved name as discovery gives it now. 5.3.0 saved it with mDNS's escapes and whatever else it held.
fn migrated_name(saved: &str) -> String {
    let escaped = saved.contains("\\.") || saved.contains("\\\\");
    if escaped { discovery::shown_name(saved) } else { clean_name(saved) }
}

fn current_address(last: IpAddr, announced: &str, seen: &[discovery::Found]) -> IpAddr {
    seen.iter().find(|f| !announced.is_empty() && f.name == announced).map_or(last, |f| f.address)
}

impl Plugin for LensLinkPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("LensLink Camera").into(),
            about: n_("Stream from the LensLink camera on your iPhone.").into(),
            category: "sources".into(),
            icon: "video".into(),
            lab: true,
            ..PluginInfo::default()
        }
    }

    fn get_config(&self) -> Value {
        self.added.config()
    }

    fn set_config(&mut self, config: &Value) -> Result<(), ConfigRejected> {
        self.added.load(config);
        self.added.saved.retain(|phone| phone.address.is_some() || phone.cabled());
        for phone in &mut self.added.saved {
            phone.name = migrated_name(&phone.name);
            phone.announced = migrated_name(&phone.announced);
        }
        Ok(())
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.poster = host.poster();
        self.register(host);
        self.announce(host);
        self.start_watching(host);
        if self.watch_usb {
            self.cable.follow(host, P_USB);
        }
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        // The saved phones: setup() runs before the settings are loaded
        self.register(host);
        self.announce(host);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        match event {
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_FOUND => {
                if let Ok(found) = serde_json::from_value(data.clone()) {
                    *locked(&self.seen) = found;
                    self.announce(host);
                }
            }
            Event::Posted { owner, token, data } if owner == PLUGIN_NAME && token == P_NAMED => {
                if let (Some(id), Some(name)) = (data["id"].as_str(), data["name"].as_str()) {
                    self.name_found(host, id, name);
                }
            }
            Event::Posted { owner, token, .. } if owner == PLUGIN_NAME && token == P_USB => self.announce(host),
            Event::SourceAddressEntered { kind, address, .. } if kind == KIND => self.add_typed(host, address),
            Event::FoundSourceAdded { source_id } => self.add_found(host, source_id),
            Event::ForgetSourceRequested { source_id } => self.forget(host, source_id),
            Event::CameraOpened { source_id, slot: 0, .. } => {
                self.in_camera = source_id.clone();
                self.light_up();
            }
            Event::CameraWatched { watched } => {
                self.watched = *watched;
                self.light_up();
            }
            _ => {}
        }
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.watched = false;
        self.light_up();
        self.watching = None;
        self.cable.stop(host);
        self.added.withdraw(host);
        host.emit(Event::SourceKindRemoved { kind: KIND.into() });
    }
}

struct LensLinkSource {
    id: String,
    /// The added phone; None for the dev launcher's.
    name: Option<Saved>,
    /// The name it said it has since it was offered, "" for none.
    found: Mutex<String>,
    poster: Option<Arc<dyn Poster>>,
    target: Target,
    /// The name an added phone announces itself by, and who is announcing now.
    announced: String,
    seen: Seen,
    mic: Arc<mic::Mic>,
    control: Arc<control::Control>,
    /// What reaches the phone over its cable.
    usb: usbmux::Daemon,
    /// The phone the last open went to over the network.
    address: Mutex<Option<SocketAddr>>,
    /// Why the last open failed, when the phone itself has to change something.
    problem: Mutex<String>,
    /// The sender's rate as the last feed found it.
    rate: crate::feed::LastRate,
    times: feed::Times,
}

impl LensLinkSource {
    #[cfg(test)]
    fn new(address: SocketAddr) -> Self {
        Self::with_target(Target::Address(address), Arc::new(mic::Mic::new(mic_kind(false))))
    }

    #[cfg(test)]
    fn over_usb(daemon: usbmux::Daemon) -> Self {
        Self { usb: daemon, ..Self::with_target(Target::Usb, Arc::new(mic::Mic::new(mic_kind(true)))) }
    }

    fn with_target(target: Target, mic: Arc<mic::Mic>) -> Self {
        let address = match target {
            Target::Address(address) => Some(address),
            Target::Discover | Target::Usb => None,
        };
        Self {
            id: SOURCE_ID.into(), name: None, found: Mutex::default(), poster: None, target, announced: String::new(), seen: Seen::default(), mic, control: Arc::default(), usb: usbmux::Daemon::system(),
            address: Mutex::new(address), problem: Mutex::new(String::new()), rate: Default::default(), times: feed::Times::default(),
        }
    }

    fn saved(saved: &Saved, seen: Seen, mic: Arc<mic::Mic>, usb: usbmux::Daemon) -> Self {
        let target = saved.address.map_or(Target::Usb, |address| Target::Address(SocketAddr::new(address, PORT)));
        Self { id: saved.id.clone(), name: Some(saved.clone()), announced: saved.announced.clone(), seen, usb, ..Self::with_target(target, mic) }
    }

    /// The added cable phone's udid.
    fn udid(&self) -> Option<&str> {
        self.name.as_ref().filter(|s| s.cabled()).map(|s| s.udid.as_str())
    }

    /// Where the followed phone announces itself now. A network that says nothing (multicast dropped) gets `last`, the address it had when it was added or last seen, and true.
    fn wait_for_announcement(&self, last: IpAddr, open: &OpenStop) -> Result<(IpAddr, bool), String> {
        let deadline = Instant::now() + self.times.find;
        while !open.stopped() {
            if let Some(found) = locked(&self.seen).iter().find(|f| f.name == self.announced) {
                return Ok((found.address, false));
            }
            if Instant::now() >= deadline {
                // iPhones often all call themselves "iPhone", and then only the announced names tell them apart
                if locked(&self.seen).iter().any(|f| f.address == last) {
                    return Err(format!("LensLink: {}", protocol::OTHER_PHONE));
                }
                telescope_core::diagnostics::events().add("INFO", "LensLink: the phone isn't announcing itself, trying its last address");
                return Ok((last, true));
            }
            std::thread::sleep(SEEN_POLL);
        }
        Err("LensLink: stopped".into())
    }

    /// A connection to the phone's port and whether only its last address led there. A cable that doesn't get through sets `problem`.
    fn connect(&self, open: &OpenStop, problem: &mut String) -> Result<(DeadlineSocket, bool), String> {
        let failed = |reason: String| if open.stopped() { "LensLink: stopped".into() } else { format!("LensLink: {reason}") };
        if self.target == Target::Usb {
            return usbmux::connect_phone(&self.usb, self.udid(), PORT, Instant::now() + CONNECT_TIME, open).map(|socket| (socket, false)).map_err(|error| {
                *problem = cable::problem(&self.usb, self.udid(), &error, "LensLink", tr("Open LensLink on the iPhone."), open);
                failed(error.to_string())
            });
        }
        let (address, guessed) = self.resolve(open)?;
        DeadlineSocket::connect(address, Instant::now() + CONNECT_TIME, open).map(|socket| (socket, guessed)).map_err(|error| failed(format!("TCP connect failed: {error}")))
    }

    /// The phone to connect to, looked for on the network when the target says so, and whether that's only its last address.
    fn resolve(&self, open: &OpenStop) -> Result<(SocketAddr, bool), String> {
        if let Target::Address(last) = self.target {
            let (ip, guessed) = if self.announced.is_empty() { (last.ip(), false) } else { self.wait_for_announcement(last.ip(), open)? };
            let address = SocketAddr::new(ip, last.port());
            *locked(&self.address) = Some(address);
            return Ok((address, guessed));
        }
        let found = discovery::find(open, self.times.find, FIND_MORE_TIME);
        let events = telescope_core::diagnostics::events();
        for phone in &found {
            events.add("INFO", &format!("LensLink: found {} at {}", phone.name, phone.address));
        }
        let Some(first) = found.first() else {
            return Err(if open.stopped() { "LensLink: stopped" } else { "LensLink: no phone found on the network" }.into());
        };
        let address = SocketAddr::new(first.address, PORT);
        *locked(&self.address) = Some(address);
        Ok((address, false))
    }
}

fn wrong_codec() -> String {
    tr("The phone needs to send H.264 in standard colour. Turn off HEVC, HDR and Log in LensLink.")
}

impl StreamSource for LensLinkSource {
    fn id(&self) -> String {
        self.id.clone()
    }

    fn name(&self) -> String {
        let found = locked(&self.found).clone();
        if found.is_empty() { self.name.as_ref().map_or_else(|| tr("LensLink Camera"), Saved::shown_name) } else { found }
    }

    fn about(&self) -> SourceAbout {
        SourceAbout::found("video", tr("iPhone with LensLink")).from_system("ios")
    }

    fn url(&self) -> String {
        match *locked(&self.address) {
            Some(address) => format!("lenslink://{address}"),
            None if self.target == Target::Usb => "lenslink://usb".into(),
            None => "lenslink://auto".into(),
        }
    }

    fn prepare(&self, _interactive: bool) -> bool {
        self.control.begin();
        true
    }

    fn stopped(&self) {
        self.control.stop_camera();
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let mut problem = String::new();
        let opened = self.connect(open, &mut problem).and_then(|(socket, guessed)| {
            let expected = guessed.then_some(self.announced.as_str());
            feed::LensLinkFeed::open(socket, open, &self.mic, &self.control, self.target == Target::Usb, expected, self.times)
        });
        if matches!(&opened, Err(error) if error.ends_with(protocol::UNSUPPORTED)) {
            problem = wrong_codec();
        }
        if matches!(&opened, Err(error) if error.ends_with(protocol::OTHER_PHONE)) {
            problem = tr("{phone} wasn't found on the network. Open LensLink on it. If you renamed the iPhone, add it again.").field("phone", self.name());
        }
        *locked(&self.problem) = problem;
        let opened = opened?;
        self.rate.remember(&opened);
        let nameless = self.name.as_ref().is_some_and(|s| s.name.is_empty()) && locked(&self.found).is_empty();
        if let (true, Some(poster), Some(name)) = (nameless, &self.poster, given_name(&self.control.phone_name())) {
            poster.post(P_NAMED, json!({"id": self.id, "name": name}));
        }
        Ok((Codec::H264, Box::new(opened)))
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        Some(Box::new(control::Client(self.control.clone())))
    }

    fn fps(&self) -> u32 {
        self.rate.fps()
    }

    fn waiting_text(&self) -> String {
        locked(&self.problem).clone()
    }

    fn trouble(&self) -> Option<Trouble> {
        // A cable, the app or the phone may be back in a moment
        let person = |text: &str| text == wrong_codec() || text == cable::untrusted("LensLink");
        Some(self.waiting_text()).filter(|text| !text.is_empty()).map(|text| Trouble { mends: if person(&text) { Mends::Person } else { Mends::Waiting }, text })
    }

    fn lost_hint(&self) -> String {
        if self.udid().is_some() {
            tr("Check the cable and start the camera in LensLink")
        } else {
            tr("Start the camera in LensLink")
        }
    }
}

#[cfg(test)]
mod cable_tests;
#[cfg(test)]
mod control_tests;
#[cfg(test)]
mod fake_phone_tests;
#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;
