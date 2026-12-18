pub mod discovery;
mod feed;
mod h264;
mod protocol;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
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
const DEV_SOURCE_ID: &str = "lenslink:camera";
const APP_URL: &str = "https://github.com/MyNamesEMurray/LensLink";
const P_FOUND: &str = "found";

/// Where the phone is: at an address, or wherever it announces itself on the network at each connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Address(SocketAddr),
    Discover,
}

/// How long a connection looks for an announcement, and how long it waits for more phones after the first.
const FIND_TIME: Duration = Duration::from_secs(5);
const FIND_MORE_TIME: Duration = Duration::from_millis(500);

/// A phone added as a source, as the settings file keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Saved {
    id: String,
    name: String,
    /// The last address it was at.
    address: IpAddr,
    /// The name it announces itself by, so a new address is followed; "" when the address was typed.
    #[serde(default)]
    announced: String,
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
    watching: Option<OpenStop>,
    discover: bool,
}

impl LensLinkPlugin {
    /// With the dev launcher's source when it asks for one.
    pub fn new(dev: Option<Target>) -> Self {
        Self { dev, saved: Vec::new(), seen: Seen::default(), watching: None, discover: true }
    }

    /// Without looking at the network (tests).
    pub fn without_discovery(mut self) -> Self {
        self.discover = false;
        self
    }

    fn source(&self, saved: &Saved) -> Arc<LensLinkSource> {
        Arc::new(LensLinkSource::saved(saved, self.seen.clone()))
    }

    /// Where a saved phone is now: what it announces, else where it was.
    fn address_of(&self, saved: &Saved) -> IpAddr {
        current_address(saved.address, &saved.announced, &locked(&self.seen))
    }

    fn offer(&self) -> SourceKindOffer {
        let with_ip = |ip: IpAddr| tr("iPhone with LensLink \u{b7} {ip}").field("ip", ip.to_string());
        let mut sources: Vec<KindSource> = self.saved.iter().map(|s| KindSource { id: s.id.clone(), sub: with_ip(self.address_of(s)) }).collect();
        match self.dev {
            Some(Target::Address(a)) => sources.push(KindSource { id: DEV_SOURCE_ID.into(), sub: with_ip(a.ip()) }),
            Some(Target::Discover) => sources.push(KindSource { id: DEV_SOURCE_ID.into(), sub: tr("iPhone with LensLink") }),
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
        host.emit(Event::FoundSources { sources: self.found() });
    }

    fn add(&mut self, host: &mut dyn Host, name: String, address: IpAddr, announced: String) {
        let next = 1 + self.saved.iter().filter_map(|s| s.id.rsplit(':').next()?.parse::<u32>().ok()).max().unwrap_or(0);
        let saved = Saved { id: format!("{KIND}:{next}"), name, address, announced };
        host.add_stream_source(self.source(&saved));
        let source_id = saved.id.clone();
        self.saved.push(saved);
        host.save_now();
        self.announce(host);
        host.emit(Event::SourceAdded { source_id });
    }

    fn add_typed(&mut self, host: &mut dyn Host, text: &str) {
        let Some(address) = text.trim().parse::<IpAddr>().ok().filter(|a| !a.is_unspecified() && !a.is_multicast()) else {
            let text = tr("Enter the iPhone's IP address, like 192.168.1.20.");
            return host.emit(Event::SourceRefused { kind: KIND.into(), text });
        };
        if let Some(there) = self.saved.iter().find(|s| self.address_of(s) == address) {
            return host.emit(Event::SourceAdded { source_id: there.id.clone() });
        }
        let base = tr("LensLink Camera");
        let name = if self.saved.iter().any(|s| s.name == base) { format!("{base} ({address})") } else { base };
        self.add(host, name, address, String::new());
    }

    fn add_found(&mut self, host: &mut dyn Host, source_id: &str) {
        let found = source_id.strip_prefix("lenslink:").and_then(|name| locked(&self.seen).iter().find(|f| f.name == name).cloned());
        if let Some(found) = found {
            self.add(host, found.name.clone(), found.address.into(), found.name);
        }
    }

    fn forget(&mut self, host: &mut dyn Host, source_id: &str) {
        if source_id == DEV_SOURCE_ID && self.dev.take().is_some() {
            host.remove_stream_source(DEV_SOURCE_ID);
        } else if let Some(at) = self.saved.iter().position(|s| s.id == source_id) {
            self.saved.remove(at);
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
        let stop = OpenStop::default();
        self.watching = Some(stop.clone());
        std::thread::spawn(move || discovery::watch(&stop, |found| poster.post(P_FOUND, json!(found))));
    }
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
        if let Some(target) = self.dev {
            host.add_stream_source(Arc::new(LensLinkSource::with_target(target)));
        }
        for saved in &self.saved {
            host.add_stream_source(self.source(saved));
        }
        self.announce(host);
        self.start_watching(host);
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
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
            Event::SourceAddressEntered { kind, address } if kind == KIND => self.add_typed(host, address),
            Event::FoundSourceAdded { source_id } => self.add_found(host, source_id),
            Event::ForgetSourceRequested { source_id } => self.forget(host, source_id),
            _ => {}
        }
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        if let Some(stop) = self.watching.take() {
            stop.stop();
        }
        if self.dev.is_some() {
            host.remove_stream_source(DEV_SOURCE_ID);
        }
        for saved in &self.saved {
            host.remove_stream_source(&saved.id);
        }
        host.emit(Event::SourceKindRemoved { kind: KIND.into() });
        host.emit(Event::FoundSources { sources: Vec::new() });
    }
}

struct LensLinkSource {
    id: String,
    /// None: LensLink Camera, translated when asked for.
    name: Option<String>,
    target: Target,
    /// The name an added phone announces itself by, and who is announcing now.
    announced: String,
    seen: Seen,
    /// The phone the last open went to.
    address: Mutex<Option<SocketAddr>>,
    /// Why the last open failed, when the phone itself has to change something.
    problem: Mutex<String>,
}

impl LensLinkSource {
    #[cfg(test)]
    fn new(address: SocketAddr) -> Self {
        Self::with_target(Target::Address(address))
    }

    fn with_target(target: Target) -> Self {
        let address = match target {
            Target::Address(address) => Some(address),
            Target::Discover => None,
        };
        Self {
            id: DEV_SOURCE_ID.into(), name: None, target, announced: String::new(), seen: Seen::default(),
            address: Mutex::new(address), problem: Mutex::new(String::new()),
        }
    }

    fn saved(saved: &Saved, seen: Seen) -> Self {
        let target = Target::Address(SocketAddr::new(saved.address, PORT));
        Self { id: saved.id.clone(), name: Some(saved.name.clone()), announced: saved.announced.clone(), seen, ..Self::with_target(target) }
    }

    /// The phone to connect to, looked for on the network when the target says so.
    fn resolve(&self, open: &OpenStop) -> Result<SocketAddr, String> {
        if let Target::Address(last) = self.target {
            let address = SocketAddr::new(current_address(last.ip(), &self.announced, &locked(&self.seen)), last.port());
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
        self.name.clone().unwrap_or_else(|| tr("LensLink Camera"))
    }

    fn url(&self) -> String {
        match *locked(&self.address) {
            Some(address) => format!("lenslink://{address}"),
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
        let opened = self.resolve(open).and_then(|address| feed::LensLinkFeed::open(address, open));
        let problem = match &opened {
            Err(error) if error.ends_with(protocol::UNSUPPORTED) => tr("The phone needs to send H.264 in standard colour. Turn off HEVC, HDR and Log in LensLink."),
            _ => String::new(),
        };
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

#[cfg(test)]
mod fake_phone_tests;
#[cfg(test)]
mod plugin_tests;
#[cfg(test)]
mod tests;
