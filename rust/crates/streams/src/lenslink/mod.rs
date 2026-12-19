pub mod discovery;
mod feed;
mod mic;
mod protocol;

use crate::added::Added;
use crate::socket::DeadlineSocket;
use crate::usbmux;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, SourceAudio};
use telescope_core::event::{Event, FoundSource, KindSource, SourceKindOffer};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::media::{Codec, OpenStop, VideoFeed};
use telescope_core::names::clean_name;
use telescope_core::plugin::ConfigRejected;
use telescope_core::source::{ControlClient, SourceAbout, StreamSource};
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
/// What a plugged-in phone's row is called before its id is the service's number for it: a udid never goes into an event.
const PLUGGED: &str = "lenslink:usb:";

/// Where the phone is: at an address, wherever it announces itself on the network at each connection, or on the end of a USB cable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Address(SocketAddr),
    Discover,
    Usb,
}

/// How long a connection looks for an announcement, and how long it waits for more phones after the first.
const FIND_TIME: Duration = Duration::from_secs(5);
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
            (false, _) => self.name.clone(),
            (true, None) => tr("LensLink Camera"),
            (true, Some(address)) => format!("{} ({address})", tr("LensLink Camera")),
        }
    }

    fn cabled(&self) -> bool {
        !self.udid.is_empty()
    }
}

/// A phone on a cable now, with the name it gave ("" when it wouldn't say).
#[derive(Clone)]
struct Plugged {
    device: usbmux::Device,
    name: String,
}

impl Plugged {
    fn shown_name(&self) -> &str {
        if self.name.is_empty() { "iPhone" } else { &self.name }
    }
}

/// What the watcher of the cable saw last.
#[derive(Clone, Default)]
enum Usb {
    #[default]
    Unknown,
    /// The service can't be reached.
    Unreachable,
    Phones(Vec<Plugged>),
}

/// name, with a number after it when that's taken.
fn unused(name: &str, taken: impl Fn(&str) -> bool) -> String {
    std::iter::once(name.to_string()).chain((2..).map(|n| format!("{name} ({n})"))).find(|n| !taken(n)).unwrap_or_default()
}

/// A mic for each source, made with the source.
#[derive(Clone, Default)]
struct PhoneMics(Arc<Mutex<BTreeMap<String, Arc<mic::Mic>>>>);

impl PhoneMics {
    fn of(&self, source_id: &str, usb: bool) -> Arc<mic::Mic> {
        locked(&self.0).entry(source_id.to_string()).or_insert_with(|| Arc::new(mic::Mic::new(usb))).clone()
    }

    fn get(&self, source_id: &str) -> Option<Arc<mic::Mic>> {
        locked(&self.0).get(source_id).cloned()
    }
}

impl SourceAudio for PhoneMics {
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.open_stoppable(source_id, &OpenStop::default())
    }

    fn open_stoppable(&self, source_id: &str, stop: &OpenStop) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.get(source_id).map(|mic| mic.listen(stop))
    }

    fn has(&self, source_id: &str) -> bool {
        self.get(source_id).is_some()
    }

    fn key(&self, source_id: &str) -> String {
        self.get(source_id).map_or_else(String::new, |mic| mic.key().into())
    }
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
    watching: Option<discovery::Watcher>,
    discover: bool,
    /// Each source's phone mic.
    mics: PhoneMics,
    /// What reaches phones over their cables, and what is on them now.
    daemon: usbmux::Daemon,
    usb: Arc<Mutex<Usb>>,
    watch_usb: bool,
    cable_watcher: Option<usbmux::Watcher>,
    /// The added phones whose card says their cable is missing, with what it says.
    away: BTreeMap<String, String>,
    windows: bool,
}

impl LensLinkPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(dev: Option<Target>) -> Self {
        Self {
            added: Added::new("phones", KIND, SOURCE_ID, dev), seen: Seen::default(), watching: None, discover: true, mics: PhoneMics::default(),
            daemon: usbmux::Daemon::system(), usb: Arc::default(), watch_usb: true, cable_watcher: None, away: BTreeMap::new(), windows: cfg!(windows),
        }
    }

    /// Without looking at the network or for cables (tests).
    pub fn without_discovery(mut self) -> Self {
        self.discover = false;
        self.watch_usb = false;
        self
    }

    /// Following the cables of this stand-in service.
    #[cfg(test)]
    fn with_usb(mut self, daemon: usbmux::Daemon) -> Self {
        (self.daemon, self.watch_usb) = (daemon, true);
        self
    }

    /// The phones' mics, for the Microphone plugin.
    pub fn mics(&self) -> Arc<dyn SourceAudio> {
        Arc::new(self.mics.clone())
    }

    fn source(&self, saved: &Saved) -> Arc<LensLinkSource> {
        Arc::new(LensLinkSource::saved(saved, self.seen.clone(), self.mics.of(&saved.id, saved.cabled()), self.daemon.clone()))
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
            title: tr("iPhone with LensLink"),
            sub: tr("The LensLink camera app over Wi-Fi or USB"),
            icon: "video".into(),
            how_to: tr("Install LensLink on the iPhone and start its camera."),
            card_hint: tr("Open LensLink on the iPhone and start the camera."),
            link_text: tr("Get LensLink"),
            link_url: APP_URL.into(),
            field_label: tr("iPhone's IP address"),
            placeholder: "192.168.1.20".into(),
            sources,
            choices: Vec::new(),
        }
    }

    /// The phones announcing themselves that aren't added yet.
    fn found(&self) -> Vec<FoundSource> {
        locked(&self.seen).iter()
            .filter(|f| !self.added.saved.iter().any(|s| s.announced == f.name || (s.announced.is_empty() && s.address == Some(IpAddr::V4(f.address)))))
            .map(|f| FoundSource {
                id: format!("{KIND}:{}", f.name),
                name: f.name.clone(),
                kind: tr("iPhone with LensLink"),
                address: f.address.to_string(),
                icon: "video".into(),
            })
            .collect()
    }

    /// The phones on a cable that aren't added yet.
    fn plugged(&self) -> Vec<FoundSource> {
        let Usb::Phones(phones) = &*locked(&self.usb) else { return Vec::new() };
        let mut rows: Vec<FoundSource> = Vec::new();
        for phone in phones.iter().filter(|p| !p.device.udid.is_empty() && !self.added.saved.iter().any(|s| s.udid == p.device.udid)) {
            let name = unused(phone.shown_name(), |name| rows.iter().any(|r| r.name == name));
            rows.push(FoundSource { id: format!("{PLUGGED}{}", phone.device.id), name, kind: tr("iPhone with LensLink"), address: "USB".into(), icon: "video".into() });
        }
        rows
    }

    /// What the cable still needs, for the step. Elsewhere a service that can't be reached mostly means nothing is plugged in.
    fn cable_note(&self) -> String {
        match *locked(&self.usb) {
            Usb::Unreachable if self.windows => tr("Install Apple Devices or iTunes to use a USB cable."),
            _ => String::new(),
        }
    }

    /// Says on the card that an added phone's cable is missing, and takes that back.
    fn report_cables(&mut self, host: &mut dyn Host) {
        let usb = locked(&self.usb).clone();
        for saved in self.added.saved.iter().filter(|s| s.cabled()) {
            let problem = match &usb {
                Usb::Unknown => None,
                Usb::Unreachable => Some(usbmux::Error::Daemon(io::ErrorKind::NotFound.into())),
                Usb::Phones(phones) => (!phones.iter().any(|p| p.device.udid == saved.udid)).then_some(usbmux::Error::NoDevice),
            };
            let detail = problem.map(|error| error.what_to_do(String::new()));
            if self.away.get(&saved.id) == detail.as_ref() {
                continue;
            }
            match detail {
                Some(detail) => {
                    self.away.insert(saved.id.clone(), detail.clone());
                    host.emit(Event::SourceStatus { source_id: saved.id.clone(), kind: "warn".into(), text: tr("Not plugged in"), detail });
                }
                None => {
                    self.away.remove(&saved.id);
                    clear_status(host, &saved.id);
                }
            }
        }
    }

    fn announce(&mut self, host: &mut dyn Host) {
        // Phone names and udids stay out of Copy diagnostics
        let mut names: Vec<String> = self.added.saved.iter().map(|s| s.announced.clone()).chain(locked(&self.seen).iter().map(|f| f.name.clone())).collect();
        names.extend(self.added.saved.iter().filter(|s| s.cabled()).flat_map(|s| [s.name.clone(), s.udid.clone()]));
        if let Usb::Phones(phones) = &*locked(&self.usb) {
            names.extend(phones.iter().flat_map(|p| [p.name.clone(), p.device.udid.clone()]));
        }
        names.retain(|n| !n.is_empty() && n != "iPhone");
        telescope_core::redact::set_hidden("lenslink", &names);
        host.emit(Event::SourceKindOffered { offer: self.offer() });
        host.emit(Event::FoundKindSources { kind: KIND.into(), sources: self.found() });
        host.emit(Event::PluggedKindSources { kind: KIND.into(), sources: self.plugged(), note: self.cable_note() });
        self.report_cables(host);
    }

    /// Offers every source there is; one offered before carries on.
    fn register(&self, host: &mut dyn Host) {
        if let Some(target) = self.added.dev {
            host.add_stream_source(Arc::new(LensLinkSource::with_target(target, self.mics.of(SOURCE_ID, target == Target::Usb))));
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
        let usb = locked(&self.usb).clone();
        if let (Some(number), Usb::Phones(phones)) = (source_id.strip_prefix(PLUGGED), usb) {
            if let Some(phone) = phones.into_iter().find(|p| p.device.id.to_string() == number && !p.device.udid.is_empty()) {
                if let Some(there) = self.added.saved.iter().find(|s| s.udid == phone.device.udid) {
                    return host.emit(Event::SourceAdded { source_id: there.id.clone() });
                }
                let name = self.unused_name(phone.shown_name());
                return self.add(host, Saved { id: String::new(), name, numbered: false, address: None, announced: String::new(), udid: phone.device.udid });
            }
        }
        let found = source_id.strip_prefix("lenslink:").and_then(|name| locked(&self.seen).iter().find(|f| f.name == name).cloned());
        if let Some(found) = found {
            let name = self.unused_name(&found.name);
            self.add(host, Saved { id: String::new(), name, numbered: false, address: Some(found.address.into()), announced: found.name, udid: String::new() });
        }
    }

    fn forget(&mut self, host: &mut dyn Host, source_id: &str) {
        if self.added.forget(host, source_id) {
            locked(&self.mics.0).remove(source_id);
            if self.away.remove(source_id).is_some() {
                clear_status(host, source_id);
            }
            self.announce(host);
        }
    }

    fn start_watching(&mut self, host: &mut dyn Host) {
        let Some(poster) = host.poster().filter(|_| self.discover) else { return };
        self.watching = discovery::watch(move |found| poster.post(P_FOUND, json!(found)));
    }

    /// Follows which phones are on a cable. The service says when that changes, so nothing is polled while it runs.
    fn start_watching_cables(&mut self, host: &mut dyn Host) {
        let Some(poster) = host.poster().filter(|_| self.watch_usb) else { return };
        let (daemon, usb) = (self.daemon.clone(), self.usb.clone());
        self.cable_watcher = Some(usbmux::watch(self.daemon.clone(), move |attached| {
            let now = match attached {
                None => Usb::Unreachable,
                Some(devices) => Usb::Phones(devices.into_iter().map(|device| {
                    // A phone that was here already keeps the name it gave
                    let known = match &*locked(&usb) {
                        Usb::Phones(phones) => phones.iter().find(|p| p.device == device).map(|p| p.name.clone()),
                        _ => None,
                    };
                    let name = known.unwrap_or_else(|| usbmux::device_name(&daemon, device.id, &OpenStop::default()).unwrap_or_default());
                    Plugged { device, name }
                }).collect()),
            };
            *locked(&usb) = now;
            // The udids stay here: the event only says to look
            poster.post(P_USB, Value::Null);
        }));
    }
}

fn clear_status(host: &mut dyn Host, source_id: &str) {
    host.emit(Event::SourceStatus { source_id: source_id.into(), kind: String::new(), text: String::new(), detail: String::new() });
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
    seen.iter().find(|f| !announced.is_empty() && f.name == announced).map_or(last, |f| f.address.into())
}

impl Plugin for LensLinkPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("LensLink Camera").into(),
            about: n_("Stream from the LensLink camera on your iPhone.").into(),
            when_off: n_("LensLink Camera is removed from Add a source and its phones from the source picker.").into(),
            category: "streaming".into(),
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
        self.register(host);
        self.announce(host);
        self.start_watching(host);
        self.start_watching_cables(host);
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
            Event::Posted { owner, token, .. } if owner == PLUGIN_NAME && token == P_USB => self.announce(host),
            Event::SourceAddressEntered { kind, address, .. } if kind == KIND => self.add_typed(host, address),
            Event::FoundSourceAdded { source_id } => self.add_found(host, source_id),
            Event::ForgetSourceRequested { source_id } => self.forget(host, source_id),
            _ => {}
        }
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.watching = None;
        self.cable_watcher = None;
        for source_id in std::mem::take(&mut self.away).into_keys() {
            clear_status(host, &source_id);
        }
        self.added.withdraw(host);
        host.emit(Event::SourceKindRemoved { kind: KIND.into() });
    }
}

struct LensLinkSource {
    id: String,
    /// The added phone; None for the dev launcher's.
    name: Option<Saved>,
    target: Target,
    /// The name an added phone announces itself by, and who is announcing now.
    announced: String,
    seen: Seen,
    mic: Arc<mic::Mic>,
    /// What reaches the phone over its cable.
    usb: usbmux::Daemon,
    /// The phone the last open went to over the network.
    address: Mutex<Option<SocketAddr>>,
    /// Why the last open failed, when the phone itself has to change something.
    problem: Mutex<String>,
}

impl LensLinkSource {
    #[cfg(test)]
    fn new(address: SocketAddr) -> Self {
        Self::with_target(Target::Address(address), Arc::new(mic::Mic::new(false)))
    }

    #[cfg(test)]
    fn over_usb(daemon: usbmux::Daemon) -> Self {
        Self { usb: daemon, ..Self::with_target(Target::Usb, Arc::new(mic::Mic::new(true))) }
    }

    fn with_target(target: Target, mic: Arc<mic::Mic>) -> Self {
        let address = match target {
            Target::Address(address) => Some(address),
            Target::Discover | Target::Usb => None,
        };
        Self {
            id: SOURCE_ID.into(), name: None, target, announced: String::new(), seen: Seen::default(), mic, usb: usbmux::Daemon::system(),
            address: Mutex::new(address), problem: Mutex::new(String::new()),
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

    /// Where the followed phone announces itself now. Its old address is never tried: it may be another phone's by now.
    fn wait_for_announcement(&self, open: &OpenStop) -> Result<IpAddr, String> {
        let deadline = Instant::now() + FIND_TIME;
        while !open.stopped() {
            if let Some(found) = locked(&self.seen).iter().find(|f| f.name == self.announced) {
                return Ok(found.address.into());
            }
            if Instant::now() >= deadline {
                return Err("LensLink: the phone isn't announcing itself on the network".into());
            }
            std::thread::sleep(SEEN_POLL);
        }
        Err("LensLink: stopped".into())
    }

    /// A connection to the phone's port, over its cable or the network. A cable that doesn't get through sets `problem`.
    fn connect(&self, open: &OpenStop, problem: &mut String) -> Result<DeadlineSocket, String> {
        let failed = |reason: String| if open.stopped() { "LensLink: stopped".into() } else { format!("LensLink: {reason}") };
        if self.target == Target::Usb {
            return usbmux::connect_phone(&self.usb, self.udid(), PORT, Instant::now() + CONNECT_TIME, open).map_err(|error| {
                *problem = self.cable_problem(&error, open);
                failed(error.to_string())
            });
        }
        let address = self.resolve(open)?;
        DeadlineSocket::connect(address, Instant::now() + CONNECT_TIME, open).map_err(|error| failed(format!("TCP connect failed: {error}")))
    }

    /// What to do about a cable that doesn't get through.
    fn cable_problem(&self, error: &usbmux::Error, open: &OpenStop) -> String {
        let untrusted = matches!(error, usbmux::Error::Refused | usbmux::Error::Failed(_))
            && self.udid().is_some_and(|udid| usbmux::trusted(&self.usb, udid, Instant::now() + CONNECT_TIME, open) == Some(false));
        if untrusted {
            tr("Tap Trust on the iPhone and open LensLink.")
        } else {
            error.what_to_do(tr("Open LensLink on the iPhone."))
        }
    }

    /// The phone to connect to, looked for on the network when the target says so.
    fn resolve(&self, open: &OpenStop) -> Result<SocketAddr, String> {
        if let Target::Address(last) = self.target {
            let address = SocketAddr::new(if self.announced.is_empty() { last.ip() } else { self.wait_for_announcement(open)? }, last.port());
            *locked(&self.address) = Some(address);
            return Ok(address);
        }
        let found = discovery::find(open, FIND_TIME, FIND_MORE_TIME);
        let events = telescope_core::diagnostics::events();
        for phone in &found {
            events.add("INFO", &format!("LensLink: found {} at {}", phone.name, phone.address));
        }
        let Some(first) = found.first() else {
            return Err(if open.stopped() { "LensLink: stopped" } else { "LensLink: no phone found on the network" }.into());
        };
        let address = SocketAddr::new(first.address.into(), PORT);
        *locked(&self.address) = Some(address);
        Ok(address)
    }
}

impl StreamSource for LensLinkSource {
    fn id(&self) -> String {
        self.id.clone()
    }

    fn name(&self) -> String {
        self.name.as_ref().map_or_else(|| tr("LensLink Camera"), Saved::shown_name)
    }

    fn about(&self) -> SourceAbout {
        SourceAbout::found("video", tr("iPhone with LensLink"))
    }

    fn url(&self) -> String {
        match *locked(&self.address) {
            Some(address) => format!("lenslink://{address}"),
            None if self.target == Target::Usb => "lenslink://usb".into(),
            None => "lenslink://auto".into(),
        }
    }

    fn prepare(&self, _interactive: bool) -> bool {
        true
    }

    fn open_feed(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        self.open_feed_stoppable(&OpenStop::default())
    }

    fn open_feed_stoppable(&self, open: &OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        let mut problem = String::new();
        let opened = self.connect(open, &mut problem).and_then(|socket| feed::LensLinkFeed::open(socket, open, &self.mic));
        if matches!(&opened, Err(error) if error.ends_with(protocol::UNSUPPORTED)) {
            problem = tr("The phone needs to send H.264 in standard colour. Turn off HEVC, HDR and Log in LensLink.");
        }
        *locked(&self.problem) = problem;
        Ok((Codec::H264, Box::new(opened?)))
    }

    fn control_client(&self) -> Option<Box<dyn ControlClient>> {
        None
    }

    fn fps(&self) -> u32 {
        30
    }

    fn waiting_text(&self) -> String {
        locked(&self.problem).clone()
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
mod fake_phone_tests;
#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;
