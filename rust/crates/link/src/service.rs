//! The link crate behind core's Link, PhoneSession and PairingOffer traits.

use crate::adb::{self, Adb};
use crate::clock_sync::Syncer;
use crate::connection::{self, opening_of, with_session, RealPace, SessionCtl, VIDEO_H264};
use crate::discovery::LanDiscovery;
use crate::https::PhoneAuth;
use crate::pairing::{PairingResult, PairingServer};
use crate::phone_client::ControlClient;
use crate::phones::{auth_of, RouteResolver, UsbTunnels, STREAM_PORT};
use crate::sensors::SensorHub;
use crate::session_client::{OLD_PING_PORT, PING_PORT};
use crate::shared::Shared;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Duration;
#[cfg(target_os = "linux")]
use telescope_core::link::CableAccess;
use telescope_core::link::{Link, PairingOffer, PhoneControl, PhoneSensors, PhoneSession, PhoneStatus, Resolution, RoutePreference,
                           RoutePrefs, StreamFormat, StreamRequest, StreamTarget, Unreachable, UsbDevice, UsbNote, PresenceUpdate};
use telescope_core::media::{Codec, VideoFeed};
use telescope_core::source::{ControlClient as Control, PairedPhone, RouteSpec};

/// How long opening a stream's video waits.
const VIDEO_TIMEOUT: Duration = Duration::from_secs(3);
const INSTALL_TIMEOUT: Duration = Duration::from_secs(120);

/// Finds phones on the LAN from the moment it's made, so a start doesn't wait for mDNS.
pub struct LinkService {
    lan: Arc<LanDiscovery>,
    tunnels: Arc<UsbTunnels>,
    sensors: Arc<SensorHub>,
    /// Phone models by serial, asked once each.
    models: Mutex<HashMap<String, String>>,
    /// The connection model, shared with the Connection plugin.
    shared: Arc<Shared>,
    stills: Arc<crate::stills::Stills>,
    presence: crate::presence::Presence,
    searches: Mutex<HashMap<String, PresenceSearch>>,
    /// What look_for found, by phone id, until a start takes it.
    looks: Mutex<HashMap<String, Arc<Look>>>,
    /// The direct cable link (None in tests that bring their own forwards).
    #[cfg(target_os = "linux")]
    cable: Option<Arc<crate::aoa::Accessories>>,
}

/// How a phone can be reached, looked up ahead of its start.
#[derive(Default)]
struct Look {
    /// Nothing while the check runs. Without a Resolution in it the check ended with no answer, and the start checks by itself.
    ended: Mutex<Option<Option<(std::time::Instant, Resolution)>>>,
    came: std::sync::Condvar,
}

/// Ends a look when it's dropped, so a check that panics doesn't leave a start waiting.
struct Looking(Arc<Look>);

impl Looking {
    fn found(&self, answer: Option<(std::time::Instant, Resolution)>) {
        self.0.ended.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(answer);
        self.0.came.notify_all();
    }
}

impl Drop for Looking {
    fn drop(&mut self) {
        self.found(None);
    }
}

/// How long a start waits for a look under way before it checks by itself.
const LOOK_WAIT: Duration = Duration::from_secs(20);
/// How long an answer from ahead is good for: a route can go quickly, and a phone that is away seldom comes back within one Start.
const LOOK_READY_FOR: Duration = Duration::from_secs(5);
const LOOK_AWAY_FOR: Duration = Duration::from_secs(30);

/// Runs a check with its look in the list, for a start to wait for.
fn look_ahead(looks: &Mutex<HashMap<String, Arc<Look>>>, id: &str, check: impl FnOnce() -> Resolution) {
    let look = Arc::new(Look::default());
    looks.lock().unwrap().insert(id.to_string(), look.clone());
    let looking = Looking(look);
    let found = check();
    looking.found(Some((std::time::Instant::now(), found)));
}

/// The answer from ahead for this phone, taken once. None: check now.
fn looked(looks: &Mutex<HashMap<String, Arc<Look>>>, id: &str) -> Option<Resolution> {
    let look = looks.lock().unwrap().remove(id)?;
    look.take()
}

impl Look {
    fn take(&self) -> Option<Resolution> {
        let waited = self.came.wait_timeout_while(self.ended.lock().unwrap(), LOOK_WAIT, |ended| ended.is_none());
        let (at, found) = waited.unwrap().0.take()??;
        let good_for = if found.status == PhoneStatus::Ready { LOOK_READY_FOR } else { LOOK_AWAY_FOR };
        (at.elapsed() < good_for).then_some(found)
    }
}

#[derive(Default)]
struct PresenceSearch {
    capable: bool,
    generation: u64,
    checked_generation: Option<u64>,
    last_check: f64,
    last_udp: Option<f64>,
    /// What the last look for a dropped stream's phone said when it didn't find it.
    found_nothing: Option<Resolution>,
    /// The app version its last presence announcement named.
    version: String,
    addresses: Vec<String>,
    token: String,
}

impl PresenceSearch {
    /// The version the phone announced if it was heard lately, for a check that couldn't reach it over HTTPS.
    fn announced_version(&self, now: f64) -> Option<&str> {
        self.last_udp.filter(|at| now - at < 120.0).and(Some(self.version.as_str())).filter(|v| !v.is_empty())
    }

    fn heard_lately(&self, now: f64) -> bool {
        self.last_udp.is_some_and(|at| now - at < 120.0)
    }

    fn udp_recent(&self, now: f64) -> bool {
        self.capable && self.heard_lately(now)
    }

    fn recovery_due(&mut self, now: f64) -> bool {
        if !self.udp_recent(now) { return true }
        if self.checked_generation != Some(self.generation) || now - self.last_check >= 60.0 {
            self.checked_generation = Some(self.generation);
            self.last_check = now;
            true
        } else { false }
    }

    /// The answer to give without looking again, while nothing suggests another one.
    fn skipped(&mut self, now: f64) -> Option<Resolution> {
        // A phone the last look found has no "not there" to repeat: the stream dropped again since
        let due = self.recovery_due(now) || self.found_nothing.is_none();
        self.found_nothing.clone().filter(|_| !due)
    }
}

impl LinkService {
    pub fn new() -> LinkService {
        LinkService::with_discovery(LanDiscovery::start())
    }

    /// One that never listens for phones on the network, for runs that only write something down.
    pub fn quiet() -> LinkService {
        LinkService::with_discovery(LanDiscovery::default())
    }

    /// After the plugins have shut down and the window has gone: what quitting left to finish over USB.
    pub fn finish_quitting(&self) {
        self.tunnels.finish_quitting();
    }

    /// Removes the adb forwards and the unfinished download of adb a killed Telescope left behind, on a thread.
    pub fn clear_after_kill(folder: std::path::PathBuf) {
        telescope_core::forwards::keep_in(folder.clone());
        std::thread::spawn(move || {
            telescope_core::forwards::remove_left(&folder, &Adb::ask);
            crate::adb_download::downloaded_dir().parent().into_iter().for_each(crate::adb_download::clear_leftovers);
        });
    }

    /// The app is being ended by the system: removes every adb forward it has open, without the rest of a shutdown.
    pub fn remove_forwards_now(&self) {
        self.tunnels.shutdown();
        telescope_core::forwards::remove_mine(Arc::new(Adb::ask));
    }

    /// Keeps where the photos on their way belong in this folder, for the ones still on a phone when Telescope closes.
    pub fn keep_photo_notes_in(&self, folder: &std::path::Path) {
        self.stills.keep_notes_in(folder.join("photos-waiting.json"));
    }

    pub fn with_desktop_version(self, version: &str) -> Self {
        crate::https::set_desktop_version(version);
        self
    }

    fn with_discovery(lan: LanDiscovery) -> LinkService {
        #[cfg(target_os = "linux")]
        {
            let cable = Arc::new(crate::aoa::Accessories::system());
            let tunnels = adb_tunnels(Arc::new(Adb::system), cable.clone());
            LinkService { cable: Some(cable), ..LinkService::with_tunnels(lan, tunnels) }
        }
        #[cfg(not(target_os = "linux"))]
        LinkService::with_tunnels(lan, adb_tunnels(Arc::new(Adb::system)))
    }

    fn with_tunnels(lan: LanDiscovery, tunnels: UsbTunnels) -> LinkService {
        let tunnels = Arc::new(tunnels);
        let shared = Shared::new(tunnels.clone());
        LinkService { lan: Arc::new(lan), tunnels, sensors: Arc::new(SensorHub::new(|_| {})), models: Mutex::default(), shared, stills: Arc::default(),
                      presence: crate::presence::Presence::start(), searches: Mutex::default(), looks: Mutex::default(),
                      #[cfg(target_os = "linux")]
                      cable: None }
    }

    fn apply_presence_events(&self, events: Vec<crate::presence::PresenceEvent>) -> Vec<PresenceUpdate> {
        let mut searches = self.searches.lock().unwrap();
        events.into_iter().filter_map(|event| match event {
            crate::presence::PresenceEvent::Probe { phone_id } => {
                let search = searches.get_mut(&phone_id)?;
                search.generation = search.generation.wrapping_add(1);
                Some(PresenceUpdate::Probe { phone_id })
            }
            crate::presence::PresenceEvent::Reachable { phone_id, address, addresses, version } => {
                let search = searches.get_mut(&phone_id)?;
                search.generation = search.generation.wrapping_add(1);
                search.last_udp = Some(self.shared.now());
                search.version = version.clone();
                search.addresses = crate::net::presence_addresses(std::iter::once(address.clone()).chain(addresses.iter().cloned()));
                self.shared.presence_version(&phone_id, &version);
                Some(PresenceUpdate::Reachable { phone_id, address, addresses })
            }
            crate::presence::PresenceEvent::Degraded(why) => Some(PresenceUpdate::Degraded(why)),
            crate::presence::PresenceEvent::Restored => Some(PresenceUpdate::Restored),
        }).collect()
    }

    /// A check that couldn't reach the phone keeps the version it announced: the check that follows an announcement mustn't wipe it.
    fn with_announced_version(&self, phone: &PairedPhone, mut res: Resolution) -> Resolution {
        if res.status == PhoneStatus::Unreachable && res.phone_version.is_empty() {
            let now = self.shared.now();
            let searches = self.searches.lock().unwrap();
            let announced = searches.get(&phone.id).filter(|s| s.token == phone.token).and_then(|s| s.announced_version(now));
            res.phone_version = announced.unwrap_or_default().to_string();
        }
        res
    }

    fn checked_capability(&self, phone: &PairedPhone, res: &Resolution) {
        if matches!(res.status, PhoneStatus::Ready | PhoneStatus::LocalOnly | PhoneStatus::NotPaired) {
            let capable = res.status == PhoneStatus::Ready && res.presence;
            if let Some(search) = self.searches.lock().unwrap().get_mut(&phone.id).filter(|s| s.token == phone.token) {
                search.capable = capable;
                self.presence.capability(&phone.id, capable);
            }
        }
    }

    /// Whether the phone on a cable says it no longer knows this computer. Only asks: a check's side effects (presence, capability)
    /// would let a cable that fails or answers differently change what Wi-Fi had said about the phone.
    fn forgotten_over_cable(resolver: &RouteResolver, phone: &PairedPhone) -> bool {
        resolver.resolve(phone, RoutePreference::Usb).status == PhoneStatus::NotPaired
    }

    /// forgotten_over_cable over Wi-Fi. A phone paired before TLS can't be asked, since there's nothing to know it by.
    fn forgotten_over_network(resolver: &RouteResolver, phone: &PairedPhone) -> Option<bool> {
        let found = resolver.resolve(phone, RoutePreference::Wifi);
        match found.status {
            PhoneStatus::NotPaired => (!found.before_tls).then_some(true),
            PhoneStatus::Unreachable => None,
            _ => Some(false),
        }
    }

    /// The model the Connection plugin and the stream flow's route calls share.
    pub fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }

    /// The adb forwards streams and checks hold, shared with the Connection model.
    pub fn tunnels(&self) -> Arc<UsbTunnels> {
        self.tunnels.clone()
    }

    pub fn resolver(&self) -> RouteResolver {
        let lan = self.lan.clone();
        RouteResolver {
            adb_available: Box::new(|| Adb::system().available()),
            adb_device_states: Box::new(|| Adb::system().device_states()),
            tunnels: self.tunnels.clone(),
            discover: Box::new(move |id| lan.lookup(id)),
            client: RouteResolver::real_client(),
            wifi_timeout: Duration::from_millis(1500),
            heard: Vec::new(),
            heard_timeout: Duration::from_secs(5),
        }
    }

    /// The phone with the addresses it announced lately, and a resolver that waits longer for those.
    fn with_what_was_heard(&self, phone: &PairedPhone) -> (PairedPhone, RouteResolver) {
        let (mut hinted, mut resolver) = (phone.clone(), self.resolver());
        if let Some(search) = self.searches.lock().unwrap().get(&phone.id).filter(|s| s.token == phone.token) {
            for ip in search.addresses.iter().rev() {
                if !hinted.ips.contains(ip) { hinted.ips.insert(0, ip.clone()); }
            }
            if search.heard_lately(self.shared.now()) { resolver.heard = search.addresses.clone(); }
        }
        (hinted, resolver)
    }

    /// Opens a session on route with this video path; controls is a running stream's, carried over.
    pub fn session(&self, phone: &PairedPhone, route: &RouteSpec, video_path: &str, controls: Option<Arc<dyn PhoneControl>>)
                   -> Result<Session, String> {
        let (host, forward) = match route {
            // The Connection model's hold is the stream's only one, so recovery can let it go and open a fresh forward
            RouteSpec::Usb { serial } => match self.tunnels.held_port(serial, STREAM_PORT) {
                Some(local) => (format!("127.0.0.1:{local}"), None),
                None => {
                    let local = self.tunnels.acquire(serial, STREAM_PORT)
                        .ok_or_else(|| telescope_core::i18n::tr("adb couldn't open a connection to the phone. Unplug it, plug it back in and try again."))?;
                    (format!("127.0.0.1:{local}"), Some(serial.clone()))
                }
            },
            RouteSpec::Network { address } => (format!("{address}:{STREAM_PORT}"), None),
        };
        let video_url = format!("https://{host}{video_path}");
        let base = format!("https://{host}/v1");
        let auth = auth_of(phone);
        // Carried controls keep going to the running route; the stream flow retargets them once this one proved itself
        let carried = OnceLock::new();
        if let Some(c) = controls {
            let _ = carried.set(c);
        }
        Ok(Session { phone: phone.clone(), route: route.clone(), video_url, base, auth, forward, controls: carried, clock: OnceLock::new(), tunnels: self.tunnels.clone() })
    }
}

/// Forwards through adb. A forward goes on a thread: the last release often comes with the connection model locked,
/// or on the UI thread, and the bookkeeping is done by then so a new acquire opens a fresh one.
fn adb_tunnels(adb: Arc<dyn Fn() -> Adb + Send + Sync>, #[cfg(target_os = "linux")] cable: Arc<crate::aoa::Accessories>) -> UsbTunnels {
    let unforward = adb.clone();
    let adb_now = adb.clone();
    #[cfg(target_os = "linux")]
    let (forward_cable, unforward_cable, listed_cable, quit_cable, left_cable) =
        (cable.clone(), cable.clone(), cable.clone(), cable.clone(), cable.clone());
    let tunnels = UsbTunnels::new(move |serial, remote| {
        // The cable link when this phone has one, else adb
        #[cfg(target_os = "linux")]
        if let Some(port) = forward_cable.forward(serial, remote) {
            return Some(port);
        }
        adb().forward_auto(remote, Some(serial))
    }, move |serial, local| {
        #[cfg(target_os = "linux")]
        if unforward_cable.unforward(local) {
            return;
        }
        let (adb, serial) = (unforward.clone(), serial.to_string());
        std::thread::spawn(move || adb().unforward(local, Some(&serial)));
    })
    // A check, the start after it and the next check all use the session port: one forward serves them
    .with_linger(PING_PORT, PING_FORWARD_LINGER)
    // A phone with the app closed is checked on its old port too, every time
    .with_linger(OLD_PING_PORT, PING_FORWARD_LINGER)
    .with_blocking_unforward(move |serial, local| adb_now().unforward(local, Some(serial)));
    #[cfg(target_os = "linux")]
    let tunnels = tunnels.with_cabled(move |adb| listed_cable.reachable(adb))
        .with_on_shutdown(move |by| quit_cable.shutdown(by)).with_after_quit(move || left_cable.finish_rollbacks());
    #[cfg(target_os = "linux")]
    cable.set_gate(tunnels.gate());
    tunnels
}

/// How long the session port's forward outlives its last user (two of the idle check's 3 s polls).
const PING_FORWARD_LINGER: Duration = Duration::from_secs(6);

impl Default for LinkService {
    fn default() -> Self {
        LinkService::new()
    }
}

/// A check that found nothing while this computer has no network is marked, since the phone isn't what to look at then.
fn mark_offline(mut res: Resolution, network_up: impl Fn() -> bool) -> Resolution {
    // A phone on a cable that doesn't answer (no debugging allowed, the app closed) is a problem on the phone's side
    let cable_attached = matches!(res.usb_note, Some(UsbNote::Unauthorized | UsbNote::OtherPhone | UsbNote::AppClosed));
    if res.status == PhoneStatus::Unreachable && !res.other_app && !res.other_telescope && !cable_attached && !network_up() {
        res.no_network = true;
    }
    res
}

fn unreachable_of(res: &Resolution) -> Unreachable {
    match res.status {
        PhoneStatus::NotPaired => Unreachable::NotPaired,
        PhoneStatus::LocalOnly => Unreachable::LocalOnly,
        PhoneStatus::PhoneOutdated => Unreachable::Outdated("phone app".into()),
        PhoneStatus::DesktopOutdated => Unreachable::Outdated("desktop".into()),
        _ => Unreachable::NoAnswer,
    }
}

impl Link for LinkService {
    fn configure_presence(&self, computer_id: &str, version: &str, phones: &[PairedPhone]) {
        crate::https::set_desktop_version(version);
        {
            let mut searches = self.searches.lock().unwrap();
            searches.retain(|id, search| phones.iter().any(|p| &p.id == id && p.token == search.token));
            for phone in phones {
                searches.entry(phone.id.clone()).or_insert_with(|| PresenceSearch { token: phone.token.clone(), ..Default::default() });
            }
        }
        self.presence.configure(computer_id.to_string(), version.to_string(), phones.to_vec());
    }

    fn presence_hint(&self) { self.presence.hint(); }

    fn network_up(&self) -> bool { crate::net::network_present() }

    #[cfg(target_os = "linux")]
    fn cable_keeps_dropping(&self, serial: &str) -> bool {
        self.cable.as_ref().is_some_and(|c| c.keeps_dropping(serial))
    }

    #[cfg(target_os = "linux")]
    fn cable_access(&self) -> Option<CableAccess> {
        crate::adb::REAL_DEVICES.then(crate::aoa::access)
    }

    fn has_cable_link(&self) -> bool {
        cfg!(target_os = "linux") && crate::adb::REAL_DEVICES
    }

    #[cfg(target_os = "linux")]
    fn unlink_cable(&self, serial: &str) {
        if let Some(cable) = &self.cable {
            cable.let_go(serial);
        }
    }

    #[cfg(target_os = "linux")]
    fn cable_phones(&self) -> Vec<telescope_core::link::CablePhone> {
        self.cable.as_ref().map_or_else(Vec::new, |c| c.phones())
    }

    #[cfg(target_os = "linux")]
    fn remember_cables(&self, serials: Vec<String>) {
        if let Some(cable) = &self.cable {
            cable.remember(serials);
        }
    }

    #[cfg(target_os = "linux")]
    fn learned_cables(&self) -> Vec<(String, String)> {
        let learned = self.tunnels.take_learned();
        // adb over Wi-Fi has serials of its own, which no USB port shows
        self.cable.iter().flat_map(|c| learned.iter().filter(|(_, serial)| c.plugged_in(serial)).map(|(id, s)| (id.clone(), s.clone()))).collect()
    }

    #[cfg(target_os = "linux")]
    fn offer_cables(&self) {
        if let Some(cable) = self.cable.as_ref().filter(|c| c.waiting()) {
            let adb = Adb::system();
            cable.reachable(&if adb.available() { adb.device_states() } else { Vec::new() });
        }
    }

    #[cfg(target_os = "linux")]
    fn link_cable(&self, serial: &str, pairing: bool, give_up: Arc<std::sync::atomic::AtomicBool>) -> Result<(), telescope_core::link::CableRefused> {
        let cable = self.cable.as_ref().ok_or(telescope_core::link::CableRefused::Failed)?;
        let purpose = if pairing { crate::aoa::Purpose::Pair } else { crate::aoa::Purpose::Link };
        cable.link_now(serial, purpose, give_up).map_err(|why| why.refused(crate::aoa::access))
    }

    #[cfg(target_os = "linux")]
    fn ask_over_cable(&self, serial: &str, hello: &telescope_core::link::UsbHello, computer_id: &str, computer_name: &str)
                      -> Result<Arc<dyn telescope_core::link::NetworkPairing>, telescope_core::link::PairRefused> {
        use telescope_core::link::PairRefused::Unreachable;
        // Over adb the phone takes no requests, as any app on it could have sent them
        let cable = self.cable.clone().filter(|c| c.linked(serial)).ok_or(Unreachable)?;
        let forward = crate::net_pair::CableForward::open(self.tunnels.clone(), serial).ok_or(Unreachable)?;
        let serial = serial.to_string();
        let us = crate::net_pair::Us { id: computer_id, name: computer_name, saved_token: self.presence.saved_token()(&hello.phone_id) };
        Ok(Arc::new(crate::net_pair::ask_over_cable(forward, hello, &us, Box::new(move || cable.linked(&serial)))?))
    }

    fn presence_wake(&self, wake: Option<Arc<dyn Fn() + Send + Sync>>) { self.presence.set_wake(wake); }

    fn presence_updates(&self) -> Vec<PresenceUpdate> {
        self.apply_presence_events(self.presence.take_events())
    }

    fn presence_generation(&self, phone_id: &str) -> Option<u64> {
        self.searches.lock().unwrap().get(phone_id).filter(|s| s.udp_recent(self.shared.now())).map(|s| s.generation)
    }

    fn new_identity(&self) -> (String, String) {
        (crate::util::random_hex(16), connection::default_computer_name())
    }

    fn resolve(&self, phone: &PairedPhone, prefs: RoutePrefs) -> Result<Box<dyn PhoneSession>, Unreachable> {
        let preference = match (prefs.usb, prefs.network) {
            (true, false) => RoutePreference::Usb,
            (false, true) => RoutePreference::Wifi,
            _ => RoutePreference::Auto,
        };
        // Nothing switches the phone between the check and the hold on its route
        let _starting = self.tunnels.hold_off_switching();
        let res = self.check(phone, preference);
        match (&res.status, &res.route) {
            (PhoneStatus::Ready, Some(route)) => self.open_route(phone, route, VIDEO_H264, None).map_err(|_| Unreachable::NoAnswer),
            _ => Err(unreachable_of(&res)),
        }
    }

    fn found_phones(&self) -> Vec<telescope_core::link::FoundPhone> {
        self.lan.found()
    }

    fn ask_to_pair(&self, phone: &telescope_core::link::FoundPhone, computer_id: &str, computer_name: &str)
                   -> Result<Arc<dyn telescope_core::link::NetworkPairing>, telescope_core::link::PairRefused> {
        let addresses: Vec<String> = crate::net::pairing_addresses().into_iter().map(|a| a.ip).collect();
        let us = crate::net_pair::Us { id: computer_id, name: computer_name, saved_token: self.presence.saved_token()(&phone.id) };
        Ok(Arc::new(crate::net_pair::ask(phone, &us, &addresses)?))
    }

    fn usb_hello(&self, serial: &str) -> Option<telescope_core::link::UsbHello> {
        let port = crate::session_client::PING_PORT;
        let local = self.tunnels.acquire(serial, port)?;
        // Not paired yet, so there's no pin: any certificate, only to hear who it is and which certificate it has
        let answer = crate::https::PhoneAuth::look_unpinned(&format!("https://127.0.0.1:{local}/v1/hello"), crate::session_client::REQUEST_TIMEOUT)
            .and_then(|mut resp| {
                let cert = resp.peer_sha256.clone().filter(|c| crate::https::is_fingerprint(c)).unwrap_or_default();
                resp.json().map(|hello| (hello, cert))
            });
        self.tunnels.release(serial, port);
        let (hello, cert_sha256) = answer.ok()?;
        let phone_id = hello["phoneId"].as_str().filter(|id| !id.is_empty())?.to_string();
        Some(telescope_core::link::UsbHello { phone_id, name: crate::util::clean_name(hello["phoneName"].as_str().unwrap_or_default()),
                                              pairable: hello["pairable"].as_bool() == Some(true) && !cert_sha256.is_empty(), cert_sha256,
                                              protocol: hello["protocol"].as_i64().unwrap_or_default() })
    }

    fn usb_unpaired(&self, phone: &PairedPhone) -> bool {
        Self::forgotten_over_cable(&self.resolver(), phone)
    }

    fn network_unpaired(&self, phone: &PairedPhone) -> Option<bool> {
        Self::forgotten_over_network(&self.resolver(), phone)
    }

    fn pair(&self, computer_id: &str, computer_name: &str) -> Result<Arc<dyn PairingOffer>, String> {
        self.presence.hint();
        let offer = Offer::start(computer_id, computer_name, Arc::new(Adb::system))?;
        offer.server.knows(self.presence.saved_token());
        Ok(Arc::new(offer))
    }

    fn pair_over_usb(&self, computer_id: &str, computer_name: &str, hello: &telescope_core::link::UsbHello) -> Result<Arc<dyn PairingOffer>, String> {
        let only = crate::pairing::OnlyPhone { phone_id: hello.phone_id.clone(), cert_sha256: hello.cert_sha256.clone() };
        let offer = Offer::start_for_usb(computer_id, computer_name, only, Arc::new(Adb::system))?;
        offer.server.knows(self.presence.saved_token());
        Ok(Arc::new(offer))
    }

    fn check(&self, phone: &PairedPhone, preference: RoutePreference) -> Resolution {
        let (hinted, resolver) = self.with_what_was_heard(phone);
        let res = self.with_announced_version(phone, mark_offline(resolver.resolve(&hinted, preference), || self.network_up()));
        self.presence.checked(phone, res.status == PhoneStatus::Unreachable);
        self.checked_capability(phone, &res);
        res
    }

    fn open_route(&self, phone: &PairedPhone, route: &RouteSpec, video_path: &str, controls: Option<Arc<dyn PhoneControl>>)
                  -> Result<Box<dyn PhoneSession>, String> {
        Ok(Box::new(self.session(phone, route, video_path, controls)?))
    }

    fn ensure_streaming(&self, phone: &PairedPhone, route: &RouteSpec, opening: Option<StreamRequest>, after_stop: bool,
                        progress: &dyn Fn(&str, bool)) -> Result<(), String> {
        let opening = opening.map(|r| {
            let mut body = opening_of(r.width, r.height, r.fps);
            if r.camera_off {
                body.insert("camera".into(), "off".into());
            }
            if r.overdrive {
                body.insert("overdrive".into(), "1".into());
            }
            body.insert("codec".into(), if r.h264 { "h264" } else { "mjpeg" }.into());
            body
        });
        let auth = auth_of(phone);
        let result = with_session(Some(&auth), Some(route), &*self.tunnels, |client| {
            connection::ensure_streaming(client.map(|c| c as &dyn SessionCtl), opening.as_ref(), after_stop, progress, &RealPace)
        });
        if let (Err(_), RouteSpec::Usb { serial }) = (&result, route) {
            // The next try opens a fresh forward instead of one that may be what failed
            self.tunnels.drop_idle(serial, PING_PORT);
        }
        result
    }

    fn stop_streaming(&self, phone: &PairedPhone, route: &RouteSpec) {
        stop_over(&*self.tunnels, phone, route);
    }

    fn unpair(&self, phone: &PairedPhone) {
        // Unpair on the phone too when it's reachable, so it stops accepting a forgotten computer
        let res = self.check(phone, RoutePreference::Auto);
        let auth = auth_of(phone);
        let local_only = (res.status == PhoneStatus::LocalOnly && res.route.is_none()).then(|| self.resolver().wifi_candidates(phone));
        for route in unpair_routes(&res, local_only.unwrap_or_default()) {
            if with_session(Some(&auth), Some(&route), &*self.tunnels, |client| client.is_some_and(|c| c.unpair())) {
                break;
            }
        }
    }

    fn adb_available(&self) -> bool {
        Adb::system().available()
    }

    fn usb_devices(&self) -> Vec<UsbDevice> {
        usb_devices_with(&Adb::system(), &self.models)
    }

    fn get_adb(&self, own: Option<&str>, progress: &dyn Fn(&str)) -> Result<String, String> {
        crate::adb_download::get_adb(own, progress)
    }
    fn bundled_apk(&self) -> Option<String> {
        adb::bundled_apk_path().map(|p| p.to_string_lossy().into_owned())
    }

    fn install_app(&self, serial: &str, apk: &str) -> Result<(), String> {
        Adb::system().install(serial, apk, INSTALL_TIMEOUT)
    }

    fn sensors(&self) -> Option<Arc<dyn PhoneSensors>> {
        Some(self.sensors.clone())
    }

    fn start_route(&self, source_id: Option<&str>, format: StreamFormat) -> Result<StreamTarget, String> {
        self.presence.hint();
        let _starting = self.tunnels.hold_off_switching();
        self.shared.start_route(source_id, format, &|phone, pref| looked(&self.looks, &phone.id).unwrap_or_else(|| self.check(phone, pref)))
    }

    fn look_for(&self, source_id: &str) {
        let (phone, preference) = {
            let c = self.shared.conn();
            (c.phone(Some(source_id)).cloned(), c.route_pref)
        };
        let Some(phone) = phone else { return };
        look_ahead(&self.looks, &phone.id, || {
            let _starting = self.tunnels.hold_off_switching();
            self.check(&phone, preference)
        });
    }

    fn forget_looks(&self) {
        self.looks.lock().unwrap().clear();
    }

    fn session_target(&self, source_id: Option<&str>) -> Option<(PairedPhone, RouteSpec)> {
        self.shared.session_target(source_id)
    }

    fn release_stream(&self, source_id: &str) {
        self.shared.release_stream(source_id);
    }

    fn prepare_route(&self, source_id: &str, route: &RouteSpec) -> Option<String> {
        self.shared.prepare_route(source_id, route)
    }

    fn commit_route(&self, source_id: &str) {
        self.shared.commit_route(source_id);
    }

    fn drop_route(&self, source_id: &str, failed: bool) {
        self.shared.drop_route(source_id, failed);
    }

    fn recovery_check(&self, source_id: Option<&str>) -> Resolution {
        self.shared.recovery_check(source_id, &|phone, pref| {
            let now = self.shared.now();
            if let Some(last) = self.searches.lock().unwrap().get_mut(&phone.id).and_then(|search| search.skipped(now)) {
                return last;
            }
            let res = self.check(phone, pref);
            if let Some(search) = self.searches.lock().unwrap().get_mut(&phone.id) {
                search.found_nothing = Some(res.clone()).filter(|r| r.status == PhoneStatus::Unreachable);
            }
            res
        })
    }

    fn adopt_route(&self, source_id: Option<&str>, route: &RouteSpec) -> Option<String> {
        self.shared.adopt_route(source_id, route)
    }

    fn accept_recovery(&self, source_id: Option<&str>, res: &Resolution) {
        self.shared.accept_recovery(source_id, res);
    }

    fn camera_failed(&self, phone_id: &str, why: &str) {
        self.shared.conn().camera_error = Some((phone_id.into(), why.into()));
    }

    fn accept_phone_version(&self, phone: &PairedPhone, version: &str) {
        self.shared.accept_phone_version(phone, version);
    }

    fn show_problem(&self, source_id: Option<&str>, res: &Resolution) {
        self.shared.show_problem(source_id, res);
    }

    fn phones(&self) -> Vec<PairedPhone> {
        self.shared.phones()
    }

    fn picked_source(&self) -> Option<String> {
        self.shared.picked_source()
    }

    fn source_name(&self, source_id: &str) -> Option<String> {
        self.shared.conn().source_names.get(source_id).cloned()
    }

    fn source_colour(&self, source_id: &str) -> Option<String> {
        self.shared.conn().source_colours.get(source_id).cloned()
    }

    fn source_hidden(&self, source_id: &str) -> bool {
        self.shared.conn().is_hidden(source_id)
    }

    fn stills(&self) -> Option<Arc<dyn telescope_core::link::PhoneStills>> {
        Some(self.stills.clone())
    }

    fn shutdown(&self) {
        self.presence.stop();
        self.stills.shutdown();
        self.lan.stop();
        self.sensors.shutdown();
        self.tunnels.shutdown();
        adb::stop_adb_server();
    }
}

/// One phone on one route: its video, its camera controls, and the forward it holds over USB.
pub struct Session {
    pub phone: PairedPhone,
    pub route: RouteSpec,
    pub video_url: String,
    pub base: String,
    auth: PhoneAuth,
    forward: Option<String>,
    /// Made when first asked for, so a start whose wake fails leaves no control thread behind (Python makes the
    /// client after the wake).
    controls: OnceLock<Arc<dyn PhoneControl>>,
    /// Measures the phone's clock offset once the stream asks for it, until the session is released.
    clock: OnceLock<Syncer>,
    tunnels: Arc<UsbTunnels>,
}

impl Session {
    /// Whether its controls exist yet (and with them their worker thread).
    #[cfg(test)]
    fn has_controls(&self) -> bool {
        self.controls.get().is_some()
    }

    fn the_controls(&self) -> &Arc<dyn PhoneControl> {
        self.controls.get_or_init(|| Arc::new(ControlClient::new(&self.video_url, self.auth.clone())))
    }
}

impl Control for Session {
    fn send(&self, body: &Value) -> Result<(), String> {
        self.the_controls().send(body);
        Ok(())
    }

    fn state(&self) -> Result<Value, String> {
        self.the_controls().get_state().ok_or_else(|| "the phone didn't answer with its state".into())
    }

    fn has_audio(&self) -> bool {
        true
    }
}

impl PhoneSession for Session {
    fn route(&self) -> RouteSpec {
        self.route.clone()
    }

    fn describe(&self) -> String {
        match &self.route {
            RouteSpec::Usb { serial } => format!("USB ({serial})"),
            RouteSpec::Network { address } => format!("Wi-Fi ({address})"),
        }
    }

    fn start(&self, r: StreamRequest) -> Result<(), String> {
        let opening = opening_of(r.width, r.height, r.fps);
        with_session(Some(&self.auth), Some(&self.route), &*self.tunnels, |client| {
            connection::ensure_streaming(client.map(|c| c as &dyn SessionCtl), Some(&opening), false, &|_, _| {}, &RealPace)
        })
    }

    fn stop(&self) -> Result<(), String> {
        with_session(Some(&self.auth), Some(&self.route), &*self.tunnels, |client| match client.map(|c| c.stop()) {
            Some(r) if r.ok => Ok(()),
            Some(r) => Err(r.error.unwrap_or_default()),
            None => Err(telescope_core::i18n::tr("Lost the connection to the phone. Try again.")),
        })
    }

    fn open_video(&self) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        crate::feeds::open_feed(&self.video_url, &self.auth, VIDEO_TIMEOUT)
    }

    fn open_video_stoppable(&self, open: &telescope_core::media::OpenStop) -> Result<(Codec, Box<dyn VideoFeed>), String> {
        crate::feeds::open_feed_stoppable(&self.video_url, &self.auth, VIDEO_TIMEOUT, open)
    }

    fn release(&self) {
        if let Some(clock) = self.clock.get() {
            clock.stop();
        }
        if let Some(serial) = &self.forward {
            self.tunnels.release(serial, STREAM_PORT);
        }
    }

    fn video_url(&self) -> String {
        self.video_url.clone()
    }

    fn stream_base(&self) -> String {
        self.base.clone()
    }

    fn open_audio(&self) -> Result<Box<dyn telescope_core::audio::AudioFeed>, String> {
        Ok(Box::new(crate::audio::open_audio(&format!("{}/audio", self.base), &self.auth)?))
    }

    fn controls(&self) -> Option<Arc<dyn PhoneControl>> {
        Some(self.the_controls().clone())
    }

    fn phone_clock(&self) -> Option<Arc<telescope_core::clock::PhoneClock>> {
        Some(self.clock.get_or_init(|| Syncer::start(self.auth.clone(), self.route.clone(), self.tunnels.clone())).clock())
    }
}

/// What's on the cables, each phone named as it names itself (asked once: `adb devices -l` mangles the model).
pub(crate) fn usb_devices_with(adb: &Adb, models: &Mutex<HashMap<String, String>>) -> Vec<UsbDevice> {
    let mut models = models.lock().unwrap();
    adb.device_models().into_iter().map(|(serial, state, model)| {
        if state == "device" && !models.contains_key(&serial) {
            let asked = adb.model(&serial);
            models.insert(serial.clone(), if asked.is_empty() { model.clone() } else { asked });
        }
        let model = models.get(&serial).cloned().unwrap_or(model);
        UsbDevice { serial, state, model }
    }).collect()
}

/// The pairing server's offer, and the phone it hands back once one pairs.
pub(crate) struct Offer {
    server: PairingServer,
    paired: Mutex<mpsc::Receiver<PairingResult>>,
    /// Serials with an adb reverse to the pairing server, taken down when it's revoked (None from then on).
    reversed: Mutex<Option<HashSet<String>>>,
    adb: Arc<dyn Fn() -> Adb + Send + Sync>,
    /// For one plugged-in phone: it lists no network address and goes out only once adb reverse worked.
    cable_only: bool,
}

/// Who set up the adb reverse of each (serial, port) last. A removal holds the slot's lock, so it can't overlap a setup's claim.
type ReverseSlot = Arc<Mutex<Option<String>>>;

fn reverse_slot(serial: &str, port: u16) -> ReverseSlot {
    static SLOTS: Mutex<Option<HashMap<(String, u16), ReverseSlot>>> = Mutex::new(None);
    SLOTS.lock().unwrap().get_or_insert_with(HashMap::new).entry((serial.to_string(), port)).or_default().clone()
}

/// Sets up the tunnel for the offer called owner, which owns it from the start of the call (a removal by an older offer
/// then skips it), and again at the end unless a newer offer has taken it. The adb call itself runs unlocked, so a
/// revoke needn't wait for a stalled one.
/// True when adb set the tunnel up.
fn reverse_for(owner: &str, adb: &Adb, serial: &str, port: u16) -> bool {
    let slot = reverse_slot(serial, port);
    *slot.lock().unwrap() = Some(owner.to_string());
    let (made, _) = adb.reverse(port, Some(serial));
    let mut held_by = slot.lock().unwrap();
    if held_by.is_none() {
        *held_by = Some(owner.to_string()); // its own revoke removed it meanwhile; the tunnel is back
    }
    made
}

/// Takes the tunnel down unless a newer offer on the same port has set it up since (its removal would cut that one).
fn unreverse_for(owner: &str, adb: &Adb, serial: &str, port: u16) {
    let slot = reverse_slot(serial, port);
    let mut held_by = slot.lock().unwrap();
    if held_by.as_deref() == Some(owner) {
        adb.unreverse(port, Some(serial));
        *held_by = None;
    }
}

impl Offer {
    fn start(computer_id: &str, computer_name: &str, adb: Arc<dyn Fn() -> Adb + Send + Sync>) -> Result<Offer, String> {
        Offer::start_on(computer_id, computer_name, None, adb)
    }

    /// start, advertising these addresses in place of the adapter scan.
    pub(crate) fn start_on(computer_id: &str, computer_name: &str, advertise: Option<Vec<crate::net::PairingAddress>>, adb: Arc<dyn Fn() -> Adb + Send + Sync>) -> Result<Offer, String> {
        let (tx, rx) = mpsc::channel::<PairingResult>();
        let tx = Mutex::new(tx);
        let server = PairingServer::start(computer_id, computer_name, advertise, move |r| {
            let _ = tx.lock().unwrap().send(r);
        }).map_err(|e| e.to_string())?;
        Ok(Offer { server, paired: Mutex::new(rx), reversed: Mutex::new(Some(HashSet::new())), adb, cable_only: false })
    }

    /// An offer for the one plugged-in phone that answered as `only`, reached through adb reverse and nothing else.
    pub(crate) fn start_for_usb(computer_id: &str, computer_name: &str, only: crate::pairing::OnlyPhone,
                                adb: Arc<dyn Fn() -> Adb + Send + Sync>) -> Result<Offer, String> {
        let mut offer = Offer::start_on(computer_id, computer_name, Some(Vec::new()), adb)?;
        offer.server.only_for(only);
        offer.cable_only = true;
        Ok(offer)
    }

    /// Sends the USB offer to one phone (again: the broadcast only lands while the app is on screen).
    fn offer_to(&self, adb: &Adb, serial: &str, package: &str) -> bool {
        let b64 = crate::util::base64(self.server.offer.usb_payload.as_bytes());
        let port = self.server.offer.port;
        match self.reversed.lock().unwrap().as_mut() {
            Some(reversed) => reversed.insert(serial.to_string()),
            None => return false,
        };
        // Every time, not only the first: unplugging makes adb drop the tunnel, and a first reverse can fail
        let owner = &self.server.offer.nonce;
        let tunnelled = reverse_for(owner, adb, serial, port);
        if self.cable_only && !tunnelled {
            return false; // nothing else would reach this computer, and nothing else may
        }
        if self.reversed.lock().unwrap().is_none() {
            // Revoked during that reverse: its removal may have gone first
            unreverse_for(owner, adb, serial, port);
            return false;
        }
        adb.broadcast_pair(&b64, Some(serial), package).0
    }
}

impl PairingOffer for Offer {
    fn payload(&self) -> String {
        self.server.offer.payload.clone()
    }

    fn port(&self) -> u16 {
        self.server.offer.port
    }

    fn addresses(&self) -> Vec<String> {
        self.server.offer.candidates.iter().map(|c| c.ip.clone()).collect()
    }

    fn offer_over_usb(&self, package: &str) -> usize {
        let adb = (self.adb)();
        adb.devices().iter().filter(|serial| self.offer_to(&adb, serial, package)).count()
    }

    fn poll(&self) -> Option<PairedPhone> {
        self.paired.lock().unwrap().try_recv().ok().map(|r| r.phone())
    }

    fn offer_to(&self, serial: &str, package: &str) -> bool {
        Offer::offer_to(self, &(self.adb)(), serial, package)
    }

    fn revoke(&self) {
        self.server.stop();
        let port = self.server.offer.port;
        let serials = self.reversed.lock().unwrap().take().unwrap_or_default();
        for serial in serials {
            let adb = self.adb.clone();
            let owner = self.server.offer.nonce.clone();
            std::thread::spawn(move || unreverse_for(&owner, &adb(), &serial, port));
        }
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        self.revoke();
    }
}

/// Where to ask a phone to unpair: its route, or for a Local only phone, which keeps no route, each address that may answer.
fn unpair_routes(res: &Resolution, addresses: Vec<String>) -> Vec<RouteSpec> {
    match &res.route {
        Some(route) => vec![route.clone()],
        None if res.status == PhoneStatus::LocalOnly => addresses.into_iter().map(|address| RouteSpec::Network { address }).collect(),
        None => Vec::new(),
    }
}

/// Asks the phone to stop its camera over route (stop_phone_streaming).
fn stop_over(tunnels: &dyn connection::Tunnels, phone: &PairedPhone, route: &RouteSpec) {
    let auth = auth_of(phone);
    with_session(Some(&auth), Some(route), tunnels, |client| {
        if let Some(c) = client {
            c.stop();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    #[test]
    fn an_old_offers_cleanup_leaves_a_newer_offers_tunnel_alone() {
        let calls: Arc<Mutex<Vec<String>>> = Arc::default();
        let record = calls.clone();
        let adb = Adb { exe: Some("adb".into()), runner: Box::new(move |cmd, _, _| {
            record.lock().unwrap().push(cmd[3..].join(" "));
            (0, String::new(), String::new())
        }) };
        reverse_for("old", &adb, "cable-7", 7479);
        reverse_for("new", &adb, "cable-7", 7479); // the old offer's cleanup hasn't run yet
        unreverse_for("old", &adb, "cable-7", 7479);
        assert_eq!(*calls.lock().unwrap(), ["reverse tcp:7479 tcp:7479", "reverse tcp:7479 tcp:7479"], "the old cleanup removed the new tunnel");
        unreverse_for("new", &adb, "cable-7", 7479);
        assert_eq!(calls.lock().unwrap().last().unwrap(), "reverse --remove tcp:7479");
    }

    #[test]
    fn a_local_only_phone_is_asked_to_unpair_over_its_addresses() {
        let addresses = vec!["192.168.1.7".to_string(), "10.0.0.2".to_string()];
        let network = |a: &str| RouteSpec::Network { address: a.into() };
        assert_eq!(unpair_routes(&Resolution::new(PhoneStatus::LocalOnly), addresses.clone()), [network("192.168.1.7"), network("10.0.0.2")]);
        let ready = Resolution { route: Some(network("192.168.1.9")), ..Resolution::new(PhoneStatus::Ready) };
        assert_eq!(unpair_routes(&ready, addresses.clone()), [network("192.168.1.9")]);
        assert!(unpair_routes(&Resolution::new(PhoneStatus::Unreachable), addresses).is_empty());
    }

    #[test]
    fn headless_requests_send_the_version_without_a_connection_plugin() {
        use crate::https::{testing::{pin_of, serve}, Request};
        let _link = LinkService::with_discovery(LanDiscovery::default()).with_desktop_version("5.1.4");
        let server = serve(Some("phone"), Arc::new(|_| (200, "application/json".into(), b"{}".to_vec())));
        let auth = PhoneAuth::new("token", &pin_of("phone"));
        let ping = format!("{}/v1/ping", server.base(true));
        let session = format!("{}/v1/session", server.base(true));
        auth.open(Request::get(&ping, Duration::from_secs(3))).unwrap();
        for action in ["start", "stop"] {
            let body = serde_json::json!({"action": action}).to_string();
            auth.open(Request::post(&session, body.as_bytes(), Duration::from_secs(3))).unwrap();
        }
        let seen = server.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        for request in seen.iter() {
            assert_eq!(request.auth.as_deref(), Some("Bearer token"));
            assert_eq!(request.desktop_version.as_deref(), Some("5.1.4"));
        }
    }

    #[test]
    fn validated_presence_updates_the_streaming_phones_version_without_changing_its_route() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let phone = PairedPhone { id: "p".into(), name: "Phone".into(), token: "token".into(), ips: vec![], active_ip: None, cert_sha256: String::new() };
        link.shared.conn().on_phone_paired(phone.clone(), |_| false);
        link.shared.conn().mark_selected(Some(&phone.id));
        link.configure_presence("desktop", "5.1.4", &[phone]);
        let original = Resolution { phone_version: "5.1.3".into(), route: Some(RouteSpec::Usb { serial: "usb".into() }),
            ..Resolution::new(PhoneStatus::Ready) };
        link.shared.conn().apply_resolution(original.clone());
        link.shared.conn().streaming = true;
        assert!(link.shared.conn().check_status(0.0).is_none());
        let updates = link.apply_presence_events(vec![crate::presence::PresenceEvent::Reachable {
            phone_id: "p".into(), address: "192.168.1.2".into(), addresses: vec![], version: "5.1.4".into(),
        }]);
        assert!(matches!(&updates[..], [PresenceUpdate::Reachable { phone_id, .. }] if phone_id == "p"));
        assert_eq!(link.shared.conn().resolution, Some(Resolution { phone_version: "5.1.4".into(), ..original }));
    }

    #[test]
    fn an_unreachable_check_keeps_the_version_the_phone_just_announced() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let phone = PairedPhone { id: "p".into(), name: "Phone".into(), token: "token".into(), ips: vec![], active_ip: None, cert_sha256: String::new() };
        link.configure_presence("desktop", "5.2.0", std::slice::from_ref(&phone));
        let unreachable = || Resolution::new(PhoneStatus::Unreachable);
        assert_eq!(link.with_announced_version(&phone, unreachable()).phone_version, "");
        link.apply_presence_events(vec![crate::presence::PresenceEvent::Reachable {
            phone_id: "p".into(), address: "192.168.1.2".into(), addresses: vec![], version: "5.2.1".into(),
        }]);
        assert_eq!(link.with_announced_version(&phone, unreachable()).phone_version, "5.2.1");
        // Only an unreachable check borrows it, and a version the check found itself stands
        let ready = Resolution { phone_version: "5.2.0".into(), ..Resolution::new(PhoneStatus::Ready) };
        assert_eq!(link.with_announced_version(&phone, ready.clone()), ready);
        let other = PairedPhone { token: "repaired".into(), ..phone.clone() };
        assert_eq!(link.with_announced_version(&other, unreachable()).phone_version, "");
        // Not once the phone has been quiet for the presence timeout
        link.searches.lock().unwrap().get_mut("p").unwrap().last_udp = Some(link.shared.now() - 121.0);
        assert_eq!(link.with_announced_version(&phone, unreachable()).phone_version, "");
    }

    #[test]
    fn a_check_waits_longer_for_a_phone_that_was_just_heard() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let phone = PairedPhone { id: "p".into(), name: "Phone".into(), token: "token".into(), ips: vec![], active_ip: None, cert_sha256: String::new() };
        link.configure_presence("desktop", "5.2.0", std::slice::from_ref(&phone));
        assert!(link.with_what_was_heard(&phone).1.heard.is_empty());
        link.apply_presence_events(vec![crate::presence::PresenceEvent::Reachable {
            phone_id: "p".into(), address: "192.168.1.2".into(), addresses: vec![], version: "5.2.1".into(),
        }]);
        let (hinted, resolver) = link.with_what_was_heard(&phone);
        assert_eq!((hinted.ips, resolver.heard), (vec!["192.168.1.2".to_string()], vec!["192.168.1.2".to_string()]));
        assert!(resolver.heard_timeout > resolver.wifi_timeout);
        // Quiet for a while: the address is still tried, for as long as any other
        link.searches.lock().unwrap().get_mut("p").unwrap().last_udp = Some(link.shared.now() - 121.0);
        let (hinted, resolver) = link.with_what_was_heard(&phone);
        assert_eq!((hinted.ips.len(), resolver.heard.len()), (1, 0));
    }

    #[test]
    fn a_delayed_check_cannot_change_a_repaired_phones_capability() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let mut phone = PairedPhone { id: "p".into(), name: "Phone".into(), token: "old".into(), ips: vec![], active_ip: None, cert_sha256: String::new() };
        link.searches.lock().unwrap().insert(phone.id.clone(), PresenceSearch { token: "new".into(), capable: true, ..Default::default() });
        link.checked_capability(&phone, &Resolution::new(PhoneStatus::NotPaired));
        assert!(link.searches.lock().unwrap()[&phone.id].capable);
        phone.token = "new".into();
        link.checked_capability(&phone, &Resolution::new(PhoneStatus::NotPaired));
        assert!(!link.searches.lock().unwrap()[&phone.id].capable);
    }

    #[test]
    fn asking_a_cabled_phone_whether_it_forgot_us_leaves_what_wifi_said_alone() {
        use crate::phones::tests::{answers, phone, resolver, FakeNet};
        use crate::session_client::PingStatus;
        let link = LinkService::with_discovery(LanDiscovery::default());
        let phone = PairedPhone { token: "tok".into(), ..phone() };
        let search = || PresenceSearch { token: "tok".into(), capable: true, ..Default::default() };
        let usb = "https://127.0.0.1:40000";
        let wifi = "https://192.168.1.40:7480";
        // Reachable over Wi-Fi and the cable's app doesn't answer, then the cable answers without presence, then it says unpaired
        let cases = [(vec![(wifi, answers("ph-1", PingStatus::Paired, false))], false),
                     (vec![(wifi, answers("ph-1", PingStatus::Paired, false)), (usb, answers("ph-1", PingStatus::Paired, false))], false),
                     (vec![(wifi, answers("ph-1", PingStatus::Paired, false)), (usb, answers("ph-1", PingStatus::NotPaired, false))], true)];
        for (list, forgot) in cases {
            link.searches.lock().unwrap().insert(phone.id.clone(), search());
            let (resolver, _) = resolver(&FakeNet::new(&list), &[("SER", "device")], true, &[]);
            assert_eq!(LinkService::forgotten_over_cable(&resolver, &phone), forgot);
            assert!(link.searches.lock().unwrap()[&phone.id].capable, "the cable's answer changed the phone's presence capability");
        }
    }

    #[test]
    fn only_a_phone_that_turns_the_token_down_has_forgotten_this_computer() {
        use crate::phones::tests::{answers, phone, resolver, FakeNet};
        use crate::session_client::PingStatus;
        let wifi = "https://192.168.1.40:7480";
        let paired = PairedPhone { token: "tok".into(), ..phone() };
        let cases = [(vec![(wifi, answers("ph-1", PingStatus::NotPaired, false))], Some(true)),
                     (vec![(wifi, answers("ph-1", PingStatus::Paired, false))], Some(false)),
                     (vec![], None)];
        for (list, forgot) in cases {
            let (resolver, _) = resolver(&FakeNet::new(&list), &[], false, &["192.168.1.40"]);
            assert_eq!(LinkService::forgotten_over_network(&resolver, &paired), forgot);
        }
        let (resolver, _) = resolver(&FakeNet::new(&[]), &[], false, &[]);
        assert_eq!(LinkService::forgotten_over_network(&resolver, &PairedPhone { cert_sha256: String::new(), ..paired }), None);
    }

    #[test]
    fn a_check_that_found_nothing_on_a_computer_with_no_network_says_so() {
        let nothing = || Resolution::new(PhoneStatus::Unreachable);
        assert!(mark_offline(nothing(), || false).no_network);
        assert!(!mark_offline(nothing(), || true).no_network, "with a network the phone is what is missing");
        let found = Resolution { route: Some(RouteSpec::Usb { serial: "S".into() }), ..Resolution::new(PhoneStatus::Ready) };
        assert!(!mark_offline(found, || false).no_network, "a phone that answered is reachable whatever the addresses say");
        assert!(!mark_offline(Resolution { other_app: true, ..nothing() }, || false).no_network, "something answered");
        for note in [UsbNote::Unauthorized, UsbNote::OtherPhone, UsbNote::AppClosed] {
            assert!(!mark_offline(Resolution { usb_note: Some(note), ..nothing() }, || false).no_network, "a cable is plugged in: {note:?}");
        }
        for note in [None, Some(UsbNote::NoCable), Some(UsbNote::NoAdb)] {
            assert!(mark_offline(Resolution { usb_note: note, ..nothing() }, || false).no_network, "no cable to blame: {note:?}");
        }
    }

    #[test]
    fn recovery_uses_presence_generations_and_keeps_https_fallback_when_udp_is_blocked() {
        let mut search = PresenceSearch::default();
        assert!(search.recovery_due(0.0));
        assert!(search.recovery_due(3.0), "a phone not heard over presence is checked on the timer");
        search.capable = true;
        assert!(search.recovery_due(3.5), "capability alone does not disable the UDP-blocked fallback");
        search.last_udp = Some(4.0);
        assert!(search.recovery_due(4.0));
        assert!(!search.recovery_due(7.0));
        search.generation += 1;
        assert!(search.recovery_due(8.0), "a scheduled probe or confirmed exchange schedules a new TLS check");
        assert!(!search.recovery_due(67.9));
        assert!(search.recovery_due(68.0), "UDP loss never removes the periodic TLS fallback");
        assert!(search.recovery_due(124.0), "stale UDP reachability restores the old retry timer");
        assert!(search.recovery_due(127.0));
        search.capable = false;
        assert!(search.recovery_due(128.0));
    }

    #[test]
    fn a_second_drop_right_after_the_first_is_looked_into_at_once() {
        let mut search = PresenceSearch { capable: true, last_udp: Some(4.0), ..Default::default() };
        assert_eq!(search.skipped(4.0), None);
        search.found_nothing = Some(Resolution::new(PhoneStatus::Unreachable));
        assert_eq!(search.skipped(7.0).map(|r| r.status), Some(PhoneStatus::Unreachable), "it isn't there and nothing changed since");
        // The last look found it, so there is no answer to repeat
        search.found_nothing = None;
        assert_eq!(search.skipped(10.0), None);
    }

    #[test]
    fn a_saved_phone_that_scans_the_code_again_hears_who_this_is() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let saved = |token: &str| PairedPhone { id: "phone-1".into(), name: "Phone".into(), token: token.into(), ips: vec![], active_ip: None, cert_sha256: String::new() };
        link.configure_presence("computer", "5.5.0", &[saved("old-token")]);
        let offer = Offer::start_on("computer", "desk", None, Arc::new(Adb::system)).unwrap();
        offer.server.knows(link.presence.saved_token());
        let new = crate::util::sha256_hex(offer.server.offer.token.as_bytes());
        let proof = crate::util::same_pairing_proof("old-token", "phone-1", &"ab".repeat(32), "computer", &new);
        assert!(post_offer(&offer).ends_with(&format!(r#"{{"ok":true,"proof":"{proof}"}}"#)));
        // The new token is saved by the time a phone that missed the answer asks again
        link.configure_presence("computer", "5.5.0", &[saved(&offer.server.offer.token)]);
        assert!(post_offer(&offer).ends_with(&format!(r#"{{"ok":true,"proof":"{proof}"}}"#)));

        link.configure_presence("computer", "5.5.0", &[]);
        let offer = Offer::start_on("computer", "desk", None, Arc::new(Adb::system)).unwrap();
        offer.server.knows(link.presence.saved_token());
        assert!(post_offer(&offer).ends_with(r#"{"ok":true}"#));
    }

    #[test]
    fn a_phone_pairs_through_the_offer() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let offer = link.pair("computer", "desk").unwrap();
        let payload: Value = serde_json::from_str(&offer.payload()).unwrap();
        let (nonce, token) = (payload["nonce"].as_str().unwrap(), payload["token"].as_str().unwrap());
        let cert = "ab".repeat(32);
        let proof = crate::util::pairing_proof(token, nonce, "phone-1", &cert);
        let body = serde_json::json!({"name": "Pixel 8", "phone_id": "phone-1", "cert_sha256": cert, "proof": proof, "ips": ["192.168.1.21"]}).to_string();
        let mut conn = TcpStream::connect(("127.0.0.1", offer.port())).unwrap();
        write!(conn, "POST /pair/{nonce} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut reply = String::new();
        conn.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let phone = loop {
            if let Some(p) = offer.poll() {
                break p;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!((phone.name.as_str(), phone.token.as_str(), phone.active_ip), ("Pixel 8", token, None));
    }

    /// adb that logs each command and stalls in the first one holding `stalls` until the sender goes.
    fn stalling_adb(stalls: &'static str) -> (Arc<dyn Fn() -> Adb + Send + Sync>, mpsc::Receiver<Vec<String>>, mpsc::Sender<()>) {
        let (log, seen) = mpsc::channel::<Vec<String>>();
        let (free, gate) = mpsc::channel::<()>();
        let (log, gate) = (Mutex::new(log), Arc::new(Mutex::new(Some(gate))));
        let adb = move || {
            let (log, gate) = (Mutex::new(log.lock().unwrap().clone()), gate.clone());
            Adb { exe: Some("adb".into()), runner: Box::new(move |cmd, _, _| {
                let _ = log.lock().unwrap().send(cmd.to_vec());
                if cmd.iter().any(|a| a == stalls) {
                    if let Some(gate) = gate.lock().unwrap().take() {
                        let _ = gate.recv();
                    }
                }
                (0, String::new(), String::new())
            }) }
        };
        (Arc::new(adb), seen, free)
    }

    fn removes_reverse(cmd: &[String]) -> bool {
        cmd.iter().any(|a| a == "--remove")
    }

    fn post_offer(offer: &Offer) -> String {
        let payload: Value = serde_json::from_str(&offer.payload()).unwrap();
        let (nonce, token) = (payload["nonce"].as_str().unwrap(), payload["token"].as_str().unwrap());
        let cert = "ab".repeat(32);
        let proof = crate::util::pairing_proof(token, nonce, "phone-1", &cert);
        let body = serde_json::json!({"name": "Pixel 8", "phone_id": "phone-1", "cert_sha256": cert, "proof": proof, "ips": []}).to_string();
        let Ok(mut conn) = TcpStream::connect(("127.0.0.1", offer.port())) else { return String::new() };
        let _ = write!(conn, "POST /pair/{nonce} HTTP/1.1\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        let mut reply = String::new();
        let _ = conn.read_to_string(&mut reply);
        reply
    }

    #[test]
    fn revoking_during_a_stalled_broadcast_shuts_the_offer_at_once() {
        let (adb, seen, free) = stalling_adb("shell");
        let offer = Arc::new(Offer::start_on("computer", "desk", None, adb).unwrap());
        let sending = offer.clone();
        let thread = std::thread::spawn(move || sending.offer_to(&(sending.adb)(), "serial-1", "app"));
        assert!(seen.iter().any(|cmd| cmd.iter().any(|a| a == "shell")));
        // adb answers once `free` goes, so a revoke that waited for it would never return
        PairingOffer::revoke(&*offer);
        // The broadcast is still stuck, holding the offer, and neither of these waits for it
        assert!(!post_offer(&offer).starts_with("HTTP/1.1 200"));
        assert!(seen.recv_timeout(Duration::from_secs(2)).is_ok_and(|cmd| removes_reverse(&cmd)));
        assert!(!thread.is_finished());
        drop(free);
        thread.join().unwrap();
    }

    #[test]
    fn a_reverse_that_comes_back_after_the_revoke_is_taken_down_and_nothing_is_sent() {
        let (adb, seen, free) = stalling_adb("reverse");
        let offer = Arc::new(Offer::start_on("computer", "desk", None, adb).unwrap());
        let sending = offer.clone();
        let thread = std::thread::spawn(move || sending.offer_to(&(sending.adb)(), "serial-1", "app"));
        assert!(seen.recv().is_ok_and(|cmd| !removes_reverse(&cmd)));
        PairingOffer::revoke(&*offer);
        assert!(seen.recv_timeout(Duration::from_secs(2)).is_ok_and(|cmd| removes_reverse(&cmd)));
        drop(free);
        assert!(!thread.join().unwrap());
        assert!(seen.recv_timeout(Duration::from_secs(2)).is_ok_and(|cmd| removes_reverse(&cmd)));
        assert!(!PairingOffer::offer_to(&*offer, "serial-2", "app"), "revoked stays revoked");
        assert!(seen.try_recv().is_err());
    }

    #[test]
    fn every_usb_offer_puts_the_reverse_back_in_case_the_cable_was_replugged() {
        let (adb, seen, _free) = stalling_adb("never");
        let offer = Offer::start_on("computer", "desk", None, adb).unwrap();
        assert!(Offer::offer_to(&offer, &(offer.adb)(), "serial-1", "app"));
        assert!(Offer::offer_to(&offer, &(offer.adb)(), "serial-1", "app"));
        let reversed = seen.try_iter().filter(|c| c.iter().any(|a| a == "reverse") && !removes_reverse(c)).count();
        assert_eq!(reversed, 2);
    }

    #[test]
    fn a_wifi_session_reaches_the_stream_port_at_the_phones_address() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let phone = PairedPhone { id: "p".into(), name: "P".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: "ab".repeat(32) };
        let session = link.session(&phone, &RouteSpec::Network { address: "10.0.0.5".into() }, "/v1/video.udp", None).unwrap();
        assert_eq!((session.video_url.as_str(), session.base.as_str()), ("https://10.0.0.5:8080/v1/video.udp", "https://10.0.0.5:8080/v1"));
        assert_eq!(session.describe(), "Wi-Fi (10.0.0.5)");
        session.controls().unwrap().close();
    }

    #[test]
    fn a_hand_over_takes_the_controls_along() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let phone = PairedPhone { id: "p".into(), name: "P".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: "ab".repeat(32) };
        let first = link.session(&phone, &RouteSpec::Network { address: "10.0.0.5".into() }, VIDEO_H264, None).unwrap();
        let client = Arc::new(ControlClient::new(&first.video_url, first.auth.clone()));
        let controls: Arc<dyn PhoneControl> = client.clone();
        let second = link.session(&phone, &RouteSpec::Network { address: "10.0.0.6".into() }, VIDEO_H264, Some(controls.clone())).unwrap();
        assert!(Arc::ptr_eq(&second.controls().unwrap(), &controls));
        // They keep going to the running stream until the new route proved itself (the stream flow retargets them)
        assert_eq!(client.base(), first.base);
        first.controls().unwrap().close();
        second.controls().unwrap().close();
    }

    #[test]
    fn recovery_over_the_same_cable_opens_a_fresh_forward() {
        use std::sync::atomic::{AtomicU16, Ordering};
        let forwards = Arc::new(AtomicU16::new(0));
        let counted = forwards.clone();
        let tunnels = UsbTunnels::new(move |_, _| Some(41000 + counted.fetch_add(1, Ordering::SeqCst)), |_, _| {});
        let link = LinkService::with_tunnels(LanDiscovery::default(), tunnels);
        let phone = PairedPhone { id: "p".into(), name: "P".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: "ab".repeat(32) };
        link.shared.conn().on_phone_paired(phone.clone(), |_| false);
        let usb = RouteSpec::Usb { serial: "serial-1".into() };
        let ready = Resolution { route: Some(usb.clone()), ..Resolution::new(PhoneStatus::Ready) };
        let format = crate::connection::StreamFormat { h264: true, fixed: false };
        let target = link.shared.start_route(Some("p"), format, &|_, _| ready.clone()).unwrap();
        let session = link.session(&phone, &usb, VIDEO_H264, None).unwrap();
        assert_eq!(session.video_url, target.video_url);
        // The cable went and came back: adb dropped the forward, so recovery needs a new one
        let url = link.shared.adopt_route(Some("p"), &usb).unwrap();
        assert_eq!((forwards.load(Ordering::SeqCst), url), (2, format!("https://127.0.0.1:41001{VIDEO_H264}")));
        session.release();
        link.shared.release_stream("p");
        assert_eq!(link.tunnels.held_port("serial-1", STREAM_PORT), None);
        session.controls().unwrap().close();
    }

    #[test]
    fn a_forward_goes_without_waiting_for_adb() {
        let (tx, rx) = mpsc::channel::<Vec<String>>();
        let tx = Mutex::new(tx);
        let (free, stalled) = mpsc::channel::<()>();
        let stalled = Arc::new(Mutex::new(stalled));
        let tunnels = adb_tunnels(Arc::new(move || {
            let (tx, stalled) = (Mutex::new(tx.lock().unwrap().clone()), stalled.clone());
            Adb { exe: Some("adb".into()), runner: Box::new(move |cmd, _, _| {
                if cmd.iter().any(|a| a == "--remove") {
                    let _ = stalled.lock().unwrap().recv(); // until `free` goes
                }
                let _ = tx.lock().unwrap().send(cmd.to_vec());
                (0, "41000\n".into(), String::new())
            }) }
        }), #[cfg(target_os = "linux")] Arc::new(crate::aoa::Accessories::system()));
        assert_eq!(tunnels.acquire("serial-1", STREAM_PORT), Some(41000));
        tunnels.release("serial-1", STREAM_PORT); // never returns if it waits for adb
        drop(free);
        let removed = rx.iter().find(|cmd| cmd.iter().any(|a| a == "--remove"));
        assert!(removed.is_some_and(|cmd| cmd.contains(&"tcp:41000".to_string())));
    }

    #[test]
    fn a_session_starts_its_controls_only_once_asked_for_them() {
        let link = LinkService::with_discovery(LanDiscovery::default());
        let phone = PairedPhone { id: "p".into(), name: "P".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: "ab".repeat(32) };
        // A start whose wake failed: the session goes without a control thread left behind
        let failed = link.session(&phone, &RouteSpec::Network { address: "10.0.0.5".into() }, VIDEO_H264, None).unwrap();
        assert!(!failed.has_controls());
        failed.release();
        let woke = link.session(&phone, &RouteSpec::Network { address: "10.0.0.5".into() }, VIDEO_H264, None).unwrap();
        let controls = woke.controls().unwrap();
        assert!(woke.has_controls() && Arc::ptr_eq(&controls, &woke.controls().unwrap()));
        controls.close();
    }

    struct ToServer(u16);

    impl connection::Tunnels for ToServer {
        fn acquire(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
            Some(self.0)
        }

        fn release(&self, _serial: &str, _remote_port: u16) {}
    }

    #[test]
    fn stop_phone_streaming_posts_stop() {
        use crate::https::testing::{pin_of, serve};
        let server = serve(Some("phone"), Arc::new(|_req| (200, "application/json".into(), br#"{"ok": true}"#.to_vec())));
        let phone = PairedPhone { id: "p".into(), name: "P".into(), token: "tok".into(), ips: vec![], active_ip: None, cert_sha256: pin_of("phone") };
        stop_over(&ToServer(server.port), &phone, &RouteSpec::Usb { serial: "serial-1".into() });
        let seen = server.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert_eq!((seen[0].method.as_str(), seen[0].path.as_str()), ("POST", "/v1/session"));
        assert_eq!(serde_json::from_slice::<Value>(&seen[0].body).unwrap(), serde_json::json!({"action": "stop"}));

        // No route: no target for the stop to go to, so the phone hears nothing
        let shared = crate::shared::Shared::new(Arc::new(ToServer(server.port)));
        shared.conn().on_phone_paired(phone, |_| false);
        assert_eq!(shared.session_target(Some("p")), None);
        assert_eq!(server.seen.lock().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod look_tests {
    use super::*;

    #[test]
    fn a_start_takes_an_answer_from_ahead_once_and_never_an_old_one() {
        let found = |status, ago| Look { ended: Mutex::new(Some(std::time::Instant::now().checked_sub(ago).map(|at| (at, Resolution::new(status))))), ..Look::default() };
        assert_eq!(found(PhoneStatus::Unreachable, Duration::from_secs(10)).take().map(|r| r.status), Some(PhoneStatus::Unreachable));
        assert!(found(PhoneStatus::Ready, Duration::from_secs(10)).take().is_none(), "a route can be gone by then");
        assert!(found(PhoneStatus::Unreachable, Duration::from_secs(40)).take().is_none());
        let looks = Mutex::default();
        look_ahead(&looks, "a", || Resolution::new(PhoneStatus::Ready));
        assert_eq!(looked(&looks, "a").map(|r| r.status), Some(PhoneStatus::Ready));
        assert!(looked(&looks, "a").is_none(), "only once");
    }

    /// Looks for "a" on a thread with this check, and what a start gets that comes while it runs, with how long it waited.
    fn start_meanwhile(check: fn() -> Resolution) -> (Option<PhoneStatus>, Duration) {
        let looks = Arc::<Mutex<HashMap<String, Arc<Look>>>>::default();
        let (others, (go, gone)) = (looks.clone(), std::sync::mpsc::channel());
        let ahead = std::thread::spawn(move || {
            look_ahead(&others, "a", || {
                go.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                check()
            });
        });
        gone.recv().unwrap();
        let since = std::time::Instant::now();
        let answer = looked(&looks, "a").map(|r| r.status);
        let _ = ahead.join();
        (answer, since.elapsed())
    }

    #[test]
    fn a_start_waits_for_a_check_under_way() {
        assert_eq!(start_meanwhile(|| Resolution::new(PhoneStatus::Ready)).0, Some(PhoneStatus::Ready));
    }

    #[test]
    fn a_check_that_panics_or_never_began_leaves_no_start_waiting() {
        let (answer, waited) = start_meanwhile(|| panic!("the check broke"));
        assert!(answer.is_none() && waited < LOOK_WAIT / 4, "waited {waited:?}");
        // A thread that couldn't be started has put nothing in the list
        let since = std::time::Instant::now();
        assert!(looked(&Mutex::default(), "a").is_none() && since.elapsed() < LOOK_WAIT / 4);
    }
}
