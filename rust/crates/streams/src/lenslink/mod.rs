pub mod discovery;
mod feed;
mod mic;
mod protocol;

use crate::socket::DeadlineSocket;
use crate::usbmux;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, SourceAudio};
use telescope_core::event::{Event, FoundSource, KindSource, SourceKindOffer};
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::media::{Codec, OpenStop, VideoFeed};
use telescope_core::plugin::ConfigRejected;
use telescope_core::source::{ControlClient, StreamSource};
use telescope_core::{Host, Plugin, PluginInfo};

pub const PORT: u16 = 9979;
pub const PLUGIN_NAME: &str = "lenslink";
/// The kind in Add a source; its sources' and found phones' ids start with "lenslink:".
pub const KIND: &str = "lenslink";
/// The dev launcher's source.
const SOURCE_ID: &str = "lenslink:camera";
const APP_URL: &str = "https://github.com/MyNamesEMurray/LensLink";
const P_FOUND: &str = "found";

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
    /// The last address it was at.
    address: IpAddr,
    /// The name it announces itself by, so a new address is followed; "" when the address was typed.
    #[serde(default)]
    announced: String,
}

impl Saved {
    fn shown_name(&self) -> String {
        match (self.name.is_empty(), self.numbered) {
            (false, _) => self.name.clone(),
            (true, false) => tr("LensLink Camera"),
            (true, true) => format!("{} ({})", tr("LensLink Camera"), self.address),
        }
    }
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
        self.get(source_id).map_or_else(String::new, |mic| mic::Mics(mic).key(source_id))
    }
}

/// The phones announcing themselves now, shared with the sources.
type Seen = Arc<Mutex<Vec<discovery::Found>>>;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub struct LensLinkPlugin {
    dev: Option<Target>,
    saved: Vec<Saved>,
    seen: Seen,
    /// Stops the thread watching for announcements.
    watching: Option<discovery::Watcher>,
    discover: bool,
    /// Each source's phone mic.
    mics: PhoneMics,
}

impl LensLinkPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(dev: Option<Target>) -> Self {
        Self { dev, saved: Vec::new(), seen: Seen::default(), watching: None, discover: true, mics: PhoneMics::default() }
    }

    /// Without looking at the network (tests).
    pub fn without_discovery(mut self) -> Self {
        self.discover = false;
        self
    }

    /// The phones' mics, for the Microphone plugin.
    pub fn mics(&self) -> Arc<dyn SourceAudio> {
        Arc::new(self.mics.clone())
    }

    fn source(&self, saved: &Saved) -> Arc<LensLinkSource> {
        Arc::new(LensLinkSource::saved(saved, self.seen.clone(), self.mics.of(&saved.id, false)))
    }

    /// Where a saved phone is now: what it announces, else where it was.
    fn address_of(&self, saved: &Saved) -> IpAddr {
        current_address(saved.address, &saved.announced, &locked(&self.seen))
    }

    fn offer(&self) -> SourceKindOffer {
        let with_ip = |ip: IpAddr| tr("iPhone with LensLink \u{b7} {ip}").field("ip", ip.to_string());
        let mut sources: Vec<KindSource> = self.saved.iter().map(|s| KindSource { id: s.id.clone(), sub: with_ip(self.address_of(s)) }).collect();
        match self.dev {
            Some(Target::Address(a)) => sources.push(KindSource { id: SOURCE_ID.into(), sub: with_ip(a.ip()) }),
            Some(Target::Discover | Target::Usb) => sources.push(KindSource { id: SOURCE_ID.into(), sub: tr("iPhone with LensLink") }),
            None => {}
        }
        SourceKindOffer {
            id: KIND.into(),
            title: tr("iPhone with LensLink"),
            sub: tr("The LensLink camera app over Wi-Fi"),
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
            .filter(|f| !self.saved.iter().any(|s| s.announced == f.name || (s.announced.is_empty() && s.address == IpAddr::V4(f.address))))
            .map(|f| FoundSource {
                id: format!("{KIND}:{}", f.name),
                name: f.name.clone(),
                kind: tr("iPhone with LensLink"),
                address: f.address.to_string(),
                icon: "video".into(),
            })
            .collect()
    }

    fn announce(&self, host: &mut dyn Host) {
        // Phone names stay out of Copy diagnostics
        let names: Vec<String> = self.saved.iter().map(|s| s.announced.clone()).chain(locked(&self.seen).iter().map(|f| f.name.clone())).filter(|n| !n.is_empty()).collect();
        telescope_core::redact::set_hidden("lenslink", &names);
        host.emit(Event::SourceKindOffered { offer: self.offer() });
        host.emit(Event::FoundKindSources { kind: KIND.into(), sources: self.found() });
    }

    /// Offers every source there is; one offered before carries on.
    fn register(&self, host: &mut dyn Host) {
        if let Some(target) = self.dev {
            host.add_stream_source(Arc::new(LensLinkSource::with_target(target, self.mics.of(SOURCE_ID, target == Target::Usb))));
        }
        for saved in &self.saved {
            host.add_stream_source(self.source(saved));
        }
    }

    fn add(&mut self, host: &mut dyn Host, mut saved: Saved) {
        let next = 1 + self.saved.iter().filter_map(|s| s.id.rsplit(':').next()?.parse::<u32>().ok()).max().unwrap_or(0);
        saved.id = format!("{KIND}:{next}");
        host.add_stream_source(self.source(&saved));
        let source_id = saved.id.clone();
        self.saved.push(saved);
        host.save_now();
        self.announce(host);
        host.emit(Event::SourceAdded { source_id });
    }

    fn add_typed(&mut self, host: &mut dyn Host, text: &str) {
        let Some(address) = typed_address(text) else {
            let text = tr("Enter the iPhone's IP address, like 192.168.1.20.");
            return host.emit(Event::SourceRefused { kind: KIND.into(), text });
        };
        // A followed phone that isn't announcing has no address of its own now: its old one may be another phone's
        let at = |s: &Saved| s.announced.is_empty() && s.address == address || locked(&self.seen).iter().any(|f| f.name == s.announced && address == f.address);
        if let Some(there) = self.saved.iter().find(|s| at(s)) {
            return host.emit(Event::SourceAdded { source_id: there.id.clone() });
        }
        let numbered = self.saved.iter().any(|s| s.name.is_empty());
        self.add(host, Saved { id: String::new(), name: String::new(), numbered, address, announced: String::new() });
    }

    fn add_found(&mut self, host: &mut dyn Host, source_id: &str) {
        let found = source_id.strip_prefix("lenslink:").and_then(|name| locked(&self.seen).iter().find(|f| f.name == name).cloned());
        if let Some(found) = found {
            self.add(host, Saved { id: String::new(), name: found.name.clone(), numbered: false, address: found.address.into(), announced: found.name });
        }
    }

    fn forget(&mut self, host: &mut dyn Host, source_id: &str) {
        if source_id == SOURCE_ID && self.dev.take().is_some() {
            host.remove_stream_source(SOURCE_ID);
        } else if let Some(at) = self.saved.iter().position(|s| s.id == source_id) {
            self.saved.remove(at);
            locked(&self.mics.0).remove(source_id);
            host.remove_stream_source(source_id);
            host.forget_device_settings(source_id);
            host.save_now();
        } else {
            return;
        }
        self.announce(host);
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

fn current_address(last: IpAddr, announced: &str, seen: &[discovery::Found]) -> IpAddr {
    seen.iter().find(|f| !announced.is_empty() && f.name == announced).map_or(last, |f| f.address.into())
}

impl Plugin for LensLinkPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: PLUGIN_NAME.into(),
            title: n_("LensLink Camera").into(),
            about: n_("Stream from the LensLink camera on your iPhone.").into(),
            when_off: n_("LensLink is removed from Add a source and its phones from the source picker.").into(),
            category: "streaming".into(),
            icon: "video".into(),
            lab: true,
            ..PluginInfo::default()
        }
    }

    fn get_config(&self) -> Value {
        if self.saved.is_empty() { json!({}) } else { json!({"phones": self.saved}) }
    }

    fn set_config(&mut self, config: &Value) -> Result<(), ConfigRejected> {
        let phones = config["phones"].as_array().into_iter().flatten();
        self.saved = phones.filter_map(|p| Saved::deserialize(p).ok()).filter(|p| p.id.starts_with("lenslink:")).collect();
        Ok(())
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.register(host);
        self.announce(host);
        self.start_watching(host);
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
            Event::SourceAddressEntered { kind, address, .. } if kind == KIND => self.add_typed(host, address),
            Event::FoundSourceAdded { source_id } => self.add_found(host, source_id),
            Event::ForgetSourceRequested { source_id } => self.forget(host, source_id),
            _ => {}
        }
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.watching = None;
        if self.dev.is_some() {
            host.remove_stream_source(SOURCE_ID);
        }
        for saved in &self.saved {
            host.remove_stream_source(&saved.id);
        }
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

    fn saved(saved: &Saved, seen: Seen, mic: Arc<mic::Mic>) -> Self {
        let target = Target::Address(SocketAddr::new(saved.address, PORT));
        Self { id: saved.id.clone(), name: Some(saved.clone()), announced: saved.announced.clone(), seen, ..Self::with_target(target, mic) }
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
            return usbmux::connect(&self.usb, PORT, Instant::now() + CONNECT_TIME, open).map_err(|error| {
                *problem = usb_problem(&error);
                failed(error.to_string())
            });
        }
        let address = self.resolve(open)?;
        DeadlineSocket::connect(address, Instant::now() + CONNECT_TIME, open).map_err(|error| failed(format!("TCP connect failed: {error}")))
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
        tr("Start the camera in LensLink")
    }
}

/// What to do when the cable doesn't get through.
fn usb_problem(error: &usbmux::Error) -> String {
    match error {
        // Linux only starts usbmuxd while an iPhone is plugged in, so a missing daemon may just be a missing cable
        usbmux::Error::Daemon(_) if cfg!(windows) => tr("Plug in the iPhone. If it already is, check that iTunes or the Apple Devices app is installed."),
        usbmux::Error::Daemon(_) => tr("Plug in the iPhone. If it already is, check that usbmuxd is installed."),
        usbmux::Error::NoDevice => tr("Plug in the iPhone with a USB cable. Unlock it and tap Trust."),
        usbmux::Error::Refused => tr("Open LensLink on the iPhone."),
        usbmux::Error::Failed(_) => String::new(),
    }
}

#[cfg(test)]
mod fake_phone_tests;
#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;
