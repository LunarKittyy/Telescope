//! The Connection plugin: the card, the source picker, the Add a source dialog, the Sources tab in Settings, the Start banners and the UDP
//! setting. Its decisions are connection.rs's; its state is shared with
//! LinkService (shared.rs), which the window's stream flow calls, so the window never reaches into this plugin.

use telescope_core::source::{is_phone_id, BROWSER_SOURCE, SCRCPY_SOURCE};
use telescope_core::i18n::Fields;
use crate::adb_download;
use crate::app_versions::{compare, Difference};
use crate::cable_pair;
use crate::firewall;
use crate::net_pair;
use crate::connection::{self, fix_actions, outdated_action, problem_text, route_text, status_line,
                        Check, Connection, Fix, ProbeOutcome, RouteChange, UsbWatch, UseRoute, PAIR_USB_POLL,
                        STATUS_POLL, USB_WATCH};
use crate::phones::is_usb;
use crate::session_client::SESSION_PROTOCOL;
use crate::shared::{Shared, StartProblem, POST_CHANGED, POST_PRESENCE, POST_START_PROBLEM};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use telescope_core::event::{Event, FoundSource, RememberedSource, SourceKindOffer, SourceName, StreamState};
use telescope_core::host::{FileDialog, FileDialogKind, Host, Poster, RequestId};
use telescope_core::i18n::{n_, tr, tr_ctx};
use telescope_core::link::{CablePhone, FoundPhone, Link, NetworkPairing, PairAnswer, PairRefused, PairingOffer, PhoneStatus, Resolution, RoutePreference, UsbDevice,
                           UsbHello};
use telescope_core::output::{Outputs, SetupAction, SetupResult, SETUP_CANCELLED};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, StreamInfo};
use telescope_core::source::{PairedPhone, RouteSpec};
use telescope_core::version::site_page;
use telescope_core::ui::{ActionSpec, CardSpec, Issue, IssueAction, IssueDoes, SettingsSection, SlintSource, UiEvent, UiSpec, Until};

pub const NAME: &str = "connection";
const UI: &str = include_str!("../ui/connection.slint");
const USB_NEEDS_DEBUGGING: &str = n_("Or plug the phone in over USB. This needs USB debugging.");
const USB_DEBUGGING_OR_CABLE: &str = n_("Plug in with USB debugging on, or click Back and pick Telescope app over USB.");
const ALLOW_USB_DEBUGGING: &str = n_("Allow USB debugging on the phone.");
/// The website's pages: what to try when the phone can't be reached, when pairing fails and turning on USB debugging.
const CANT_REACH_PAGE: &str = "troubleshooting/stream-stops/#cant-reach";
const PAIRING_FAILS_PAGE: &str = "troubleshooting/pairing-fails/";
const USB_DEBUGGING_PAGE: &str = "guides/usb-debugging/";
/// The pairing server's answer is looked for this often while Add a source is open.
const PAIR_POLL_MS: u64 = 250;
/// The USB offer goes out again this often: the broadcast only lands while the app is on screen.
const OFFER_AGAIN_S: f64 = 4.0;
/// How often a saved phone on a cable is asked whether it still knows this computer.
const STALE_CHECK_S: f64 = 10.0;

// Timer tokens
const T_POLL: &str = "poll";
const T_USB_WATCH: &str = "usb_watch";
const T_MOVED: &str = "moved";
/// How often a stream over UDP is looked at for a phone that got another address.
const MOVED_WATCH: Duration = Duration::from_secs(1);
/// The most looks left out between two tries of an address that didn't take the stream, such as a router's or a VPN's in front of the phone.
const MOVED_REST: u32 = 60;
const T_PAIR_POLL: &str = "pair_poll";
const T_PAIR_USB: &str = "pair_usb";
/// Looks for phones announcing themselves and phones on a cable this often.
const T_LOOK: &str = "look";
const LOOK_MS: u64 = 2000;
/// What a Found on your network row's id starts with when it is a phone with Telescope.
const FOUND_PHONE: &str = "phone-found:";

// Post tokens from this plugin's threads (shared.rs posts "changed" and "start_problem")
const P_RESOLVED: &str = "resolved";
const P_PROBED: &str = "probed";
const P_USB: &str = "usb";
const P_UPDATED: &str = "updated";
const P_USB_STATE: &str = "usb_state";
const P_USB_FORWARD: &str = "usb_forward";
const P_EARLIER: &str = "earlier";
const P_NET_LOOK: &str = "net_look";
const P_ADB: &str = "adb";
const P_ADB_PROGRESS: &str = "adb_progress";
const P_VCAM: &str = "vcam";
const P_NET_ASKED: &str = "net_asked";
const P_NET_ANSWER: &str = "net_answer";
/// How long one plugged-in phone's offer is good for before a new one replaces it.
const USB_OFFER_LIFE_S: f64 = 30.0;
/// A phone picked in Add a source has this long to pair over USB before the step says it didn't and lets it be picked again.
const USB_PAIR_WAIT_S: f64 = 30.0;
const P_USB_LOOK: &str = "usb_look";
const P_FIREWALL: &str = "firewall";
const P_FIREWALL_ALLOWED: &str = "firewall_allowed";
const T_FIREWALL: &str = "firewall";
/// The cable step's tick, its answers, and the cable's own look next to T_LOOK's.
const T_CABLE: &str = "cable";
const CABLE_MS: u64 = 1000;
const P_CABLE_ACCESS: &str = "cable_access";
const P_CABLE_SET_UP: &str = "cable_set_up";
const P_CABLE_PHONES: &str = "cable_phones";
const P_CABLE_NEWS: &str = "cable_news";
const P_CABLE_LOOK: &str = "cable_look";
/// How long the phone's step waits for a pairing before it names a firewall it can't read the rules of (ufw).
const FIREWALL_WAIT_MS: u64 = 15_000;

/// The setup checklist's name, and what the two tell each other: the code and what's in its way, the first phone, a button there.
const GUIDE: &str = "onboarding";
const PAIRING_NEWS: &str = "pairing";
const FIRST_PHONE: &str = "first_phone";
const GUIDE_ASKS: &str = "guide_asks";

fn own_addresses() -> Vec<String> {
    crate::net::pairing_addresses().into_iter().map(|a| a.ip).collect()
}

/// How a phone on a cable that isn't paired shows under Plugged in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UsbRow {
    /// USB debugging isn't allowed for this computer yet.
    Unauthorized,
    /// Telescope isn't open on it.
    Closed,
    /// Its Telescope is older than this one.
    Outdated,
    /// Its Telescope is newer than this one.
    Newer,
    /// Its app is in front and the offer is going out.
    Pairing,
    /// It was paired while plugged in and then removed: it waits for the cable to come out.
    Removed,
    /// This computer was removed on the phone: only pairing it on purpose adds it back.
    Ask,
}

/// Saved phones announcing themselves on the network that no longer know this computer.
#[derive(Default)]
struct Forgot {
    ids: HashSet<String>,
    /// When each saved phone was last asked.
    checked: HashMap<String, Instant>,
    asking: bool,
}

/// Phones on a cable that aren't paired yet, and pairing them as soon as their app is in front.
#[derive(Default)]
struct UsbAuto {
    /// What the last look found: serial, name and how it shows.
    rows: Vec<(String, String, UsbRow)>,
    /// The phone id each serial's app said, while it stays plugged in.
    ids: HashMap<String, String>,
    /// Serials seen paired while plugged in: never offered again until they are unplugged, so removing one doesn't add it back.
    settled: HashSet<String>,
    /// Serials whose saved phone answered that it no longer knows this computer: they wait for somebody to pair them.
    stale: HashSet<String>,
    /// When each saved phone on a cable was last asked whether it still knows this computer.
    checked: HashMap<String, Instant>,
    last_offer: HashMap<String, Instant>,
    /// Serials that let a whole offer pass with their app in front, as a phone does where this computer was removed.
    ignored: HashSet<String>,
    /// Who each serial's app said it is, with the certificate it answered with.
    hellos: HashMap<String, UsbHello>,
    /// Each waiting phone's own offer, which only that phone (that id and certificate) can take, through adb reverse.
    offers: HashMap<String, UsbOffer>,
    looking: bool,
    /// What UsbLinkPhone last said.
    linkable: bool,
}

struct UsbOffer {
    offer: Arc<dyn PairingOffer>,
    made: Instant,
    hello: UsbHello,
}

/// Pairing with a code, while Add a source has it open or the setup checklist shows it.
struct AddPhone {
    offer: Option<Arc<dyn PairingOffer>>,
    /// This computer's addresses when the offer was made, which the code holds.
    addresses: Vec<String>,
    qr: (Vec<usize>, usize),
    wifi_text: String,
    usb_text: String,
    usb_kind: &'static str,
    usb_action: String,
    usb_pick_action: String,
    usb_states: Vec<UsbDevice>,
    chosen: Option<String>,
    /// When the phone was picked, and whether an offer has reached it since (adb put it on its screen).
    chosen_at: Instant,
    reached: Arc<std::sync::atomic::AtomicBool>,
    /// The picked phone that didn't pair in time, and what the step says about it until the next pick.
    gave_up: Option<(String, String)>,
    last_offer: HashMap<String, Instant>,
    /// Paired: the phone's name.
    paired: Option<String>,
    /// Get adb was pressed: the licence question shows until they agree.
    confirming: bool,
    /// The licence question's parts after usb_text: the link's words, the rest of its sentence and the line under it.
    licence: Option<(String, String, String)>,
    /// A firewall that keeps phones out, or may; named at once when it's known to, else once pairing is slow (firewall_due).
    firewall: Option<firewall::Blocked>,
    firewall_due: bool,
    /// Windows: Allow is asking for admin; then how it went, when not well.
    firewall_busy: bool,
    firewall_allowed: Option<firewall::Allowed>,
}

/// What Remove asks about a Browser camera.
fn removing_a_camera(name: &str) -> String {
    tr("Remove \"{name}\"? This deletes its presets and camera settings on this computer, and its link stops working.").field("name", name)
}

/// The sources that are only there once someone adds them in Add a source: the Browser camera and Android through scrcpy.
fn by_hand(id: &str) -> bool {
    id == BROWSER_SOURCE || id == SCRCPY_SOURCE
}

impl Drop for AddPhone {
    fn drop(&mut self) {
        // Revoked here: a broadcast thread can hold on to the offer for as long as adb stalls
        if let Some(offer) = &self.offer {
            offer.revoke();
        }
    }
}

/// A phone saved under a new id that may be an earlier one again, waiting for the person to say.
struct SamePhone {
    new: String,
    old: String,
    issue: Issue,
}

/// What a row of Add a source's first screen starts its id with when it is a system.
const SYSTEM: &str = "system:";

/// The plugin that streams from other programs on this computer. Add a source has a row for them while it's off too, which switches it on.
const PROGRAMS: &str = "spout";

/// What people have to stream from, as Add a source's first screen asks it. Which kinds belong to one is the kind's to say
/// (SourceKindOffer::systems).
struct System {
    id: &'static str,
    title: String,
    sub: String,
    icon: &'static str,
}

fn systems() -> [System; 5] {
    [System { id: "android", title: "Android".into(), sub: tr("Phone or tablet"), icon: "phone" },
     System { id: "ios", title: tr("iPhone and iPad"), sub: tr("With a free app or the browser"), icon: "phone" },
     System { id: "browser", title: tr("Browser camera"), sub: tr("Anything with a browser"), icon: "wifi" },
     System { id: "network", title: tr("Network stream"), sub: String::new(), icon: "stream" },
     System { id: "program", title: tr("Another program"), icon: "monitor",
              sub: tr(if cfg!(target_os = "linux") { n_("Through PipeWire on this computer") } else { n_("Through Spout on this computer") }) }]
}

/// Work on threads of its own, with how many still run.
#[derive(Clone, Default)]
struct Work(Arc<AtomicUsize>);

/// Counts one off however its thread ends.
struct Ended(Work);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Work {
    fn start(&self, work: impl FnOnce() + Send + 'static) {
        self.0.fetch_add(1, Ordering::SeqCst);
        let ended = Ended(self.clone());
        std::thread::spawn(move || {
            let _ended = ended;
            work();
        });
    }
}

pub struct ConnectionPlugin {
    link: Arc<dyn Link>,
    shared: Arc<Shared>,
    poster: Option<Arc<dyn Poster>>,
    work: Work,
    /// The StreamSources other plugins offer (Browser camera), after the phones in the picker.
    sources: Vec<SourceName>,
    /// Browsers with settings of their own, for Your phones.
    remembered: Vec<RememberedSource>,
    /// Whose per-phone settings the panels hold.
    active_key: Option<String>,
    /// The "No source yet" banner, while it may still be up.
    no_phone_issue: Option<Issue>,
    /// The "Can't connect" banner and the phone it is about, while it may still be up.
    unreachable_issue: Option<(String, Issue)>,
    /// The check behind the last "Can't connect to the phone", for its buttons.
    start_problem: Option<Resolution>,
    /// That phone just didn't answer, which is all it takes to be over once it says it's there.
    only_away: bool,
    desktop_version: String,
    version_notice: Option<(String, Issue)>,
    updating_phone: bool,
    /// (kind, text) from the last phone update.
    update_note: Option<(String, String)>,
    add: Option<AddPhone>,
    /// Add a source is open, whose list of kinds it's on or came through ("" for the first screen) and which kind's step it is on ("" for a list).
    add_open: bool,
    add_system: String,
    /// The plugin for other programs is off, so their row switches it on.
    programs_off: bool,
    add_kind: String,
    /// Add a source is Change address on this source, with the address its field starts with.
    editing: Option<String>,
    edit_text: String,
    /// What was found on the network, and how each source that isn't a phone says it is doing.
    found: Vec<FoundSource>,
    /// Kinds of source other plugins offer in Add a source, by id, and why the address on the open one's step wasn't taken.
    kinds: BTreeMap<String, SourceKindOffer>,
    /// What each kind found plugged in, with its note about the cable.
    plugged: BTreeMap<String, (Vec<FoundSource>, String)>,
    step_error: String,
    /// What the open step is busy with ("Pairing…"), "" when it isn't.
    step_busy: String,
    /// The choice picked on the open step, as its place among the kind's.
    step_choice: usize,
    statuses: HashMap<String, (String, String, String)>,
    /// How each stream is doing (StreamStates).
    streams: Vec<StreamState>,
    same_phone: Option<SamePhone>,
    /// Sources to remove once they have stopped streaming.
    removing: Vec<String>,
    /// What the picker lists, in its order: the added sources, then the hardware, with each one's group.
    picker_ids: Vec<String>,
    picker_names: Vec<String>,
    picker_icons: Vec<String>,
    picker_groups: Vec<u8>,
    // The Sources tab's props as last sent, so a window opened later starts with them
    sources_props: Value,
    /// Its list is open, and what changed under it waits for it to close.
    picker_open: bool,
    picker_stale: bool,
    /// What phone.pick's Pick offered when the actions were last listed, which changes as phones and sources come and go.
    action_options: Vec<(String, String)>,
    /// set_config has no host: the card catches up on the next hook.
    stale: bool,
    adb_available: bool,
    apk_bundled: bool,
    /// Kept across closing Add a source, so a download under way isn't started twice.
    downloader: adb_download::AdbDownloader,
    /// The virtual camera, for the check at Start. None: no check.
    outputs: Option<Arc<dyn Outputs>>,
    /// What the Start waiting for the virtual camera's setup starts again.
    vcam_source: Option<String>,
    /// The file dialog asking for an adb the person has already.
    adb_asked: Option<RequestId>,
    /// Phones announcing themselves on the network that aren't paired here, or no longer know this computer.
    found_phones: Vec<FoundPhone>,
    forgot: Forgot,
    /// Add on a found phone: where it stands, and the request the phone took (with the try it belongs to).
    net_flow: Option<net_pair::Flow>,
    /// The request the step closed on last: the phone may have accepted it just before.
    net_closed: Option<net_pair::Flow>,
    /// Each try's request on the phone, so a late one can still be taken back with its own handle.
    net_asked: Arc<std::sync::Mutex<HashMap<u64, Arc<dyn NetworkPairing>>>>,
    net_tries: u64,
    usb_auto: UsbAuto,
    /// The address each phone's stream was last asked to move to, the looks left out until the next try there and how many after that one.
    moved_tries: HashMap<String, (RouteSpec, u32, u32)>,
    /// Linux: the cable step while it's open, a look at the cable under way for it and one for the remembered phones.
    cable: Option<cable_pair::Flow>,
    cable_listing: bool,
    cable_looking: bool,
    /// The phone the "Use it over the cable?" banner is about, while it's up.
    cable_question: Option<(CablePhone, Issue)>,
    /// A phone that paired over the cable, and which cable, until it's saved.
    cable_paired: Option<(String, String)>,
    /// The cable step closed on last, as net_closed.
    cable_closed: Option<cable_pair::Flow>,
    /// The setup checklist shows, and what it was last told: it has the code, the phones found nearby and a firewall in the way.
    guide: bool,
    guide_told: Value,
    /// What the firewall check reads and runs.
    firewall_sys: Arc<dyn firewall::System + Send + Sync>,
}

/// In a dev profile with TELESCOPE_TEST_OFFER set, Add a source writes its QR code's content to that file for a test to read.
fn test_offer_file() -> Option<std::path::PathBuf> {
    telescope_core::config::dev_profile()?;
    std::env::var_os("TELESCOPE_TEST_OFFER").filter(|v| !v.is_empty()).map(std::path::PathBuf::from)
}

impl ConnectionPlugin {
    pub fn new(link: Arc<dyn Link>, shared: Arc<Shared>) -> ConnectionPlugin {
        ConnectionPlugin {
            link, shared, poster: None, work: Work::default(), sources: Vec::new(), remembered: Vec::new(), active_key: None, no_phone_issue: None, unreachable_issue: None, start_problem: None, only_away: false,
            updating_phone: false, update_note: None, add: None, add_open: false, programs_off: false, add_system: String::new(), add_kind: String::new(), editing: None, edit_text: String::new(), found: Vec::new(), kinds: BTreeMap::new(), plugged: BTreeMap::new(), step_error: String::new(), step_busy: String::new(), step_choice: 0, statuses: HashMap::new(), streams: Vec::new(), same_phone: None, removing: Vec::new(),
            picker_ids: Vec::new(), picker_names: Vec::new(), picker_icons: Vec::new(), picker_groups: Vec::new(), sources_props: Value::Null,
            picker_open: false, picker_stale: false, action_options: Vec::new(), stale: true, adb_available: false, apk_bundled: false, downloader: adb_download::AdbDownloader::system(),
            outputs: None, vcam_source: None, adb_asked: None, desktop_version: String::new(), version_notice: None,
            found_phones: Vec::new(), forgot: Forgot::default(), net_flow: None, net_closed: None, net_asked: Arc::default(), net_tries: 0, usb_auto: UsbAuto::default(), moved_tries: HashMap::new(),
            cable: None, cable_listing: false, cable_looking: false, cable_question: None, cable_paired: None, cable_closed: None,
            guide: false, guide_told: Value::Null,
            firewall_sys: if cfg!(test) { Arc::new(firewall::Nothing) } else { Arc::new(firewall::Real) },
        }
    }

    /// With another firewall to check (tests and scenes).
    pub fn with_firewall(mut self, sys: Arc<dyn firewall::System + Send + Sync>) -> ConnectionPlugin {
        self.firewall_sys = sys;
        self
    }

    /// With the virtual camera to check at Start.
    pub fn with_outputs(mut self, outputs: Arc<dyn Outputs>) -> ConnectionPlugin {
        self.outputs = Some(outputs);
        self
    }

    pub fn with_desktop_version(mut self, version: &str) -> ConnectionPlugin {
        self.desktop_version = version.to_string();
        self
    }

    /// With another way to get adb (tests).
    pub fn with_downloader(mut self, downloader: adb_download::AdbDownloader) -> ConnectionPlugin {
        self.downloader = downloader;
        self
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.shared.conn()
    }

    fn now(&self) -> f64 {
        self.shared.now()
    }

    fn source_name(&self, sid: Option<&str>) -> Option<String> {
        self.sources.iter().find(|s| Some(s.id.as_str()) == sid).map(|s| s.name.clone())
    }

    /// The kind that offers this source, with the line under its name.
    fn offered(&self, id: &str) -> Option<(&SourceKindOffer, &str)> {
        self.kinds.values().find_map(|k| k.sources.iter().find(|s| s.id == id).map(|s| (k, s.sub.as_str())))
    }

    /// What's been found, on the Sources tab and on an open kind's step.
    fn show_found(&mut self, host: &mut dyn Host) {
        self.refresh_sources(host);
        if self.add_open {
            self.render_add(host, true);
        }
    }

    /// Runs work on a thread of its own and posts what it returns under token.
    fn spawn(&self, token: &'static str, work: impl FnOnce() -> Value + Send + 'static) {
        let poster = self.poster.clone();
        self.work.start(move || {
            let data = work();
            if let Some(poster) = poster {
                poster.post(token, data);
            }
        });
    }

    // ── Drawing ───────────────────────────────────────────────────────────

    fn catch_up(&mut self, host: &mut dyn Host) {
        if self.stale {
            self.stale = false;
            let udp = !self.conn().udp_off;
            host.set_ui_props("udp", &json!({"udp": udp}));
            self.refresh_picker(host);
            self.render(host);
            self.announce_source(host);
            self.check_status(host);
        }
    }

    /// Why a stream gives no picture, as the card's status line shows a problem.
    fn trouble(&self, id: &str) -> Option<(String, String, String)> {
        self.streams.iter().find(|s| s.source_id == id && !s.text.is_empty()).map(|s| (s.kind.clone(), s.word.clone(), s.text.clone()))
    }

    /// The word on a streaming source's row, and its colour.
    fn row_status(&self, id: &str) -> (String, &'static str) {
        if let Some((_, text, _)) = self.statuses.get(id) {
            return (text.clone(), "warn");
        }
        match self.streams.iter().find(|s| s.source_id == id) {
            Some(state) if state.kind == "ok" => (tr_ctx("status", "Streaming"), "ok"),
            Some(state) => (state.word.clone(), if state.kind == "warn" { "warn" } else { "dim" }),
            None => (tr("Starting"), "dim"),
        }
    }

    fn render(&mut self, host: &mut dyn Host) {
        self.sync_presence();
        let props = {
            let c = self.conn();
            card_props(&c, &CardCtx {
                source: self.source_name(c.selected_id.as_deref()),
                status: c.selected_id.as_ref().and_then(|id| self.statuses.get(id).cloned().or_else(|| self.trouble(id))),
                hint: c.selected_id.as_deref().and_then(|id| self.offered(id)).map(|(k, _)| k.card_hint.clone()).unwrap_or_default(),
                update_note: self.update_note.clone(),
                updating_phone: self.updating_phone,
                apk_bundled: self.apk_bundled,
                adb_available: self.adb_available,
            })
        };
        host.set_ui_props("card", &props);
        let notice = {
            let c = self.conn();
            c.selected_phone().zip(c.resolution.as_ref()).and_then(|(phone, res)| {
                // An unreachable phone still tells its version over presence: an app from before the port move can't be reached on the new one
                if !matches!(res.status, PhoneStatus::Ready | PhoneStatus::Unreachable) { return None; }
                let difference = compare(&res.phone_version, &self.desktop_version)?;
                let text = match difference {
                    Difference::PhoneOlder => tr("The Telescope app on {phone} is older than this one. Update it on the phone."),
                    Difference::DesktopOlder => tr("The Telescope app on {phone} is newer than this one. Update Telescope on this computer."),
                    Difference::Different => tr("Telescope on {phone} and this computer have different app versions."),
                }.field("phone", &phone.name);
                Some((phone.id.clone(), Issue {
                    title: tr("Different app versions"), text, kind: "info".into(), actions: vec![],
                    details: String::new(), tell_dismiss: false,
                }))
            })
        };
        if notice != self.version_notice {
            if let Some((_, issue)) = &notice {
                host.show_issue("app_version", issue.clone(), Until::Connected);
            } else {
                host.clear_issue(Some("app_version"), None);
            }
            self.version_notice = notice;
        }
    }

    /// What the picker lists now: (id, name, icon, group). Group 0 is what was added (phones, the Browser camera and browsers that streamed),
    /// group 1 the hardware plugged in. What the eye hid stays out, unless it is the picked one.
    fn picker_entries(&self) -> Vec<(String, String, String, u8)> {
        let c = self.conn();
        let keep = |id: &str| !c.is_hidden(id) || c.selected_id.as_deref() == Some(id);
        let named = |id: &str, name: &str| c.source_names.get(id).cloned().unwrap_or_else(|| name.to_string());
        let mut out: Vec<(String, String, String, u8)> = c.phones.iter().filter(|p| keep(&p.id)).map(|p| (p.id.clone(), p.name.clone(), "phone".to_string(), 0)).collect();
        for want_added in [true, false] {
            for s in &self.sources {
                let offered = self.offered(&s.id);
                let listed = c.added_sources.iter().any(|a| a == &s.id);
                let added = offered.is_some() || s.about.added || listed;
                // What's added by hand goes when it's taken off the list, unless it's the picked one; the browsers that connect stay
                if added != want_added || !keep(&s.id) || (by_hand(&s.id) && !listed && c.selected_id.as_deref() != Some(s.id.as_str())) {
                    continue;
                }
                let icon = offered.map_or(&s.about.icon, |(kind, _)| &kind.icon);
                out.push((s.id.clone(), named(&s.id, &s.name), icon.clone(), if added { 0 } else { 1 }));
            }
        }
        out
    }

    fn refresh_picker(&mut self, host: &mut dyn Host) {
        let entries = self.picker_entries();
        let (count, selected) = {
            let c = self.conn();
            (c.phones.len() as u32, c.selected_id.clone())
        };
        if self.picker_open {
            // The open list keeps its rows where they are: what went away greys out, what arrived is added at the end
            for (id, name, icon, group) in &entries {
                match self.picker_ids.iter().position(|p| p == id) {
                    Some(i) => self.picker_names[i] = name.clone(),
                    None => {
                        self.picker_ids.push(id.clone());
                        self.picker_names.push(name.clone());
                        self.picker_icons.push(icon.clone());
                        self.picker_groups.push(*group);
                    }
                }
            }
            let gone: Vec<bool> = self.picker_ids.iter().map(|id| !entries.iter().any(|e| &e.0 == id)).chain([false]).collect();
            self.picker_stale = true;
            let props = self.picker_props(selected.as_deref(), gone);
            host.set_ui_props("header", &props);
        } else {
            self.picker_ids = entries.iter().map(|e| e.0.clone()).collect();
            self.picker_names = entries.iter().map(|e| e.1.clone()).collect();
            self.picker_icons = entries.iter().map(|e| e.2.clone()).collect();
            self.picker_groups = entries.iter().map(|e| e.3).collect();
            let props = self.picker_props(selected.as_deref(), Vec::new());
            host.set_ui_props("header", &props);
        }
        host.emit(Event::PhonesChanged { count });
        self.refresh_sources(host);
        // Shortcuts, --action and MCP check a Pick against the options the actions were listed with
        let options = self.pick_options();
        if options != self.action_options {
            self.action_options = options;
            host.refresh_actions();
        }
    }

    /// The picker's props from its rows: the list ends with "Add a source", set apart by a gap like each group after the first.
    fn picker_props(&self, selected: Option<&str>, gone: Vec<bool>) -> Value {
        let mut names = self.picker_names.clone();
        let mut icons = self.picker_icons.clone();
        let mut gaps: Vec<bool> = (0..names.len()).map(|i| i > 0 && self.picker_groups[i] != self.picker_groups[i - 1]).collect();
        let actions_from = names.len();
        names.push(tr("Add a source"));
        icons.push("plus".into());
        gaps.push(actions_from > 0);
        let at = selected.and_then(|id| self.picker_ids.iter().position(|i| i == id));
        let (systems, colours): (Vec<String>, Vec<String>) = self.picker_ids.iter().map(|id| self.colours_of(&self.conn(), id)).unzip();
        json!({"names": names, "icons": icons, "systems": systems, "colours": colours, "gaps": gaps, "actions-from": actions_from, "gone": gone,
               "current": at.map_or(-1, |i| i as i64), "current-icon": at.map_or("phone", |i| self.picker_icons[i].as_str())})
    }

    /// What gives a listed source's icon its colour: what it comes from (SourceAbout::system) and the colour a person picked, "" for none.
    fn colours_of(&self, c: &Connection, id: &str) -> (String, String) {
        let system = match self.sources.iter().find(|s| s.id == id) {
            Some(source) => source.about.system.as_str(),
            None if self.remembered.iter().any(|r| r.id == id) => "browser",
            None if is_phone_id(id) || id.starts_with("usb:") => "android", // paired, or plugged in
            None => "", // unplugged, or not offered yet
        };
        (system.into(), c.source_colours.get(id).cloned().unwrap_or_default())
    }

    /// Phones with Telescope open on this network, as rows of Found on your network.
    fn found_phone_rows(&self) -> Vec<Value> {
        self.found_phones.iter().map(|f| {
            json!({"id": format!("{FOUND_PHONE}{}", f.id), "name": f.name, "sub": tr("Phone with Telescope · {ip}").field("ip", &f.address),
                   "icon": "phone", "system": "android", "add-label": tr("Add {name}").field("name", &f.name)})
        }).collect()
    }

    /// One row of Found on your network, in the Sources tab and on a kind's step.
    fn found_row(&self, f: &FoundSource) -> Value {
        let sub = if f.address.is_empty() { f.kind.clone() } else { format!("{} · {}", f.kind, f.address) };
        // A kind that adds things from one system says what it found
        let system = match self.kinds.values().find(|k| of_kind(&f.id, &k.id)).map(|k| k.systems.as_slice()) {
            Some([system]) => system.as_str(),
            _ => "",
        };
        json!({"id": f.id, "name": f.name, "sub": sub, "icon": if f.icon.is_empty() { "phone" } else { f.icon.as_str() }, "system": system,
               "add-label": tr("Add {name}").field("name", &f.name)})
    }

    /// The Sources tab: what was found, the added sources and the hardware, each row with how it is doing.
    fn refresh_sources(&mut self, host: &mut dyn Host) {
        let found: Vec<Value> = self.found_phone_rows().into_iter().chain(self.found.iter().map(|f| self.found_row(f))).collect();
        let (mut yours, mut plugged, computer) = {
            let c = self.conn();
            let streaming = |id: &str| host.is_streaming_from(Some(id));
            let mut yours = Vec::new();
            for phone in &c.phones {
                let ip = phone.active_ip.clone().or_else(|| phone.ips.first().cloned()).unwrap_or_default();
                let sub = if ip.is_empty() { tr("Phone with Telescope") } else { tr("Phone with Telescope · {ip}").field("ip", &ip) };
                let (status, kind) = if streaming(&phone.id) {
                    self.row_status(&phone.id)
                } else {
                    match c.resolution.as_ref().filter(|_| c.selected_id.as_deref() == Some(phone.id.as_str())).map(|r| r.status) {
                        Some(PhoneStatus::Ready) => (tr("Ready"), ""),
                        Some(PhoneStatus::Unreachable) => (tr("Offline"), "dim"),
                        _ => (String::new(), ""),
                    }
                };
                yours.push(source_row(&phone.id, &phone.name, &sub, "phone", (&status, kind), true, true, c.is_hidden(&phone.id),
                    tr("Remove \"{name}\"? This deletes its camera settings on this computer and unpairs it on the phone too if Telescope can reach it.").field("name", &phone.name),
                    tr("Remove source")));
            }
            let mut plugged = Vec::new();
            for s in &self.sources {
                let name = c.source_names.get(&s.id).cloned().unwrap_or_else(|| s.name.clone());
                let live = streaming(&s.id);
                let listed = c.added_sources.iter().any(|a| a == &s.id);
                let about = &s.about;
                let status = if live { self.row_status(&s.id) } else { (String::new(), "") };
                if let Some((kind, sub)) = self.offered(&s.id) {
                    let status = if live { status } else { (tr("Ready"), "") };
                    let ask = if kind.id == BROWSER_SOURCE { removing_a_camera(&name) } else {
                        tr("Remove \"{name}\" from your sources?").field("name", &name)
                    };
                    let mut row = source_row(&s.id, &name, sub, &kind.icon, (&status.0, status.1), true, true, c.is_hidden(&s.id), ask, tr("Remove source"));
                    row["address-editable"] = json!(kind.addressable.contains(&s.id));
                    yours.push(row);
                } else if about.added || listed {
                    if !listed {
                        continue; // the Browser camera taken off the list, or a browser that streamed (which has its own line below)
                    }
                    let status = if live { status } else { (tr("Ready"), "") };
                    let ask = if s.id == BROWSER_SOURCE { removing_a_camera(&name) } else {
                        tr("Remove \"{name}\" from your sources?").field("name", &name)
                    };
                    yours.push(source_row(&s.id, &name, &about.description, &about.icon, (&status.0, status.1), true, true, c.is_hidden(&s.id), ask, tr("Remove source")));
                } else {
                    plugged.push(source_row(&s.id, &name, &about.description, &about.icon, (&status.0, status.1), true, false, c.is_hidden(&s.id), String::new(), String::new()));
                }
            }
            for (serial, name, row) in &self.usb_auto.rows {
                let sub = match row {
                    UsbRow::Unauthorized => tr("Allow USB debugging on the phone"),
                    UsbRow::Closed => tr("Open Telescope on the phone to add it"),
                    UsbRow::Outdated => tr("Update Telescope on the phone to add it"),
                    UsbRow::Newer => tr("Update Telescope on this computer to add it"),
                    UsbRow::Pairing => tr("Adding…"),
                    UsbRow::Removed => tr("Plug it in again to add it"),
                    UsbRow::Ask => tr("Pair it again with Add a source"),
                };
                let mut row = source_row(&format!("usb:{serial}"), name, &sub, "phone", ("", ""), false, false, false, String::new(), String::new());
                row["hideable"] = json!(false);
                plugged.push(row);
            }
            for source in &self.remembered {
                let confirm = tr("Remove \"{name}\"? This deletes the settings it had on this computer. The browser can still connect with the code.")
                    .field("name", &source.name);
                let mut row = source_row(&source.id, &source.name, &source.detail, "wifi", ("", ""), false, true, false, confirm, tr("Remove browser"));
                row["hideable"] = json!(false);
                yours.push(row);
            }
            for row in yours.iter_mut().chain(&mut plugged) {
                let (system, colour) = self.colours_of(&c, row["id"].as_str().unwrap_or_default());
                row["system"] = json!(system);
                row["colour"] = json!(colour);
            }
            (yours, plugged, c.computer_name.clone())
        };
        // What the field in Rename source shows once it's emptied
        for row in yours.iter_mut().chain(&mut plugged) {
            let id = row["id"].as_str().unwrap_or_default();
            let c = self.conn();
            let own = c.phone(Some(id)).map(|p| c.own_name(p).to_string()).or_else(|| self.source_name(Some(id)));
            row["auto-name"] = json!(own.unwrap_or_default());
        }
        let props = json!({"found": found, "yours": yours, "plugged": plugged, "computer-name": computer});
        self.sources_props = props.clone();
        host.set_ui_props("sources", &props);
    }

    fn announce_source(&mut self, host: &mut dyn Host) {
        let selected = self.conn().selected_id.clone();
        let source = selected.filter(|s| self.source_name(Some(s)).is_some()).unwrap_or_default();
        host.emit(Event::SourceSelected { source_id: source });
    }

    fn sync_presence(&self) {
        let (id, phones) = {
            let c = self.conn();
            (c.computer_id.clone(), c.phones.clone())
        };
        self.link.configure_presence(&id, &self.desktop_version, &phones);
    }

    fn presence_tick(&mut self, host: &mut dyn Host) {
        use telescope_core::link::PresenceUpdate;
        let mut check = false;
        let selected = self.conn().selected_id.clone();
        for update in self.link.presence_updates() {
            match update {
                PresenceUpdate::Probe { phone_id } => {
                    check |= selected.as_deref() == Some(&phone_id) && self.link.presence_generation(&phone_id).is_some();
                }
                PresenceUpdate::Reachable { phone_id, .. } => {
                    let picked = selected.as_deref() == Some(&phone_id);
                    check |= picked;
                    // The picked one is asked how it is first; nothing else asks another one
                    if !picked && self.only_away {
                        self.clear_unreachable(host, &phone_id);
                    }
                    host.clear_issue(Some("presence"), None);
                }
                PresenceUpdate::Restored => host.clear_issue(Some("presence"), None),
                PresenceUpdate::Degraded(why) => {
                    log::warn!("{why}");
                    host.show_issue("presence", Issue { title: tr("Phones may take longer to show up"),
                        text: tr("Telescope can't hear phones announce themselves on your network. If a phone doesn't show up, restart Telescope."), kind: "warn".into(),
                        details: String::new(), actions: vec![], tell_dismiss: false }, Until::Connected);
                }
            }
        }
        if check { self.check_status(host); }
    }

    // ── Checks ────────────────────────────────────────────────────────────

    fn run_check(&self, check: Option<Check>) {
        let Some(check) = check else { return };
        let link = self.link.clone();
        self.spawn(P_RESOLVED, move || {
            let res = link.check(&check.phone, check.preference);
            json!({"check_id": check.check_id, "phone_id": check.phone.id, "resolution": res})
        });
    }

    fn check_status(&mut self, host: &mut dyn Host) {
        let now = self.now();
        let check = self.conn().check_status(now);
        if check.is_none() && self.conn().selected_phone().is_none() {
            self.render(host);
        }
        self.run_check(check);
    }

    fn on_resolved(&mut self, host: &mut dyn Host, data: &Value) {
        let (Some(check_id), Some(phone_id), Ok(res)) = (data["check_id"].as_u64(), data["phone_id"].as_str(),
                                                         serde_json::from_value::<Resolution>(data["resolution"].clone())) else { return };
        let current = {
            let c = self.conn();
            check_id == c.check_id && Some(phone_id) == c.selected_id.as_deref()
        };
        if current {
            self.drop_stale_update_note(&res);
        }
        if current && res.status == PhoneStatus::Ready {
            self.clear_unreachable(host, phone_id);
        }
        let (save, ready) = self.conn().on_resolved(check_id, phone_id, res);
        if save {
            host.schedule_save();
        }
        self.render(host);
        if let Some((phone_id, ready)) = ready {
            host.emit(Event::PhoneReady { phone_id, ready });
        }
    }

    /// The phone moved on from the update: its note is stale.
    fn drop_stale_update_note(&mut self, res: &Resolution) {
        if !matches!(res.status, PhoneStatus::PhoneOutdated | PhoneStatus::Unreachable) {
            self.update_note = None;
        }
    }

    // ── Connect via ───────────────────────────────────────────────────────

    fn set_route_preference(&mut self, host: &mut dyn Host, preference: RoutePreference) {
        let now = self.now();
        let selected = self.conn().selected_id.clone();
        let streaming_from = selected.is_some() && host.is_streaming_from(selected.as_deref());
        let change = self.conn().set_route_preference(preference, streaming_from, now);
        match change {
            RouteChange::Nothing => {}
            RouteChange::Cancelled => self.render(host),
            RouteChange::Probe { probe_id, phone, preference } => {
                self.render(host);
                let link = self.link.clone();
                self.spawn(P_PROBED, move || {
                    let res = link.check(&phone, preference);
                    json!({"probe_id": probe_id, "pid": phone.id, "preference": preference.as_str(), "resolution": res})
                });
            }
            RouteChange::Use(use_route) => self.use_route(host, use_route),
        }
    }

    fn use_route(&mut self, host: &mut dyn Host, use_route: UseRoute) {
        host.clear_issue(Some("route"), None);
        host.schedule_save();
        self.render(host);
        match use_route {
            UseRoute::Reconnect => host.reconnect_stream(),
            UseRoute::Check(check) => self.run_check(check),
        }
    }

    fn on_probed(&mut self, host: &mut dyn Host, data: &Value) {
        let (Some(probe_id), Some(pid), Some(preference), Ok(res)) = (data["probe_id"].as_u64(), data["pid"].as_str(),
            data["preference"].as_str().and_then(RoutePreference::parse), serde_json::from_value::<Resolution>(data["resolution"].clone())) else { return };
        let now = self.now();
        let streaming_from = host.is_streaming_from(Some(pid));
        let outcome = self.conn().on_route_probed(probe_id, pid, preference, &res, streaming_from, now);
        match outcome {
            ProbeOutcome::Stale => {}
            ProbeOutcome::Use(use_route) => self.use_route(host, use_route),
            ProbeOutcome::Refuse { title, text, preference } => {
                self.render(host);
                let again = IssueAction { label: tr("Try again"), does: IssueDoes::Plugin { id: format!("route:{}", preference.as_str()) } };
                host.show_issue("route", Issue { title, text, actions: vec![again], kind: "warn".into(), details: String::new(), tell_dismiss: false }, Until::Connected);
            }
        }
    }

    // ── Start problems ────────────────────────────────────────────────────

    fn show_start_problem(&mut self, host: &mut dyn Host, problem: StartProblem) {
        match problem {
            StartProblem::NoPhone => {
                let issue = Issue {
                    title: tr("No source yet"), text: tr("Add a phone to stream from."),
                    actions: vec![IssueAction { label: tr("Add a source"), does: IssueDoes::Plugin { id: "add_phone".into() } }],
                    kind: "warn".into(), details: String::new(), tell_dismiss: false,
                };
                self.no_phone_issue = Some(issue.clone());
                host.show_issue("start", issue, Until::Connected);
            }
            StartProblem::Unreachable { source_id, resolution } => {
                let (name, preference) = {
                    let c = self.conn();
                    (c.phone(Some(&source_id)).map(|p| p.name.clone()), c.route_pref)
                };
                let Some(name) = name else { return };
                let actions = fix_actions(&resolution, preference, self.apk_bundled, self.adb_available).into_iter()
                    .map(|fix| IssueAction { label: fix.label(), does: fix_does(fix, &source_id) }).collect();
                let issue = Issue {
                    title: tr("Can't connect to the phone"), text: problem_text(&resolution, &name, self.adb_available),
                    actions, kind: "err".into(), details: String::new(), tell_dismiss: false,
                };
                self.unreachable_issue = Some((source_id.clone(), issue.clone()));
                self.only_away = resolution.status == PhoneStatus::Unreachable && !resolution.other_app && !resolution.other_telescope;
                self.start_problem = Some(resolution);
                host.show_issue("start", issue, Until::CameraConnects(source_id));
            }
            StartProblem::Forward { source_id } => {
                let name = self.conn().phone(Some(&source_id)).map(|p| p.name.clone()).unwrap_or_else(|| tr("Phone"));
                host.show_issue("start", Issue {
                    title: tr("Can't reach {phone}").field("phone", &name),
                    text: tr("adb couldn't open a connection to the phone. Unplug it, plug it back in and try again."),
                    actions: vec![IssueAction { label: tr("Try again"), does: IssueDoes::StartAgain { source_id: Some(source_id.clone()), before: None } }],
                    kind: "err".into(), details: String::new(), tell_dismiss: false,
                }, Until::CameraConnects(source_id));
            }
        }
    }

    /// The phone answers or was paired again: a banner saying it can't be reached is out of date.
    fn clear_unreachable(&mut self, host: &mut dyn Host, phone_id: &str) {
        if self.unreachable_issue.as_ref().is_some_and(|(id, _)| id == phone_id) {
            if let Some((_, issue)) = self.unreachable_issue.take() {
                host.clear_issue(Some("start"), Some(&issue));
            }
        }
    }

    // ── The virtual camera at Start ───────────────────────────────────────

    /// The person answered the question about the password prompt; persist: at every startup too.
    fn answer_vcam(&mut self, host: &mut dyn Host, ok: bool, persist: bool) {
        host.set_ui_props("card", &json!({"vcam-open": false}));
        let Some(outputs) = self.outputs.clone().filter(|_| ok) else { return };
        let extras = host.wants_extra_cameras(); // one password for all of them
        self.spawn(P_VCAM, move || json!(outputs.set_up(SetupAction::Load { persist, extras }, &|_| {})));
    }

    fn on_vcam(&mut self, host: &mut dyn Host, data: &Value) {
        let Ok(result) = serde_json::from_value::<SetupResult>(data.clone()) else { return };
        if result.ok {
            host.start_again(self.vcam_source.as_deref());
        } else if let Some(command) = result.command {
            host.show_issue("start", Issue {
                title: tr("Set up the virtual camera"), text: result.message, actions: vec![copy_action(&command)],
                kind: "warn".into(), details: command, tell_dismiss: false,
            }, Until::Connected);
        } else if result.message != SETUP_CANCELLED {
            let mut actions = vec![IssueAction { label: tr("Try again"), does: IssueDoes::StartAgain { source_id: self.vcam_source.clone(), before: None } }];
            // Linux's page covers the missing package, Secure Boot and other apps holding the camera
            if !crate::platform::windows() {
                actions.push(IssueAction { label: tr("How to fix it"), does: IssueDoes::OpenUrl { url: site_page("troubleshooting/virtual-camera-wont-load/") } });
            }
            host.show_issue("start", Issue {
                title: tr("Couldn't set up the virtual camera"), text: result.message, actions,
                kind: "err".into(), details: String::new(), tell_dismiss: false,
            }, Until::Connected);
        }
    }

    // ── App versions ──────────────────────────────────────────────────────

    /// res: the check whose button this is, of the picked phone on the card and of the phone a banner names.
    fn update_action(&mut self, host: &mut dyn Host, res: Option<Resolution>) {
        let Some(res) = res else { return };
        if res.status == PhoneStatus::DesktopOutdated {
            host.emit(Event::UpdateRequested);
            return;
        }
        if self.updating_phone {
            return; // the Start banner offers this too, while the card's own install is still running
        }
        let (Some(RouteSpec::Usb { serial }), Some(apk)) = (res.route.clone(), self.link.bundled_apk()) else { return };
        if res.status != PhoneStatus::PhoneOutdated {
            return;
        }
        self.updating_phone = true;
        self.update_note = None;
        self.render(host);
        let link = self.link.clone();
        self.spawn(P_UPDATED, move || {
            // Always report back, or the card stays on "Updating…" for good
            let installed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| link.install_app(&serial, &apk)));
            match installed {
                Ok(Ok(())) => json!({"ok": true}),
                Ok(Err(detail)) => json!({"ok": false, "detail": detail}),
                Err(panic) => {
                    let error = panic.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| panic.downcast_ref::<String>().cloned());
                    log::error!("Phone app install failed: {error:?}");
                    json!({"ok": false, "detail": tr("Couldn't update the phone app: {error}").field("error", error.unwrap_or_default())})
                }
            }
        });
    }

    // ── Plugged in while streaming over Wi-Fi ─────────────────────────────

    fn watch_usb(&mut self, host: &mut dyn Host) {
        let (active, watch) = {
            let mut c = self.conn();
            let active = c.usb_watch_active && c.streaming;
            (active, if active { c.watch_usb() } else { None })
        };
        if !active {
            return;
        }
        host.schedule(USB_WATCH.as_millis() as u64, T_USB_WATCH);
        let Some((watch_id, phone)) = watch else { return };
        let link = self.link.clone();
        self.spawn(P_USB, move || {
            let res = link.check(&phone, RoutePreference::Usb);
            let route = (res.status == PhoneStatus::Ready).then_some(res.route).flatten();
            json!({"watch_id": watch_id, "phone_id": phone.id, "route": route})
        });
    }

    fn on_usb_available(&mut self, host: &mut dyn Host, data: &Value) {
        let (Some(watch_id), Some(phone_id)) = (data["watch_id"].as_u64(), data["phone_id"].as_str()) else { return };
        let route: Option<RouteSpec> = serde_json::from_value(data["route"].clone()).unwrap_or(None);
        let now = self.now();
        let outcome = self.conn().on_usb_available(watch_id, route, now);
        match outcome {
            UsbWatch::Ignore => {}
            UsbWatch::HideButton => self.render(host),
            UsbWatch::HandOver(route) => {
                // adb opens the forward here, not on the UI thread, which would freeze the window while it answers
                let RouteSpec::Usb { serial } = &route else { return self.hand_over(host, phone_id, &route, false) };
                let (shared, serial, phone_id) = (self.shared.clone(), serial.clone(), phone_id.to_string());
                self.spawn(P_USB_FORWARD, move || {
                    json!({"watch_id": watch_id, "phone_id": phone_id, "route": route, "held": shared.hold_stream_forward(&serial)})
                });
            }
        }
    }

    fn on_usb_forward(&mut self, host: &mut dyn Host, data: &Value) {
        let (Ok(route), Some(phone_id)) = (serde_json::from_value::<RouteSpec>(data["route"].clone()), data["phone_id"].as_str()) else { return };
        let held = data["held"].as_bool() == Some(true);
        let current = data["watch_id"].as_u64().is_some_and(|id| self.conn().usb_watch_current(id));
        if !current || self.conn().selected_id.as_deref() != Some(phone_id) {
            // Found for another stream, route choice or phone than now: a phone in front waits for its own check
            if let (true, RouteSpec::Usb { serial }) = (held, &route) {
                let (shared, serial) = (self.shared.clone(), serial.clone());
                self.work.start(move || shared.release_stream_forward(&serial));
            }
        } else if held {
            self.hand_over(host, phone_id, &route, true);
        } else {
            self.conn().switch_usb_visible = true;
            self.render(host);
        }
    }

    /// The video follows a phone to its new address by itself (udp.rs). Its controls and sound don't, so the stream is opened again there next to
    /// the running one, which takes them along.
    fn follow_moved(&mut self, host: &mut dyn Host) {
        let moved = {
            let c = self.conn();
            if !c.streaming || !c.transport_udp {
                return;
            }
            c.moved_streams(|address| crate::udp::moved(address).map(|ip| ip.to_string()))
        };
        host.schedule(MOVED_WATCH.as_millis() as u64, T_MOVED);
        self.moved_tries.retain(|id, _| moved.iter().any(|(phone_id, _)| phone_id == id));
        for (phone_id, route) in moved {
            let (tried, left, rest) = self.moved_tries.entry(phone_id.clone()).or_insert_with(|| (route.clone(), 0, 1));
            if *tried != route {
                (*tried, *left, *rest) = (route.clone(), 0, 1);
            }
            if *left > 0 {
                *left -= 1;
            } else if host.hand_over_stream(&route, Some(&phone_id)) { // refused while it's busy with another move: the next look tries again
                *left = *rest;
                *rest = (*rest * 2).min(MOVED_REST);
            }
        }
    }

    /// Hands the stream over to route; held: hold_stream_forward holds its forward, let go once prepare_route counted it.
    fn hand_over(&mut self, host: &mut dyn Host, phone_id: &str, route: &RouteSpec, held: bool) {
        let moving = host.hand_over_stream(route, Some(phone_id));
        // A forward that died after the worker opened it isn't a failed hand-over: the next USB check opens another
        let died = matches!(route, RouteSpec::Usb { serial } if held && !self.shared.stream_forward_works(serial));
        if let (true, RouteSpec::Usb { serial }) = (held, route) {
            // Removing the forward is adb too when the hand-over didn't take it
            let (shared, serial) = (self.shared.clone(), serial.clone());
            self.work.start(move || shared.release_stream_forward(&serial));
        }
        if !moving && !died {
            self.conn().switch_usb_visible = true;
            self.render(host);
        }
    }

    // ── Found on the network and plugged in ───────────────────────────────

    /// What announces itself on the network, and what is on a cable, as the Sources tab lists them.
    fn look(&mut self, host: &mut dyn Host) {
        let announced = self.link.found_phones();
        self.ask_saved_phones(&announced);
        let found: Vec<FoundPhone> = {
            let c = self.conn();
            announced.into_iter().filter(|f| c.phone(Some(&f.id)).is_none() || self.forgot.ids.contains(&f.id)).collect()
        };
        if found != self.found_phones {
            self.found_phones = found;
            self.refresh_sources(host);
            if self.add_open && self.add_kind == "phone" {
                self.render_add(host, true);
            }
        }
        let offers: Vec<Arc<dyn PairingOffer>> = self.usb_auto.offers.values().map(|o| o.offer.clone()).collect();
        for offer in offers {
            self.take_usb_paired(host, &offer);
        }
        self.sync_guide(host);
        self.look_at_cable();
        if self.usb_auto.looking || !self.adb_available {
            return;
        }
        self.usb_auto.looking = true;
        let link = self.link.clone();
        let saved: HashMap<String, PairedPhone> = self.conn().phones.iter().map(|p| (p.id.clone(), p.clone())).collect();
        let known = self.usb_auto.ids.clone();
        let stale = self.usb_auto.stale.clone();
        let due: HashSet<String> = known.keys()
            .filter(|serial| self.usb_auto.checked.get(*serial).is_none_or(|t| t.elapsed().as_secs_f64() >= STALE_CHECK_S))
            .cloned().collect();
        self.spawn(P_USB_LOOK, move || {
            let rows: Vec<Value> = link.usb_devices().into_iter().map(|d| {
                let mut gone = None;
                let up = d.state == "device";
                let mut hello = (up && !known.get(&d.serial).is_some_and(|id| saved.contains_key(id)))
                    .then(|| link.usb_hello(&d.serial)).flatten();
                // A saved phone may have forgotten this computer (removed on the phone only): it's asked now and then, and
                // again each look while it has, until it's paired again
                let id = hello.as_ref().map(|h| h.phone_id.clone()).or_else(|| known.get(&d.serial).cloned());
                if let (true, Some(phone)) = (up, id.as_ref().and_then(|id| saved.get(id))) {
                    if hello.is_some() || stale.contains(&d.serial) || due.contains(&d.serial) {
                        gone = Some(link.usb_unpaired(phone));
                        if gone == Some(true) && hello.is_none() {
                            hello = link.usb_hello(&d.serial);
                        }
                    }
                }
                json!({"serial": d.serial, "model": d.model, "state": d.state, "hello": hello, "forgotten": gone})
            }).collect();
            json!(rows)
        });
    }

    fn on_usb_look(&mut self, host: &mut dyn Host, data: &Value) {
        self.usb_auto.looking = false;
        let Some(looked) = data.as_array() else { return };
        let paired: HashSet<String> = self.conn().phones.iter().map(|p| p.id.clone()).collect();
        let present: HashSet<&str> = looked.iter().filter_map(|r| r["serial"].as_str()).collect();
        // Unplugged: forgotten, so plugging it in again pairs it again
        let auto = &mut self.usb_auto;
        auto.ids.retain(|serial, _| present.contains(serial.as_str()));
        auto.settled.retain(|serial| present.contains(serial.as_str()));
        auto.stale.retain(|serial| present.contains(serial.as_str()));
        auto.checked.retain(|serial, _| present.contains(serial.as_str()));
        auto.ignored.retain(|serial| present.contains(serial.as_str()));
        auto.last_offer.retain(|serial, _| present.contains(serial.as_str()));
        auto.hellos.retain(|serial, _| present.contains(serial.as_str()));
        let mut rows = Vec::new();
        let mut wanted = Vec::new();
        let mut linkable = false;
        for row in looked {
            let serial = row["serial"].as_str().unwrap_or_default().to_string();
            let hello: Option<UsbHello> = serde_json::from_value(row["hello"].clone()).ok();
            if let Some(hello) = &hello {
                auto.ids.insert(serial.clone(), hello.phone_id.clone());
                auto.hellos.insert(serial.clone(), hello.clone());
            }
            if let Some(forgotten) = row["forgotten"].as_bool() {
                auto.checked.insert(serial.clone(), Instant::now());
                // Saved here and removed on the phone: it stays removed until somebody pairs it
                if forgotten {
                    auto.stale.insert(serial.clone());
                } else {
                    auto.stale.remove(&serial);
                }
            }
            if auto.ids.get(&serial).is_some_and(|id| paired.contains(id)) && !auto.stale.contains(&serial) {
                linkable |= row["state"] == "device" && auto.hellos.get(&serial).is_some_and(|h| h.protocol == SESSION_PROTOCOL);
                auto.settled.insert(serial);
                continue; // under Your sources
            }
            let model = row["model"].as_str().unwrap_or_default();
            let name = hello.as_ref().map(|h| h.name.clone()).filter(|n| !n.is_empty())
                .unwrap_or_else(|| if model.is_empty() { serial.clone() } else { model.replace('_', " ") });
            let shows = match row["state"].as_str().unwrap_or_default() {
                "unauthorized" => UsbRow::Unauthorized,
                "device" if auto.stale.contains(&serial) => UsbRow::Ask,
                "device" if auto.settled.contains(&serial) => UsbRow::Removed,
                "device" if hello.as_ref().is_some_and(|h| h.protocol < SESSION_PROTOCOL) => UsbRow::Outdated,
                "device" if hello.as_ref().is_some_and(|h| h.protocol > SESSION_PROTOCOL) => UsbRow::Newer,
                // The cable step has this one
                "device" if self.cable.as_ref().and_then(|c| c.busy_with()) == Some(serial.as_str()) => continue,
                "device" if hello.as_ref().is_some_and(|h| h.pairable) => {
                    wanted.push(serial.clone());
                    if auto.ignored.contains(&serial) { UsbRow::Ask } else { UsbRow::Pairing }
                }
                "device" => UsbRow::Closed,
                _ => continue,
            };
            rows.push((serial, name, shows));
        }
        if rows != auto.rows {
            auto.rows = rows;
            self.refresh_sources(host);
            self.tell_guide(host);
        }
        if linkable != self.usb_auto.linkable {
            self.usb_auto.linkable = linkable;
            host.emit(Event::UsbLinkPhone { plugged: linkable });
        }
        self.offer_usb(host, &wanted);
    }

    /// Saves the phones that paired through this USB offer (never over a saved phone's certificate).
    fn take_usb_paired(&mut self, host: &mut dyn Host, offer: &Arc<dyn PairingOffer>) {
        while let Some(phone) = offer.poll() {
            if self.replaces_pin(&phone) {
                continue;
            }
            log::info!("Paired {} over USB", phone.name);
            self.phone_paired(host, phone);
        }
    }

    /// Revokes a USB offer, then takes in a phone that paired through it a moment before: it saved its token already.
    fn retire_usb_offer(&mut self, host: &mut dyn Host, old: UsbOffer) {
        old.offer.revoke();
        self.take_usb_paired(host, &old.offer);
    }

    /// Sends each phone on a cable whose app is in front its own offer. The phone pairs by itself: adb's own prompt on the
    /// phone already said this computer may. Only the phone that answered over the cable can take it, only through adb
    /// reverse, and a new one replaces it after USB_OFFER_LIFE_S.
    fn offer_usb(&mut self, host: &mut dyn Host, wanted: &[String]) {
        let gone: Vec<String> = self.usb_auto.offers.keys().filter(|serial| !wanted.contains(serial)).cloned().collect();
        for serial in gone {
            if let Some(old) = self.usb_auto.offers.remove(&serial) {
                self.retire_usb_offer(host, old);
            }
        }
        let (cid, cname) = {
            let c = self.conn();
            (c.computer_id.clone(), c.computer_name.clone())
        };
        for serial in wanted {
            let Some(hello) = self.usb_auto.hellos.get(serial).cloned() else { continue };
            let current = self.usb_auto.offers.get(serial)
                .is_some_and(|o| o.hello == hello && o.made.elapsed().as_secs_f64() < USB_OFFER_LIFE_S);
            if !current {
                if let Some(old) = self.usb_auto.offers.remove(serial) {
                    if old.hello == hello {
                        self.usb_auto.ignored.insert(serial.clone());
                    }
                    self.retire_usb_offer(host, old);
                }
                match self.link.pair_over_usb(&cid, &cname, &hello) {
                    Ok(offer) => {
                        self.usb_auto.offers.insert(serial.clone(), UsbOffer { offer, made: Instant::now(), hello });
                        self.usb_auto.last_offer.remove(serial);
                    }
                    Err(why) => {
                        log::warn!("Couldn't start pairing over USB: {why}");
                        continue;
                    }
                }
            }
            if self.usb_auto.last_offer.get(serial).is_some_and(|t| t.elapsed().as_secs_f64() < OFFER_AGAIN_S) {
                continue;
            }
            self.usb_auto.last_offer.insert(serial.clone(), Instant::now());
            let Some(offer) = self.usb_auto.offers.get(serial).map(|o| o.offer.clone()) else { continue };
            let serial = serial.clone();
            self.work.start(move || {
                offer.offer_to(&serial, crate::adb::pair_broadcast_package());
            });
        }
    }

    /// Asks announcing saved phones now and then whether they still know this computer. One that doesn't is listed as found again.
    fn ask_saved_phones(&mut self, announced: &[FoundPhone]) {
        if self.forgot.asking {
            return;
        }
        let due: Vec<PairedPhone> = {
            let c = self.conn();
            announced.iter().filter_map(|f| c.phone(Some(&f.id)))
                .filter(|p| self.forgot.checked.get(&p.id).is_none_or(|t| t.elapsed().as_secs_f64() >= STALE_CHECK_S))
                .cloned().collect()
        };
        if due.is_empty() {
            return;
        }
        self.forgot.asking = true;
        let link = self.link.clone();
        self.spawn(P_NET_LOOK, move || {
            json!(due.iter().map(|p| json!({"id": p.id, "token": p.token, "forgotten": link.network_unpaired(p)})).collect::<Vec<_>>())
        });
    }

    fn on_net_look(&mut self, data: &Value) {
        self.forgot.asking = false;
        for row in data.as_array().into_iter().flatten() {
            let id = row["id"].as_str().unwrap_or_default().to_string();
            // Paired again or removed while it was being asked: the answer was about the old pairing
            if !self.conn().phone(Some(&id)).is_some_and(|p| row["token"].as_str() == Some(p.token.as_str())) {
                continue;
            }
            self.forgot.checked.insert(id.clone(), Instant::now());
            match row["forgotten"].as_bool() {
                Some(true) => {
                    self.forgot.ids.insert(id);
                }
                Some(false) => {
                    self.forgot.ids.remove(&id);
                }
                None => {}
            }
        }
    }

    /// A phone that paired under the id of a saved phone with another certificate: never saved over it. A reinstalled phone has both new, so
    /// this is another phone until the saved one is removed.
    fn replaces_pin(&self, phone: &PairedPhone) -> bool {
        let clash = self.conn().phone(Some(&phone.id)).is_some_and(|saved| saved.cert_sha256 != phone.cert_sha256);
        if clash {
            log::warn!("Not saving {} over the saved phone with that id: its certificate differs", phone.name);
        }
        clash
    }

    /// Add on a phone found on the network: the dialog opens on its step and the request goes out.
    fn ask_found(&mut self, host: &mut dyn Host, phone: FoundPhone) {
        if self.add.is_some() {
            self.end_pairing(host);
        }
        self.cancel_network();
        self.net_tries += 1;
        let try_id = self.net_tries;
        self.net_flow = Some(net_pair::Flow::new(phone.clone(), try_id));
        self.add_kind = "phone-network".into();
        self.render_add(host, true);
        let (cid, cname) = {
            let c = self.conn();
            (c.computer_id.clone(), c.computer_name.clone())
        };
        let (link, slot) = (self.link.clone(), self.net_asked.clone());
        self.spawn(P_NET_ASKED, move || match link.ask_to_pair(&phone, &cid, &cname) {
            Ok(asked) => {
                let code = asked.code();
                slot.lock().unwrap().insert(try_id, asked);
                json!({"try": try_id, "code": code})
            }
            Err(why) => json!({"try": try_id, "refused": why}),
        });
    }

    fn on_net_asked(&mut self, host: &mut dyn Host, data: &Value) {
        let try_id = data["try"].as_u64().unwrap_or_default();
        let result = match data["code"].as_str() {
            Some(code) => Ok(code.to_string()),
            None => Err(serde_json::from_value(data["refused"].clone()).unwrap_or(PairRefused::Unreachable)),
        };
        let now = self.now();
        if self.net_flow.as_mut().is_some_and(|flow| flow.asked(try_id, result, now)) {
            self.wait_network(try_id);
        } else {
            // Cancelled while the request was on its way: the phone hears so too
            self.drop_asked(Some(try_id), true);
        }
        self.render_add(host, self.add_open);
    }

    /// Waits once for the person's answer on the phone; Pending waits again from on_net_answer.
    fn wait_network(&self, try_id: u64) {
        let asked = self.net_asked.lock().unwrap().get(&try_id).cloned();
        let Some(asked) = asked else { return };
        self.spawn(P_NET_ANSWER, move || json!({"try": try_id, "answer": asked.wait()}));
    }

    fn on_net_answer(&mut self, host: &mut dyn Host, data: &Value) {
        let try_id = data["try"].as_u64().unwrap_or_default();
        let answer: PairAnswer = serde_json::from_value(data["answer"].clone()).unwrap_or(PairAnswer::Failed);
        let now = self.now();
        // Accepted as the step closed: the phone has saved this computer, so it's kept, as one that used the QR code is
        if let Some(phone) = self.net_closed.as_mut().and_then(|f| f.answered(try_id, answer.clone(), now)) {
            if !self.replaces_pin(&phone) {
                self.network_paired(host, phone);
            }
            return;
        }
        let Some(flow) = self.net_flow.as_mut() else { return };
        let phone = flow.answered(try_id, answer, now);
        let (waiting, timed_out) = (flow.waiting(), flow.step == net_pair::Step::TimedOut);
        if waiting {
            self.wait_network(try_id);
        } else {
            self.drop_asked(Some(try_id), timed_out);
        }
        let phone = phone.filter(|p| !self.replaces_pin(p));
        if phone.is_none() && self.net_flow.as_ref().is_some_and(|f| f.step == net_pair::Step::Paired) {
            if let Some(flow) = self.net_flow.as_mut() {
                flow.step = net_pair::Step::Ended(PairAnswer::Failed);
            }
        }
        self.render_add(host, self.add_open);
        if let Some(phone) = phone {
            self.network_paired(host, phone);
        }
    }

    fn network_paired(&mut self, host: &mut dyn Host, phone: PairedPhone) {
        log::info!("Paired with {} over the network", phone.name);
        self.found_phones.retain(|f| f.id != phone.id);
        self.phone_paired(host, phone);
    }

    /// Codes match, clicked: the token goes to the phone, which pairs once its own Accept is in too.
    fn confirm_network(&mut self, host: &mut dyn Host) {
        let Some(flow) = self.net_flow.as_mut() else { return };
        let try_id = flow.try_id;
        if !flow.confirmed(try_id) {
            return;
        }
        let asked = self.net_asked.lock().unwrap().get(&try_id).cloned();
        self.render_add(host, self.add_open);
        let Some(asked) = asked else { return };
        // Whatever this send meets, the phone's answer to the wait decides: a refused token ends the request there
        self.work.start(move || {
            asked.confirm();
        });
    }

    /// Forgets the requests phones took (only the one of try_id when given), telling each phone with its own handle when
    /// cancel is true.
    fn drop_asked(&self, try_id: Option<u64>, cancel: bool) {
        let taken: Vec<Arc<dyn NetworkPairing>> = {
            let mut held = self.net_asked.lock().unwrap();
            match try_id {
                Some(t) => held.remove(&t).into_iter().collect(),
                None => held.drain().map(|(_, asked)| asked).collect(),
            }
        };
        if cancel {
            for asked in taken {
                self.work.start(move || asked.cancel());
            }
        }
    }

    /// The network step closed: requests phones still hold are taken back.
    fn cancel_network(&mut self) {
        if let Some(flow) = self.net_flow.take() {
            self.net_closed = Some(flow);
            self.drop_asked(None, true);
        }
    }

    // ── The direct cable link (Linux) ─────────────────────────────────────

    /// Keeps the link told which phones may be asked for it by themselves, asks those that are plugged in, and hears which saved
    /// phones answered on which cable.
    fn look_at_cable(&mut self) {
        if self.cable_looking || !self.link.has_cable_link() {
            return;
        }
        self.cable_looking = true;
        let link = self.link.clone();
        let (serials, curious) = {
            let c = self.conn();
            (c.cables_to_ask(), c.phones.iter().any(|p| !c.usb_serials.contains_key(&p.id)) || self.cable_question.is_some())
        };
        self.spawn(P_CABLE_LOOK, move || {
            link.remember_cables(serials);
            link.offer_cables();
            json!({"learned": link.learned_cables(), "phones": if curious { link.cable_phones() } else { Vec::new() }})
        });
    }

    fn on_cable_look(&mut self, host: &mut dyn Host, data: &Value) {
        self.cable_looking = false;
        let learned: Vec<(String, String)> = serde_json::from_value(data["learned"].clone()).unwrap_or_default();
        for (pid, serial) in learned {
            self.learn_cable(host, &pid, &serial);
        }
        let phones: Vec<CablePhone> = serde_json::from_value(data["phones"].clone()).unwrap_or_default();
        self.ask_about_cable(host, &phones);
    }

    fn learn_cable(&mut self, host: &mut dyn Host, pid: &str, serial: &str) {
        if self.conn().learn_usb_serial(pid, serial) {
            host.schedule_save();
        }
    }

    /// A phone paired over Wi-Fi that shows up on the cable: whether it's that one is the person's to say, once.
    fn ask_about_cable(&mut self, host: &mut dyn Host, phones: &[CablePhone]) {
        if let Some((asked, issue)) = self.cable_question.clone() {
            // Unplugged again, or linked meanwhile
            let known = self.conn().usb_serials.values().any(|s| *s == asked.serial);
            if known || !phones.iter().any(|p| p.serial == asked.serial) {
                host.clear_issue(Some("usb_phone"), Some(&issue));
                self.cable_question = None;
            }
            return;
        }
        // One adb reaches gets the link through adb's own check
        let by_adb: HashSet<&str> = self.usb_auto.ids.keys().map(String::as_str).collect();
        let strangers: Vec<CablePhone> = phones.iter().filter(|p| !by_adb.contains(p.serial.as_str())).cloned().collect();
        let found = self.conn().phone_to_ask_about(&strangers).map(|(p, name)| (p.clone(), name));
        let Some((phone, name)) = found.filter(|_| !self.add_open) else { return };
        let issue = Issue {
            title: tr("Use {phone} over the cable?").field("phone", &name),
            text: tr("A phone is plugged in. If it's {phone}, Telescope can use the cable instead of Wi-Fi from now on.").field("phone", &name),
            actions: vec![IssueAction { label: tr("Use the cable"), does: IssueDoes::Plugin { id: "usb_phone:yes".into() } }],
            kind: "info".into(), details: String::new(), tell_dismiss: true,
        };
        host.show_issue("usb_phone", issue.clone(), Until::Cleared);
        self.conn().usb_asked.push(phone.serial.clone());
        host.schedule_save();
        self.cable_question = Some((phone, issue));
    }

    /// Add a source on the cable step. wanted: a phone picked already.
    fn open_cable(&mut self, host: &mut dyn Host, wanted: Option<CablePhone>) {
        self.end_pairing(host);
        self.add_kind = cable_pair::KIND.into();
        self.cable = Some(cable_pair::Flow::new(wanted));
        // Its tries are counted from the start again, so what the one before still says can't be told from this one's
        self.cable_closed = None;
        self.render_add(host, true);
        self.ask_cable_access();
        self.list_cables();
        host.schedule(CABLE_MS, T_CABLE);
    }

    fn ask_cable_access(&self) {
        let link = self.link.clone();
        self.spawn(P_CABLE_ACCESS, move || json!(link.cable_access()));
    }

    fn list_cables(&mut self) {
        if !self.cable_listing {
            self.cable_listing = true;
            let link = self.link.clone();
            self.spawn(P_CABLE_PHONES, move || json!(link.cable_phones()));
        }
    }

    fn cable_tick(&mut self, host: &mut dyn Host) {
        if self.cable.as_ref().is_none_or(|c| c.done()) {
            return;
        }
        host.schedule(CABLE_MS, T_CABLE);
        self.list_cables();
        // The wait's second line comes with time
        if self.cable.as_ref().is_some_and(|c| matches!(c.stage, cable_pair::Stage::Linking { .. })) {
            self.render_add(host, self.add_open);
        }
    }

    fn on_cable_access(&mut self, host: &mut dyn Host, data: &Value) {
        let access = serde_json::from_value(data.clone()).ok().flatten();
        let Some(flow) = self.cable.as_mut() else { return };
        let wanted = flow.allowed(access).then(|| flow.picked.clone()).flatten();
        self.render_add(host, self.add_open);
        if let Some(phone) = wanted {
            self.pick_cable(host, &phone.serial);
        }
    }

    fn on_cable_phones(&mut self, host: &mut dyn Host, data: &Value) {
        self.cable_listing = false;
        let phones: Vec<CablePhone> = serde_json::from_value(data.clone()).unwrap_or_default();
        let Some(flow) = self.cable.as_mut() else { return };
        // Picked from the banner, before the list was in
        let wanted = flow.picked.clone().filter(|p| flow.try_id == 0 && flow.stage == cable_pair::Stage::Pick && phones.contains(p));
        if flow.found(phones) {
            self.render_add(host, self.add_open);
        }
        if let Some(phone) = wanted {
            self.pick_cable(host, &phone.serial);
        }
    }

    /// Set up, clicked: the same action as the USB link row in Settings.
    fn set_up_cable(&mut self, host: &mut dyn Host) {
        let Some(outputs) = self.outputs.clone() else { return };
        if self.cable.as_mut().is_some_and(|c| c.set_up()) {
            self.render_add(host, self.add_open);
            self.spawn(P_CABLE_SET_UP, move || json!(outputs.set_up(SetupAction::UsbRule { on: true }, &|_| {})));
        }
    }

    fn on_cable_set_up(&mut self, host: &mut dyn Host, data: &Value) {
        let Ok(result) = serde_json::from_value::<SetupResult>(data.clone()) else { return };
        let Some(flow) = self.cable.as_mut() else { return };
        if flow.was_set_up(result) {
            self.ask_cable_access();
        }
        self.render_add(host, self.add_open);
    }

    fn pick_cable(&mut self, host: &mut dyn Host, serial: &str) {
        let now = self.now();
        let Some(flow) = self.cable.as_mut() else { return };
        if !flow.pick(serial, now) {
            return;
        }
        let (try_id, end) = (flow.try_id, flow.end.clone());
        let job = {
            let c = self.conn();
            cable_pair::Job { serial: serial.to_string(), saved: c.phones.clone(), computer_id: c.computer_id.clone(), computer_name: c.computer_name.clone(),
                              end, pace: if cfg!(test) { Duration::from_millis(2) } else { Duration::from_secs(1) } }
        };
        self.render_add(host, self.add_open);
        let (link, poster) = (self.link.clone(), self.poster.clone());
        // Not counted: it goes on for as long as the phone takes to answer
        std::thread::spawn(move || {
            cable_pair::run(&*link, &job, &|news| {
                if let Some(poster) = &poster {
                    poster.post(P_CABLE_NEWS, json!({"try": try_id, "news": news}));
                }
            });
        });
    }

    fn on_cable_news(&mut self, host: &mut dyn Host, data: &Value) {
        let Ok(news) = serde_json::from_value::<cable_pair::News>(data["news"].clone()) else { return };
        let (try_id, now) = (data["try"].as_u64().unwrap_or_default(), self.now());
        if let Some(flow) = self.cable_closed.as_mut() {
            let next = flow.news(try_id, news, now);
            let serial = flow.picked.as_ref().map(|p| p.serial.clone()).unwrap_or_default();
            if let cable_pair::Next::Save(phone) = next {
                log::info!("Paired with {} over the cable as the step closed", phone.name);
                self.cable_paired = Some((phone.id.clone(), serial));
                self.phone_paired(host, phone);
            }
            return;
        }
        let Some(flow) = self.cable.as_mut() else { return };
        let next = flow.news(try_id, news, now);
        let serial = flow.picked.as_ref().map(|p| p.serial.clone()).unwrap_or_default();
        self.render_add(host, self.add_open);
        match next {
            cable_pair::Next::Nothing => {}
            cable_pair::Next::End => self.stop_cable_try(),
            cable_pair::Next::Use(pid) => {
                self.allow_the_cable(host);
                self.cable_is_known(host, &pid, &serial);
                self.select(host, Some(&pid), false, true);
                self.check_status(host);
            }
            cable_pair::Next::Save(phone) => {
                log::info!("Paired with {} over the cable", phone.name);
                self.allow_the_cable(host);
                self.cable_paired = Some((phone.id.clone(), serial));
                self.phone_paired(host, phone);
            }
        }
    }

    /// Connect via on Wi-Fi only would leave the phone just picked on the cable unused.
    fn allow_the_cable(&mut self, host: &mut dyn Host) {
        if self.conn().route_pref == RoutePreference::Wifi {
            self.set_route_preference(host, RoutePreference::Auto);
        }
    }

    /// This saved phone answered on this cable, so the link may keep it.
    fn cable_is_known(&mut self, host: &mut dyn Host, pid: &str, serial: &str) {
        self.learn_cable(host, pid, serial);
        self.link.remember_cables(self.conn().cables_to_ask());
    }

    /// Codes match, clicked on the cable step.
    fn confirm_cable(&mut self, host: &mut dyn Host) {
        let Some(flow) = self.cable.as_mut() else { return };
        if !flow.confirmed() {
            return;
        }
        let asked = flow.end.asked.lock().unwrap().clone();
        self.render_add(host, self.add_open);
        if let Some(asked) = asked {
            self.work.start(move || { asked.confirm(); });
        }
    }

    fn retry_cable(&mut self, host: &mut dyn Host) {
        let Some(flow) = self.cable.as_mut() else { return };
        if flow.stage == cable_pair::Stage::SeatOnly {
            return self.ask_cable_access();
        }
        match flow.again() {
            Some(serial) => self.pick_cable(host, &serial),
            None => self.render_add(host, self.add_open),
        }
    }

    /// The try ended here: its thread stops, and a request still up on the phone goes.
    fn stop_cable_try(&self) {
        let Some(flow) = &self.cable else { return };
        flow.end.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(asked) = flow.end.asked.lock().unwrap().take() {
            self.work.start(move || asked.cancel());
        }
    }

    /// The cable step closed. A phone that wasn't paired goes back to its usual USB mode.
    fn end_cable(&mut self) {
        let Some(flow) = self.cable.take() else { return };
        if flow.done() {
            return;
        }
        flow.end.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let asked = flow.end.asked.lock().unwrap().take();
        let picked = flow.picked.clone().filter(|_| flow.try_id > 0);
        self.cable_closed = Some(flow);
        if let Some(phone) = picked {
            let link = self.link.clone();
            self.work.start(move || {
                if let Some(asked) = asked {
                    asked.cancel();
                }
                link.unlink_cable(&phone.serial);
            });
        }
    }

    // ── Phones ────────────────────────────────────────────────────────────

    /// Add a source, on its first screen. Nothing is offered to a phone until the phone's step is picked.
    pub fn open_add_source(&mut self, host: &mut dyn Host) {
        if self.add.is_some() || self.net_flow.is_some() || self.cable.is_some() {
            self.end_pairing(host);
        }
        self.add_kind.clear();
        self.add_system.clear();
        self.programs_off = cfg!(any(windows, target_os = "linux")) && host.plugin_off(PROGRAMS).is_some();
        self.render_add(host, true);
    }

    /// Add a source on one system's list of ways.
    pub fn open_add_system(&mut self, host: &mut dyn Host, system: &str) {
        self.open_add_source(host);
        self.kind_picked(host, &format!("{SYSTEM}{system}"));
    }

    /// Add a source on the phone's step, with the pairing code and the USB line.
    pub fn open_add_phone(&mut self, host: &mut dyn Host) {
        self.link.presence_hint();
        self.end_cable();
        let opened = std::mem::replace(&mut self.add_kind, "phone".into()) == "phone";
        if self.add.is_none() {
            self.start_pairing(host);
        } else if opened {
            self.render_add(host, true);
            return;
        }
        self.start_usb(host);
        self.render_add(host, true);
    }

    /// Offers a pairing code, for the dialog or the setup checklist.
    fn start_pairing(&mut self, host: &mut dyn Host) {
        let (cid, cname) = {
            let c = self.conn();
            (c.computer_id.clone(), c.computer_name.clone())
        };
        let mut add = AddPhone {
            offer: None, addresses: own_addresses(), qr: (Vec::new(), 0), wifi_text: String::new(), usb_text: String::new(), usb_kind: "status_dim",
            usb_action: String::new(), usb_pick_action: String::new(), usb_states: Vec::new(), chosen: None, chosen_at: Instant::now(), reached: Arc::default(),
            gave_up: None, last_offer: HashMap::new(), paired: None,
            confirming: false, licence: None, firewall: None, firewall_due: false, firewall_busy: false, firewall_allowed: None,
        };
        match self.link.pair(&cid, &cname) {
            Ok(offer) => {
                if let Some(path) = test_offer_file() {
                    if let Err(e) = std::fs::write(&path, offer.payload()) {
                        log::warn!("Couldn't write the pairing offer to {}: {e}", path.display());
                    }
                }
                if offer.addresses().is_empty() {
                    add.wifi_text = tr("This computer isn't on a network right now. Pair over USB.");
                } else {
                    add.qr = qr(&offer.payload());
                    add.wifi_text = tr("Scan this in the phone app");
                    self.check_firewall(offer.as_ref());
                    host.schedule(FIREWALL_WAIT_MS, T_FIREWALL);
                }
                add.offer = Some(offer);
                host.schedule(PAIR_POLL_MS, T_PAIR_POLL);
            }
            Err(why) => {
                log::warn!("Couldn't start pairing: {why}");
                add.wifi_text = tr("This computer isn't on a network right now. Pair over USB.");
            }
        }
        self.add = Some(add);
    }

    /// Keeps the setup checklist's code up while it shows and no phone is paired, with a new one once this computer's addresses change.
    fn sync_guide(&mut self, host: &mut dyn Host) {
        if self.add_open {
            return self.tell_guide(host);
        }
        let wanted = self.guide && self.net_flow.is_none() && {
            let c = self.conn();
            c.phones.is_empty() && c.selected_id.is_none()
        };
        if self.add.as_ref().is_some_and(|a| !wanted || a.addresses != own_addresses()) {
            self.end_pairing(host);
        }
        if wanted && self.add.is_none() && self.conn().phones.is_empty() {
            self.start_pairing(host);
        }
        self.tell_guide(host);
    }

    /// The code holds a secret, so it goes to the checklist alone and never on the bus for every plugin.
    fn tell_guide(&mut self, host: &mut dyn Host) {
        let add = self.add.as_ref().filter(|a| self.guide && a.paired.is_none());
        let (mut text, detail, command, action) = add.map(Self::firewall_view).unwrap_or_default();
        if text.is_empty() && add.is_some() {
            text = self.other_version_on_usb();
        }
        let told = json!({
            "cells": add.map_or(&[][..], |a| &a.qr.0), "size": add.map_or(0, |a| a.qr.1),
            "offline": add.is_some_and(|a| a.qr.1 == 0),
            "found": self.found_phones.first().map(|f| json!({"id": f.id, "name": f.name})),
            "problem": {"text": text, "detail": detail, "command": command, "action": action, "busy": add.is_some_and(|a| a.firewall_busy)},
        });
        if self.guide && told != self.guide_told {
            self.guide_told = told.clone();
            host.emit(Event::Posted { owner: GUIDE.into(), token: PAIRING_NEWS.into(), data: told });
        }
    }

    /// Which side to update when a phone on a cable has a version that can't pair with this one, blank without such a phone.
    fn other_version_on_usb(&self) -> String {
        self.usb_auto.rows.iter().find_map(|(_, name, row)| match row {
            UsbRow::Outdated => Some(tr("The Telescope app on {phone} is older than this one. Update it on the phone.").field("phone", name)),
            UsbRow::Newer => Some(tr("The Telescope app on {phone} is newer than this one. Update Telescope on this computer.").field("phone", name)),
            _ => None,
        }).unwrap_or_default()
    }

    /// What the checklist's buttons ask for.
    fn on_guide(&mut self, host: &mut dyn Host, data: &Value) {
        if data["allow"] == true {
            return self.allow_through_firewall(host);
        }
        if data["cable"] == true {
            return if self.link.has_cable_link() { self.open_cable(host, None) } else { self.open_add_phone(host) };
        }
        if let Some(phone) = self.found_phones.iter().find(|f| data["connect"].as_str() == Some(f.id.as_str())).cloned() {
            self.ask_found(host, phone);
        }
    }

    /// Looks for a firewall that keeps phones from the pairing port, off the UI thread.
    fn check_firewall(&self, offer: &dyn PairingOffer) {
        let (sys, port, payload) = (self.firewall_sys.clone(), offer.port(), offer.payload());
        self.spawn(P_FIREWALL, move || json!(firewall::check(sys.as_ref(), port, &payload)));
    }

    /// Looks again now and then while the code shows: the answer changes when the person answers Windows' own prompt or runs the command.
    fn firewall_tick(&mut self, host: &mut dyn Host) {
        let Some(add) = self.add.as_mut().filter(|a| a.paired.is_none()) else { return };
        let Some(offer) = add.offer.clone() else { return };
        host.schedule(FIREWALL_WAIT_MS, T_FIREWALL);
        let busy = add.firewall_busy;
        if !std::mem::replace(&mut add.firewall_due, true) {
            self.render_add(host, self.add_open);
        }
        if !busy {
            self.check_firewall(offer.as_ref());
        }
    }

    /// Windows' Allow: asks for admin and lets phones on the local network reach Telescope, then looks again.
    fn allow_through_firewall(&mut self, host: &mut dyn Host) {
        let Some(add) = self.add.as_mut().filter(|a| !a.firewall_busy) else { return };
        let Some(port) = add.offer.as_ref().map(|o| o.port()) else { return };
        (add.firewall_busy, add.firewall_allowed) = (true, None);
        let sys = self.firewall_sys.clone();
        self.spawn(P_FIREWALL_ALLOWED, move || json!(firewall::allow_on_windows(sys.as_ref(), port)));
        self.render_add(host, self.add_open);
    }

    fn on_firewall_allowed(&mut self, host: &mut dyn Host, data: &Value) {
        let Some(add) = self.add.as_mut() else { return };
        let allowed = serde_json::from_value(data.clone()).unwrap_or(firewall::Allowed::Failed);
        (add.firewall_busy, add.firewall_allowed) = (false, Some(allowed));
        if allowed == firewall::Allowed::Yes {
            add.firewall = None;
            if let Some(offer) = add.offer.clone() {
                self.check_firewall(offer.as_ref());
            }
        }
        self.render_add(host, self.add_open);
    }

    /// The firewall line's props: (text, detail, command, action), all blank when nothing is in the way or it isn't time to say so.
    fn firewall_view(add: &AddPhone) -> (String, String, String, String) {
        let Some(blocked) = add.firewall.as_ref().filter(|b| (b.known || add.firewall_due) && add.paired.is_none()) else { return Default::default() };
        match blocked.firewall {
            firewall::Firewall::WindowsPublic | firewall::Firewall::WindowsRule => {
                let (text, detail) = match add.firewall_allowed {
                    Some(firewall::Allowed::Refused) => (tr("Admin access was refused"), tr("Nothing changed. Click Allow again and pick Yes when Windows asks.")),
                    Some(firewall::Allowed::Failed) => (tr("Couldn't change Windows Firewall"),
                        tr("Windows couldn't add the rule. Allow Telescope in Windows Security under Firewall & network protection, Allow an app through firewall.")),
                    _ if blocked.firewall == firewall::Firewall::WindowsRule => (tr("Windows Firewall blocks phones here"),
                        tr("A Windows Firewall rule blocks Telescope on this network. Allow replaces it and lets devices on this network reach Telescope and nothing else.")),
                    _ => (tr("Windows Firewall blocks phones here"),
                        tr("Windows treats this network as Public and its firewall blocks phones. Allow lets devices on this network reach Telescope and nothing else.")),
                };
                (text, detail, String::new(), tr("Allow"))
            }
            firewall::Firewall::Ufw => (tr("ufw may block the phone"),
                tr("ufw is on and Telescope can't read its rules. If the phone can't reach this computer, run this to let it in."), blocked.command.clone(), String::new()),
            firewall::Firewall::Firewalld if blocked.known => (tr("firewalld blocks the phone"),
                tr("firewalld doesn't open Telescope's ports on this network. Run this to open them."), blocked.command.clone(), String::new()),
            firewall::Firewall::Firewalld => (tr("firewalld may block the phone"),
                tr("firewalld is on and Telescope can't read its rules. If the phone can't reach this computer, run this to let it in."), blocked.command.clone(), String::new()),
        }
    }

    /// The USB line while no phone is on the cable: what the cable needs on this system.
    fn usb_idle_text(&self) -> String {
        if self.link.has_cable_link() {
            tr(USB_DEBUGGING_OR_CABLE)
        } else {
            tr(USB_NEEDS_DEBUGGING)
        }
    }

    fn start_usb(&mut self, host: &mut dyn Host) {
        let adb = self.link.adb_available();
        self.adb_available = adb;
        let idle = self.usb_idle_text();
        let Some(add) = self.add.as_mut() else { return };
        add.usb_action.clear();
        add.usb_pick_action.clear();
        if self.downloader.running() {
            // Reopened mid-download: its progress shows on the next step
            add.usb_text = tr("Getting adb from Google…");
        } else if adb {
            add.usb_text = idle;
            add.usb_kind = "status_dim";
            host.schedule(PAIR_USB_POLL.as_millis() as u64, T_PAIR_USB);
            self.poll_usb();
        } else if crate::platform::gets_adb() {
            // A button stands in for Python's link, which Slint's Text can't show
            add.usb_text = without_links(&tr("adb is required for USB and Telescope can <a href=\"{link}\">get it from Google</a>. The phone needs USB debugging on. Wi-Fi works without it."));
            add.usb_action = tr("Get adb from Google");
        } else if self.link.has_cable_link() {
            add.usb_text = tr("To pair over USB, click Back and pick Telescope app over USB.");
        } else {
            add.usb_text = tr("adb is required for USB but isn't installed. Wi-Fi works without it.");
        }
    }

    fn poll_usb(&self) {
        let link = self.link.clone();
        self.spawn(P_USB_STATE, move || json!(link.usb_devices()));
    }

    /// The Browser camera is in the picker: added and not hidden.
    fn browser_listed(&self) -> bool {
        let c = self.conn();
        c.added_sources.iter().any(|a| a == BROWSER_SOURCE) && !c.hidden_sources.iter().any(|h| h == BROWSER_SOURCE)
    }

    /// The kinds Add a source offers: the phone's own, then what plugins offer (SourceKindOffered). A new kind is just another plugin's offer.
    fn add_kinds(&self) -> Vec<SourceKindOffer> {
        let own = |id: &str, title: String, sub: String, icon: &str| SourceKindOffer { id: id.into(), title, sub, icon: icon.into(),
            systems: vec!["android".into()], ..SourceKindOffer::default() };
        let mut kinds = vec![own("phone", tr("Telescope app"), tr("Over Wi-Fi or USB debugging"), "phone")];
        if self.link.has_cable_link() {
            kinds.push(own(cable_pair::KIND, tr("Telescope app over USB"), tr("Just the cable, no USB debugging"), "usb"));
        }
        kinds.extend(self.kinds.values().filter(|k| k.source.is_empty() || self.sources.iter().any(|s| s.id == k.source)).cloned());
        kinds
    }

    /// The ways to add something from this system, the ones made for it before the ones that suit several.
    fn ways(&self, system: &str) -> Vec<SourceKindOffer> {
        let mut ways = self.add_kinds();
        ways.retain(|k| k.systems.iter().any(|s| s == system));
        ways.sort_by_key(|k| k.systems.len());
        ways
    }

    /// The rows of the list Add a source is on: a system's kinds, or the first screen's systems and the kinds that name none.
    fn add_rows(&self) -> Vec<Value> {
        let row = |k: &SourceKindOffer, system: &str, tile: bool| json!({"id": k.id, "title": k.title, "sub": k.sub, "icon": k.icon, "system": system, "tile": tile});
        if !self.add_system.is_empty() {
            return self.ways(&self.add_system).iter().map(|k| row(k, &self.add_system, false)).collect();
        }
        let systems = systems();
        // What a stream can come in depends on the FFmpeg here, which its kind knows
        let network = self.ways("network").first().map_or_else(String::new, |k| k.sub.clone());
        let mut rows: Vec<Value> = systems.iter().filter(|s| !self.ways(s.id).is_empty() || (s.id == "program" && self.programs_off))
            .map(|s| json!({"id": format!("{SYSTEM}{}", s.id), "title": s.title, "sub": if s.sub.is_empty() { &network } else { &s.sub }, "icon": s.icon, "system": s.id, "tile": true})).collect();
        rows.extend(self.add_kinds().iter().filter(|k| !k.systems.iter().any(|named| systems.iter().any(|s| s.id == named))).map(|k| row(k, "", true)));
        rows
    }

    /// The Add a source dialog as the card and the Sources tab show it (the tab takes it as one `add`).
    fn add_view(&self) -> Map<String, Value> {
        let mut m = Map::new();
        let mut put = |k: &str, v: Value| { m.insert(k.into(), v); };
        // The address step's, always sent so the card's copies don't keep the last kind's
        let step = self.kinds.get(&self.add_kind);
        put("address-step", json!(step.is_some()));
        let text = |f: fn(&SourceKindOffer) -> &String| json!(step.map_or("", |k| f(k)));
        let choice = step.and_then(|k| k.choices.get(self.step_choice));
        let editing = self.editing.is_some() && step.is_some();
        put("editing", json!(editing));
        // Changing an address keeps the way it is reached
        put("choices", json!(step.filter(|_| !editing).map_or_else(Vec::new, |k| k.choices.iter().map(|c| c.title.clone()).collect())));
        put("choice", json!(self.step_choice));
        let program = step.is_some_and(|k| k.systems.iter().any(|s| s == "program"));
        let plugged_in = step.and_then(|k| self.plugged.get(&k.id)).is_some_and(|(rows, _)| !rows.is_empty());
        // For programs that's what stands there while none shares its picture
        put("how-to", if program && plugged_in { json!("") } else if editing { json!(tr("Enter the stream's new address.")) } else { choice.map_or_else(|| text(|k| &k.how_to), |c| json!(c.how_to)) });
        put("link-text", text(|k| &k.link_text));
        put("link-url", text(|k| &k.link_url));
        put("field-label", choice.map_or_else(|| text(|k| &k.field_label), |c| json!(c.field_label)));
        put("placeholder", choice.map_or_else(|| text(|k| &k.placeholder), |c| json!(c.placeholder)));
        put("code-label", text(|k| &k.code_label));
        put("code-placeholder", text(|k| &k.code_placeholder));
        put("step-action", text(|k| &k.action_label));
        put("field-value", json!(if editing { self.edit_text.as_str() } else { choice.map_or("", |c| c.value.as_str()) }));
        // The window joins the two halves round what's typed
        let send_to = choice.map_or("", |c| c.send_to.as_str());
        let (before, after) = send_to.split_once("{entered}").unwrap_or((send_to, ""));
        put("send-to-before", json!(before));
        put("send-to-after", json!(after));
        put("error", json!(if step.is_some() { self.step_error.as_str() } else { "" }));
        put("step-busy", json!(if step.is_some() { self.step_busy.as_str() } else { "" }));
        put("step-found", json!(if step.is_some() && !editing { self.found.iter().filter(|f| of_kind(&f.id, &self.add_kind)).map(|f| self.found_row(f)).collect() } else { Vec::new() }));
        let (plugged, note) = step.and_then(|k| self.plugged.get(&k.id)).map_or((&[][..], ""), |(rows, note)| (rows.as_slice(), note.as_str()));
        put("step-plugged", json!(plugged.iter().filter(|f| of_kind(&f.id, &self.add_kind)).map(|f| self.found_row(f)).collect::<Vec<_>>()));
        put("step-plugged-note", json!(note));
        // A program on this computer isn't plugged in
        put("step-plugged-title", json!(if program { tr("Sharing now") } else { tr("Plugged in") }));
        put("step-command", json!(""));
        put("back-shown", json!(match self.add_kind.as_str() {
            "" => !self.add_system.is_empty(),
            _ if editing => false,
            // Opened from the Sources tab, with no step before it
            "phone-network" => false,
            "phone" => self.add.as_ref().is_none_or(|a| a.paired.is_none()),
            cable_pair::KIND => self.cable.as_ref().is_none_or(|c| !c.done()),
            _ => true,
        }));
        if let Some(flow) = self.cable.as_ref().filter(|_| self.add_kind == cable_pair::KIND) {
            let view = flow.view(self.now());
            let saved = |serial: &str| {
                let c = self.conn();
                c.usb_serials.iter().find(|(_, s)| *s == serial).and_then(|(id, _)| c.phone(Some(id))).map(|p| tr("Added as {name}").field("name", &p.name))
            };
            let rows: Vec<Value> = view.rows.iter()
                .map(|p| json!({"id": p.serial, "name": p.name, "sub": saved(&p.serial).unwrap_or_default(), "icon": "phone", "add-label": ""})).collect();
            put("kind", json!(cable_pair::KIND));
            put("title", json!(view.title));
            put("kinds", json!(self.add_rows()));
            put("qr-size", json!(0));
            put("paired", json!(!view.done.is_empty()));
            put("result-text", json!(view.done));
            put("code", json!(view.code));
            put("pair-status", json!(view.status));
            put("pair-status-kind", json!(view.kind));
            put("how-to", json!(view.hint));
            put("confirm", json!(view.confirm));
            put("retry", json!(view.retry));
            put("step-plugged", json!(rows));
            put("step-command", json!(view.command));
            put("usb-action", json!(if view.set_up { tr("Set up") } else { String::new() }));
            return m;
        }
        if let Some(flow) = self.net_flow.as_ref().filter(|_| self.add_kind == "phone-network") {
            let view = flow.view();
            let paired = flow.step == net_pair::Step::Paired;
            put("kind", json!("phone-network"));
            put("title", json!(tr("Pair with {phone}").field("phone", &flow.phone.name)));
            put("kinds", json!(self.add_rows()));
            put("qr-size", json!(0));
            put("paired", json!(paired));
            put("result-text", json!(if paired { tr("Paired with {name}").field("name", &flow.phone.name) } else { String::new() }));
            put("code", json!(view.code));
            put("pair-status", json!(view.status));
            put("pair-status-kind", json!(view.kind));
            put("confirm", json!(view.confirm));
            put("retry", json!(view.retry));
            return m;
        }
        let Some(add) = self.add.as_ref().filter(|_| self.add_kind == "phone") else {
            put("kind", json!(step.map_or("", |k| k.id.as_str())));
            put("title", json!(match (step, systems().into_iter().find(|s| s.id == self.add_system)) {
                (Some(_), _) if editing => tr("Change address"),
                (Some(kind), _) => kind.title.clone(),
                (None, Some(system)) => system.title,
                (None, None) => tr("Add a source"),
            }));
            put("kinds", json!(self.add_rows()));
            put("paired", json!(false));
            put("qr-size", json!(0));
            return m;
        };
        let picks: Vec<Value> = usable(&add.usb_states).into_iter()
            .map(|(serial, name)| json!({"serial": serial, "label": tr("Pair {phone}").field("phone", &name), "enabled": add.chosen.as_ref() != Some(&serial)}))
            .collect();
        let paired = add.paired.is_some();
        put("kind", json!("phone"));
        put("step-found", json!(self.found_phone_rows()));
        put("title", json!(tr("Telescope app")));
        put("kinds", json!(self.add_rows()));
        put("qr-cells", json!(add.qr.0));
        put("qr-size", json!(add.qr.1));
        put("wifi-text", json!(add.wifi_text));
        put("usb-text", json!(add.usb_text));
        put("usb-kind", json!(add.usb_kind));
        put("usb-action", json!(add.usb_action));
        put("usb-pick-action", json!(add.usb_pick_action));
        let (link_text, link_url, link_tail) = usb_link(add);
        put("usb-link-text", json!(link_text));
        put("usb-link-url", json!(link_url));
        put("usb-link-tail", json!(link_tail));
        put("link-text", json!(tr("Pairing doesn't work?")));
        put("link-url", json!(site_page(PAIRING_FAILS_PAGE)));
        put("usb-after", json!(add.licence.as_ref().map(|l| l.2.as_str()).unwrap_or_default()));
        put("picks", json!(picks));
        put("paired", json!(paired));
        put("result-text", json!(add.paired.as_ref().map(|n| tr("Paired with {name}").field("name", n)).unwrap_or_default()));
        let (text, detail, command, action) = Self::firewall_view(add);
        put("firewall-text", json!(text));
        put("firewall-detail", json!(detail));
        put("firewall-command", json!(command));
        put("firewall-action", json!(action));
        put("firewall-busy", json!(add.firewall_busy));
        m
    }

    fn render_add(&mut self, host: &mut dyn Host, open: bool) {
        self.add_open = open;
        if !open {
            self.add_kind.clear();
            self.add_system.clear();
        } else if self.add_kind.is_empty() && !self.add_system.is_empty() && self.ways(&self.add_system).is_empty() {
            self.add_system.clear(); // the last way went with its plugin
        }
        let view = self.add_view();
        // The card's props are flat, the tab's are one `add`
        if !open {
            self.editing = None;
        }
        let mut flat = Map::new();
        for (k, v) in &view {
            let key = match k.as_str() {
                "editing" => continue, // only the Sources tab changes an address
                "kind" | "title" | "kinds" => format!("add-{k}"),
                _ => k.clone(),
            };
            flat.insert(key, v.clone());
        }
        // Change address is a dialog of the Sources tab only
        flat.insert("add-open".into(), json!(open && self.editing.is_none()));
        host.set_ui_props("card", &Value::Object(flat));
        host.set_ui_props("sources", &json!({"add-open": open, "add": view}));
        self.tell_guide(host);
    }

    /// A row was picked: a system opens its list, or its one way directly, and a kind opens its step.
    fn kind_picked(&mut self, host: &mut dyn Host, kind: &str) {
        if let Some(system) = kind.strip_prefix(SYSTEM) {
            if system == "program" && self.programs_off {
                self.close_add(host);
                return host.switch_on_plugin(PROGRAMS);
            }
            let ways = self.ways(system);
            self.add_system = system.into();
            return match ways.as_slice() {
                [only] => self.kind_picked(host, &only.id),
                _ => self.render_add(host, true),
            };
        }
        match kind {
            "phone" => self.open_add_phone(host),
            cable_pair::KIND if self.link.has_cable_link() => self.open_cable(host, None),
            other if self.kinds.get(other).is_some_and(|k| !k.source.is_empty()) => {
                let source = self.kinds[other].source.clone();
                self.add_offered(host, &source);
            }
            other if self.kinds.get(other).is_some_and(|k| k.instant) => {
                self.close_add(host);
                host.emit(Event::SourceKindStepOpened { kind: other.to_string() });
            }
            other if self.kinds.contains_key(other) => {
                self.add_kind = other.to_string();
                self.step_error.clear();
                self.step_busy.clear();
                self.step_choice = 0;
                self.render_add(host, true);
                host.emit(Event::SourceKindStepOpened { kind: other.to_string() });
            }
            other => log::warn!("Add a source: no step for the kind {other}"),
        }
    }

    /// Adds a source a plugin offers already (back in the picker if it was removed or hidden) and picks it.
    fn add_offered(&mut self, host: &mut dyn Host, source: &str) {
        self.close_add(host);
        // What's found on this computer is listed by itself
        if self.sources.iter().any(|s| s.id == source && s.about.added) {
            self.conn().add_source(source);
        }
        self.show_added(host, source);
    }

    /// A source just added is picked, unless the shown camera streams: then it waits in the list, as a newly paired phone does.
    fn show_added(&mut self, host: &mut dyn Host, source: &str) {
        self.conn().set_visible(source, true);
        host.save_now();
        let shown = host.focused_source_id().or_else(|| self.conn().selected_id.clone());
        let taken = shown.as_deref() != Some(source) && host.is_streaming_from(shown.as_deref()) && !host.is_streaming_from(Some(source));
        self.refresh_picker(host);
        if !taken || host.adding_to_place() {
            self.select(host, Some(source), false, true);
        }
    }

    /// One step back: from a kind's step to its system's list, from there (or with only one way in the list) to the first screen. The
    /// pairing offer is withdrawn.
    fn add_back(&mut self, host: &mut dyn Host) {
        self.end_pairing(host);
        if self.add_kind.is_empty() {
            self.add_system.clear();
        } else {
            if self.add_system.is_empty() {
                // Opened straight on the step
                let systems = self.add_kinds().into_iter().find(|k| k.id == self.add_kind).map(|k| k.systems).unwrap_or_default();
                self.add_system = systems.into_iter().find(|named| self::systems().iter().any(|s| s.id == named)).unwrap_or_default();
            }
            if self.ways(&self.add_system).len() < 2 {
                self.add_system.clear();
            }
        }
        self.add_kind.clear();
        self.render_add(host, true);
    }

    fn on_usb_state(&mut self, host: &mut dyn Host, data: &Value) {
        let Ok(states) = serde_json::from_value::<Vec<UsbDevice>>(data.clone()) else { return };
        let idle = self.usb_idle_text();
        let Some(add) = self.add.as_mut() else { return };
        if add.paired.is_some() || add.offer.is_none() {
            return;
        }
        let usable = usable(&states);
        add.usb_states = states;
        if add.chosen.as_ref().is_some_and(|c| !usable.iter().any(|(s, _)| s == c)) {
            add.chosen = None;
        }
        let name_of = |serial: &str| usable.iter().find(|(s, _)| s == serial).map(|(_, n)| n.clone()).unwrap_or_default();
        // However adb fails it (another adb, the phone switched away), the step ends instead of waiting for ever
        if let Some(chosen) = add.chosen.clone().filter(|_| add.chosen_at.elapsed().as_secs_f64() >= USB_PAIR_WAIT_S) {
            let text = if add.reached.load(std::sync::atomic::Ordering::SeqCst) {
                tr("{phone} didn't pair. Open Telescope on it, keep it on screen and click Pair again.")
            } else {
                tr("Couldn't reach {phone} through adb. Unplug it, plug it back in and click Pair again.")
            };
            log::info!("Pairing over USB stopped waiting: {}", if add.reached.load(std::sync::atomic::Ordering::SeqCst) { "the phone didn't answer" } else { "no offer got through adb" });
            add.gave_up = Some((chosen.clone(), text.field("phone", name_of(&chosen))));
            add.chosen = None;
        }
        if add.gave_up.as_ref().is_some_and(|(s, _)| !usable.iter().any(|(u, _)| u == s)) {
            add.gave_up = None;
        }
        if let Some(chosen) = add.chosen.clone() {
            add.usb_text = tr("Pairing {phone}. Keep the app open.").field("phone", name_of(&chosen));
            add.usb_kind = "status_dim";
            self.send_offer(&chosen);
        } else if let Some((_, text)) = &add.gave_up {
            add.usb_text = text.clone();
            add.usb_kind = "status_warn";
        } else if !usable.is_empty() {
            add.usb_text = tr("Pick a phone to pair over USB.");
            add.usb_kind = "status_dim";
        } else if add.usb_states.iter().any(|d| d.state == "unauthorized") {
            add.usb_text = tr(ALLOW_USB_DEBUGGING);
            add.usb_kind = "status_warn";
        } else {
            add.usb_text = idle;
            add.usb_kind = "status_dim";
        }
        self.render_add(host, self.add_open);
    }

    fn send_offer(&mut self, serial: &str) {
        let Some(add) = self.add.as_mut() else { return };
        let Some(offer) = add.offer.clone() else { return };
        if add.last_offer.get(serial).is_some_and(|t| t.elapsed().as_secs_f64() < OFFER_AGAIN_S) {
            return;
        }
        add.last_offer.insert(serial.to_string(), Instant::now());
        let (serial, reached) = (serial.to_string(), add.reached.clone());
        self.work.start(move || {
            if offer.offer_to(&serial, crate::adb::pair_broadcast_package()) {
                reached.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
    }

    fn pick_usb(&mut self, host: &mut dyn Host, serial: &str) {
        let Some(add) = self.add.as_mut() else { return };
        if add.paired.is_some() {
            return;
        }
        add.chosen = Some(serial.to_string());
        (add.chosen_at, add.reached, add.gave_up) = (Instant::now(), Arc::default(), None);
        add.last_offer.remove(serial);
        let states = json!(add.usb_states);
        self.on_usb_state(host, &states);
    }

    fn get_adb(&mut self, host: &mut dyn Host) {
        let Some(add) = self.add.as_mut() else { return };
        if self.downloader.running() {
            return;
        }
        if !add.confirming {
            // confirm(): Google's software, so their licence applies. Slint's Text has no links, so it's cut around its link
            add.confirming = true;
            let question = tr("Telescope can download adb from Google (about {size}) and save it for your user. adb is Google's software and their Android SDK License applies (<a href=\"{url}\">read it here</a>).<br><br>Wi-Fi works without adb.")
                .field("size", adb_download::APPROX_SIZE).field("url", adb_download::LICENSE_URL);
            let (before, licence) = match around_link(&question, adb_download::LICENSE_URL).map(out_of_brackets) {
                Some((before, link, tail, after)) => (before, Some((link, tail, after))),
                None => (without_links(&question), None),
            };
            add.usb_text = format!("{} {}", tr("USB needs adb, Google's tool for talking to Android phones."), before.trim_end());
            add.licence = licence;
            add.usb_kind = "status_dim";
            add.usb_action = tr("Agree and download");
            self.render_add(host, true);
            return;
        }
        add.confirming = false;
        add.licence = None;
        add.usb_action.clear();
        add.usb_pick_action.clear();
        add.usb_text = tr("Getting adb from Google…");
        self.run_adb_job(None);
        self.render_add(host, true);
    }

    /// Pick an adb.exe or platform-tools zip instead, after a download that failed (pick_and_start).
    fn pick_adb(&mut self, host: &mut dyn Host) {
        if self.downloader.running() {
            return;
        }
        self.adb_asked = host.pick_file(&FileDialog {
            kind: FileDialogKind::Open, title: tr("Pick {file} or the platform-tools zip").field("file", adb_download::Target::here().exe), start: String::new(),
            filters: vec![tr("{file} or platform-tools zip ({file} *.zip)").field("file", adb_download::Target::here().exe)],
        });
    }

    fn adb_picked(&mut self, host: &mut dyn Host, path: &str) {
        let Some(add) = self.add.as_mut() else { return };
        add.usb_text = tr("Copying adb…");
        add.usb_kind = "status_dim";
        add.usb_action.clear();
        add.usb_pick_action.clear();
        let path = std::path::PathBuf::from(path);
        self.run_adb_job(Some(Arc::new(move |_| adb_download::use_own_adb(&path, None))));
        self.render_add(host, true);
    }

    fn run_adb_job(&self, job: Option<adb_download::DownloadJob>) {
        let (progress_poster, done_poster) = (self.poster.clone(), self.poster.clone());
        self.downloader.start(job, Box::new(move |msg| {
            if let Some(p) = &progress_poster {
                p.post(P_ADB_PROGRESS, json!(msg));
            }
        }), Box::new(move |result| {
            if let Some(p) = &done_poster {
                p.post(P_ADB, match result {
                    Ok(_) => json!({"ok": true}),
                    Err(detail) => json!({"ok": false, "detail": detail}),
                });
            }
        }));
    }

    fn on_adb(&mut self, host: &mut dyn Host, data: &Value) {
        // Closed meanwhile: opening it again starts USB if adb is there
        let Some(add) = self.add.as_mut() else { return };
        if add.paired.is_some() || add.offer.is_none() {
            return;
        }
        if data["ok"].as_bool() == Some(true) {
            self.start_usb(host);
        } else if let Some(add) = self.add.as_mut() {
            // Python's two links, as buttons
            let links = tr("<a href=\"{get}\">Try again</a> or <a href=\"{pick}\">pick an adb you already have</a>.");
            add.usb_text = data["detail"].as_str().unwrap_or_default().to_string();
            add.usb_kind = "status_err";
            add.usb_action = link_label(&links, "{get}").unwrap_or_else(|| tr("Try again"));
            add.usb_pick_action = link_label(&links, "{pick}").map(|l| capitalised(&l)).unwrap_or_default();
            add.confirming = true; // they agreed already
        }
        self.render_add(host, true);
    }

    fn close_add(&mut self, host: &mut dyn Host) {
        log::debug!("Add a source closed");
        self.end_pairing(host);
        self.add_kind.clear();
        self.render_add(host, false);
        self.sync_guide(host);
        host.emit(Event::AddSourceClosed);
    }

    /// Withdraws the pairing offer (taking in a phone that paired a moment before) and stops watching for a cable.
    fn end_pairing(&mut self, host: &mut dyn Host) {
        self.cancel_network();
        self.end_cable();
        host.cancel_schedule(T_CABLE);
        // Revoke the offer, then take in a phone that paired a moment before: it saved its token already
        if let Some(offer) = self.add.take().and_then(|add| add.offer.clone()) {
            offer.revoke();
            while let Some(phone) = offer.poll() {
                if !self.replaces_pin(&phone) {
                    self.phone_paired(host, phone);
                }
            }
        }
        host.cancel_schedule(T_PAIR_POLL);
        host.cancel_schedule(T_PAIR_USB);
        host.cancel_schedule(T_FIREWALL);
    }

    fn poll_pairing(&mut self, host: &mut dyn Host) {
        let Some(add) = self.add.as_mut() else { return };
        let Some(offer) = add.offer.clone() else { return };
        let Some(phone) = offer.poll() else {
            // Opened without a network, it has no code to show until there is one. A phone being paired over USB keeps the offer it has
            let offline = add.qr.1 == 0 && add.chosen.is_none() && !add.confirming;
            if self.add_open && self.add_kind == "phone" && offline && self.net_flow.is_none() && add.addresses != own_addresses() {
                self.end_pairing(host);
                return self.open_add_phone(host);
            }
            host.schedule(PAIR_POLL_MS, T_PAIR_POLL);
            return;
        };
        offer.revoke();
        add.offer = None;
        let other = self.replaces_pin(&phone);
        let saved_name = self.conn().phone(Some(&phone.id)).map(|p| p.name.clone()).unwrap_or_default();
        let Some(add) = self.add.as_mut() else { return };
        if other {
            // The code is used up, so the step has nothing else left to say
            add.qr = (Vec::new(), 0);
            add.wifi_text = tr("{phone} has changed since you paired it. Remove it in Settings under Sources, then add it again.").field("phone", &saved_name);
            (add.usb_text, add.usb_action, add.usb_pick_action) = Default::default();
        } else {
            log::info!("Paired with {} ({})", phone.name, phone.id);
            add.paired = Some(phone.name.clone());
        }
        // The picks go with the rest of the pairing
        add.usb_states.clear();
        add.chosen = None;
        host.cancel_schedule(T_PAIR_USB);
        host.cancel_schedule(T_FIREWALL);
        self.render_add(host, self.add_open);
        if !other {
            self.phone_paired(host, phone);
        }
    }

    /// A phone paired: it's saved at once. A new one with an earlier one's name may be that phone again, which takes a check first.
    pub fn phone_paired(&mut self, host: &mut dyn Host, phone: PairedPhone) {
        // Looked at before the new phone is picked, which drops the picked one's last check
        let alike: Vec<(PairedPhone, Option<PhoneStatus>)> = {
            let c = self.conn();
            let known = c.phone(Some(&phone.id)).is_some();
            let checked = |old: &PairedPhone| c.resolution.as_ref().filter(|_| c.selected_id.as_deref() == Some(old.id.as_str())).map(|r| r.status);
            c.phones.iter().filter(|old| !known && c.own_name(old) == phone.name && !host.is_streaming_from(Some(&old.id)))
                .map(|old| (old.clone(), checked(old))).collect()
        };
        let new = phone.id.clone();
        let first = self.guide && self.conn().phones.is_empty();
        self.finish_pairing(host, phone);
        if first {
            // The checklist takes it from here, so the dialog doesn't wait for a Done
            if self.add_open {
                self.close_add(host);
            }
            host.emit(Event::Posted { owner: GUIDE.into(), token: FIRST_PHONE.into(), data: Value::Null });
        }
        if alike.is_empty() {
            return;
        }
        let link = self.link.clone();
        self.spawn(P_EARLIER, move || {
            let statuses: HashMap<String, PhoneStatus> = alike.into_iter()
                .map(|(old, status)| (old.id.clone(), status.unwrap_or_else(|| link.check(&old, RoutePreference::Auto).status))).collect();
            json!({"new": new, "statuses": statuses})
        });
    }

    fn on_earlier(&mut self, host: &mut dyn Host, data: &Value) {
        let statuses: HashMap<String, PhoneStatus> = serde_json::from_value(data["statuses"].clone()).unwrap_or_default();
        let Some(phone) = self.conn().phone(data["new"].as_str()).cloned() else { return };
        let old = self.conn().earlier_install(&phone, |pid| host.is_streaming_from(Some(pid)), |old| statuses.get(&old.id).copied());
        let Some(old) = old else { return };
        let name = old.name.clone();
        let issue = Issue {
            title: tr("Same phone?"),
            text: tr("Is this {name} again?").field("name", &name) + " " + &tr("{name} paired as a new phone. This happens after Telescope is reinstalled on the phone or the app's data is cleared. Yes moves {name}'s settings and presets to the new entry and removes the old one.").field("name", &name),
            actions: vec![IssueAction { label: tr("Yes"), does: IssueDoes::Plugin { id: "same_phone:yes".into() } },
                          IssueAction { label: tr("No"), does: IssueDoes::Plugin { id: "same_phone:no".into() } }],
            kind: "info".into(), details: String::new(), tell_dismiss: true,
        };
        host.show_issue("same_phone", issue.clone(), Until::Cleared);
        self.same_phone = Some(SamePhone { new: phone.id, old: old.id, issue });
    }

    /// No (or no answer) leaves both phones in the list. Yes gives the new one the old one's place and settings.
    fn answer_same_phone(&mut self, host: &mut dyn Host, same: bool) {
        let Some(SamePhone { new, old, issue }) = self.same_phone.take() else { return };
        host.clear_issue(Some("same_phone"), Some(&issue));
        if !same || !self.conn().take_over(&old, &new) {
            return;
        }
        log::info!("A phone paired with a new id; moving its settings over");
        self.clear_unreachable(host, &old);
        host.move_device_settings(&old, &new);
        host.emit(Event::Custom { name: telescope_core::event::SOURCE_MOVED.into(), data: json!({"old": old, "new": new}) });
        if self.active_key.as_deref() == Some(old.as_str()) {
            self.active_key = Some(new.clone()); // the panels hold its settings already, now the new id's
        }
        self.sync_presence();
        let picked = self.conn().selected_id.clone();
        if picked.as_deref() == Some(old.as_str()) {
            self.select(host, Some(&new), true, false);
        } else {
            self.refresh_picker(host);
        }
        host.save_now();
    }

    fn finish_pairing(&mut self, host: &mut dyn Host, phone: PairedPhone) {
        let pid = phone.id.clone();
        self.forgot.ids.remove(&pid);
        self.forgot.checked.remove(&pid);
        self.clear_unreachable(host, &pid);
        let paired = self.conn().on_phone_paired(phone, |id| host.is_streaming_from(Some(id)));
        if let Some((_, serial)) = self.cable_paired.take().filter(|(id, _)| *id == pid) {
            self.cable_is_known(host, &pid, &serial);
        }
        self.sync_presence();
        let shown = host.focused_source_id().or_else(|| self.conn().selected_id.clone());
        if shown.is_none() || shown.as_deref() == Some(pid.as_str()) || !host.is_streaming_from(shown.as_deref()) {
            self.select(host, Some(&pid), true, false); // one streaming next to others gets the panels
        } else {
            self.refresh_picker(host); // the shown card streams: the new phone waits in the list
        }
        self.has_source(host);
        if paired.reconnect {
            host.reconnect_source(&pid); // its running stream still holds the old token
        }
        host.save_now();
    }

    /// Edit on a row: a phone's name is its own, any other source's is kept as a name of ours.
    fn rename_source(&mut self, host: &mut dyn Host, id: &str, name: &str) {
        if self.conn().phone(Some(id)).is_some() {
            self.rename_phone(host, id, name);
            return;
        }
        self.conn().rename_source(id, name);
        host.save_now();
        self.refresh_picker(host);
    }

    /// Colour in a row's menu: "" goes back to the colour of its kind.
    fn colour_source(&mut self, host: &mut dyn Host, id: &str, colour: &str) {
        self.conn().colour_source(id, colour);
        host.save_now();
        self.refresh_picker(host);
    }

    /// The eye on a row: shows the source in the picker again, or keeps it out.
    fn set_visible(&mut self, host: &mut dyn Host, id: &str, visible: bool) {
        self.conn().set_visible(id, visible);
        host.save_now();
        self.refresh_picker(host);
    }

    /// Remove on a row, once asked. One that streams is stopped first, while its phone can still be told, and goes once it has.
    fn remove_row(&mut self, host: &mut dyn Host, id: &str) {
        if !host.is_streaming_from(Some(id)) {
            return self.remove_idle(host, id);
        }
        if !self.removing.iter().any(|r| r == id) {
            self.removing.push(id.to_string());
        }
        host.stop_stream(Some(id));
    }

    /// The sources that were to go and have stopped.
    fn remove_stopped(&mut self, host: &mut dyn Host) {
        let (stopped, still): (Vec<String>, Vec<String>) = std::mem::take(&mut self.removing).into_iter().partition(|id| !host.is_streaming_from(Some(id)));
        self.removing = still;
        stopped.iter().for_each(|id| self.remove_idle(host, id));
    }

    /// A phone is unpaired, a browser that streamed is forgotten and the Browser camera is taken off the list.
    fn remove_idle(&mut self, host: &mut dyn Host, id: &str) {
        if self.remembered.iter().any(|r| r.id == id) {
            self.conn().colour_source(id, "");
            host.emit(Event::ForgetSourceRequested { source_id: id.to_string() });
        } else if self.conn().phone(Some(id)).is_some() {
            self.forget_phone(host, id);
        } else {
            if self.offered(id).is_some() {
                self.conn().add_source(id); // Listed for the moment, so removing it picks another source like any added one
            }
            self.remove_added_source(host, id);
            // The Browser camera's link ends with it, and its place in the Cameras window empties
            host.emit(Event::ForgetSourceRequested { source_id: id.to_string() });
        }
        self.refresh_sources(host);
    }

    /// A camera that streams on when id goes: picked next, as picking one that doesn't stream would stop the ones that do.
    fn live_next_to(host: &dyn Host, id: &str) -> Option<String> {
        let shown = host.focused_source_id().filter(|s| s != id && host.is_streaming_from(Some(s)));
        shown.or_else(|| host.background_streams().into_iter().map(|s| s.source_id).find(|s| s != id))
    }

    fn remove_added_source(&mut self, host: &mut dyn Host, id: &str) {
        let live = Self::live_next_to(host, id);
        let reselect = self.conn().remove_source(id);
        if let Some(next) = reselect.map(|first| live.or(first)) {
            self.active_key = None;
            self.select(host, next.as_deref(), false, false);
            if next.is_none() {
                host.switch_device(None, None);
            }
        }
        host.save_now();
        self.refresh_picker(host);
        self.render(host);
    }

    pub fn rename_phone(&mut self, host: &mut dyn Host, pid: &str, name: &str) {
        if self.conn().rename_phone(pid, name) {
            self.refresh_picker(host);
            host.save_now();
            self.render(host);
        }
    }

    pub fn set_computer_name(&mut self, host: &mut dyn Host, name: &str) {
        self.conn().set_computer_name(name);
        host.save_now();
        self.refresh_sources(host);
    }

    pub fn forget_phone(&mut self, host: &mut dyn Host, pid: &str) {
        let live = Self::live_next_to(host, pid);
        let Some((phone, reselect)) = self.conn().forget_phone(pid) else { return };
        let reselect = reselect.map(|first| live.or(first));
        self.sync_presence();
        self.clear_unreachable(host, pid);
        let link = self.link.clone();
        // Unpair on the phone too when it's reachable, so it stops accepting a forgotten computer
        self.work.start(move || link.unpair(&phone));
        match reselect {
            Some(next) => {
                self.active_key = None; // nothing to save back: its settings are being deleted
                self.select(host, next.as_deref(), false, false);
                if next.is_none() {
                    // select saw no change of profile, but the shell still holds the forgotten phone as picked
                    host.switch_device(None, None);
                }
            }
            None => self.refresh_picker(host),
        }
        host.forget_device_settings(pid);
        host.save_now();
        if self.same_phone.as_ref().is_some_and(|s| s.new == pid || s.old == pid) {
            self.answer_same_phone(host, false); // one of the two is gone, so there's nothing left to ask
        }
    }

    /// A browser (or other source) being forgotten while picked: its settings go, so nothing is saved back under it.
    fn forget_picked_source(&mut self, host: &mut dyn Host, sid: &str) {
        if self.conn().pending_pick.as_deref() == Some(sid) {
            self.conn().pending_pick = None;
        }
        if self.conn().selected_id.as_deref() != Some(sid) {
            return;
        }
        self.active_key = None;
        if let Some(live) = Self::live_next_to(host, sid) {
            return self.select(host, Some(&live), false, false);
        }
        self.select(host, None, false, false);
        host.switch_device(None, None);
    }

    /// switch: picked by hand mid-stream, so the stream moves to pid instead of just stopping.
    pub fn select(&mut self, host: &mut dyn Host, pid: Option<&str>, force: bool, switch: bool) {
        let (same, streaming) = {
            let c = self.conn();
            (c.selected_id.as_deref() == pid, c.streaming)
        };
        if same && pid.is_some() && self.conn().pending_pick.take().is_some() {
            host.pick_shown(); // picking the phone already shown still overrules a waiting saved pick
            host.schedule_save();
        }
        if same && !force {
            return;
        }
        if !same && host.pick_source(pid) {
            self.refresh_picker(host); // the host took it from here (it streams already, or replaces one of several)
            return;
        }
        let mut restart = false;
        if streaming && !same {
            host.stop_stream(None);
            restart = switch;
        }
        self.mark_selected(host, pid);
        self.activate_profile(host, pid);
        self.show_selection(host);
        if restart {
            host.start_stream(true);
        }
    }

    /// Takes down the banner of a Start pressed before there was a source.
    fn has_source(&mut self, host: &mut dyn Host) {
        if let Some(issue) = self.no_phone_issue.take() {
            host.clear_issue(Some("start"), Some(&issue));
        }
    }

    fn mark_selected(&mut self, host: &mut dyn Host, pid: Option<&str>) {
        self.conn().mark_selected(pid);
        if pid.is_some() {
            self.has_source(host);
        }
        self.update_note = None;
        host.schedule_save(); // the next start picks what is picked here
        self.refresh_picker(host);
    }

    fn activate_profile(&mut self, host: &mut dyn Host, key: Option<&str>) {
        if key == self.active_key.as_deref() {
            return;
        }
        let prev = std::mem::replace(&mut self.active_key, key.map(str::to_string));
        host.switch_device(prev.as_deref(), key);
    }

    fn show_selection(&mut self, host: &mut dyn Host) {
        self.render(host);
        self.announce_source(host);
        self.check_status(host);
    }

    /// The host moved the panels to pid's stream and swapped the settings itself: show it as picked.
    pub fn show_selected(&mut self, host: &mut dyn Host, pid: Option<&str>) {
        if self.conn().selected_id.as_deref() == pid {
            return;
        }
        self.mark_selected(host, pid);
        self.active_key = pid.map(str::to_string);
        self.show_selection(host);
    }

    fn on_udp(&mut self, host: &mut dyn Host, on: bool) {
        if self.conn().udp_off != on {
            return;
        }
        {
            let mut conn = self.conn();
            (conn.udp, conn.udp_off) = (on, !on);
        }
        host.schedule_save();
        self.refresh_transport(host);
    }

    /// Takes over the format the shown phone's Stream output has now.
    fn read_format(&self, host: &dyn Host) {
        if let Some(cfg) = host.plugin_config("stream_output") {
            self.shared.set_format(connection::stream_format(Some(&cfg), true));
        }
    }

    fn refresh_transport(&mut self, host: &mut dyn Host) {
        // What Stream output says now, not what the stream opened with
        self.read_format(host);
        let format = self.shared.format();
        if self.conn().transport_needs_reconnect(format) {
            host.reconnect_stream();
        }
    }

    fn on_posted(&mut self, host: &mut dyn Host, token: &str, data: &Value) {
        match token {
            P_RESOLVED => self.on_resolved(host, data),
            P_PROBED => self.on_probed(host, data),
            P_USB => self.on_usb_available(host, data),
            P_USB_FORWARD => self.on_usb_forward(host, data),
            P_USB_STATE => self.on_usb_state(host, data),
            P_EARLIER => self.on_earlier(host, data),
            P_NET_LOOK => self.on_net_look(data),
            P_ADB => self.on_adb(host, data),
            P_ADB_PROGRESS => {
                if let Some(add) = self.add.as_mut() {
                    add.usb_text = data.as_str().unwrap_or_default().to_string();
                    add.usb_kind = "status_dim";
                }
                self.render_add(host, self.add_open);
            }
            P_VCAM => self.on_vcam(host, data),
            P_NET_ASKED => self.on_net_asked(host, data),
            P_NET_ANSWER => self.on_net_answer(host, data),
            P_USB_LOOK => self.on_usb_look(host, data),
            P_CABLE_LOOK => self.on_cable_look(host, data),
            P_CABLE_ACCESS => self.on_cable_access(host, data),
            P_CABLE_PHONES => self.on_cable_phones(host, data),
            P_CABLE_SET_UP => self.on_cable_set_up(host, data),
            P_CABLE_NEWS => self.on_cable_news(host, data),
            P_FIREWALL => {
                if let Some(add) = self.add.as_mut() {
                    add.firewall = serde_json::from_value(data.clone()).ok().flatten();
                    self.render_add(host, self.add_open);
                }
            }
            GUIDE_ASKS => self.on_guide(host, data),
            P_FIREWALL_ALLOWED => self.on_firewall_allowed(host, data),
            POST_PRESENCE => self.presence_tick(host),
            P_UPDATED => {
                self.updating_phone = false;
                self.update_note = Some(if data["ok"].as_bool() == Some(true) {
                    ("status_ok".into(), tr("Phone app updated. Open Telescope on the phone."))
                } else {
                    ("status_err".into(), data["detail"].as_str().unwrap_or_default().to_string())
                });
                self.render(host);
                self.check_status(host);
            }
            POST_CHANGED => {
                if data["save"].as_bool() == Some(true) {
                    host.schedule_save();
                }
                // Start's own check counts too
                let res = self.conn().resolution.clone();
                if let Some(res) = res {
                    self.drop_stale_update_note(&res);
                }
                self.render(host);
            }
            POST_START_PROBLEM => {
                if let Ok(problem) = serde_json::from_value(data.clone()) {
                    self.render(host);
                    self.show_start_problem(host, problem);
                }
            }
            _ => {}
        }
    }

    fn on_timer(&mut self, host: &mut dyn Host, token: &str) {
        match token {
            T_POLL => {
                host.schedule(STATUS_POLL.as_millis() as u64, T_POLL);
                let now = self.now();
                let selected = self.conn().selected_id.clone();
                if selected.as_deref().and_then(|id| self.link.presence_generation(id)).is_none() {
                    let check = self.conn().poll_status(now);
                    self.run_check(check);
                }
            }
            T_USB_WATCH => self.watch_usb(host),
            T_MOVED => self.follow_moved(host),
            T_LOOK => {
                host.schedule(LOOK_MS, T_LOOK);
                self.look(host);
            }
            T_PAIR_POLL => self.poll_pairing(host),
            T_CABLE => self.cable_tick(host),
            T_FIREWALL => self.firewall_tick(host),
            T_PAIR_USB if self.add.as_ref().is_some_and(|a| a.paired.is_none() && a.offer.is_some()) => {
                host.schedule(PAIR_USB_POLL.as_millis() as u64, T_PAIR_USB);
                self.poll_usb();
            }
            _ => {}
        }
    }

    fn shows(&self, host: &dyn Host, sid: &str) -> bool {
        sid == host.focused_source_id().unwrap_or_default()
    }

    fn pick_options(&self) -> Vec<(String, String)> {
        self.picker_entries().into_iter().map(|(id, name, _, _)| (id, name)).collect()
    }
}

/// What the card shows besides the model.
pub struct CardCtx {
    /// The picked StreamSource's name, when a source rather than a phone is picked.
    pub source: Option<String>,
    /// How that source says it is doing (kind, a few words, the whole sentence), when it has a problem to name.
    pub status: Option<(String, String, String)>,
    /// What to do on the other end while it waits ("" for nothing).
    pub hint: String,
    pub update_note: Option<(String, String)>,
    pub updating_phone: bool,
    pub apk_bundled: bool,
    pub adb_available: bool,
}

/// The card's properties from the model (_render).
pub fn card_props(c: &Connection, ctx: &CardCtx) -> Value {
    let mut p = Map::new();
    let Some(phone) = c.selected_phone() else {
        // Anything but a phone has one status line: how it is doing, and the problem when a webcam can't be opened
        let live = c.streaming && c.connected && !c.lost;
        let (kind, text, note) = match (&ctx.source, &ctx.status) {
            (_, Some((kind, text, detail))) => (if kind == "err" { "status_err" } else { "status_warn" }, text.clone(), detail.clone()),
            (None, None) => ("status_dim", tr("No source yet"), String::new()),
            (Some(_), None) if live => ("status_ok", tr_ctx("status", "Streaming"), String::new()),
            (Some(source), None) if c.streaming => ("status_dim", tr("Waiting for {source}").field("source", source), String::new()),
            (Some(_), None) => ("status_dim", tr("Ready"), String::new()),
        };
        p.insert("status-kind".into(), json!(kind));
        p.insert("status-text".into(), json!(text));
        for (k, v) in [("using-shown", false), ("route-shown", false), ("switch-usb-shown", false), ("update-shown", false), ("route-row-shown", false)] {
            p.insert(k.into(), json!(v));
        }
        let note = if note.is_empty() && ctx.source.is_some() && ctx.status.is_none() && !live { ctx.hint.clone() } else { note };
        p.insert("note-text".into(), json!(note));
        return Value::Object(p);
    };
    let res = c.resolution.as_ref();
    let (mut kind, mut text) = status_line(res);
    if c.streaming {
        (kind, text) = if c.lost {
            ("status_warn", tr("Reconnecting"))
        } else if c.connected {
            ("", match c.stream_route() {
                Some(r) if is_usb(&r) => tr("Streaming over USB"),
                Some(_) => tr("Streaming over Wi-Fi"),
                None => tr_ctx("status", "Streaming"),
            })
        } else {
            ("status_dim", tr("Connecting"))
        };
    }
    let route = if c.streaming { c.stream_route() } else { res.and_then(|r| r.route.clone()) };
    let mut note = String::new();
    if let (Some(res), false) = (res, c.streaming) {
        note = problem_text(res, &phone.name, ctx.adb_available);
        if note.is_empty() {
            note = connection::not_using_usb(res).unwrap_or_default();
        }
    }
    let mut note_kind = "status_dim".to_string();
    if let Some((k, t)) = &ctx.update_note {
        note_kind = k.clone();
        note = t.clone();
    } else if ctx.updating_phone {
        note = tr("Updating the phone app over USB…");
    }
    if let Some((_, why)) = c.camera_error.as_ref().filter(|(id, _)| c.streaming && *id == phone.id) {
        (note_kind, note) = ("status_warn".into(), why.clone());
    }
    let action = if c.streaming { None } else { outdated_action(res, ctx.apk_bundled, ctx.adb_available) };
    if action == Some(Fix::UpdateOverUsb) && ctx.update_note.is_none() && !ctx.updating_phone {
        note = tr("The Telescope app on {phone} is older than this one.").field("phone", &phone.name); // the button is the how
    }
    let preference = c.pending_route.unwrap_or(c.route_pref);
    json!({
        "status-kind": kind, "status-text": text,
        "using-text": route_text(route.as_ref()), "using-shown": route.is_some(),
        "route-shown": true, "route-row-shown": true, "several-phones": c.phones.len() > 1, "route-current": route_index(preference),
        "note-text": note, "note-kind": note_kind,
        "help-text": if !c.streaming && res.is_some_and(|r| r.status == PhoneStatus::Unreachable && !r.no_network && !r.other_app && !r.other_telescope) { tr("What to try") } else { String::new() },
        "switch-usb-shown": c.switch_usb_visible && c.streaming,
        "update-shown": action.is_some(),
        "update-text": action.map(Fix::label).unwrap_or_default(),
        "update-enabled": !ctx.updating_phone,
    })
}

fn route_index(preference: RoutePreference) -> i64 {
    match preference {
        RoutePreference::Auto => 0,
        RoutePreference::Usb => 1,
        RoutePreference::Wifi => 2,
    }
}

fn route_of_index(i: i64) -> RoutePreference {
    match i {
        1 => RoutePreference::Usb,
        2 => RoutePreference::Wifi,
        _ => RoutePreference::Auto,
    }
}

fn fix_does(fix: Fix, source_id: &str) -> IssueDoes {
    match fix {
        Fix::AddPhone => IssueDoes::Plugin { id: "add_phone".into() },
        Fix::UpdateDesktop | Fix::UpdateOverUsb => IssueDoes::Plugin { id: "update".into() },
        Fix::SwitchToAutomatic => IssueDoes::StartAgain { source_id: Some(source_id.into()), before: Some("switch_auto".into()) },
        Fix::TryAgain => IssueDoes::StartAgain { source_id: Some(source_id.into()), before: None },
    }
}

/// Text with its <a href="..."> tags taken out.
/// The link on the USB line, with its address and the rest of its sentence: adb's licence while that's asked, how to turn on USB
/// debugging while the line asks for it, else none.
fn usb_link(add: &AddPhone) -> (String, String, String) {
    if let Some((text, tail, _)) = &add.licence {
        return (text.clone(), adb_download::LICENSE_URL.into(), tail.clone());
    }
    if [USB_NEEDS_DEBUGGING, USB_DEBUGGING_OR_CABLE, ALLOW_USB_DEBUGGING].iter().any(|t| tr(t) == add.usb_text) {
        return (tr("How to turn on USB debugging"), site_page(USB_DEBUGGING_PAGE), String::new());
    }
    Default::default()
}

fn without_links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else { return out + &rest[start..] };
        rest = &rest[start + end + 1..];
    }
    out + rest
}

/// What the link to target says, in a text with <a href="target"> in it.
fn link_label(text: &str, target: &str) -> Option<String> {
    let open = format!("<a href=\"{target}\">");
    let start = text.find(&open)? + open.len();
    Some(text[start..].split("</a>").next()?.to_string())
}

/// A text cut around its <a href="target">: what's before it, its words, the rest of that line and what's after a <br><br>.
fn around_link(text: &str, target: &str) -> Option<(String, String, String, String)> {
    let (before, rest) = text.split_once(&format!("<a href=\"{target}\">"))?;
    let (link, rest) = rest.split_once("</a>")?;
    let (tail, after) = rest.split_once("<br><br>").unwrap_or((rest, ""));
    Some((before.to_string(), link.to_string(), tail.to_string(), after.to_string()))
}

/// around_link's parts with a link that stands in brackets taken out of them, for a window that shows it on a line of its own.
fn out_of_brackets((before, link, tail, after): (String, String, String, String)) -> (String, String, String, String) {
    let inside = before.strip_suffix(['(', '（']).zip(tail.strip_prefix([')', '）']));
    match inside {
        Some((before, tail)) => (format!("{}{tail}", before.trim_end()), capitalised(&link), String::new(), after),
        None => (before, link, tail, after),
    }
}

/// The first letter in capitals: a link from the middle of a sentence, shown as a button.
fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().collect::<String>() + chars.as_str())
}

/// A banner button that copies command (copy_action).
fn copy_action(command: &str) -> IssueAction {
    IssueAction { label: tr("Copy command"), does: IssueDoes::OpenUrl { url: format!("copy:{command}") } }
}

/// Whether a source's or a found one's id is this kind's.
fn of_kind(id: &str, kind: &str) -> bool {
    id.strip_prefix(kind).is_some_and(|rest| rest.starts_with(':'))
}

/// One row of Your sources or Plugged in. `removable` rows ask first, with confirm.
#[allow(clippy::too_many_arguments)]
fn source_row(id: &str, name: &str, sub: &str, icon: &str, status: (&str, &str), editable: bool, removable: bool, hidden: bool, confirm: String, confirm_title: String) -> Value {
    json!({"id": id, "name": name, "sub": sub, "icon": icon, "status": status.0, "status-kind": status.1,
           "editable": editable, "removable": removable, "hideable": true, "hidden": hidden,
           "address-editable": false,
           "more-label": tr("More for {name}").field("name", name),
           "eye-label": if hidden { tr("Show {name} in the picker").field("name", name) } else { tr("Hide {name} from the picker").field("name", name) },
           "confirm-title": confirm_title, "confirm": confirm})
}

/// Plugged-in phones that allow USB debugging, as (serial, name).
fn usable(states: &[UsbDevice]) -> Vec<(String, String)> {
    states.iter().filter(|d| d.state == "device")
        .map(|d| (d.serial.clone(), if d.model.is_empty() { d.serial.clone() } else { d.model.clone() })).collect()
}

/// The QR code's dark cells and size, shared with the other cards that show one.
pub use telescope_core::qr::encode as qr;

impl Plugin for ConnectionPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Devices and connection").into(),
            about: n_("Pairing phones, picking a device and connecting to a phone over Wi-Fi or USB.").into(),
            category: "sources".into(),
            icon: "connection".into(),
            pinned: true,
            required: true,
            ..Default::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.poster = host.poster();
        self.shared.set_poster(self.poster.clone());
        self.adb_available = self.link.adb_available();
        self.apk_bundled = self.link.bundled_apk().is_some();
        host.schedule(STATUS_POLL.as_millis() as u64, T_POLL);
        host.schedule(LOOK_MS, T_LOOK);
        let shared = self.shared.clone();
        self.link.presence_wake(Some(Arc::new(move || shared.wake_presence())));
        self.sync_presence();
        self.link.presence_hint();
        self.catch_up(host);
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
        // sync_active_profile: the restored selection, so the first real change is the one that switches profiles
        let (selected, waiting) = {
            let c = self.conn();
            (c.selected_id.clone(), c.pending_pick.is_some())
        };
        if waiting {
            // The panels hold the settings of the saved pick, which isn't here yet: the one shown until then gets its own
            host.stand_in(selected.as_deref());
        }
        self.active_key = selected;
        let count = self.conn().phones.len() as u32;
        host.emit(Event::PhonesChanged { count });
        self.announce_source(host);
    }

    fn shutdown(&mut self, _host: &mut dyn Host) {
        self.add = None;
        self.cancel_network();
        self.stop_cable_try();
        for (_, old) in self.usb_auto.offers.drain() {
            old.offer.revoke();
        }
        self.shared.set_poster(None);
        self.link.presence_wake(None);
        self.link.shutdown();
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.catch_up(host);
        let now = self.now();
        match event {
            Event::Posted { owner, token, data } if owner == NAME => self.on_posted(host, token, data),
            Event::TimerFired { owner, token } if owner == NAME => self.on_timer(host, token),
            Event::RequestDone { request, ok, data, .. } if self.adb_asked == Some(*request) => {
                self.adb_asked = None;
                if let (true, Some(path)) = (*ok, data["path"].as_str().filter(|p| !p.is_empty())) {
                    self.adb_picked(host, path);
                }
            }
            Event::StreamConnected { source_id } => {
                let shows = self.shows(host, source_id);
                self.conn().on_stream_connected(shows);
                if shows {
                    self.render(host);
                }
            }
            Event::StreamLost { source_id } => {
                let shows = self.shows(host, source_id);
                self.conn().on_stream_lost(shows, now);
                if shows {
                    host.cancel_schedule(T_USB_WATCH);
                    self.render(host);
                }
            }
            Event::StreamTransportChanged => self.refresh_transport(host),
            Event::AddPhoneRequested => self.open_add_phone(host),
            Event::SetupNeeded { showing } => {
                if self.guide != *showing {
                    self.guide = *showing;
                    self.guide_told = Value::Null;
                    self.sync_guide(host);
                }
            }
            Event::AddIphoneRequested => self.open_add_system(host, "ios"),
            Event::StreamStartBegan => self.link.presence_hint(),
            Event::ForgetSourceRequested { source_id } => self.forget_picked_source(host, source_id),
            Event::StreamsChanged { .. } => self.remove_stopped(host),
            // The setup guide's Browser camera link: one removed or hidden comes back the way Add a source adds it
            Event::SelectSource { source_id } if source_id == BROWSER_SOURCE && !self.browser_listed() && self.sources.iter().any(|s| s.id == BROWSER_SOURCE) => {
                self.add_offered(host, BROWSER_SOURCE);
                self.select(host, Some(BROWSER_SOURCE), false, true);
            }
            Event::SelectSource { source_id } => self.select(host, Some(source_id.as_str()).filter(|s| !s.is_empty()), false, false),
            Event::SourceShown { source_id } => self.show_selected(host, Some(source_id.as_str()).filter(|s| !s.is_empty())),
            Event::StreamSourcesChanged { sources } => {
                self.sources = sources.clone();
                let pending = self.conn().pending_pick.clone().filter(|p| host.takes_back() && sources.iter().any(|s| &s.id == p));
                if let Some(pending) = pending {
                    self.select(host, Some(&pending), false, false);
                }
                self.refresh_picker(host);
                self.render(host);
                self.announce_source(host);
                if self.add_open {
                    self.render_add(host, true);
                }
            }
            Event::RememberedSources { sources } => {
                self.remembered = sources.clone();
                self.refresh_sources(host);
            }
            Event::FoundKindSources { kind, sources } => {
                self.found.retain(|f| !of_kind(&f.id, kind));
                self.found.extend(sources.iter().filter(|f| of_kind(&f.id, kind)).cloned());
                self.show_found(host);
            }
            Event::PluggedKindSources { kind, sources, note } => {
                self.plugged.insert(kind.clone(), (sources.clone(), note.clone()));
                if self.add_open && self.add_kind == *kind {
                    self.render_add(host, true);
                }
            }
            Event::SourceKindOffered { offer } => {
                self.kinds.insert(offer.id.clone(), offer.clone());
                self.refresh_picker(host);
                self.render(host);
                if self.add_open {
                    self.render_add(host, true);
                }
            }
            Event::SourceKindRemoved { kind } => {
                self.kinds.remove(kind);
                self.plugged.remove(kind);
                self.found.retain(|f| !of_kind(&f.id, kind));
                if self.add_kind == *kind {
                    self.add_kind.clear();
                }
                self.refresh_picker(host);
                self.show_found(host);
            }
            Event::SourceAddressOffered { source_id, kind, choice, address } if self.kinds.contains_key(kind) => {
                self.end_pairing(host);
                self.add_system.clear();
                self.add_kind = kind.clone();
                self.step_choice = self.kinds[kind].choices.iter().position(|c| c.id == *choice).unwrap_or(0);
                self.step_error.clear();
                self.editing = Some(source_id.clone());
                self.edit_text = address.clone();
                self.add_open = true;
                self.render_add(host, true);
            }
            Event::SourceEdited { source_id } => {
                if self.editing.as_deref() == Some(source_id.as_str()) {
                    self.close_add(host);
                }
                self.refresh_picker(host);
                self.refresh_sources(host);
            }
            Event::SourceAdded { source_id } => {
                self.step_busy.clear();
                if self.add_open {
                    self.close_add(host);
                }
                self.show_added(host, source_id);
            }
            Event::SourceRefused { kind, text } => {
                if self.add_open && self.add_kind == *kind {
                    self.step_error = text.clone();
                    self.step_busy.clear();
                    self.render_add(host, true);
                }
            }
            Event::SourceStepBusy { kind, text } => {
                if self.add_open && self.add_kind == *kind {
                    self.step_busy = text.clone();
                    self.render_add(host, true);
                }
            }
            Event::SourceStatus { source_id, kind, text, detail } => {
                if text.is_empty() {
                    self.statuses.remove(source_id);
                } else {
                    self.statuses.insert(source_id.clone(), (kind.clone(), text.clone(), detail.clone()));
                }
                if self.conn().selected_id.as_deref() == Some(source_id.as_str()) {
                    self.render(host);
                }
                self.refresh_sources(host);
            }
            Event::StreamStates { states } => {
                self.streams = states.clone();
                self.render(host);
                self.refresh_sources(host);
            }
            Event::WindowShown { shown } => {
                if *shown { self.link.presence_hint(); }
                let check = self.conn().set_poll_reason("shown", *shown, now);
                self.run_check(check);
            }
            Event::CameraWatched { watched } => {
                if *watched { self.link.presence_hint(); }
                let check = self.conn().set_poll_reason("watched", *watched, now);
                self.run_check(check);
            }
            Event::PhoneWanted { wanted, held } => {
                let check = self.conn().phone_wanted(*wanted, *held, now);
                self.run_check(check);
            }
            _ => {}
        }
    }

    fn card(&mut self) -> Option<CardSpec> {
        Some(CardSpec {
            ui: UiSpec { source: SlintSource::Text(UI.into()), component: "ConnectionCard".into(), props: json!({"status-text": tr("No source yet")}) },
            region: "left".into(),
        })
    }

    fn header_widget(&mut self) -> Option<UiSpec> {
        Some(UiSpec { source: SlintSource::Text(UI.into()), component: "PhonePicker".into(), props: json!({"names": [tr("Add a source")], "icons": ["plus"], "gaps": [false], "actions-from": 0, "current": -1}) })
    }

    fn settings_sections(&mut self) -> Vec<SettingsSection> {
        vec![SettingsSection {
            id: "udp".into(),
            tab: "streaming".into(),
            ui: UiSpec { source: SlintSource::Text(UI.into()), component: "ConnectionSettings".into(), props: json!({"udp": !self.conn().udp_off}) },
            order: 0,
            tab_title: String::new(),
            keywords: String::new(),
            footer: None,
        }, SettingsSection {
            id: "sources".into(),
            tab: "sources".into(),
            ui: UiSpec { source: SlintSource::Text(UI.into()), component: "SourcesTab".into(), props: if self.sources_props.is_null() { json!({"computer-name": self.conn().computer_name}) } else { self.sources_props.clone() } },
            order: 0,
            tab_title: String::new(),
            keywords: tr_ctx("search", "sources add phone browser camera webcam plugged in hide eye remove rename computer name"),
            footer: None,
        }]
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let options: Vec<Value> = self.pick_options().into_iter().map(|(id, name)| json!([id, name])).collect();
        let mut actions = vec![ActionSpec {
            id: "phone.pick".into(),
            label: tr("Phone"),
            group: "Telescope".into(),
            params: vec![
                json!({"name": "op", "label": tr("Does"), "kind": "choice", "default": "next",
                       "choices": [["next", tr("Next")], ["previous", tr("Previous")], ["set", tr("Pick")]]}),
                json!({"name": "option", "label": tr("Option"), "kind": "choice", "default": "", "choices": options,
                       "shown_if": ["op", ["set"]]}),
            ],
            repeats: false,
            on_release: false,
            current: None,
            keywords: String::new(),
        }];
        if test_offer_file().is_some() {
            actions.push(ActionSpec {
                id: "connection.add_phone".into(), label: "Add a source".into(), group: "Telescope".into(), params: Vec::new(),
                repeats: false, on_release: false, current: None, keywords: String::new(),
            });
        }
        actions
    }

    fn why_not(&mut self, _host: &mut dyn Host, _id: &str, _params: &Value) -> Option<String> {
        self.pick_options().is_empty().then(|| tr("Add a phone to stream from."))
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        if id == "connection.add_phone" && test_offer_file().is_some() {
            self.open_add_phone(host);
            return Some("Add a source".into());
        }
        if id != "phone.pick" {
            return None;
        }
        let options = self.pick_options();
        if options.is_empty() {
            return None;
        }
        let current = {
            let c = self.conn();
            options.iter().position(|(id, _)| Some(id) == c.selected_id.as_ref())
        };
        let target = match params["op"].as_str().unwrap_or("next") {
            "set" => {
                let want = params["option"].as_str()?;
                options.iter().position(|(id, name)| id == want || name == want)?
            }
            op => {
                let n = options.len();
                let step = if op == "next" { 1 } else { n - 1 };
                let from = current.unwrap_or(if op == "next" { n - 1 } else { 0 });
                let next = (from + step) % n;
                if Some(next) == current {
                    return Some(tr("{label}: {value}").field("label", tr("Phone")).field("value", &options[next].1));
                }
                next
            }
        };
        let (pid, name) = options[target].clone();
        self.select(host, Some(&pid), false, true);
        Some(tr("{label}: {value}").field("label", tr("Phone")).field("value", &name))
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        self.catch_up(host);
        let s = |i: usize| event.args.get(i).and_then(Value::as_str).unwrap_or_default().to_string();
        match (event.ui.as_str(), event.callback.as_str()) {
            ("card", "add-source") | ("sources", "add-source") => self.open_add_source(host),
            ("card", "add-kind-picked") | ("sources", "add-kind-picked") => self.kind_picked(host, &s(0)),
            ("card", "add-back") | ("sources", "add-back") => self.add_back(host),
            ("card", "guide") => host.emit(Event::SetupGuideRequested),
            ("card", "help-clicked") => host.open_url(&site_page(CANT_REACH_PAGE)),
            ("card", "switch-usb") => {
                self.conn().switch_usb_visible = false;
                self.render(host);
                host.reconnect_stream(); // automatic routing picks USB now that it answers
            }
            ("card", "update") => {
                let resolution = self.conn().resolution.clone();
                self.update_action(host, resolution);
            }
            ("card", "route-picked") => {
                let i = event.args.first().and_then(Value::as_i64).unwrap_or(0);
                self.set_route_preference(host, route_of_index(i));
            }
            ("card", "add-closed") | ("sources", "add-closed") => self.close_add(host),
            ("card", "pick") | ("sources", "pick") if self.add_kind == cable_pair::KIND => self.pick_cable(host, &s(0)),
            ("card", "usb-action-clicked") | ("sources", "usb-action-clicked") if self.add_kind == cable_pair::KIND => self.set_up_cable(host),
            ("card", "add-confirm") | ("sources", "add-confirm") if self.add_kind == cable_pair::KIND => self.confirm_cable(host),
            ("card", "add-retry") | ("sources", "add-retry") if self.add_kind == cable_pair::KIND => self.retry_cable(host),
            ("card", "pick") | ("sources", "pick") => self.pick_usb(host, &s(0)),
            ("card", "usb-action-clicked") | ("sources", "usb-action-clicked") => self.get_adb(host),
            ("card", "firewall-clicked") | ("sources", "firewall-clicked") => self.allow_through_firewall(host),
            ("card", "usb-link-clicked") | ("sources", "usb-link-clicked") => {
                if let Some((_, url, _)) = self.add.as_ref().map(usb_link).filter(|l| !l.1.is_empty()) {
                    host.open_url(&url);
                }
            }
            ("card", "usb-pick-clicked") | ("sources", "usb-pick-clicked") => self.pick_adb(host),
            ("card", "vcam-answered") => {
                let answer = |i: usize| event.args.get(i).and_then(Value::as_bool).unwrap_or(false);
                self.answer_vcam(host, answer(0), answer(1));
            }
            ("header", "picked") => {
                let i = event.args.first().and_then(Value::as_i64).unwrap_or(-1);
                match usize::try_from(i) {
                    // The row after the last source is Add a source
                    Ok(i) if i == self.picker_ids.len() => self.open_add_source(host),
                    Ok(i) => {
                        if let Some(pid) = self.picker_ids.get(i).cloned() {
                            self.select(host, Some(&pid), false, true);
                        }
                    }
                    Err(_) => {}
                }
            }
            ("header", "picker-open") => {
                self.picker_open = event.args.first().and_then(Value::as_bool).unwrap_or(false);
                if !self.picker_open && std::mem::take(&mut self.picker_stale) {
                    self.refresh_picker(host);
                }
            }
            ("header", "manage") => host.open_settings("sources"),
            ("sources", "rename") => self.rename_source(host, &s(0), s(1).trim()),
            ("sources", "colour-picked") => self.colour_source(host, &s(0), &s(1)),
            ("sources", "rename-computer") if !s(0).trim().is_empty() => self.set_computer_name(host, s(0).trim()),
            ("sources", "edit-address") => host.emit(Event::SourceAddressRequested { source_id: s(0) }),
            ("sources", "remove") => self.remove_row(host, &s(0)),
            ("sources", "visible-changed") => {
                let show = event.args.get(1).and_then(Value::as_bool).unwrap_or(true);
                self.set_visible(host, &s(0), show);
            }
            ("card", "add-address") | ("sources", "add-address") if self.kinds.contains_key(&self.add_kind) => {
                self.step_error.clear();
                self.render_add(host, true);
                if let Some(source_id) = self.editing.clone() {
                    return host.emit(Event::SourceAddressChanged { source_id, address: s(0) });
                }
                let choice = self.kinds[&self.add_kind].choices.get(self.step_choice).map(|c| c.id.clone()).unwrap_or_default();
                host.emit(Event::SourceAddressEntered { kind: self.add_kind.clone(), address: s(0), choice });
            }
            ("card", "add-choice") | ("sources", "add-choice") => {
                self.step_choice = event.args.first().and_then(Value::as_u64).unwrap_or(0) as usize;
                self.step_error.clear();
                self.render_add(host, true);
            }
            ("card", "add-copy") | ("sources", "add-copy") => host.copy_text(&s(0)),
            ("card", "add-found") | ("sources", "add-found") => match s(0).strip_prefix(FOUND_PHONE).and_then(|id| self.found_phones.iter().find(|f| f.id == id)).cloned() {
                Some(phone) => self.ask_found(host, phone),
                None if s(0).starts_with(FOUND_PHONE) => {} // gone from the network since the row was drawn
                None => host.emit(Event::FoundSourceAdded { source_id: s(0) }),
            },
            ("card", "add-confirm") | ("sources", "add-confirm") => self.confirm_network(host),
            ("card", "add-retry") | ("sources", "add-retry") => {
                if let Some(phone) = self.net_flow.as_ref().map(|f| f.phone.clone()) {
                    self.ask_found(host, phone);
                }
            }
            ("card", "add-link") | ("sources", "add-link") if self.add_kind == "phone" => host.open_url(&site_page(PAIRING_FAILS_PAGE)),
            ("card", "add-link") | ("sources", "add-link") => {
                if let Some(kind) = self.kinds.get(&self.add_kind) {
                    host.open_url(&kind.link_url);
                }
            }
            ("udp", "udp-toggled") => self.on_udp(host, event.args.first().and_then(Value::as_bool).unwrap_or(false)),
            _ => {}
        }
    }

    fn on_issue_action(&mut self, host: &mut dyn Host, key: &str, id: &str) {
        match (key, id) {
            (_, "add_phone") => self.open_add_phone(host),
            (_, "update") => self.update_action(host, self.start_problem.clone()),
            (_, "switch_auto") => self.set_route_preference(host, RoutePreference::Auto),
            ("usb_phone", "usb_phone:yes") => {
                let wanted = self.cable_question.take().map(|(phone, _)| phone);
                self.open_cable(host, wanted);
            }
            ("same_phone", "same_phone:yes") => self.answer_same_phone(host, true),
            ("same_phone", "same_phone:no") | ("same_phone", "dismiss") => self.answer_same_phone(host, false),
            (_, id) if id.starts_with("route:") => {
                if let Some(preference) = RoutePreference::parse(&id["route:".len()..]) {
                    self.set_route_preference(host, preference);
                }
            }
            _ => {}
        }
    }

    fn ensure_virtual_camera(&mut self, host: &mut dyn Host, interactive: bool, source_id: Option<&str>) -> bool {
        // Nothing to set up on Windows, or where there's no virtual camera at all
        let Some(outputs) = self.outputs.clone().filter(|o| !crate::platform::windows() && o.available()) else { return true };
        if outputs.slots().iter().any(|s| s.slot == 0) {
            return true;
        }
        let status = outputs.setup_status();
        if status.ready {
            return true;
        }
        if status.taken {
            let again = IssueDoes::StartAgain { source_id: source_id.map(str::to_string), before: None };
            host.show_issue("start", Issue {
                title: tr("Virtual camera is set up differently"),
                text: tr("An app is using a virtual camera that was set up without Telescope's. Close every app that uses one, such as OBS or a video call, then try again."),
                actions: vec![IssueAction { label: tr("Try again"), does: again }], kind: "err".into(), details: String::new(), tell_dismiss: false,
            }, Until::Connected);
            return false;
        }
        if !interactive {
            // Started by itself (nobody at the keyboard asked): no password prompt out of nowhere
            let again = IssueDoes::StartAgain { source_id: source_id.map(str::to_string), before: None };
            host.show_issue("start", Issue {
                title: tr("The virtual camera is off"),
                text: if status.usb_rule { tr("Your password is needed to switch on the virtual camera.") }
                    else { tr("Your password is needed to switch on the virtual camera and set up the USB link.") },
                actions: vec![IssueAction { label: tr("Switch on"), does: again }],
                kind: "warn".into(), details: String::new(), tell_dismiss: false,
            }, Until::Connected);
            return false;
        }
        // Python's question held the Start up; here it ends this one and an OK starts again once the camera is on
        self.vcam_source = source_id.map(str::to_string);
        if self.guide {
            // The checklist has said that the password is asked for, so the question's own answers are taken
            self.answer_vcam(host, true, true);
            return false;
        }
        host.set_ui_props("card", &json!({"vcam-open": true, "vcam-usb": !status.usb_rule}));
        false
    }

    fn on_stream_start(&mut self, host: &mut dyn Host, stream: &StreamInfo) {
        self.catch_up(host);
        self.conn().on_stream_start(&stream.url);
        host.cancel_schedule(T_USB_WATCH);
        if self.conn().usb_watch_active {
            host.schedule(USB_WATCH.as_millis() as u64, T_USB_WATCH);
        }
        self.follow_moved(host);
        self.render(host);
    }

    /// The window moved the panels onto a stream that was already running (show_selected), with its settings.
    fn on_focus_gained(&mut self, host: &mut dyn Host, stream: &StreamInfo) {
        let pid = Some(stream.source_id.as_str()).filter(|s| !s.is_empty());
        self.show_selected(host, pid);
        // The format kept is the last started phone's, and a drop from here on brings this one back
        self.read_format(host);
        self.on_stream_start(host, stream);
    }

    fn on_camera_off(&mut self, host: &mut dyn Host) {
        self.conn().on_camera_off();
        self.render(host);
    }

    fn on_camera_on(&mut self, host: &mut dyn Host) {
        self.conn().on_camera_on();
        self.render(host);
    }

    fn on_stream_stop(&mut self, host: &mut dyn Host) {
        let now = self.now();
        host.cancel_schedule(T_USB_WATCH);
        host.cancel_schedule(T_MOVED);
        let ids: HashSet<String> = self.conn().phones.iter().map(|p| p.id.clone()).collect();
        let still: HashSet<String> = ids.into_iter().filter(|id| host.is_streaming_from(Some(id))).collect();
        let check = self.conn().on_stream_stop(|pid| still.contains(pid), now);
        self.render(host);
        self.run_check(check);
    }

    fn get_config(&self) -> Value {
        self.conn().get_config()
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        let sources: HashSet<String> = self.sources.iter().map(|s| s.id.clone()).collect();
        self.conn().set_config(cfg, |s| sources.contains(s));
        self.sync_presence();
        self.stale = true;
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let c = self.conn();
        let source = self.source_name(c.selected_id.as_deref());
        match c.diagnostics(source.as_deref()) {
            Value::Object(map) => map.into_iter().map(|(k, v)| (k, v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))).collect(),
            _ => Vec::new(),
        }
    }
}

/// The plugin over a LinkService, sharing its model.
impl crate::service::LinkService {
    pub fn connection_plugin(self: &Arc<Self>) -> ConnectionPlugin {
        ConnectionPlugin::new(self.clone(), self.shared())
    }
}

#[cfg(test)]
#[path = "cable_tests.rs"]
mod cable_tests;

#[cfg(test)]
#[path = "add_phone_tests.rs"]
mod add_phone_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Tunnels;
    use std::sync::Mutex;
    use std::time::Duration;
    use telescope_core::host::HostStreams;
    use telescope_core::link::{PhoneSession, RoutePrefs, Unreachable};
    use telescope_core::event::SourceName;
    use telescope_core::source::SourceAbout;
    use telescope_core::output::{SetupStatus, Slot, VideoOutput};
    use telescope_core::PixelFormat;
    use telescope_core::testing::FakeHost;

    struct NoTunnels;

    impl Tunnels for NoTunnels {
        fn acquire(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
            Some(41000)
        }
        fn release(&self, _serial: &str, _remote_port: u16) {}
    }

    /// A phone link whose checks answer from `answer` and that writes down unpairs and installs.
    struct FakeLink {
        answer: Mutex<Resolution>,
        unpaired: Mutex<Vec<String>>,
        install: Mutex<Result<(), String>>,
        install_panics: Mutex<bool>,
        offer: Mutex<Option<Arc<FakeOffer>>>,
        adb: Mutex<bool>,
        offline: Mutex<bool>,
        /// The phones checked, in order.
        checks: Mutex<Vec<String>>,
        /// (serial, apk) of each install.
        installs: Mutex<Vec<(String, String)>>,
        /// The computer name each pairing offer went out with.
        offered_as: Mutex<Vec<String>>,
        presence_generation: Mutex<Option<u64>>,
        presence_updates: Mutex<Vec<telescope_core::link::PresenceUpdate>>,
        presence_credentials: Mutex<Vec<(String, String)>>,
        /// Phones announcing themselves, what a pair request to one gets, and the cables.
        found: Mutex<Vec<FoundPhone>>,
        refuse: Mutex<Option<PairRefused>>,
        pairing: Mutex<Option<Arc<FakePairing>>>,
        /// Every request a phone took.
        asked: Mutex<Vec<Arc<FakePairing>>>,
        usb: Mutex<Vec<UsbDevice>>,
        hellos: Mutex<HashMap<String, UsbHello>>,
        /// Each plugged-in phone's own offer, with the hello it was made for.
        usb_offers: Mutex<Vec<(UsbHello, Arc<FakeOffer>)>>,
        /// Saved phones that answer on a cable and no longer know this computer.
        forgotten: Mutex<Vec<String>>,
    }

    /// A request a phone on the network took: it answers from `answers`, then keeps saying Pending a little later each time.
    #[derive(Default)]
    struct FakePairing {
        answers: Mutex<Vec<PairAnswer>>,
        /// The plugin's threads that wait for an answer there isn't yet.
        waiting: AtomicUsize,
        cancelled: std::sync::atomic::AtomicBool,
        confirmed: std::sync::atomic::AtomicBool,
        confirm_fails: bool,
    }

    impl NetworkPairing for FakePairing {
        fn code(&self) -> String {
            "123456".into()
        }
        fn confirm(&self) -> bool {
            self.confirmed.store(true, std::sync::atomic::Ordering::SeqCst);
            !self.confirm_fails
        }
        fn wait(&self) -> PairAnswer {
            self.waiting.fetch_add(1, Ordering::SeqCst);
            let until = Instant::now() + Duration::from_secs(60);
            loop {
                let mut answers = self.answers.lock().unwrap();
                if !answers.is_empty() || Instant::now() > until {
                    self.waiting.fetch_sub(1, Ordering::SeqCst);
                    return answers.pop().unwrap_or(PairAnswer::Pending);
                }
                drop(answers);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        fn cancel(&self) {
            self.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl FakeLink {
        fn new() -> Arc<FakeLink> {
            Arc::new(FakeLink {
                answer: Mutex::new(Resolution::new(PhoneStatus::Unreachable)), unpaired: Mutex::default(),
                install: Mutex::new(Ok(())), install_panics: Mutex::default(), offer: Mutex::default(), adb: Mutex::new(true), offline: Mutex::new(false),
                checks: Mutex::default(), installs: Mutex::default(), offered_as: Mutex::default(),
                presence_generation: Mutex::default(), presence_updates: Mutex::default(),
                presence_credentials: Mutex::default(), found: Mutex::default(), refuse: Mutex::default(), pairing: Mutex::default(), asked: Mutex::default(),
                usb: Mutex::default(), hellos: Mutex::default(), usb_offers: Mutex::default(), forgotten: Mutex::default(),
            })
        }

        fn answer(&self, res: Resolution) {
            *self.answer.lock().unwrap() = res;
        }
    }

    #[derive(Default)]
    struct FakeOffer {
        paired: Mutex<Option<PairedPhone>>,
        offline: bool,
        offered: Mutex<Vec<String>>,
        revoked: std::sync::atomic::AtomicBool,
    }

    impl PairingOffer for FakeOffer {
        fn payload(&self) -> String {
            "{\"v\": 4}".into()
        }
        fn port(&self) -> u16 {
            7479
        }
        fn addresses(&self) -> Vec<String> {
            if self.offline { Vec::new() } else { vec!["192.168.1.2".into()] }
        }
        fn offer_over_usb(&self, _package: &str) -> usize {
            0
        }
        fn poll(&self) -> Option<PairedPhone> {
            self.paired.lock().unwrap().take()
        }
        fn offer_to(&self, serial: &str, _package: &str) -> bool {
            self.offered.lock().unwrap().push(serial.to_string());
            true
        }
        fn revoke(&self) {
            self.revoked.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl Link for FakeLink {
        fn configure_presence(&self, _computer_id: &str, _version: &str, phones: &[PairedPhone]) {
            *self.presence_credentials.lock().unwrap() = phones.iter().map(|p| (p.id.clone(), p.token.clone())).collect();
        }
        fn presence_generation(&self, _phone_id: &str) -> Option<u64> { *self.presence_generation.lock().unwrap() }
        fn presence_updates(&self) -> Vec<telescope_core::link::PresenceUpdate> { self.presence_updates.lock().unwrap().drain(..).collect() }
        fn new_identity(&self) -> (String, String) {
            ("cid".into(), "desk".into())
        }
        fn resolve(&self, _phone: &PairedPhone, _prefs: RoutePrefs) -> Result<Box<dyn PhoneSession>, Unreachable> {
            Err(Unreachable::NoAnswer)
        }
        fn pair(&self, _cid: &str, name: &str) -> Result<Arc<dyn PairingOffer>, String> {
            self.offered_as.lock().unwrap().push(name.to_string());
            let offer = Arc::new(FakeOffer { offline: *self.offline.lock().unwrap(), ..Default::default() });
            *self.offer.lock().unwrap() = Some(offer.clone());
            Ok(offer)
        }
        fn check(&self, phone: &PairedPhone, _preference: RoutePreference) -> Resolution {
            self.checks.lock().unwrap().push(phone.id.clone());
            self.answer.lock().unwrap().clone()
        }
        fn unpair(&self, phone: &PairedPhone) {
            self.unpaired.lock().unwrap().push(phone.id.clone());
        }
        fn bundled_apk(&self) -> Option<String> {
            Some("Telescope.apk".into())
        }
        fn adb_available(&self) -> bool {
            *self.adb.lock().unwrap()
        }
        fn found_phones(&self) -> Vec<FoundPhone> {
            self.found.lock().unwrap().clone()
        }
        fn ask_to_pair(&self, _phone: &FoundPhone, _cid: &str, _name: &str) -> Result<Arc<dyn NetworkPairing>, PairRefused> {
            if let Some(why) = self.refuse.lock().unwrap().clone() {
                return Err(why);
            }
            let pairing = self.pairing.lock().unwrap().clone().unwrap_or_default();
            let mut asked = self.asked.lock().unwrap();
            asked.retain(|p| !Arc::ptr_eq(p, &pairing));
            asked.push(pairing.clone());
            Ok(pairing)
        }
        fn usb_devices(&self) -> Vec<UsbDevice> {
            self.usb.lock().unwrap().clone()
        }
        fn usb_hello(&self, serial: &str) -> Option<UsbHello> {
            self.hellos.lock().unwrap().get(serial).cloned()
        }
        fn usb_unpaired(&self, phone: &PairedPhone) -> bool {
            self.forgotten.lock().unwrap().contains(&phone.id)
        }
        fn network_unpaired(&self, phone: &PairedPhone) -> Option<bool> {
            Some(self.forgotten.lock().unwrap().contains(&phone.id))
        }
        fn pair_over_usb(&self, _cid: &str, _name: &str, hello: &UsbHello) -> Result<Arc<dyn PairingOffer>, String> {
            let offer = Arc::new(FakeOffer::default());
            self.usb_offers.lock().unwrap().push((hello.clone(), offer.clone()));
            Ok(offer)
        }
        fn install_app(&self, serial: &str, apk: &str) -> Result<(), String> {
            self.installs.lock().unwrap().push((serial.to_string(), apk.to_string()));
            assert!(!*self.install_panics.lock().unwrap(), "no space left");
            self.install.lock().unwrap().clone()
        }
    }

    fn phone(pid: &str, name: &str) -> PairedPhone {
        PairedPhone { id: pid.into(), name: name.into(), token: "tok".into(), ips: vec!["10.0.0.5".into()], active_ip: Some("10.0.0.5".into()),
                      cert_sha256: "ab".repeat(32) }
    }

    /// The same phone or a reinstalled one, paired with a token and address of its own.
    fn repaired(pid: &str, name: &str, token: &str, ip: &str) -> PairedPhone {
        PairedPhone { token: token.into(), ips: vec![ip.into()], active_ip: Some(ip.into()), ..phone(pid, name) }
    }

    fn ready(route: RouteSpec) -> Resolution {
        Resolution { route: Some(route), ..Resolution::new(PhoneStatus::Ready) }
    }

    fn wifi() -> RouteSpec {
        RouteSpec::Network { address: "10.0.0.5".into() }
    }

    fn usb() -> RouteSpec {
        RouteSpec::Usb { serial: "serial-1".into() }
    }

    struct Env {
        plugin: ConnectionPlugin,
        host: FakeHost,
        link: Arc<FakeLink>,
        shared: Arc<Shared>,
    }

    fn env() -> Env {
        env_over(Arc::new(NoTunnels))
    }

    fn env_over(tunnels: Arc<dyn Tunnels>) -> Env {
        let link = FakeLink::new();
        let shared = Shared::new(tunnels);
        let mut plugin = ConnectionPlugin::new(link.clone(), shared.clone());
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        Env { plugin, host, link, shared }
    }

    impl Env {
        fn add(&mut self, pid: &str, name: &str) {
            self.plugin.phone_paired(&mut self.host, phone(pid, name));
            self.settle();
        }

        /// Hands posts back to the plugin until this holds: its threads can be waiting on a lock another test has.
        fn settle_until(&mut self, done: impl Fn(&Env) -> bool) {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !done(self) {
                assert!(std::time::Instant::now() < deadline, "what the test waited for never came");
                for (token, data) in self.host.take_posted() {
                    self.plugin.on_event(&mut self.host, &Event::Posted { owner: NAME.into(), token, data });
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        /// Whether the plugin's threads are done, apart from any that wait for a phone that hasn't answered.
        fn work_done(&self) -> bool {
            let unanswered = |p: &Arc<FakePairing>| if p.answers.lock().unwrap().is_empty() { p.waiting.load(Ordering::SeqCst) } else { 0 };
            let waiting: usize = self.link.asked.lock().unwrap().iter().map(unanswered).sum();
            self.plugin.work.0.load(Ordering::SeqCst) == waiting
        }

        /// Waits for the plugin's threads, whose posts stay where they are.
        fn wait_for_work(&self) {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !self.work_done() {
                assert!(Instant::now() < deadline, "the plugin's threads never ended");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        /// Hands every post (from the plugin's threads too) back to the plugin until its threads are done and nothing more comes.
        fn settle(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                // Looked at before the posts: a thread that is done has posted
                let done = self.work_done();
                let posted = self.host.take_posted();
                if posted.is_empty() && done {
                    return;
                }
                assert!(Instant::now() < deadline, "the plugin's threads never ended");
                if posted.is_empty() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                for (token, data) in posted {
                    self.plugin.on_event(&mut self.host, &Event::Posted { owner: NAME.into(), token, data });
                }
            }
        }

        fn props(&self, ui: &str) -> Map<String, Value> {
            let prefix = format!("set_ui_props {ui} ");
            let mut all = Map::new();
            for call in &self.host.calls {
                if let Some(json) = call.strip_prefix(&prefix) {
                    if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(json) {
                        all.extend(m);
                    }
                }
            }
            all
        }

        fn status(&self) -> String {
            self.props("card")["status-text"].as_str().unwrap_or_default().to_string()
        }

        fn called(&self, call: &str) -> bool {
            self.host.calls.iter().any(|c| c.starts_with(call))
        }

        fn ui(&mut self, ui: &str, callback: &str, args: Vec<Value>) {
            self.plugin.on_ui(&mut self.host, &UiEvent { ui: ui.into(), callback: callback.into(), args });
            self.settle();
        }

        fn phones_changed(&self) -> Vec<u32> {
            self.host.events.iter().filter_map(|e| match e { Event::PhonesChanged { count } => Some(*count), _ => None }).collect()
        }

        fn pair(&mut self, phone: PairedPhone) {
            self.plugin.phone_paired(&mut self.host, phone);
            self.settle();
        }

        /// A check's answer landing on the card, as the current check for the picked phone.
        fn resolve(&mut self, res: Resolution) {
            let data = {
                let c = self.shared.conn();
                json!({"check_id": c.check_id, "phone_id": c.selected_id, "resolution": res})
            };
            self.plugin.on_event(&mut self.host, &Event::Posted { owner: NAME.into(), token: P_RESOLVED.into(), data });
        }

        fn count(&self, call: &str) -> usize {
            self.host.calls.iter().filter(|c| c.starts_with(call)).count()
        }

        fn switches(&self) -> Vec<&str> {
            self.host.calls.iter().filter(|c| c.starts_with("switch_device")).map(String::as_str).collect()
        }

        fn ids(&self) -> Vec<String> {
            self.shared.phones().iter().map(|p| p.id.clone()).collect()
        }

        fn issue(&self, key: &str) -> Option<Issue> {
            self.host.issues.iter().find(|(k, _)| k == key).map(|(_, i)| i.clone())
        }

        fn labels(&self, key: &str) -> Vec<String> {
            self.issue(key).unwrap().actions.iter().map(|a| a.label.clone()).collect()
        }

        /// A banner's button, as the window runs it.
        fn press(&mut self, key: &str, button: usize) {
            match self.issue(key).unwrap().actions[button].does.clone() {
                IssueDoes::Plugin { id } => self.plugin.on_issue_action(&mut self.host, key, &id),
                IssueDoes::StartAgain { source_id, before } => {
                    if let Some(before) = before {
                        self.plugin.on_issue_action(&mut self.host, key, &before);
                    }
                    self.host.start_again(source_id.as_deref());
                }
                other => panic!("{other:?}"),
            }
            self.settle();
        }

        /// get_stream_info: the video URL, or None with the reason on a banner.
        fn ask_start(&mut self) -> Option<String> {
            let link = self.link.clone();
            let format = self.shared.format();
            let target = self.shared.start_route(None, format, &|p, pref| link.check(p, pref));
            self.settle();
            target.ok().map(|t| t.video_url)
        }

        /// _streaming_over: started, and frames arrived.
        fn stream_over(&mut self, route: RouteSpec) {
            self.link.answer(ready(route));
            let url = self.ask_start().expect("a route");
            self.plugin.on_stream_start(&mut self.host, &StreamInfo { source_id: "id-a".into(), url, session: 0 });
            self.plugin.on_event(&mut self.host, &Event::StreamConnected { source_id: String::new() });
        }

        fn stream_config(&mut self, cfg: Value) {
            self.host.plugin_configs.insert("stream_output".into(), cfg);
        }
    }

    /// Forwards that count who holds them (_FakeTunnels).
    #[derive(Default)]
    struct HeldTunnels {
        held: Mutex<u32>,
        refuse: Mutex<bool>,
    }

    impl Tunnels for HeldTunnels {
        fn acquire(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
            if *self.refuse.lock().unwrap() {
                return None;
            }
            *self.held.lock().unwrap() += 1;
            Some(41000)
        }
        fn release(&self, _serial: &str, _remote_port: u16) {
            *self.held.lock().unwrap() -= 1;
        }
    }

    /// A computer without the virtual camera, whose setup answers from `result`.
    struct FakeOutputs {
        status: Mutex<SetupStatus>,
        result: Mutex<SetupResult>,
        asked: Mutex<Vec<(bool, bool)>>,
        /// A system with no virtual camera at all.
        none: std::sync::atomic::AtomicBool,
    }

    impl FakeOutputs {
        fn new(loaded: bool) -> Arc<FakeOutputs> {
            Arc::new(FakeOutputs {
                status: Mutex::new(SetupStatus { loaded, taken: loaded, ..SetupStatus::default() }),
                result: Mutex::new(SetupResult { ok: true, message: "ok".into(), command: None }),
                asked: Mutex::default(),
                none: Default::default(),
            })
        }

        fn answers(&self, ok: bool, message: &str, command: Option<&str>) {
            *self.result.lock().unwrap() = SetupResult { ok, message: message.into(), command: command.map(str::to_string) };
        }
    }

    impl Outputs for FakeOutputs {
        fn available(&self) -> bool {
            !self.none.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn slots(&self) -> Vec<Slot> {
            Vec::new()
        }
        fn formats(&self) -> Vec<PixelFormat> {
            Vec::new()
        }
        fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
            Err("no camera".into())
        }
        fn setup_status(&self) -> SetupStatus {
            self.status.lock().unwrap().clone()
        }
        fn set_up(&self, action: SetupAction, _progress: &dyn Fn(&str)) -> SetupResult {
            if let SetupAction::Load { persist, extras } = action {
                self.asked.lock().unwrap().push((persist, extras));
            }
            self.result.lock().unwrap().clone()
        }
    }

    fn linux() -> std::sync::MutexGuard<'static, ()> {
        let lock = crate::platform::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::platform::set_windows(Some(false));
        lock
    }

    fn vcam_env(outputs: &Arc<FakeOutputs>) -> Env {
        let mut e = env();
        e.plugin.outputs = Some(outputs.clone());
        e
    }

    impl Env {
        fn start(&mut self, interactive: bool) -> bool {
            self.plugin.ensure_virtual_camera(&mut self.host, interactive, Some("id-a"))
        }

        fn start_issue(&self) -> Option<Issue> {
            self.host.issues.iter().find(|(k, _)| k == "start").map(|(_, i)| i.clone())
        }

        fn vcam_open(&self) -> bool {
            self.props("card").get("vcam-open").and_then(Value::as_bool) == Some(true)
        }

        fn answer_vcam(&mut self, ok: bool, persist: bool) {
            self.ui("card", "vcam-answered", vec![json!(ok), json!(persist)]);
        }
    }

    #[test]
    fn app_version_notice_is_informational_and_stays_dismissed_between_checks() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.plugin.desktop_version = "3.6.0".into();
        let res = Resolution { phone_version: "3.5.0".into(), ..ready(wifi()) };
        e.resolve(res.clone());
        let issue = e.issue("app_version").unwrap();
        assert_eq!(issue.kind, "info");
        assert!(issue.text.contains("Pixel is older"));
        assert!(issue.actions.is_empty());
        assert_eq!(e.shared.conn().resolution.as_ref().unwrap().status, PhoneStatus::Ready);

        e.host.issues.retain(|(key, _)| key != "app_version");
        e.resolve(res);
        assert!(e.issue("app_version").is_none());
        assert_eq!(e.count("show_issue app_version"), 1);

        e.resolve(Resolution { phone_version: "3.6.0".into(), ..ready(wifi()) });
        assert!(e.issue("app_version").is_none());
        for status in [PhoneStatus::PhoneOutdated, PhoneStatus::DesktopOutdated] {
            e.resolve(Resolution { phone_version: "3.5.0".into(), ..Resolution::new(status) });
            assert!(e.issue("app_version").is_none());
        }
        // Unreachable still shows it: a phone from before the port move is only heard over presence
        e.resolve(Resolution { phone_version: "3.5.0".into(), ..Resolution::new(PhoneStatus::Unreachable) });
        assert!(e.issue("app_version").unwrap().text.contains("Pixel is older"));
        e.resolve(Resolution::new(PhoneStatus::Unreachable));
        assert!(e.issue("app_version").is_none());
        e.resolve(Resolution { phone_version: "3.7.0".into(), ..ready(wifi()) });
        assert!(e.issue("app_version").unwrap().text.contains("Pixel is newer"));
        e.resolve(ready(wifi()));
        assert!(e.issue("app_version").is_none());
        e.resolve(Resolution { phone_version: "3.7.0".into(), ..ready(wifi()) });
        e.plugin.select(&mut e.host, Some("browser"), false, false);
        assert!(e.issue("app_version").is_none());
    }

    #[test]
    fn accepted_recovery_clears_the_version_notice_while_streaming() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.plugin.desktop_version = "5.1.4".into();
        e.stream_over(wifi());
        e.resolve(Resolution { phone_version: "5.1.3".into(), ..ready(wifi()) });
        assert!(e.issue("app_version").is_some());
        assert!(e.shared.conn().check_status(0.0).is_none());

        let res = Resolution { phone_version: "5.1.4".into(), streaming: true, ..ready(wifi()) };
        e.shared.accept_recovery(Some("id-a"), &res);
        e.settle();
        assert_eq!(e.shared.conn().resolution, Some(res));
        assert!(e.issue("app_version").is_none());
    }

    #[test]
    fn presence_versions_clear_and_refresh_the_notice_while_streaming() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.plugin.desktop_version = "5.1.4".into();
        e.stream_over(wifi());
        e.resolve(Resolution { phone_version: "5.1.3".into(), ..ready(wifi()) });
        assert!(e.issue("app_version").is_some());
        assert!(e.shared.conn().check_status(0.0).is_none());

        e.shared.presence_version("id-b", "5.1.4");
        e.settle();
        assert!(e.issue("app_version").is_some());
        e.shared.presence_version("id-a", "5.1.4");
        e.settle();
        assert!(e.issue("app_version").is_none());
        e.shared.presence_version("id-a", "5.1.5");
        e.settle();
        assert!(e.issue("app_version").unwrap().text.contains("Pixel is newer"));
    }

    #[test]
    fn starts_with_different_app_versions_and_shows_the_notice() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.plugin.desktop_version = "3.6.0 nightly 123".into();
        e.link.answer(Resolution { phone_version: "3.6.0".into(), ..ready(wifi()) });
        assert!(e.ask_start().is_some());
        assert!(e.issue("app_version").unwrap().text.contains("different app versions"));
        e.resolve(Resolution { phone_version: "3.6.0-nightly.123".into(), ..ready(wifi()) });
        assert!(e.issue("app_version").is_none());
    }

    #[test]
    fn linux_virtual_camera_conflict_and_cancel() {
        let _lock = linux();
        let outputs = FakeOutputs::new(true);
        let mut e = vcam_env(&outputs);
        assert!(!e.start(true));
        let issue = e.start_issue().unwrap();
        assert_eq!(issue.title, "Virtual camera is set up differently");
        assert!(issue.text.contains("such as OBS") && issue.details.is_empty());
        assert!(matches!(&issue.actions[0].does, IssueDoes::StartAgain { .. }), "closing the app is enough");

        e.host.issues.clear();
        // Loaded by someone else, but Telescope's camera can be added: the same question as with nothing loaded
        outputs.status.lock().unwrap().taken = false;
        assert!(!e.start(true));
        assert!(e.vcam_open());
        e.answer_vcam(false, false);
        assert!(!e.vcam_open());
        assert!(outputs.asked.lock().unwrap().is_empty()); // no password prompt after Cancel
        assert!(e.start_issue().is_none());
    }

    #[test]
    fn linux_virtual_camera_one_prompt_with_the_startup_choice() {
        let _lock = linux();
        let outputs = FakeOutputs::new(false);
        let mut e = vcam_env(&outputs);
        outputs.answers(false, "denied", None);
        assert!(!e.start(true));
        e.answer_vcam(true, true);
        assert_eq!(*outputs.asked.lock().unwrap(), vec![(true, false)]);
        assert_eq!(e.start_issue().unwrap().title, "Couldn't set up the virtual camera");
        assert!(e.start_issue().unwrap().actions.iter().any(|a| matches!(&a.does, IssueDoes::OpenUrl { url } if url.contains("virtual-camera-wont-load"))),
                "a link to what to try");
        assert!(!e.called("start_again"));

        e.host.issues.clear();
        outputs.answers(false, SETUP_CANCELLED, None);
        e.start(true);
        e.answer_vcam(true, true);
        assert!(e.start_issue().is_none()); // the person said no; nothing to explain

        outputs.answers(true, "ok", None);
        e.host.extras_wanted = true;
        e.start(true);
        e.answer_vcam(true, false);
        assert_eq!(outputs.asked.lock().unwrap().last(), Some(&(false, true)), "several cameras picked: all in the one prompt");
        assert!(e.called("start_again Some(\"id-a\")")); // goes on with the Start the question ended
    }

    #[test]
    fn linux_virtual_camera_without_a_password_prompt_shows_the_command() {
        let _lock = linux();
        let outputs = FakeOutputs::new(false);
        let mut e = vcam_env(&outputs);
        outputs.answers(false, "no prompt", Some("sudo modprobe v4l2loopback"));
        e.start(true);
        e.answer_vcam(true, true);
        let issue = e.start_issue().unwrap();
        assert_eq!(issue.details, "sudo modprobe v4l2loopback");
        assert_eq!(issue.actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Copy command"]);
    }

    #[test]
    fn where_theres_no_virtual_camera_a_start_goes_ahead() {
        let _lock = linux();
        let outputs = FakeOutputs::new(false);
        outputs.none.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut e = vcam_env(&outputs);
        assert!(e.start(true));
        assert!(!e.vcam_open() && e.start_issue().is_none());
    }

    #[test]
    fn a_start_nobody_asked_for_never_prompts_for_a_password() {
        let _lock = linux();
        let outputs = FakeOutputs::new(false);
        let mut e = vcam_env(&outputs);
        assert!(!e.start(false));
        assert!(!e.vcam_open());
        let issue = e.start_issue().unwrap();
        assert_eq!(issue.title, "The virtual camera is off");
        assert!(matches!(&issue.actions[0].does, IssueDoes::StartAgain { source_id: Some(s), before: None } if s == "id-a"));
    }

    #[test]
    fn the_prompt_says_whether_it_also_sets_up_the_usb_link() {
        let _lock = linux();
        // Cameras off, USB rule there or not: the question and the "switch on" issue name only what the prompt will do
        for (rule, in_question) in [(false, true), (true, false)] {
            let outputs = FakeOutputs::new(false);
            outputs.status.lock().unwrap().usb_rule = rule;
            let mut e = vcam_env(&outputs);
            assert!(!e.start(true));
            assert_eq!(e.props("card").get("vcam-usb").and_then(Value::as_bool), Some(in_question), "rule {rule}");
            let mut e = vcam_env(&outputs);
            assert!(!e.start(false));
            assert_eq!(e.start_issue().unwrap().text.contains("USB link"), in_question, "rule {rule}");
        }
    }

    #[test]
    fn a_ready_camera_or_windows_needs_no_check() {
        let _lock = linux();
        let outputs = FakeOutputs::new(false);
        outputs.status.lock().unwrap().ready = true;
        let mut e = vcam_env(&outputs);
        assert!(e.start(true));
        outputs.status.lock().unwrap().ready = false;
        crate::platform::set_windows(Some(true));
        assert!(e.start(true));
        crate::platform::set_windows(None);
        assert!(e.host.issues.is_empty() && !e.vcam_open());
    }

    #[test]
    fn empty_state_is_just_the_status() {
        let mut e = env();
        e.settle();
        assert_eq!(e.status(), "No source yet");
        assert_eq!(e.props("card")["note-text"], ""); // the Add a source button in the card header says the rest
        assert_eq!(e.props("card")["route-shown"], false);
        assert_eq!(e.props("card")["using-shown"], false);
    }

    #[test]
    fn header_holds_the_phone_picker_and_manage_button() {
        let mut e = env();
        let header = e.plugin.header_widget().unwrap();
        assert_eq!(header.component, "PhonePicker");
        assert!(UI.contains("callback manage;") && UI.contains("@tr(\"Add, rename, hide or remove your sources.\")"));
        assert_eq!(e.plugin.card().unwrap().ui.component, "ConnectionCard");
    }

    #[test]
    fn pairing_adds_and_selects_the_phone() {
        let mut e = env();
        e.link.answer(ready(usb())); // a check over Wi-Fi would write the address itself
        e.add("id-a", "Pixel");
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
        assert_eq!(e.shared.phones()[0].active_ip.as_deref(), Some("10.0.0.5"));
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Add a source"]));
        assert_eq!(e.props("header")["current"], 0);
        assert_eq!(e.switches(), ["switch_device None Some(\"id-a\")"]);
        assert!(e.called("save_now"));
        // Its first check landed on the card
        assert_eq!(e.status(), "Ready");
    }

    #[test]
    fn phone_count_is_announced_on_the_bus() {
        let mut e = env();
        e.add("id-a", "Pixel");
        assert!(e.phones_changed().contains(&1));
        e.plugin.forget_phone(&mut e.host, "id-a");
        assert_eq!(e.phones_changed().last(), Some(&0));
    }

    #[test]
    fn once_every_plugin_is_in_connection_says_again_how_many_phones_and_whats_picked() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.host.events.clear();
        e.plugin.on_plugins_ready(&mut e.host);
        assert_eq!(e.phones_changed(), vec![1]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::SourceSelected { source_id } if source_id.is_empty())));
    }

    #[test]
    fn rename_updates_the_picker() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.ui("sources", "rename", vec![json!("id-a"), json!("  Work phone ")]);
        assert_eq!(e.props("header")["names"], json!(["Work phone", "Add a source"]));
    }

    #[test]
    fn rename_dialog_line_edit_has_a_length_cap() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.ui("sources", "rename", vec![json!("id-a"), json!("x".repeat(500))]);
        let name = e.props("header")["names"][0].as_str().unwrap().to_string();
        assert_eq!(name.chars().count(), crate::util::MAX_NAME_CHARS);
    }

    #[test]
    fn computer_name_can_be_renamed_in_the_sources_tab() {
        let mut e = env();
        e.ui("sources", "rename-computer", vec![json!("Studio PC")]);
        assert_eq!(e.plugin.get_config()["computer_name"], "Studio PC");
        e.add("id-a", "Pixel");
        assert_eq!(e.props("sources")["computer-name"], "Studio PC");
    }

    #[test]
    fn the_manage_button_opens_the_sources_tab() {
        let mut e = env();
        e.ui("header", "manage", vec![]);
        assert!(e.called("open_settings sources"));
    }

    #[test]
    fn sources_tab_lists_renames_and_removes_phones() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let rows = e.props("sources")["yours"].clone();
        assert_eq!(rows.as_array().unwrap().iter().map(|r| r["id"].clone()).collect::<Vec<_>>(), [json!("id-a")]);
        assert_eq!(rows[0]["sub"], "Phone with Telescope · 10.0.0.5");
        assert!(rows[0]["confirm"].as_str().unwrap().starts_with("Remove \"Pixel\"?"));
        assert_eq!((&rows[0]["more-label"], &rows[0]["confirm-title"]), (&json!("More for Pixel"), &json!("Remove source")));
        e.ui("sources", "rename", vec![json!("id-a"), json!("Renamed")]);
        assert_eq!(e.props("sources")["yours"][0]["name"], "Renamed");
        e.ui("sources", "remove", vec![json!("id-a")]);
        assert_eq!(e.props("sources")["yours"], json!([]));
        assert!(e.called("forget_device_settings id-a"));
    }

    #[test]
    fn sources_tab_lists_remembered_browsers_to_remove() {
        let mut e = env();
        e.add("id-a", "A");
        let browser = RememberedSource { id: "browser:pixel-aaaaaaaa".into(), name: "Chrome on Android".into(), detail: "Browser".into() };
        e.plugin.on_event(&mut e.host, &Event::RememberedSources { sources: vec![browser] });
        let rows = e.props("sources")["yours"].clone();
        assert_eq!(rows.as_array().unwrap().iter().map(|r| r["name"].clone()).collect::<Vec<_>>(), [json!("A"), json!("Chrome on Android")]);
        assert_eq!((&rows[1]["editable"], &rows[1]["hideable"], &rows[1]["removable"]), (&json!(false), &json!(false), &json!(true)));
        assert_eq!(rows[0]["editable"], true);
        e.ui("sources", "colour-picked", vec![json!("browser:pixel-aaaaaaaa"), json!("rose")]);
        assert_eq!((&e.props("sources")["yours"][1]["system"], &e.props("sources")["yours"][1]["colour"]), (&json!("browser"), &json!("rose")));
        e.ui("sources", "remove", vec![json!("browser:pixel-aaaaaaaa")]);
        assert!(e.plugin.get_config().get("source_colours").is_none(), "its colour goes with it");
        assert_eq!(e.host.events.iter().filter(|ev| matches!(ev, Event::ForgetSourceRequested { source_id } if source_id == "browser:pixel-aaaaaaaa")).count(), 1);
        assert_eq!(e.ids(), ["id-a"]);
    }

    #[test]
    fn a_saved_source_pick_is_restored_when_its_source_registers_after_startup() {
        let mut e = env();
        let source = |id: &str, name: &str| SourceName { id: id.into(), name: name.into(), ..Default::default() };
        let cfg = json!({"phones": [{"id": "id-a", "name": "A", "token": "t"}], "selected_phone": "webcam:cam1"});
        e.plugin.set_config(&cfg).unwrap();
        // Source plugin switched off or not there yet: the first phone shows and the pick stays saved
        assert_eq!(e.shared.conn().selected_id.as_deref(), Some("id-a"));
        assert_eq!(e.plugin.get_config()["selected_phone"], "webcam:cam1");
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![source("webcam:other", "Other")] });
        assert_eq!(e.plugin.get_config()["selected_phone"], "webcam:cam1");
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![source("webcam:cam1", "HD Webcam")] });
        assert_eq!(e.shared.conn().selected_id.as_deref(), Some("webcam:cam1"));
        assert_eq!(e.plugin.get_config()["selected_phone"], "webcam:cam1");
    }

    #[test]
    fn a_saved_pick_of_android_through_scrcpy_is_restored_too() {
        let mut e = env();
        e.plugin.set_config(&json!({"phones": [{"id": "id-a", "name": "A", "token": "t"}], "selected_phone": "scrcpy"})).unwrap();
        let sources = vec![SourceName { id: "scrcpy".into(), name: "Android through scrcpy".into(), ..Default::default() }];
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources });
        assert_eq!(e.shared.conn().selected_id.as_deref(), Some("scrcpy"));
    }

    #[test]
    fn picking_a_source_that_is_no_phone_saves_it_for_the_next_start() {
        let mut e = env();
        e.add("id-a", "A");
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![SourceName { id: "browser".into(), name: "Browser camera".into(), ..Default::default() }] });
        let before = e.count("schedule_save");
        e.plugin.on_event(&mut e.host, &Event::SelectSource { source_id: "browser".into() });
        assert_eq!(e.plugin.get_config()["selected_phone"], "browser");
        assert!(e.count("schedule_save") > before);
    }

    #[test]
    fn a_pick_made_before_the_saved_source_shows_up_wins() {
        let mut e = env();
        let source = |id: &str, name: &str| SourceName { id: id.into(), name: name.into(), ..Default::default() };
        e.plugin.set_config(&json!({"phones": [{"id": "id-a", "name": "A", "token": "t"}], "selected_phone": "browser"})).unwrap();
        let before = e.count("schedule_save");
        e.plugin.on_event(&mut e.host, &Event::SelectSource { source_id: "id-a".into() });
        assert!(e.count("schedule_save") > before, "or the next start waits for the browser again");
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![source("browser", "Browser camera")] });
        assert_eq!(e.shared.conn().selected_id.as_deref(), Some("id-a"));
        assert_eq!(e.plugin.get_config()["selected_phone"], "id-a");
    }

    #[test]
    fn forgetting_the_picked_browser_leaves_nothing_to_save_back_under_it() {
        let mut e = env();
        e.add("id-a", "A");
        let sid = "browser:pixel-aaaaaaaa";
        e.plugin.on_event(&mut e.host, &Event::SelectSource { source_id: sid.into() });
        e.plugin.on_event(&mut e.host, &Event::ForgetSourceRequested { source_id: sid.into() });
        e.plugin.on_event(&mut e.host, &Event::SelectSource { source_id: "id-a".into() });
        assert!(!e.switches().iter().any(|c| c.starts_with(&format!("switch_device Some(\"{sid}\")"))), "{:?}", e.switches());
    }

    #[test]
    fn forgetting_a_phone_revokes_it_and_drops_its_settings() {
        let mut e = env();
        e.add("id-a", "A");
        e.add("id-b", "B");
        e.plugin.forget_phone(&mut e.host, "id-b");
        e.settle();
        assert_eq!(e.ids(), ["id-a"]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
        assert_eq!(e.count("forget_device_settings"), 1);
        assert!(e.called("forget_device_settings id-b"));
        assert_eq!(*e.link.unpaired.lock().unwrap(), vec!["id-b".to_string()]);

        e.plugin.forget_phone(&mut e.host, "id-a");
        assert_eq!(e.shared.picked_source(), None);
        assert_eq!(e.status(), "No source yet");
    }

    #[test]
    fn forgetting_an_unselected_phone_revokes_presence_without_a_redraw() {
        let mut e = env();
        e.add("id-a", "A");
        e.add("id-b", "B");
        e.plugin.on_event(&mut e.host, &Event::SelectSource { source_id: "id-a".into() });
        e.shared.conn().set_stream_route(Some(usb()));
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "https://127.0.0.1:8080/v1/video.h264".into(), session: 0 });
        assert_eq!(e.link.presence_credentials.lock().unwrap().len(), 2);
        let redraws = e.count("set_ui_props card ");

        e.plugin.forget_phone(&mut e.host, "id-b");

        assert_eq!(*e.link.presence_credentials.lock().unwrap(), vec![("id-a".to_string(), phone("id-a", "A").token)]);
        assert_eq!(e.count("set_ui_props card "), redraws);
        assert!(e.shared.conn().streaming);
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
    }

    #[test]
    fn removing_a_phone_deletes_its_stored_settings() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        e.ui("sources", "remove", vec![json!("id-a")]);
        assert!(e.called("forget_device_settings id-a"));
        assert_eq!(e.plugin.get_config()["phones"].as_array().unwrap().len(), 1);
    }

    fn live_behind(id: &str) -> telescope_core::host::BackgroundStream {
        telescope_core::host::BackgroundStream { source_id: id.into(), name: id.into(), session: 2 }
    }

    #[test]
    fn removing_the_shown_phone_shows_the_camera_still_live_not_the_first_in_the_list() {
        let mut e = env();
        for id in ["idle", "shown", "live"] {
            e.add(id, id);
        }
        e.plugin.on_event(&mut e.host, &Event::SelectSource { source_id: "shown".into() });
        e.host.background = vec![live_behind("live")];
        e.host.events.clear();
        e.plugin.forget_phone(&mut e.host, "shown");
        assert_eq!(e.shared.picked_source().as_deref(), Some("live"));
        assert!(!e.host.events.iter().any(|ev| format!("{ev:?}").contains("idle")), "the idle phone is never picked");
    }

    #[test]
    fn removing_the_shown_browser_camera_leaves_the_live_phone_streaming() {
        let mut e = env();
        e.add("idle", "Idle");
        e.add("live", "Live");
        browser_camera_offered(&mut e);
        e.ui("header", "picked", vec![json!(2)]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("browser"));
        e.host.background = vec![live_behind("live")];
        e.ui("sources", "remove", vec![json!("browser")]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("live"));
    }

    #[test]
    fn removing_a_phone_that_streams_stops_it_first_and_starts_no_other() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        e.plugin.on_event(&mut e.host, &Event::SelectSource { source_id: "id-a".into() });
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "https://10.0.0.5:8080/v1/video.h264".into(), session: 0 });
        (e.host.streaming, e.host.focused) = (true, Some("id-a".into()));
        e.host.calls.clear();
        e.ui("sources", "remove", vec![json!("id-a")]);
        assert_eq!((e.ids(), e.called(r#"stop_stream Some("id-a")"#)), (vec!["id-a".to_string(), "id-b".into()], true), "still paired, so the stop reaches it");
        e.plugin.on_event(&mut e.host, &Event::StreamsChanged { count: 1 });
        assert_eq!(e.ids().len(), 2, "another stream's news");

        (e.host.streaming, e.host.focused) = (false, None);
        e.plugin.on_stream_stop(&mut e.host);
        e.plugin.on_event(&mut e.host, &Event::StreamsChanged { count: 0 });
        assert_eq!((e.ids(), e.shared.picked_source().as_deref()), (vec!["id-b".to_string()], Some("id-b")));
        assert!(e.called("forget_device_settings id-a") && !e.called("start_stream"));
    }

    #[test]
    fn card_says_connecting_until_the_first_frame() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.shared.conn().set_stream_route(Some(wifi()));
        e.host.focused = Some("id-a".into());
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "https://10.0.0.5:8080/v1/video.h264".into(), session: 0 });
        assert_eq!(e.status(), "Connecting");
        e.plugin.on_event(&mut e.host, &Event::StreamConnected { source_id: "id-a".into() });
        assert_eq!(e.status(), "Streaming over Wi-Fi");
        e.plugin.on_event(&mut e.host, &Event::StreamLost { source_id: "id-a".into() });
        assert_eq!(e.status(), "Reconnecting");
    }

    #[test]
    fn a_plugins_kind_of_source_is_added_by_address_and_removed_like_any_source() {
        use telescope_core::event::{KindSource, SourceKindOffer};
        let mut e = env();
        let offer = SourceKindOffer { id: "cam".into(), title: "IP camera".into(), how_to: "Switch it on.".into(), card_hint: "Is it on?".into(),
            sources: vec![KindSource { id: "cam:1".into(), sub: "IP camera · 192.168.1.20".into() }], ..Default::default() };
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer });
        e.ui("card", "add-source", vec![]);
        assert_eq!(e.props("card")["add-kinds"].as_array().unwrap().last().unwrap()["id"], "cam");
        e.ui("card", "add-kind-picked", vec![json!("cam")]);
        assert_eq!((&e.props("card")["address-step"], &e.props("card")["how-to"]), (&json!(true), &json!("Switch it on.")));

        e.ui("card", "add-address", vec![json!("nonsense")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::SourceAddressEntered { kind, address, .. } if kind == "cam" && address == "nonsense")));
        e.plugin.on_event(&mut e.host, &Event::SourceRefused { kind: "cam".into(), text: "Not an address".into() });
        assert_eq!(e.props("card")["error"], "Not an address");

        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![SourceName { id: "cam:1".into(), name: "Porch".into(), ..Default::default() }] });
        e.plugin.on_event(&mut e.host, &Event::SourceAdded { source_id: "cam:1".into() });
        assert_eq!(e.props("card")["add-open"], false);
        assert_eq!(e.plugin.conn().selected_id.as_deref(), Some("cam:1"));
        assert_eq!(e.props("card")["note-text"], "Is it on?");
        assert_eq!(e.props("sources")["yours"][0]["sub"], "IP camera · 192.168.1.20");
        assert_eq!(e.props("sources")["plugged"], json!([]));

        e.ui("sources", "remove", vec![json!("cam:1")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::ForgetSourceRequested { source_id } if source_id == "cam:1")));
        assert_eq!(e.plugin.conn().selected_id, None);
        assert!(e.plugin.get_config().get("added_sources").is_none());
    }

    #[test]
    fn a_webcam_taken_off_the_list_leaves_its_place_in_the_cameras_window() {
        let mut e = env();
        e.add("id-a", "A");
        let webcam = SourceName { id: "webcam:desk".into(), name: "Desk cam".into(), ..Default::default() };
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![webcam] });
        e.plugin.conn().add_source("webcam:desk");
        e.ui("sources", "remove", vec![json!("webcam:desk")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::ForgetSourceRequested { source_id } if source_id == "webcam:desk")));
    }

    #[test]
    fn change_address_opens_the_step_filled_in_saves_and_closes() {
        use telescope_core::event::{KindChoice, KindSource, SourceKindOffer};
        let mut e = env();
        let choice = |id: &str, value: &str| KindChoice { id: id.into(), title: id.to_uppercase(), how_to: format!("How {id}"), field_label: format!("Label {id}"), value: value.into(), ..Default::default() };
        let offer = SourceKindOffer { id: "cam".into(), title: "IP camera".into(), choices: vec![choice("one", ""), choice("two", "9000")],
            sources: vec![KindSource { id: "cam:1".into(), sub: "Port 9000".into() }, KindSource { id: "cam:2".into(), sub: "Other".into() }],
            addressable: vec!["cam:1".into()], ..Default::default() };
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer });
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![
            SourceName { id: "cam:1".into(), name: "Porch".into(), ..Default::default() }, SourceName { id: "cam:2".into(), name: "Gate".into(), ..Default::default() }] });
        e.plugin.on_event(&mut e.host, &Event::SourceAdded { source_id: "cam:1".into() });
        // Only the addressable row has the button
        let rows = e.props("sources")["yours"].clone();
        let editable: Vec<_> = rows.as_array().unwrap().iter().map(|r| (r["id"].as_str().unwrap().to_string(), r["address-editable"].clone())).collect();
        assert!(editable.contains(&("cam:1".into(), json!(true))) && editable.contains(&("cam:2".into(), json!(false))), "{editable:?}");

        e.ui("sources", "edit-address", vec![json!("cam:1")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::SourceAddressRequested { source_id } if source_id == "cam:1")));
        e.plugin.on_event(&mut e.host, &Event::SourceAddressOffered { source_id: "cam:1".into(), kind: "cam".into(), choice: "two".into(), address: "9000".into() });
        let add = e.props("sources")["add"].clone();
        assert_eq!((&e.props("sources")["add-open"], &add["editing"], &add["title"], &add["field-value"], &add["choice"], &add["back-shown"]),
                   (&json!(true), &json!(true), &json!("Change address"), &json!("9000"), &json!(1), &json!(false)));
        assert_eq!(add["choices"], json!([]), "the way it is reached stays");
        assert_eq!(e.props("card")["add-open"], false, "the card's own dialog stays shut");

        // Save asks for the change instead of adding, and a refusal shows on the step
        e.ui("sources", "add-address", vec![json!("80")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::SourceAddressChanged { source_id, address } if source_id == "cam:1" && address == "80")));
        assert!(!e.host.events.iter().any(|ev| matches!(ev, Event::SourceAddressEntered { .. })));
        e.plugin.on_event(&mut e.host, &Event::SourceRefused { kind: "cam".into(), text: "Enter a port".into() });
        assert_eq!(e.props("sources")["add"]["error"], "Enter a port");

        let selected = e.plugin.conn().selected_id.clone();
        e.plugin.on_event(&mut e.host, &Event::SourceEdited { source_id: "cam:1".into() });
        assert_eq!(e.props("sources")["add-open"], false);
        assert_eq!(e.plugin.conn().selected_id, selected, "the pick is left alone");
        // The next Add a source is an ordinary one
        e.ui("sources", "add-source", vec![]);
        e.ui("sources", "add-kind-picked", vec![json!("cam")]);
        assert_eq!(e.props("sources")["add"]["editing"], false);
        e.ui("sources", "add-address", vec![json!("9001")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::SourceAddressEntered { address, .. } if address == "9001")));
    }

    #[test]
    fn a_step_shows_what_it_is_busy_with_in_place_of_its_error_until_it_has_an_answer() {
        use telescope_core::event::SourceKindOffer;
        let mut e = env();
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer: SourceKindOffer { id: "cam".into(), title: "Cam".into(), ..Default::default() } });
        e.ui("card", "add-source", vec![]);
        e.ui("card", "add-kind-picked", vec![json!("cam")]);
        assert_eq!(e.props("card")["step-busy"], "");
        e.plugin.on_event(&mut e.host, &Event::SourceRefused { kind: "cam".into(), text: "Old problem".into() });
        e.ui("card", "add-address", vec![json!("x")]);
        assert_eq!(e.props("card")["error"], "", "pressing again takes the old problem away");
        e.plugin.on_event(&mut e.host, &Event::SourceStepBusy { kind: "cam".into(), text: "Pairing…".into() });
        assert_eq!(e.props("card")["step-busy"], "Pairing…");
        e.plugin.on_event(&mut e.host, &Event::SourceStepBusy { kind: "other".into(), text: "Nope".into() });
        assert_eq!(e.props("card")["step-busy"], "Pairing…", "another kind's step doesn't show here");
        e.plugin.on_event(&mut e.host, &Event::SourceStepBusy { kind: "cam".into(), text: "Connecting…".into() });
        assert_eq!(e.props("card")["step-busy"], "Connecting…");
        e.plugin.on_event(&mut e.host, &Event::SourceRefused { kind: "cam".into(), text: "No luck".into() });
        assert_eq!((&e.props("card")["step-busy"], &e.props("card")["error"]), (&json!(""), &json!("No luck")));
    }

    #[test]
    fn a_kind_with_choices_shows_each_ones_texts_and_says_which_was_picked() {
        use telescope_core::event::{KindChoice, SourceKindOffer};
        let mut e = env();
        let choice = |id: &str| KindChoice { id: id.into(), title: id.to_uppercase(), how_to: format!("How {id}"), field_label: format!("Label {id}"), ..Default::default() };
        let two = KindChoice { value: "9000".into(), send_to: "srt://192.0.2.10:{entered}/x".into(), ..choice("two") };
        let offer = SourceKindOffer { id: "cam".into(), choices: vec![choice("one"), two], ..Default::default() };
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer });
        e.ui("card", "add-source", vec![]);
        e.ui("card", "add-kind-picked", vec![json!("cam")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::SourceKindStepOpened { kind } if kind == "cam")), "its plugin hears the step opened");
        assert_eq!((&e.props("card")["choices"], &e.props("card")["how-to"]), (&json!(["ONE", "TWO"]), &json!("How one")));
        assert_eq!(e.props("card")["send-to-before"], "");

        e.plugin.on_event(&mut e.host, &Event::SourceRefused { kind: "cam".into(), text: "No".into() });
        e.ui("sources", "add-choice", vec![json!(1)]);
        let card = e.props("card");
        assert_eq!((&card["choice"], &card["field-label"], &card["error"]), (&json!(1), &json!("Label two"), &json!("")));
        assert_eq!((&card["field-value"], &card["send-to-before"], &card["send-to-after"]), (&json!("9000"), &json!("srt://192.0.2.10:"), &json!("/x")));
        e.ui("sources", "add-copy", vec![json!("srt://192.0.2.10:9000/x")]);
        assert_eq!(e.host.clipboard.as_deref(), Some("srt://192.0.2.10:9000/x"));
        e.ui("card", "add-address", vec![json!("x")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::SourceAddressEntered { choice, .. } if choice == "two")));
    }

    #[test]
    fn one_finders_list_leaves_anothers_alone() {
        use telescope_core::event::SourceKindOffer;
        let mut e = env();
        let found = |id: &str| FoundSource { id: id.into(), name: id.into(), kind: "Camera".into(), address: String::new(), icon: String::new() };
        let ids = |e: &mut Env| e.props("sources")["found"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer: SourceKindOffer { id: "cam".into(), ..Default::default() } });
        e.plugin.on_event(&mut e.host, &Event::FoundKindSources { kind: "lens".into(), sources: vec![found("lens:a")] });
        e.plugin.on_event(&mut e.host, &Event::FoundKindSources { kind: "cam".into(), sources: vec![found("cam:1")] });
        assert_eq!(ids(&mut e), ["lens:a", "cam:1"]);
        e.plugin.on_event(&mut e.host, &Event::FoundKindSources { kind: "lens".into(), sources: vec![found("lens:b")] });
        assert_eq!(ids(&mut e), ["cam:1", "lens:b"]);
        e.plugin.on_event(&mut e.host, &Event::SourceKindRemoved { kind: "cam".into() });
        assert_eq!(ids(&mut e), ["lens:b"]);
    }

    #[test]
    fn a_camera_that_stays_off_says_why_instead_of_reconnecting() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.shared.conn().set_stream_route(Some(wifi()));
        e.host.focused = Some("id-a".into());
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "https://10.0.0.5:8080/v1/video.h264".into(), session: 0 });
        e.plugin.on_event(&mut e.host, &Event::StreamLost { source_id: "id-a".into() });
        e.shared.conn().camera_error = Some(("id-a".into(), "Another app may be using it.".into()));
        e.plugin.on_camera_off(&mut e.host);
        assert_eq!(e.status(), "Streaming over Wi-Fi");
        assert_eq!(e.props("card")["note-text"], "Another app may be using it.");
        assert_eq!(e.props("card")["note-kind"], "status_warn");
        e.plugin.on_camera_on(&mut e.host);
        assert_eq!(e.props("card")["note-text"], "");
    }

    #[test]
    fn a_cant_connect_banner_goes_once_the_phone_is_ready() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.ask_start();
        assert!(e.issue("start").is_some());
        e.resolve(Resolution::new(PhoneStatus::Unreachable));
        assert!(e.issue("start").is_some(), "still unreachable");
        e.resolve(Resolution::new(PhoneStatus::Ready));
        assert!(e.issue("start").is_none());
    }

    #[test]
    fn a_cant_connect_banner_goes_when_the_phone_is_back_and_another_is_picked() {
        let mut e = env();
        let back = || telescope_core::link::PresenceUpdate::Reachable { phone_id: "id-a".into(), address: "10.0.0.5".into(), addresses: vec![] };
        for (problem, stays) in [(PhoneStatus::Unreachable, false), (PhoneStatus::NotPaired, true)] {
            e.add("id-a", "Pixel");
            e.add("id-b", "Galaxy");
            e.link.answer(Resolution::new(problem));
            e.plugin.select(&mut e.host, Some("id-a"), true, false);
            e.ask_start();
            e.plugin.select(&mut e.host, Some("id-b"), true, false);
            assert!(e.issue("start").is_some());
            e.link.presence_updates.lock().unwrap().push(back());
            e.plugin.on_posted(&mut e.host, POST_PRESENCE, &serde_json::Value::Null);
            assert_eq!(e.issue("start").is_some(), stays, "{problem:?}");
        }
    }

    #[test]
    fn removing_the_phone_takes_down_its_cant_connect_banner() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        e.plugin.select(&mut e.host, Some("id-a"), true, false);
        e.ask_start();
        assert!(e.issue("start").is_some());
        e.ui("sources", "remove", vec![json!("id-b")]);
        assert!(e.issue("start").is_some(), "another phone's removal leaves it");
        e.ui("sources", "remove", vec![json!("id-a")]);
        assert!(e.issue("start").is_none());
    }

    #[test]
    fn pairing_the_phone_again_takes_down_its_cant_connect_banner() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.link.answer(Resolution::new(PhoneStatus::NotPaired));
        e.ask_start();
        assert!(e.issue("start").unwrap().text.contains("doesn't recognise"));
        e.pair(phone("id-a", "Pixel"));
        assert!(e.issue("start").is_none());
    }

    #[test]
    fn start_without_a_phone_explains_and_refuses() {
        let mut e = env();
        assert_eq!(e.ask_start(), None);
        assert_eq!(e.issue("start").unwrap().title, "No source yet");
        e.press("start", 0);
        assert_eq!(e.props("card")["add-open"], true);
    }

    #[test]
    fn pairing_a_phone_takes_down_the_no_phone_banner() {
        let mut e = env();
        e.ask_start();
        e.add("id-a", "Pixel");
        assert!(e.issue("start").is_none());
        e.ask_start(); // a later problem with the phone stays up when another phone pairs
        e.add("id-b", "Galaxy");
        assert_eq!(e.issue("start").unwrap().title, "Can't connect to the phone");
    }

    #[test]
    fn adding_a_camera_that_is_no_phone_takes_down_the_no_source_banner() {
        let mut e = env();
        e.ask_start();
        assert_eq!(e.issue("start").unwrap().title, "No source yet");
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![SourceName { id: "cam:1".into(), name: "Porch".into(), ..Default::default() }] });
        e.plugin.on_event(&mut e.host, &Event::SourceAdded { source_id: "cam:1".into() });
        assert!(e.issue("start").is_none());
    }

    #[test]
    fn a_camera_added_while_another_is_live_waits_in_the_list() {
        for live in [true, false] {
            let mut e = env();
            e.add("id-a", "Pixel");
            (e.host.streaming, e.host.focused) = (live, Some("id-a".into()));
            e.plugin.conn().streaming = live;
            e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![SourceName { id: "cam:1".into(), name: "Porch".into(), ..Default::default() }] });
            e.plugin.on_event(&mut e.host, &Event::SourceAdded { source_id: "cam:1".into() });
            assert_eq!(e.plugin.conn().selected_id.as_deref(), Some(if live { "id-a" } else { "cam:1" }));
            assert!(!e.host.calls.iter().any(|c| c.starts_with("stop_stream")), "{:?}", e.host.calls);
            assert!(e.plugin.picker_names.iter().any(|n| n == "Porch"), "{:?}", e.plugin.picker_names);
        }
    }

    #[test]
    fn start_on_an_unreachable_phone_shows_the_fix() {
        let mut e = env();
        e.add("id-a", "Pixel");
        assert_eq!(e.ask_start(), None);
        assert!(e.issue("start").unwrap().text.contains("Open Telescope on Pixel"));
        assert_eq!(e.labels("start"), ["Try again"]);
        e.press("start", 0);
        assert!(e.called("start_again Some(\"id-a\")"));
    }

    #[test]
    fn start_failures_offer_the_matching_fix() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.link.answer(Resolution::new(PhoneStatus::NotPaired));
        e.ask_start();
        assert_eq!(e.labels("start"), ["Add a source"]);

        e.shared.conn().route_pref = RoutePreference::Usb;
        e.link.answer(Resolution::new(PhoneStatus::UsbNeedsAttention));
        e.ask_start();
        assert_eq!(e.labels("start"), ["Switch to Auto", "Try again"]);
        e.press("start", 0);
        assert_eq!(e.shared.conn().route_pref, RoutePreference::Auto);
        assert_eq!(e.count("start_again"), 1);

        e.link.answer(Resolution::new(PhoneStatus::DesktopOutdated));
        e.ask_start();
        assert_eq!(e.labels("start"), ["Update this app"]);
    }

    #[test]
    fn start_over_usb_reports_a_failed_forward() {
        let tunnels = Arc::new(HeldTunnels::default());
        *tunnels.refuse.lock().unwrap() = true;
        let mut e = env_over(tunnels);
        e.add("id-a", "Pixel");
        e.link.answer(ready(usb()));
        assert_eq!(e.ask_start(), None);
        assert!(e.issue("start").unwrap().text.contains("adb"));
    }

    #[test]
    fn the_help_button_asks_for_the_setup_guide() {
        let mut e = env();
        e.ui("card", "guide", vec![]);
        assert_eq!(e.host.events.iter().filter(|ev| **ev == Event::SetupGuideRequested).count(), 1);
    }

    #[test]
    fn add_phone_request_on_the_bus_opens_pairing() {
        let mut e = env();
        e.ui("sources", "rename-computer", vec![json!("Studio PC")]);
        e.plugin.on_event(&mut e.host, &Event::AddPhoneRequested);
        assert_eq!(e.props("card")["add-open"], true);
        assert!(e.props("card")["qr-size"].as_u64().unwrap() > 0);
        assert!(e.host.is_scheduled(T_PAIR_POLL));
        assert_eq!(*e.link.offered_as.lock().unwrap(), ["Studio PC"]);
    }

    #[test]
    fn a_phone_that_scans_the_code_is_added_and_the_dialog_says_so() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        let offer = e.link.offer.lock().unwrap().clone().unwrap();
        *offer.paired.lock().unwrap() = Some(phone("id-a", "Pixel"));
        e.plugin.on_event(&mut e.host, &Event::TimerFired { owner: NAME.into(), token: T_PAIR_POLL.into() });
        e.settle();
        assert_eq!(e.props("card")["paired"], true);
        assert_eq!(e.props("card")["result-text"], "Paired with Pixel");
        assert_eq!(e.shared.phones().len(), 1);
        e.ui("card", "add-closed", vec![]);
        assert_eq!(e.props("card")["add-open"], false);
    }

    #[test]
    fn a_scanned_phone_with_a_saved_ones_id_and_another_certificate_isnt_saved() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let saved = e.shared.phones();
        for cert in ["cd".repeat(32), saved[0].cert_sha256.clone()] {
            let same = cert == saved[0].cert_sha256;
            e.ui("card", "add-kind-picked", vec![json!("phone")]);
            let offer = e.link.offer.lock().unwrap().clone().unwrap();
            *offer.paired.lock().unwrap() = Some(PairedPhone { token: "new".into(), cert_sha256: cert, ..phone("id-a", "Pixel") });
            e.plugin.on_event(&mut e.host, &Event::TimerFired { owner: NAME.into(), token: T_PAIR_POLL.into() });
            e.settle();
            let card = e.props("card");
            assert_eq!((card["paired"] == true, card["qr-size"] == 0 && card["wifi-text"].as_str().unwrap().contains("Remove it in Settings")), (same, !same));
            let now = e.shared.phones();
            assert_eq!((now.len(), now[0].token == "new", &now[0].cert_sha256), (1, same, &saved[0].cert_sha256));
            assert!(offer.revoked.load(std::sync::atomic::Ordering::SeqCst), "the code is used up");
            e.ui("card", "add-closed", vec![]);
        }
        // One that paired just before the dialog closed
        let saved = e.shared.phones();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        *e.link.offer.lock().unwrap().clone().unwrap().paired.lock().unwrap() = Some(PairedPhone { token: "newer".into(), cert_sha256: "cd".repeat(32), ..phone("id-a", "Pixel") });
        e.ui("card", "add-closed", vec![]);
        assert_eq!(e.shared.phones(), saved);
    }

    fn told_guide(e: &Env, about: &str) -> Vec<Value> {
        e.host.events.iter().filter_map(|ev| match ev {
            Event::Posted { owner, token, data } if owner == GUIDE && token == about => Some(data.clone()),
            _ => None,
        }).collect()
    }

    #[test]
    fn the_checklist_gets_the_code_and_the_first_phone_that_scans_it() {
        let mut e = env();
        e.plugin.on_event(&mut e.host, &Event::SetupNeeded { showing: true });
        assert!(told_guide(&e, PAIRING_NEWS).last().unwrap()["size"].as_u64().unwrap() > 0);
        assert_ne!(e.props("card").get("add-open"), Some(&json!(true)), "no dialog in the way");
        let offer = e.link.offer.lock().unwrap().clone().unwrap();
        *offer.paired.lock().unwrap() = Some(phone("id-a", "Pixel"));
        e.plugin.on_event(&mut e.host, &Event::TimerFired { owner: NAME.into(), token: T_PAIR_POLL.into() });
        e.settle();
        assert_eq!(told_guide(&e, FIRST_PHONE).len(), 1);
        assert!(offer.revoked.load(std::sync::atomic::Ordering::SeqCst), "a code works once");
        e.plugin.phone_paired(&mut e.host, phone("id-b", "Galaxy"));
        assert_eq!(told_guide(&e, FIRST_PHONE).len(), 1, "only the first one");
    }

    #[test]
    fn the_checklist_says_which_side_to_update_for_a_phone_on_the_cable_with_another_version() {
        for (protocol, says) in [(SESSION_PROTOCOL - 1, "The Telescope app on Pixel 8 is older than this one. Update it on the phone."),
            (SESSION_PROTOCOL + 1, "The Telescope app on Pixel 8 is newer than this one. Update Telescope on this computer."), (SESSION_PROTOCOL, "")] {
            let mut e = env();
            e.plugin.on_event(&mut e.host, &Event::SetupNeeded { showing: true });
            *e.link.usb.lock().unwrap() = vec![UsbDevice { serial: "s1".into(), state: "device".into(), model: String::new() }];
            e.link.hellos.lock().unwrap().insert("s1".into(), UsbHello { protocol, ..usb_hello("px", "Pixel 8") });
            look(&mut e);
            assert_eq!(told_guide(&e, PAIRING_NEWS).last().unwrap()["problem"]["text"], says);
            e.link.usb.lock().unwrap().clear();
            look(&mut e);
            assert_eq!(told_guide(&e, PAIRING_NEWS).last().unwrap()["problem"]["text"], "", "gone with the cable");
        }
    }

    #[test]
    fn the_checklists_code_goes_with_the_checklist_and_comes_back_after_the_dialog() {
        let mut e = env();
        let offer = |e: &Env| e.link.offer.lock().unwrap().clone().unwrap();
        let revoked = |o: &Arc<FakeOffer>| o.revoked.load(std::sync::atomic::Ordering::SeqCst);
        e.plugin.on_event(&mut e.host, &Event::SetupNeeded { showing: true });
        let first = offer(&e);
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        assert!(Arc::ptr_eq(&first, &offer(&e)), "the dialog shows the same code");
        e.ui("card", "add-closed", vec![]);
        assert!(revoked(&first));
        let second = offer(&e);
        assert!(!Arc::ptr_eq(&first, &second) && !revoked(&second));
        e.plugin.on_event(&mut e.host, &Event::SetupNeeded { showing: false });
        assert!(revoked(&second));
    }

    #[test]
    fn with_the_checklist_up_the_camera_is_set_up_without_another_question() {
        let _lock = linux();
        let outputs = FakeOutputs::new(false);
        let mut e = vcam_env(&outputs);
        outputs.answers(true, "ok", None);
        e.plugin.guide = true;
        assert!(!e.start(true));
        e.settle();
        assert_eq!(*outputs.asked.lock().unwrap(), vec![(true, false)]);
        assert_ne!(e.props("card").get("vcam-open"), Some(&json!(true)));
        assert!(e.called("start_again Some(\"id-a\")"));
    }

    #[test]
    fn add_a_source_starts_on_its_kinds_and_pairing_waits_for_the_phone_step() {
        let mut e = env();
        e.ui("header", "picked", vec![json!(0)]); // no phones yet: the row after the last source is Add a source
        assert_eq!(e.props("card")["add-open"], true);
        assert_eq!(e.props("card")["add-kind"], "");
        assert_eq!(e.props("card")["add-title"], "Add a source");
        assert_eq!(e.props("card")["add-kinds"][0]["id"], "system:android");
        assert!(!e.host.is_scheduled(T_PAIR_POLL), "no pairing offer on the list of kinds");
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        assert_eq!(e.props("card")["add-kind"], "phone");
        assert!(e.host.is_scheduled(T_PAIR_POLL));
        e.ui("card", "add-back", vec![]);
        assert_eq!(e.props("card")["add-open"], true, "Back goes to the first screen, since the app is the only way here");
        assert_eq!(e.props("card")["add-kind"], "");
        assert!(!e.host.is_scheduled(T_PAIR_POLL));
        e.ui("card", "add-closed", vec![]);
        assert_eq!(e.props("card")["add-open"], false);
    }

    fn add_rows(e: &mut Env) -> Vec<String> {
        e.props("card")["add-kinds"].as_array().unwrap().iter().map(|k| k["id"].as_str().unwrap().to_string()).collect()
    }

    fn offer_kind(e: &mut Env, id: &str, systems: &[&str]) {
        let offer = SourceKindOffer { id: id.into(), title: id.to_uppercase(), systems: systems.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer });
    }

    fn pick_row(e: &mut Env, id: &str) {
        e.ui("card", "add-kind-picked", vec![json!(id)]);
    }

    /// What the dialog is on: its kind, its title and whether there's a step before it.
    fn add_page(e: &mut Env) -> (String, String, bool) {
        let card = e.props("card");
        (card["add-kind"].as_str().unwrap().into(), card["add-title"].as_str().unwrap().into(), card["back-shown"].as_bool().unwrap())
    }

    #[test]
    fn a_system_opens_its_list_and_back_goes_one_step_at_a_time() {
        let mut e = env();
        offer_kind(&mut e, "both", &["android", "ios"]);
        offer_kind(&mut e, "cam", &["android"]);
        offer_kind(&mut e, "lens", &["ios"]);
        e.ui("card", "add-source", vec![]);
        assert_eq!(add_rows(&mut e), ["system:android", "system:ios"]);
        assert_eq!(add_page(&mut e), ("".into(), "Add a source".into(), false));
        pick_row(&mut e, "system:android");
        assert_eq!(add_rows(&mut e), ["phone", "cam", "both"], "what suits several systems comes last");
        assert_eq!(add_page(&mut e), ("".into(), "Android".into(), true));
        let row = e.props("card")["add-kinds"][2].clone();
        assert_eq!((&row["system"], &row["tile"]), (&json!("android"), &json!(false)), "its icon wears the list's colour");
        pick_row(&mut e, "both");
        assert_eq!(add_page(&mut e), ("both".into(), "BOTH".into(), true));
        e.ui("card", "add-back", vec![]);
        assert_eq!(add_page(&mut e), ("".into(), "Android".into(), true));
        e.ui("card", "add-back", vec![]);
        assert_eq!(add_page(&mut e), ("".into(), "Add a source".into(), false));
        // Closed on a list, it opens on the first screen again
        pick_row(&mut e, "system:ios");
        e.ui("card", "add-closed", vec![]);
        e.ui("card", "add-source", vec![]);
        assert_eq!(add_page(&mut e).1, "Add a source");
    }

    #[test]
    fn the_iphone_request_opens_the_iphone_list() {
        let mut e = env();
        offer_kind(&mut e, "cam", &["android"]);
        offer_kind(&mut e, "lens", &["ios"]);
        offer_kind(&mut e, "other", &["ios"]);
        e.plugin.on_event(&mut e.host, &Event::AddIphoneRequested);
        assert_eq!(add_page(&mut e), ("".into(), "iPhone and iPad".into(), true));
        assert_eq!(add_rows(&mut e), ["lens", "other"]);
        assert!(!e.host.is_scheduled(T_PAIR_POLL), "no pairing code for an iPhone");
    }

    #[test]
    fn a_step_opened_straight_away_goes_back_through_its_systems_list() {
        let mut e = env();
        offer_kind(&mut e, "cam", &["android"]);
        e.plugin.on_event(&mut e.host, &Event::AddPhoneRequested);
        assert_eq!(add_page(&mut e), ("phone".into(), "Telescope app".into(), true));
        e.ui("card", "add-back", vec![]);
        assert_eq!(add_page(&mut e), ("".into(), "Android".into(), true));
        assert!(!e.host.is_scheduled(T_PAIR_POLL), "the offer is withdrawn");
    }

    #[test]
    fn a_system_with_one_way_opens_it_and_one_with_none_is_left_out() {
        let mut e = env();
        offer_kind(&mut e, "lens", &["ios"]);
        offer_kind(&mut e, "other", &["ios"]);
        e.ui("card", "add-source", vec![]);
        pick_row(&mut e, "system:ios");
        // Its plugin is switched off while the list shows
        e.plugin.on_event(&mut e.host, &Event::SourceKindRemoved { kind: "other".into() });
        assert_eq!(add_rows(&mut e), ["lens"]);
        e.ui("card", "add-back", vec![]);
        pick_row(&mut e, "system:ios");
        assert_eq!(add_page(&mut e), ("lens".into(), "LENS".into(), true), "no list of one");
        e.ui("card", "add-back", vec![]);
        assert_eq!(add_page(&mut e).1, "Add a source");
        pick_row(&mut e, "system:ios");
        e.plugin.on_event(&mut e.host, &Event::SourceKindRemoved { kind: "lens".into() });
        assert_eq!(add_page(&mut e), ("".into(), "Add a source".into(), false));
        assert_eq!(add_rows(&mut e), ["system:android"]);
    }

    #[test]
    fn other_programs_have_a_row_that_switches_their_plugin_on_while_it_is_off() {
        let mut e = env();
        e.host.plugins_off.insert(PROGRAMS.into(), "PipeWire input".into());
        e.ui("card", "add-source", vec![]);
        // macOS has nothing to read other programs through
        let offered = cfg!(any(windows, target_os = "linux"));
        assert_eq!(add_rows(&mut e).contains(&"system:program".to_string()), offered);
        if offered {
            pick_row(&mut e, "system:program");
            assert_eq!(e.props("card")["add-open"], false);
            assert!(e.called("switch_on_plugin spout"));
        }
    }

    #[test]
    fn other_programs_that_share_now_are_on_their_plugins_step() {
        let mut e = env();
        let offer = SourceKindOffer { id: PROGRAMS.into(), title: "Another program".into(), how_to: "None now".into(), systems: vec!["program".into()], ..Default::default() };
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer });
        let game = telescope_core::event::FoundSource { id: "spout:gamescope".into(), name: "gamescope".into(), kind: "Shared".into(), address: String::new(), icon: "monitor".into() };
        e.plugin.on_event(&mut e.host, &Event::PluggedKindSources { kind: PROGRAMS.into(), sources: vec![game], note: String::new() });
        e.ui("card", "add-source", vec![]);
        pick_row(&mut e, "system:program");
        let card = e.props("card");
        assert_eq!((&card["add-kind"], &card["step-plugged-title"], &card["step-plugged"][0]["name"]), (&json!("spout"), &json!("Sharing now"), &json!("gamescope")));
        assert_eq!(card["how-to"], "", "the empty list's words go once there's a program");
        assert!(!e.called("switch_on_plugin spout"));
        e.ui("card", "add-found", vec![json!("spout:gamescope")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::FoundSourceAdded { source_id } if source_id == "spout:gamescope")));
        e.plugin.on_event(&mut e.host, &Event::PluggedKindSources { kind: PROGRAMS.into(), sources: vec![], note: String::new() });
        e.ui("card", "add-source", vec![]);
        pick_row(&mut e, "system:program");
        assert_eq!(e.props("card")["how-to"], "None now");
    }

    #[test]
    fn a_kind_that_names_no_system_this_version_knows_has_a_row_on_the_first_screen() {
        let mut e = env();
        // What an added plugin from before systems sends
        let old = json!({"event": "source_kind_offered", "offer": {"id": "cam", "title": "IP camera", "sub": "", "icon": "video", "how_to": "", "field_label": "Address"}});
        e.plugin.on_event(&mut e.host, &serde_json::from_value(old).unwrap());
        offer_kind(&mut e, "later", &["fridge"]);
        e.ui("card", "add-source", vec![]);
        assert_eq!(add_rows(&mut e), ["system:android", "cam", "later"]);
        pick_row(&mut e, "later");
        e.ui("card", "add-back", vec![]);
        assert_eq!(add_page(&mut e), ("".into(), "Add a source".into(), false));
    }

    #[test]
    fn a_kind_for_a_source_thats_there_picks_it_and_brings_a_hidden_one_back() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let offer = SourceKindOffer { id: "cable".into(), systems: vec!["android".into()], source: "cable-cam".into(), ..Default::default() };
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer });
        e.ui("card", "add-source", vec![]);
        pick_row(&mut e, "system:android");
        assert_eq!(add_page(&mut e).0, "phone", "the source isn't there yet");
        e.ui("card", "add-closed", vec![]);
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![SourceName { id: "cable-cam".into(), name: "Cable".into(), ..Default::default() }] });
        e.ui("sources", "visible-changed", vec![json!("cable-cam"), json!(false)]);
        e.ui("card", "add-source", vec![]);
        pick_row(&mut e, "system:android");
        pick_row(&mut e, "cable");
        assert_eq!(e.props("card")["add-open"], false);
        assert_eq!(e.shared.picked_source().as_deref(), Some("cable-cam"));
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Cable", "Add a source"]));
        assert!(e.plugin.get_config().get("added_sources").is_none(), "what's found on this computer isn't added");
    }

    #[test]
    fn the_sources_tab_opens_the_same_dialog_with_the_same_view() {
        let mut e = env();
        e.ui("sources", "add-source", vec![]);
        assert_eq!(e.props("sources")["add-open"], true);
        assert_eq!(e.props("sources")["add"]["title"], "Add a source");
        e.ui("sources", "add-kind-picked", vec![json!("phone")]);
        assert_eq!(e.props("sources")["add"]["kind"], "phone");
        assert!(e.props("sources")["add"]["qr-size"].as_u64().unwrap() > 0);
    }

    #[test]
    fn plugged_in_phones_get_a_pair_button_each() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        let states = json!([{"serial": "s1", "state": "device", "model": "Pixel 8"}, {"serial": "s2", "state": "unauthorized", "model": ""}]);
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_USB_STATE.into(), data: states.clone() });
        assert_eq!(e.props("card")["picks"], json!([{"serial": "s1", "label": "Pair Pixel 8", "enabled": true}]));
        assert_eq!(e.props("card")["usb-text"], "Pick a phone to pair over USB.");
        e.ui("card", "pick", vec![json!("s1")]);
        assert_eq!(e.props("card")["usb-text"], "Pairing Pixel 8. Keep the app open.");
        let only_unauthorized = json!([{"serial": "s2", "state": "unauthorized", "model": ""}]);
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_USB_STATE.into(), data: only_unauthorized });
        assert_eq!(e.props("card")["usb-kind"], "status_warn");
    }

    #[test]
    fn a_newer_phone_app_points_at_this_app_s_update() {
        let mut e = env();
        e.link.answer(Resolution::new(PhoneStatus::DesktopOutdated));
        e.add("id-a", "Pixel");
        assert_eq!(e.props("card")["update-shown"], true);
        assert_eq!(e.props("card")["update-text"], "Update this app");
        e.ui("card", "update", vec![]);
        assert!(e.host.events.contains(&Event::UpdateRequested));
    }

    #[test]
    fn the_update_button_of_a_banner_is_about_the_phone_it_names() {
        let mut e = env();
        e.link.answer(ready(wifi()));
        e.add("id-b", "Other");
        e.add("id-a", "Pixel");
        e.resolve(ready(wifi()));
        let problem = |e: &mut Env, resolution| {
            let data = serde_json::to_value(StartProblem::Unreachable { source_id: "id-b".into(), resolution }).unwrap();
            e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: crate::shared::POST_START_PROBLEM.into(), data });
        };
        problem(&mut e, Resolution::new(PhoneStatus::DesktopOutdated));
        e.plugin.on_issue_action(&mut e.host, "start", "update");
        assert!(e.host.events.contains(&Event::UpdateRequested));
        problem(&mut e, Resolution { route: Some(usb()), ..Resolution::new(PhoneStatus::PhoneOutdated) });
        e.plugin.on_issue_action(&mut e.host, "start", "update");
        e.settle();
        assert_eq!(*e.link.installs.lock().unwrap(), [("serial-1".to_string(), "Telescope.apk".to_string())]);
    }

    #[test]
    fn a_problem_shows_its_fix_on_the_card() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.resolve(Resolution::new(PhoneStatus::NotPaired));
        assert!(e.status().contains("Pairing required"), "{}", e.status());
        assert!(e.props("card")["note-text"].as_str().unwrap().contains("Add a source"));
    }

    #[test]
    fn a_phone_that_cant_be_reached_gets_a_link_to_what_to_try() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.resolve(Resolution::new(PhoneStatus::Unreachable));
        assert_eq!(e.props("card")["help-text"], "What to try");
        e.ui("card", "help-clicked", vec![]);
        assert!(e.host.calls.iter().any(|c| c == &format!("open_url {}", site_page(CANT_REACH_PAGE))), "{:?}", e.host.calls);
        e.resolve(Resolution::new(PhoneStatus::NotPaired));
        assert_eq!(e.props("card")["help-text"], "");
    }

    #[test]
    fn resolution_updates_the_card_and_remembers_the_address_that_answered() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let saves = e.count("schedule_save");
        e.shared.conn().check_id = 7;
        let res = Resolution { usb_note: Some(telescope_core::link::UsbNote::NoCable), ..ready(RouteSpec::Network { address: "10.0.0.77".into() }) };
        e.resolve(res);
        assert_eq!(e.status(), "Ready");
        assert_eq!(e.props("card")["using-text"], "Wi-Fi · 10.0.0.77");
        assert_eq!(e.props("card")["note-text"], ""); // no cable, nothing to explain
        let phone = e.shared.phones()[0].clone();
        assert_eq!(phone.active_ip.as_deref(), Some("10.0.0.77"));
        assert!(phone.ips.contains(&"10.0.0.77".to_string()));
        assert!(e.count("schedule_save") > saves);
    }

    #[test]
    fn a_cable_that_is_not_used_gets_explained() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.resolve(Resolution { usb_note: Some(telescope_core::link::UsbNote::AppClosed), ..ready(wifi()) });
        assert_eq!(e.props("card")["note-text"], "Not using USB: phone plugged in but Telescope isn't open on it.");
    }

    #[test]
    fn an_outdated_phone_on_usb_can_be_updated_from_here() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let outdated = |route| Resolution { route: Some(route), ..Resolution::new(PhoneStatus::PhoneOutdated) };
        e.resolve(outdated(wifi()));
        assert_eq!(e.props("card")["update-shown"], false); // over Wi-Fi the phone updates itself
        e.resolve(outdated(usb()));
        assert_eq!(e.props("card")["update-shown"], true);
        assert_eq!(e.props("card")["update-text"], "Update over USB");
        e.link.checks.lock().unwrap().clear();
        e.ui("card", "update", vec![]);
        e.settle();
        assert_eq!(*e.link.installs.lock().unwrap(), [("serial-1".to_string(), "Telescope.apk".to_string())]);
        assert_eq!(e.props("card")["note-text"], "Phone app updated. Open Telescope on the phone.");
        assert_eq!(*e.link.checks.lock().unwrap(), ["id-a"]); // how the phone is doing now
        e.resolve(ready(usb()));
        assert_eq!(e.props("card")["update-shown"], false);
        assert_eq!(e.props("card")["note-text"], "");
    }

    #[test]
    fn a_stale_check_leaves_the_update_note_and_starts_own_check_clears_it() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.resolve(Resolution { route: Some(usb()), ..Resolution::new(PhoneStatus::PhoneOutdated) });
        e.ui("card", "update", vec![]);
        e.settle();
        let stale = json!({"check_id": 0, "phone_id": "id-a", "resolution": ready(wifi())});
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_RESOLVED.into(), data: stale });
        assert_eq!(e.props("card")["note-text"], "Phone app updated. Open Telescope on the phone.");
        e.link.answer(ready(wifi()));
        e.ask_start();
        assert_eq!(e.props("card")["note-text"], "");
    }

    #[test]
    fn a_failed_phone_update_says_why() {
        let mut e = env();
        e.link.answer(Resolution { route: Some(usb()), ..Resolution::new(PhoneStatus::PhoneOutdated) });
        *e.link.install.lock().unwrap() = Err("The phone said no".into());
        e.add("id-a", "Pixel");
        e.ui("card", "update", vec![]);
        e.settle_until(|e| e.props("card")["note-text"] == "The phone said no");
        assert_eq!(e.props("card")["note-kind"], "status_err");
    }

    #[test]
    fn a_phone_update_that_blows_up_still_reports_back() {
        let mut e = env();
        e.link.answer(Resolution { route: Some(usb()), ..Resolution::new(PhoneStatus::PhoneOutdated) });
        *e.link.install_panics.lock().unwrap() = true;
        e.add("id-a", "Pixel");
        e.ui("card", "update", vec![]);
        // The panic takes its own time to unwind on a loaded computer
        e.settle_until(|e| !e.plugin.updating_phone);
        assert_eq!(e.props("card")["note-text"], "Couldn't update the phone app: no space left");
        assert!(!e.plugin.updating_phone);
    }

    #[test]
    fn a_source_unplugged_while_the_picker_is_open_greys_out_and_leaves_when_it_closes() {
        let mut e = env();
        let source = |id: &str, name: &str| SourceName { id: id.into(), name: name.into(), ..Default::default() };
        e.add("id-a", "Pixel");
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![source("webcam:a", "HD Webcam")] });
        e.ui("header", "picker-open", vec![json!(true)]);
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![] });
        assert_eq!(e.props("header")["names"], json!(["Pixel", "HD Webcam", "Add a source"]));
        assert_eq!(e.props("header")["gone"], json!([false, true, false]), "the last row is Add a source");

        e.ui("header", "picker-open", vec![json!(false)]);
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Add a source"]));
        assert_eq!(e.props("header")["gone"], json!([]));
        assert_eq!(e.props("header")["current"], json!(0));
    }

    #[test]
    fn a_source_plugged_in_while_the_picker_is_open_appears_without_moving_the_rest() {
        let mut e = env();
        let source = |id: &str, name: &str| SourceName { id: id.into(), name: name.into(), ..Default::default() };
        e.add("id-a", "Pixel");
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![source("webcam:a", "HD Webcam")] });
        e.ui("header", "picker-open", vec![json!(true)]);
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![source("webcam:b", "Brio"), source("webcam:a", "HD Webcam")] });
        assert_eq!(e.props("header")["names"], json!(["Pixel", "HD Webcam", "Brio", "Add a source"]));
        assert_eq!(e.props("header")["gone"], json!([false, false, false, false]));
        // Picking a row of the open list picks that device
        e.ui("header", "picked", vec![json!(2)]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("webcam:b"));

        e.ui("header", "picker-open", vec![json!(false)]);
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Brio", "HD Webcam", "Add a source"]));
        assert_eq!(e.props("header")["current"], json!(1));
    }

    fn browser_camera_offered(e: &mut Env) {
        let sources = vec![browser_camera()];
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources });
    }

    fn picked(e: &Env) -> Option<String> {
        e.host.events.iter().rev().find_map(|ev| match ev { Event::SourceSelected { source_id } => Some(source_id.clone()), _ => None })
    }

    #[test]
    fn sources_are_listed_after_the_phones_and_can_be_picked() {
        let mut e = env();
        e.add("id-a", "Pixel");
        browser_camera_offered(&mut e);
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Browser camera", "Add a source"]));

        e.ui("header", "picked", vec![json!(1)]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("browser")); // its settings are kept apart from the phone's
        assert!(e.called("switch_device Some(\"id-a\") Some(\"browser\")"));
        assert_eq!(picked(&e).as_deref(), Some("browser"));
        assert_eq!(e.status(), "Ready");

        e.ui("header", "picked", vec![json!(0)]);
        assert_eq!(picked(&e).as_deref(), Some(""));
    }

    fn browser_camera() -> SourceName {
        SourceName { id: "browser".into(), name: "Browser camera".into(), about: SourceAbout { icon: "wifi".into(), description: "Any device with a browser".into(), added: true, system: "browser".into() } }
    }

    fn webcams_plugged_in(e: &mut Env) {
        let webcam = |id: &str, name: &str| SourceName { id: id.into(), name: name.into(), about: SourceAbout::found("video", "Webcam".into()).from_system("webcam") };
        let sources = vec![browser_camera(), webcam("webcam:a", "HD Webcam"), webcam("webcam:b", "Brio")];
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources });
    }

    #[test]
    fn the_picker_groups_added_sources_then_plugged_in_hardware_then_add_a_source() {
        let mut e = env();
        e.add("id-a", "Pixel");
        webcams_plugged_in(&mut e);
        let header = e.props("header");
        assert_eq!(header["names"], json!(["Pixel", "Browser camera", "HD Webcam", "Brio", "Add a source"]));
        assert_eq!(header["icons"], json!(["phone", "wifi", "video", "video", "plus"]));
        assert_eq!(header["gaps"], json!([false, false, true, false, true]));
        assert_eq!(header["actions-from"], 4);
    }

    #[test]
    fn the_eye_keeps_a_source_out_of_the_picker_and_back_in_but_never_the_picked_one() {
        let mut e = env();
        e.add("id-a", "Pixel");
        webcams_plugged_in(&mut e);
        e.ui("sources", "visible-changed", vec![json!("webcam:a"), json!(false)]);
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Browser camera", "Brio", "Add a source"]));
        assert_eq!(e.plugin.get_config()["hidden_sources"], json!(["webcam:a"]));
        let plugged = e.props("sources")["plugged"].clone();
        assert_eq!((&plugged[0]["hidden"], &plugged[1]["hidden"]), (&json!(true), &json!(false)), "still listed in the tab");
        e.ui("sources", "visible-changed", vec![json!("webcam:a"), json!(true)]);
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Browser camera", "HD Webcam", "Brio", "Add a source"]));
        assert!(e.plugin.get_config().get("hidden_sources").is_none());
        // The phone being used stays in the box even when its eye is shut
        e.ui("sources", "visible-changed", vec![json!("id-a"), json!(false)]);
        assert_eq!(e.props("header")["names"][0], "Pixel");
    }

    #[test]
    fn a_source_has_its_kinds_colour_until_a_person_picks_one_and_again_with_default() {
        let mut e = env();
        e.add("id-a", "Pixel");
        webcams_plugged_in(&mut e);
        let header = e.props("header");
        assert_eq!((&header["systems"], &header["colours"]), (&json!(["android", "browser", "webcam", "webcam"]), &json!(["", "", "", ""])));
        e.ui("sources", "colour-picked", vec![json!("webcam:a"), json!("pink")]);
        e.ui("sources", "colour-picked", vec![json!("id-a"), json!("blue")]);
        assert_eq!(e.props("header")["colours"], json!(["blue", "", "pink", ""]));
        assert_eq!((&e.props("sources")["yours"][0]["colour"], &e.props("sources")["plugged"][0]["colour"]), (&json!("blue"), &json!("pink")));
        assert_eq!(e.plugin.get_config()["source_colours"], json!({"id-a": "blue", "webcam:a": "pink"}));
        assert!(!e.plugin.diagnostics().iter().any(|(k, v)| format!("{k} {v}").contains("pink")), "left out of a copied report");
        // A new name and pairing the phone again keep it
        e.ui("sources", "rename", vec![json!("id-a"), json!("Desk")]);
        e.pair(repaired("id-a", "Pixel", "token-2", "10.0.0.6"));
        assert_eq!(e.props("header")["colours"], json!(["blue", "", "pink", ""]));
        // Taking a typed name away again keeps it too
        for name in ["Desk cam", ""] {
            e.ui("sources", "rename", vec![json!("webcam:a"), json!(name)]);
        }
        e.ui("sources", "rename", vec![json!("id-a"), json!("")]);
        let header = e.props("header");
        assert_eq!((&header["names"], &header["colours"]), (&json!(["Pixel", "Browser camera", "HD Webcam", "Brio", "Add a source"]), &json!(["blue", "", "pink", ""])));
        e.ui("sources", "colour-picked", vec![json!("webcam:a"), json!("")]);
        assert_eq!(e.plugin.get_config()["source_colours"], json!({"id-a": "blue"}));
        e.ui("sources", "remove", vec![json!("id-a")]);
        assert!(e.plugin.get_config().get("source_colours").is_none(), "it goes with the phone");
    }

    #[test]
    fn an_unplugged_source_loses_its_kinds_colour_and_keeps_a_picked_one() {
        let mut e = env();
        e.add("id-a", "Pixel");
        webcams_plugged_in(&mut e);
        e.ui("sources", "colour-picked", vec![json!("webcam:a"), json!("pink")]);
        // An open list keeps the rows of what goes away
        e.ui("header", "picker-open", vec![json!(true)]);
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![browser_camera()] });
        let header = e.props("header");
        assert_eq!((&header["systems"], &header["colours"]), (&json!(["android", "browser", "", ""]), &json!(["", "", "pink", ""])));
    }

    #[test]
    fn a_source_is_listed_as_what_it_says_it_is_whatever_its_id() {
        let mut e = env();
        let connected = SourceName { id: "browser:phone".into(), name: "Safari".into(), ..browser_camera() };
        let sender = SourceName { id: "new:1".into(), name: "OBS".into(), about: SourceAbout::found("monitor", "Spout sender".into()) };
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![sender, browser_camera(), connected] });
        let plugged = e.props("sources")["plugged"].clone();
        assert_eq!((&plugged[0]["sub"], &plugged[0]["icon"], plugged.as_array().unwrap().len()), (&json!("Spout sender"), &json!("monitor"), 1));
        assert_eq!(e.props("header")["names"], json!(["Browser camera", "Safari", "OBS", "Add a source"]));
        assert_eq!(e.props("header")["icons"], json!(["wifi", "wifi", "monitor", "plus"]));
        // Taken off the list, Browser camera leaves the picker and the browser streaming stays in it
        e.shared.conn().added_sources.clear();
        e.plugin.refresh_picker(&mut e.host);
        assert_eq!(e.props("header")["names"], json!(["Safari", "OBS", "Add a source"]));
    }

    #[test]
    fn android_through_scrcpy_is_listed_only_once_it_is_added() {
        let mut e = env();
        let scrcpy = SourceName { id: SCRCPY_SOURCE.into(), name: "Android through scrcpy".into(),
                                  about: SourceAbout { icon: "phone".into(), description: "Android phone".into(), added: true, system: "android".into() } };
        e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources: vec![scrcpy] });
        assert_eq!(e.props("header")["names"], json!(["Add a source"]), "not in the picker");
        assert_eq!(e.props("sources")["plugged"].as_array().unwrap().len(), 0, "and not under Plugged in");
        assert_eq!(e.props("sources")["yours"].as_array().unwrap().len(), 0);
        e.shared.conn().add_source(SCRCPY_SOURCE);
        e.plugin.refresh_picker(&mut e.host);
        e.plugin.refresh_sources(&mut e.host);
        assert_eq!(e.props("header")["names"], json!(["Android through scrcpy", "Add a source"]));
        assert_eq!(e.props("sources")["yours"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn hardware_is_listed_as_plugged_in_with_edit_and_eye_but_no_remove() {
        let mut e = env();
        webcams_plugged_in(&mut e);
        let plugged = e.props("sources")["plugged"].clone();
        assert_eq!(plugged.as_array().unwrap().len(), 2);
        assert_eq!((&plugged[0]["sub"], &plugged[0]["editable"], &plugged[0]["removable"], &plugged[0]["hideable"]),
                   (&json!("Webcam"), &json!(true), &json!(false), &json!(true)));
        let yours = e.props("sources")["yours"].clone();
        assert_eq!(yours.as_array().unwrap().iter().map(|r| r["id"].clone()).collect::<Vec<_>>(), [json!("browser")]);
    }

    #[test]
    fn editing_a_webcam_renames_it_in_the_picker_and_survives_a_save() {
        let mut e = env();
        webcams_plugged_in(&mut e);
        e.ui("sources", "rename", vec![json!("webcam:a"), json!("Desk cam")]);
        assert_eq!(e.props("header")["names"], json!(["Browser camera", "Desk cam", "Brio", "Add a source"]));
        assert_eq!(e.plugin.get_config()["source_names"], json!({"webcam:a": "Desk cam"}));
        let row = e.props("sources")["plugged"][0].clone();
        assert_eq!((&row["name"], &row["auto-name"]), (&json!("Desk cam"), &json!("HD Webcam")));
        e.ui("sources", "rename", vec![json!("webcam:a"), json!("")]);
        assert_eq!(e.props("header")["names"], json!(["Browser camera", "HD Webcam", "Brio", "Add a source"]));
        assert!(e.plugin.get_config().get("source_names").is_none());
    }

    #[test]
    fn a_better_automatic_name_shows_unless_someone_typed_one() {
        let mut e = env();
        let offer = |e: &mut Env, name: &str| {
            let sources = ["webcam:a", "webcam:b"].map(|id| SourceName { id: id.into(), name: name.into(), ..Default::default() }).to_vec();
            e.plugin.on_event(&mut e.host, &Event::StreamSourcesChanged { sources });
        };
        offer(&mut e, "Before");
        e.ui("sources", "rename", vec![json!("webcam:a"), json!("Before")]);
        offer(&mut e, "Better");
        assert_eq!(e.props("header")["names"], json!(["Before", "Better", "Add a source"]), "typed the same as the automatic one, it's still typed");
    }

    #[test]
    fn removing_the_browser_camera_takes_it_off_the_picker_and_adding_it_puts_it_back_picked() {
        let mut e = env();
        e.add("id-a", "Pixel");
        browser_camera_offered(&mut e);
        e.ui("sources", "remove", vec![json!("browser")]);
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Add a source"]));
        assert_eq!(e.plugin.get_config()["added_sources"], json!([]));
        assert_eq!(e.props("sources")["yours"].as_array().unwrap().len(), 1);
        let offer = SourceKindOffer { id: "browser".into(), source: "browser".into(), ..Default::default() };
        e.plugin.on_event(&mut e.host, &Event::SourceKindOffered { offer });
        e.ui("sources", "add-source", vec![]);
        e.ui("sources", "add-kind-picked", vec![json!("browser")]);
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Browser camera", "Add a source"]));
        assert_eq!(e.shared.picked_source().as_deref(), Some("browser"));
        assert!(e.plugin.get_config().get("added_sources").is_none(), "back to what the last release wrote");
    }

    #[test]
    fn removing_the_picked_browser_camera_moves_the_pick_to_the_first_phone() {
        let mut e = env();
        e.add("id-a", "Pixel");
        browser_camera_offered(&mut e);
        e.ui("header", "picked", vec![json!(1)]);
        e.ui("sources", "remove", vec![json!("browser")]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
    }

    #[test]
    fn an_old_settings_file_shows_the_browser_camera_in_the_picker_without_a_word_about_sources() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let mut cfg = e.plugin.get_config();
        cfg.as_object_mut().unwrap().remove("added_sources");
        e.plugin.set_config(&cfg).unwrap();
        browser_camera_offered(&mut e);
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Browser camera", "Add a source"]));
    }

    fn found_pixel() -> FoundPhone {
        FoundPhone { id: "px".into(), name: "Pixel 8".into(), address: "192.168.1.40".into() }
    }

    fn look(e: &mut Env) {
        e.plugin.on_event(&mut e.host, &Event::TimerFired { owner: NAME.into(), token: T_LOOK.into() });
        e.settle();
    }

    fn add_view(e: &Env) -> Value {
        e.props("sources")["add"].clone()
    }

    #[test]
    fn a_phone_announcing_itself_is_found_and_accept_pairs_it() {
        let mut e = env();
        e.add("old", "Old phone");
        *e.link.found.lock().unwrap() = vec![found_pixel(), FoundPhone { id: "old".into(), name: "Old phone".into(), address: "192.168.1.41".into() }];
        let pairing = Arc::new(FakePairing::default());
        *e.link.pairing.lock().unwrap() = Some(pairing.clone());
        look(&mut e);
        let rows = e.props("sources")["found"].clone();
        assert_eq!(rows.as_array().unwrap().len(), 1, "a phone paired already isn't offered again");
        assert_eq!((&rows[0]["name"], &rows[0]["sub"]), (&json!("Pixel 8"), &json!("Phone with Telescope · 192.168.1.40")));

        // Not through e.ui: that settles before the asking step can be seen
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "sources".into(), callback: "add-found".into(), args: vec![rows[0]["id"].clone()] });
        assert_eq!(add_view(&e)["kind"], "phone-network");
        assert_eq!(add_view(&e)["pair-status"], "Asking Pixel 8…");
        e.settle();
        assert_eq!(add_view(&e)["code"], "123 456");
        assert_eq!(add_view(&e)["pair-status"], "Check the code on Pixel 8, then click Codes match.");
        assert_eq!(add_view(&e)["confirm"], true);

        e.ui("sources", "add-confirm", vec![]);
        assert!(pairing.confirmed.load(std::sync::atomic::Ordering::SeqCst), "Codes match sends the token");
        assert_eq!((&add_view(&e)["pair-status"], &add_view(&e)["confirm"]), (&json!("Tap Accept on Pixel 8 to finish."), &json!(false)));
        let paired = PairedPhone { id: "px".into(), name: "Pixel 8".into(), token: "t".into(), ips: vec!["192.168.1.40".into()],
                                   active_ip: Some("192.168.1.40".into()), cert_sha256: "ab".repeat(32) };
        pairing.answers.lock().unwrap().push(PairAnswer::Accepted { phone: paired });
        e.settle();
        assert_eq!(add_view(&e)["paired"], true);
        assert_eq!(add_view(&e)["result-text"], "Paired with Pixel 8");
        assert!(e.ids().contains(&"px".to_string()));
        assert_eq!(e.props("sources")["found"], json!([]));
        assert!(!pairing.cancelled.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn a_saved_phone_that_forgot_this_computer_is_found_again_and_paired_with_a_click() {
        let mut e = env();
        e.add("px", "Desk phone");
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        e.link.forgotten.lock().unwrap().push("px".into());
        let pairing = Arc::new(FakePairing::default());
        *e.link.pairing.lock().unwrap() = Some(pairing.clone());
        look(&mut e);
        look(&mut e);
        assert_eq!(e.props("sources")["found"][0]["add-label"], "Add Pixel 8");
        assert_eq!(e.plugin.conn().phone(Some("px")).unwrap().token, "tok", "nothing pairs without a click");
        assert!(!pairing.confirmed.load(std::sync::atomic::Ordering::SeqCst));

        e.ui("sources", "add-found", vec![json!("phone-found:px")]);
        e.settle();
        e.ui("sources", "add-confirm", vec![]);
        e.link.forgotten.lock().unwrap().clear();
        let paired = PairedPhone { token: "new".into(), ..phone("px", "Pixel 8") };
        pairing.answers.lock().unwrap().push(PairAnswer::Accepted { phone: paired });
        e.settle();
        let saved = e.plugin.conn().phone(Some("px")).unwrap().clone();
        assert_eq!((saved.token.as_str(), saved.name.as_str()), ("new", "Desk phone"), "the entry is replaced and keeps its name");
        assert_eq!(e.ids(), ["px"]);
        look(&mut e);
        assert_eq!(e.props("sources")["found"], json!([]));
    }

    #[test]
    fn a_saved_phone_that_still_knows_this_computer_is_not_found() {
        let mut e = env();
        e.add("px", "Pixel 8");
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        look(&mut e);
        look(&mut e);
        assert_eq!(e.props("sources")["found"], json!([]));
    }

    #[test]
    fn a_phone_found_on_the_network_is_offered_on_the_telescope_app_step() {
        let mut e = env();
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        let pairing = Arc::new(FakePairing::default());
        *e.link.pairing.lock().unwrap() = Some(pairing);
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        assert_eq!(e.props("card")["step-found"], json!([]), "nothing found yet");
        look(&mut e);
        let rows = e.props("card")["step-found"].clone();
        assert_eq!((&rows[0]["name"], &rows[0]["add-label"]), (&json!("Pixel 8"), &json!("Add Pixel 8")), "the step lists it beside the code");
        assert!(e.props("card")["qr-size"].as_u64().unwrap() > 0, "the code stays as the way when nothing shows");
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "card".into(), callback: "add-found".into(), args: vec![rows[0]["id"].clone()] });
        assert_eq!(e.props("card")["add-kind"], "phone-network");
        e.settle();
        assert_eq!(e.props("card")["code"], "123 456");
    }

    #[test]
    fn a_codes_match_that_meets_an_error_leaves_the_answer_to_the_phone() {
        let mut e = env();
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        let pairing = Arc::new(FakePairing { confirm_fails: true, ..Default::default() });
        *e.link.pairing.lock().unwrap() = Some(pairing.clone());
        look(&mut e);
        e.ui("sources", "add-found", vec![json!("phone-found:px")]);
        e.settle();
        e.ui("sources", "add-confirm", vec![]);
        e.settle();
        assert_eq!(add_view(&e)["pair-status"], "Tap Accept on Pixel 8 to finish.", "still waiting on the phone");
        let paired = PairedPhone { id: "px".into(), name: "Pixel 8".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: "ab".repeat(32) };
        pairing.answers.lock().unwrap().push(PairAnswer::Accepted { phone: paired });
        e.settle();
        assert_eq!(add_view(&e)["paired"], true);
    }

    #[test]
    fn accepted_without_codes_match_here_saves_nothing() {
        // Something that isn't the phone (or sits in the middle) can say accepted: nobody compared codes, so nothing is saved
        let mut e = env();
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        let paired = PairedPhone { id: "px".into(), name: "Pixel 8".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: "cd".repeat(32) };
        let pairing = Arc::new(FakePairing { answers: Mutex::new(vec![PairAnswer::Accepted { phone: paired }]), ..Default::default() });
        *e.link.pairing.lock().unwrap() = Some(pairing.clone());
        look(&mut e);
        e.ui("sources", "add-found", vec![json!("phone-found:px")]);
        e.settle();
        assert_eq!(add_view(&e)["paired"], false);
        assert_eq!(add_view(&e)["pair-status"], "Pairing with Pixel 8 didn't work.");
        assert!(!e.ids().contains(&"px".to_string()));
        assert!(!pairing.confirmed.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn a_declined_request_offers_another_try() {
        let mut e = env();
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        let pairing = Arc::new(FakePairing { answers: Mutex::new(vec![PairAnswer::Declined]), ..Default::default() });
        *e.link.pairing.lock().unwrap() = Some(pairing);
        look(&mut e);
        e.ui("sources", "add-found", vec![json!("phone-found:px")]);
        e.settle();
        assert_eq!((&add_view(&e)["pair-status"], &add_view(&e)["pair-status-kind"], &add_view(&e)["retry"]),
                   (&json!("Pixel 8 declined."), &json!("err"), &json!(true)));
        assert_eq!(add_view(&e)["code"], "");
        *e.link.refuse.lock().unwrap() = Some(PairRefused::Wait(9));
        e.ui("sources", "add-retry", vec![]);
        e.settle();
        assert_eq!(add_view(&e)["pair-status"], "Pixel 8 takes new requests again in 9 s.");
    }

    #[test]
    fn a_phone_that_accepted_as_the_dialog_closed_is_kept() {
        let mut e = env();
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        let pairing = Arc::new(FakePairing::default());
        *e.link.pairing.lock().unwrap() = Some(pairing.clone());
        look(&mut e);
        e.ui("sources", "add-found", vec![json!("phone-found:px")]);
        e.settle();
        e.ui("sources", "add-confirm", vec![]);
        // Accept is tapped on the phone, which has saved this computer now, and the answer is on its way to the window
        let paired = PairedPhone { id: "px".into(), name: "Pixel 8".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: "ab".repeat(32) };
        pairing.answers.lock().unwrap().push(PairAnswer::Accepted { phone: paired });
        e.settle_until(|_| pairing.answers.lock().unwrap().is_empty());
        // The dialog's close is handled first
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "sources".into(), callback: "add-closed".into(), args: vec![] });
        e.settle();
        assert!(e.ids().contains(&"px".to_string()), "the phone counts itself paired and this computer doesn't list it: {:?}", e.ids());
    }

    #[test]
    fn closing_the_dialog_takes_the_request_back_on_the_phone() {
        let mut e = env();
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        let pairing = Arc::new(FakePairing::default());
        *e.link.pairing.lock().unwrap() = Some(pairing.clone());
        look(&mut e);
        e.ui("sources", "add-found", vec![json!("phone-found:px")]);
        e.settle();
        assert_eq!(add_view(&e)["code"], "123 456");
        e.ui("sources", "add-closed", vec![]);
        assert!(pairing.cancelled.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(e.props("sources")["add-open"], false);
    }

    #[test]
    fn a_phone_not_taking_requests_says_so_when_asked() {
        let mut e = env();
        *e.link.found.lock().unwrap() = vec![found_pixel()];
        *e.link.refuse.lock().unwrap() = Some(PairRefused::Unavailable);
        look(&mut e);
        e.ui("sources", "add-found", vec![json!("phone-found:px")]);
        e.settle();
        assert_eq!((&add_view(&e)["pair-status"], &add_view(&e)["pair-status-kind"]),
                   (&json!("Pixel 8 isn't taking requests. Is Telescope open?"), &json!("warn")));
    }

    fn usb_hello(id: &str, name: &str) -> UsbHello {
        UsbHello { phone_id: id.into(), name: name.into(), pairable: true, cert_sha256: "ab".repeat(32), protocol: SESSION_PROTOCOL }
    }

    #[test]
    fn two_plugged_in_phones_get_an_offer_each() {
        let mut e = env();
        *e.link.usb.lock().unwrap() = vec![UsbDevice { serial: "s1".into(), state: "device".into(), model: String::new() },
                                           UsbDevice { serial: "s2".into(), state: "device".into(), model: String::new() }];
        e.link.hellos.lock().unwrap().insert("s1".into(), usb_hello("one", "One"));
        e.link.hellos.lock().unwrap().insert("s2".into(), UsbHello { cert_sha256: "cd".repeat(32), ..usb_hello("two", "Two") });
        look(&mut e);
        let offers = e.link.usb_offers.lock().unwrap().clone();
        assert_eq!(offers.len(), 2);
        let sent: Vec<(String, Vec<String>)> = offers.iter().map(|(h, o)| (h.phone_id.clone(), o.offered.lock().unwrap().clone())).collect();
        assert!(sent.contains(&("one".to_string(), vec!["s1".to_string()])) && sent.contains(&("two".to_string(), vec!["s2".to_string()])), "{sent:?}");

        // Unplugged the moment it paired: its offer is taken back and the phone kept
        let two = offers.iter().find(|(h, _)| h.phone_id == "two").unwrap().1.clone();
        *two.paired.lock().unwrap() = Some(PairedPhone { cert_sha256: "cd".repeat(32), ..phone("two", "Two") });
        e.link.usb.lock().unwrap().retain(|d| d.serial != "s2");
        look(&mut e);
        assert!(two.revoked.load(std::sync::atomic::Ordering::SeqCst));
        assert!(e.ids().contains(&"two".to_string()));
    }

    #[test]
    fn a_paired_phone_on_the_cable_that_can_do_the_usb_link_is_said_once() {
        let said = |e: &Env| e.host.events.iter()
            .filter_map(|ev| match ev { Event::UsbLinkPhone { plugged } => Some(*plugged), _ => None }).collect::<Vec<_>>();
        for (protocol, expected) in [(SESSION_PROTOCOL, vec![true, false]), (SESSION_PROTOCOL - 1, vec![])] {
            let mut e = env();
            e.add("px", "Pixel 8");
            *e.link.usb.lock().unwrap() = vec![UsbDevice { serial: "s1".into(), state: "device".into(), model: String::new() }];
            e.link.hellos.lock().unwrap().insert("s1".into(), UsbHello { protocol, ..usb_hello("px", "Pixel 8") });
            look(&mut e);
            look(&mut e);
            e.link.usb.lock().unwrap().clear();
            look(&mut e);
            assert_eq!(said(&e), expected);
        }
    }

    #[test]
    fn a_plugged_in_phone_on_another_version_gets_no_offer_and_says_which_side_to_update() {
        for (protocol, says) in [(SESSION_PROTOCOL - 1, "Update Telescope on the phone to add it"), (SESSION_PROTOCOL + 1, "Update Telescope on this computer to add it")] {
            let mut e = env();
            *e.link.usb.lock().unwrap() = vec![UsbDevice { serial: "s1".into(), state: "device".into(), model: "Pixel_8".into() }];
            e.link.hellos.lock().unwrap().insert("s1".into(), UsbHello { protocol, ..usb_hello("px", "Pixel 8") });
            look(&mut e);
            assert_eq!(plugged(&e), [("Pixel 8".to_string(), says.to_string())]);
            assert!(e.link.usb_offers.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn pairing_by_itself_never_replaces_a_saved_phones_certificate() {
        let mut e = env();
        e.add("galaxy", "Galaxy S10+");
        *e.link.usb.lock().unwrap() = vec![UsbDevice { serial: "s9".into(), state: "device".into(), model: String::new() }];
        e.link.hellos.lock().unwrap().insert("s9".into(), usb_hello("stranger", "Stranger"));
        look(&mut e);
        let offer = e.link.usb_offers.lock().unwrap()[0].1.clone();
        // Whatever took it claims the saved phone's id with a certificate of its own
        *offer.paired.lock().unwrap() = Some(PairedPhone { cert_sha256: "ee".repeat(32), ..phone("galaxy", "Galaxy S10+") });
        look(&mut e);
        let saved = e.plugin.conn().phone(Some("galaxy")).unwrap().cert_sha256.clone();
        assert_eq!(saved, "ab".repeat(32));
    }


    fn on_cable(e: &mut Env, id: &str) {
        *e.link.usb.lock().unwrap() = vec![UsbDevice { serial: "s1".into(), state: "device".into(), model: String::new() }];
        e.link.hellos.lock().unwrap().insert("s1".into(), usb_hello(id, "Galaxy S10+"));
    }

    #[test]
    fn a_computer_removed_on_the_phone_stays_removed_with_the_cable_in() {
        let ask = [("Galaxy S10+".to_string(), "Pair it again with Add a source".to_string())];
        let mut e = env();
        e.add("galaxy", "Galaxy S10+");
        on_cable(&mut e, "galaxy");
        look(&mut e);
        assert!(plugged(&e).is_empty());
        // Removed while plugged in, then the same after a replug
        e.link.forgotten.lock().unwrap().push("galaxy".into());
        e.plugin.usb_auto.checked.clear();
        look(&mut e);
        look(&mut e);
        assert_eq!(plugged(&e), ask);
        e.link.usb.lock().unwrap().clear();
        look(&mut e);
        on_cable(&mut e, "galaxy");
        look(&mut e);
        assert_eq!(plugged(&e), ask);
        assert!(e.link.usb_offers.lock().unwrap().is_empty(), "nothing is offered without a click");
        assert_eq!(e.plugin.conn().phone(Some("galaxy")).unwrap().token, "tok");

        // Paired on purpose: the entry is replaced and the row goes
        e.plugin.phone_paired(&mut e.host, PairedPhone { token: "new".into(), ..phone("galaxy", "Galaxy S10+") });
        e.link.forgotten.lock().unwrap().clear();
        look(&mut e);
        look(&mut e);
        assert_eq!(e.plugin.conn().phone(Some("galaxy")).unwrap().token, "new");
        assert!(plugged(&e).is_empty());
    }

    #[test]
    fn a_phone_that_ignores_the_offer_is_left_to_add_a_source() {
        let mut e = env();
        on_cable(&mut e, "galaxy");
        look(&mut e);
        assert_eq!(plugged(&e)[0].1, "Adding…");
        e.plugin.usb_auto.offers.get_mut("s1").unwrap().made = Instant::now().checked_sub(Duration::from_secs_f64(USB_OFFER_LIFE_S)).unwrap();
        look(&mut e);
        look(&mut e);
        assert_eq!(plugged(&e)[0].1, "Pair it again with Add a source");
    }

    #[test]
    fn a_saved_phone_that_knows_this_computer_is_left_alone_on_the_cable() {
        let mut e = env();
        e.add("galaxy", "Galaxy S10+");
        on_cable(&mut e, "galaxy");
        look(&mut e);
        look(&mut e);
        assert!(e.link.usb_offers.lock().unwrap().is_empty());
        assert!(plugged(&e).is_empty());
        assert_eq!(e.plugin.conn().phone(Some("galaxy")).unwrap().token, "tok");
    }

    #[test]
    fn a_phone_still_holding_a_computer_that_removed_it_pairs_again_over_the_cable() {
        let mut e = env();
        e.add("galaxy", "Galaxy S10+");
        e.ui("sources", "remove", vec![json!("galaxy")]);
        e.settle();
        on_cable(&mut e, "galaxy");
        look(&mut e);
        assert_eq!(plugged(&e), [("Galaxy S10+".to_string(), "Adding…".to_string())]);
        assert_eq!(e.link.usb_offers.lock().unwrap().len(), 1);
    }

    fn plugged(e: &Env) -> Vec<(String, String)> {
        e.props("sources")["plugged"].as_array().unwrap().iter()
            .map(|r| (r["name"].as_str().unwrap().to_string(), r["sub"].as_str().unwrap().to_string())).collect()
    }

    #[test]
    fn a_plugged_in_phone_with_the_app_in_front_pairs_by_itself() {
        let mut e = env();
        *e.link.usb.lock().unwrap() = vec![
            UsbDevice { serial: "s1".into(), state: "device".into(), model: "SM_G975F".into() },
            UsbDevice { serial: "s2".into(), state: "device".into(), model: "Pixel_8".into() },
            UsbDevice { serial: "s3".into(), state: "unauthorized".into(), model: String::new() },
        ];
        e.link.hellos.lock().unwrap().insert("s1".into(), usb_hello("galaxy", "Galaxy S10+"));
        look(&mut e);
        assert_eq!(plugged(&e), [("Galaxy S10+".to_string(), "Adding…".to_string()), ("Pixel 8".into(), "Open Telescope on the phone to add it".into()),
                                 ("s3".into(), "Allow USB debugging on the phone".into())]);
        let (made_for, offer) = e.link.usb_offers.lock().unwrap()[0].clone();
        assert_eq!(made_for, usb_hello("galaxy", "Galaxy S10+"), "the offer is for the phone that answered, its certificate included");
        assert_eq!(*offer.offered.lock().unwrap(), ["s1"]);
        assert!(e.link.offer.lock().unwrap().is_none(), "never the QR code's offer");

        // It paired: under Your sources now, and removing it doesn't add it back while it stays plugged in
        *offer.paired.lock().unwrap() = Some(phone("galaxy", "Galaxy S10+"));
        look(&mut e);
        assert!(e.ids().contains(&"galaxy".to_string()));
        assert_eq!(plugged(&e).len(), 2);
        e.ui("sources", "remove", vec![json!("galaxy")]);
        e.settle();
        look(&mut e);
        assert_eq!(plugged(&e)[0], ("Galaxy S10+".to_string(), "Plug it in again to add it".to_string()));
        assert!(!e.ids().contains(&"galaxy".to_string()));

        // Out and back in: it pairs again
        e.link.usb.lock().unwrap().retain(|d| d.serial != "s1");
        look(&mut e);
        e.link.usb.lock().unwrap().push(UsbDevice { serial: "s1".into(), state: "device".into(), model: "SM_G975F".into() });
        look(&mut e);
        assert_eq!(plugged(&e)[2], ("Galaxy S10+".to_string(), "Adding…".to_string()));
    }

    #[test]
    fn what_was_found_on_the_network_is_listed_and_add_goes_to_whoever_found_it() {
        let mut e = env();
        assert_eq!(e.props("sources")["found"], json!([]));
        let found = telescope_core::event::FoundSource { id: "lens:1".into(), name: "iPad".into(), kind: "iPhone with LensLink".into(), address: "192.168.50.77".into(), icon: String::new() };
        e.plugin.on_event(&mut e.host, &Event::FoundKindSources { kind: "lens".into(), sources: vec![found] });
        let rows = e.props("sources")["found"].clone();
        assert_eq!((&rows[0]["name"], &rows[0]["sub"]), (&json!("iPad"), &json!("iPhone with LensLink · 192.168.50.77")));
        e.ui("sources", "add-found", vec![json!("lens:1")]);
        assert!(e.host.events.iter().any(|ev| matches!(ev, Event::FoundSourceAdded { source_id } if source_id == "lens:1")));
    }

    #[test]
    fn a_webcams_problem_is_the_cards_one_status_line_and_a_phones_card_keeps_its_rows() {
        let mut e = env();
        e.add("id-a", "Pixel");
        webcams_plugged_in(&mut e);
        assert_eq!(e.props("card")["route-row-shown"], true);
        e.ui("header", "picked", vec![json!(2)]);
        assert_eq!(e.props("card")["route-row-shown"], false, "no Connect via for a webcam");
        assert_eq!(e.status(), "Ready");
        let say = |e: &mut Env, text: &str| e.plugin.on_event(&mut e.host, &Event::SourceStatus {
            source_id: "webcam:a".into(), kind: "warn".into(), text: text.into(), detail: "Close it there.".into() });
        say(&mut e, "Firefox is using it");
        assert_eq!((e.status().as_str(), e.props("card")["status-kind"].clone(), e.props("card")["note-text"].clone()),
                   ("Firefox is using it", json!("status_warn"), json!("Close it there.")));
        say(&mut e, "");
        assert_eq!(e.status(), "Ready");
        e.ui("header", "picked", vec![json!(0)]);
        assert_eq!(e.props("card")["route-row-shown"], true);
    }

    #[test]
    fn a_source_only_reads_as_streaming_while_its_pictures_come() {
        let mut e = env();
        webcams_plugged_in(&mut e);
        e.ui("header", "picked", vec![json!(1)]);
        e.host.streaming = true;
        e.host.live = vec!["webcam:a".into()];
        let now = |e: &mut Env, kind: &str, word: &str, text: &str| {
            let state = StreamState { source_id: "webcam:a".into(), kind: kind.into(), word: word.into(), text: text.into() };
            e.plugin.on_event(&mut e.host, &Event::StreamStates { states: vec![state] });
            let row = e.props("sources")["plugged"].as_array().unwrap().iter().find(|r| r["id"] == "webcam:a").cloned().unwrap();
            (row["status"].as_str().unwrap().to_string(), row["status-kind"].as_str().unwrap().to_string())
        };
        assert_eq!(now(&mut e, "dim", "Connecting", ""), ("Connecting".into(), "dim".into()));
        assert_eq!(now(&mut e, "warn", "No video", "It is a web page."), ("No video".into(), "warn".into()));
        assert_eq!((e.status().as_str(), e.props("card")["note-text"].clone()), ("No video", json!("It is a web page.")));
        assert_eq!(now(&mut e, "ok", "Live", ""), ("Streaming".into(), "ok".into()));
    }

    #[test]
    fn a_saved_source_selection_is_restored() {
        let mut e = env();
        browser_camera_offered(&mut e);
        e.add("id-a", "Pixel");
        let mut cfg = e.plugin.get_config();
        cfg["selected_phone"] = json!("browser");
        e.plugin.set_config(&cfg).unwrap();
        e.settle();
        assert_eq!(e.shared.picked_source().as_deref(), Some("browser"));
    }

    #[test]
    fn picking_another_phone_while_idle_does_not_start_it() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        e.ui("header", "picked", vec![json!(0)]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
        assert!(!e.called("stop_stream") && !e.called("start_stream"));
    }

    #[test]
    fn picking_another_phone_by_hand_mid_stream_streams_that_one() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-b".into(), url: "u".into(), session: 0 });
        e.host.calls.clear();
        e.ui("header", "picked", vec![json!(0)]);
        assert_eq!((e.count("stop_stream"), e.count("start_stream")), (1, 1));
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
        assert_eq!(e.switches(), ["switch_device Some(\"id-b\") Some(\"id-a\")"]);
    }

    #[test]
    fn switching_phones_mid_stream_stops_the_stream() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-b".into(), url: "u".into(), session: 0 });
        e.plugin.select(&mut e.host, Some("id-a"), false, false);
        assert!(e.called("stop_stream None") && !e.called("start_stream"));
    }

    #[test]
    fn selecting_another_phone_switches_its_settings_profile() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        e.host.calls.clear();
        e.ui("header", "picked", vec![json!(0)]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
        assert_eq!(e.switches(), ["switch_device Some(\"id-b\") Some(\"id-a\")"]);
    }

    #[test]
    fn phones_and_selection_survive_a_restart() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        let saved = e.plugin.get_config();
        let mut again = env();
        again.plugin.set_config(&saved).unwrap();
        again.plugin.on_plugins_ready(&mut again.host);
        assert_eq!(again.shared.picked_source().as_deref(), Some("id-b"));
        assert_eq!(again.props("header")["names"], json!(["Pixel", "Galaxy", "Add a source"]));
        assert_eq!(again.plugin.get_config()["computer_id"], saved["computer_id"]);
    }

    #[test]
    fn pairing_while_the_shown_card_streams_leaves_the_stream_alone() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.host.streaming = true;
        e.host.focused = Some("id-a".into());
        e.host.calls.clear();
        e.add("id-b", "Galaxy");
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
        assert!(!e.called("stop_stream"));
        assert_eq!(e.switches(), Vec::<&str>::new());
        assert_eq!(e.props("header")["names"], json!(["Pixel", "Galaxy", "Add a source"]));
        assert_eq!(e.props("header")["current"], 0);
    }

    #[test]
    fn re_pairing_the_streaming_phone_reconnects_with_the_new_token() {
        let mut e = env();
        e.pair(repaired("id-a", "Pixel", "old", "10.0.0.5"));
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "u".into(), session: 0 });
        e.host.live = vec!["id-a".into()];
        e.pair(repaired("id-a", "Pixel", "new", "10.0.0.5"));
        assert_eq!(e.shared.phones()[0].token, "new");
        assert_eq!(e.count("reconnect_source id-a"), 1);
        e.add("id-b", "Other"); // pairing a different phone doesn't touch the stream
        assert_eq!(e.host.calls.iter().filter(|c| c.starts_with("reconnect")).count(), 1);
    }

    #[test]
    fn pairing_while_idle_still_picks_the_new_phone() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.host.focused = Some("id-a".into());
        e.add("id-b", "Galaxy");
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-b"));
        assert_eq!(e.props("header")["current"], 1);
    }

    #[test]
    fn a_reinstalled_phone_is_listed_at_once_and_takes_the_old_ones_place_once_confirmed() {
        let mut e = env();
        e.add("id-old", "Pixel");
        e.add("id-b", "Other");
        e.link.answer(Resolution::new(PhoneStatus::NotPaired)); // the old id: the phone doesn't know this computer anymore
        e.host.calls.clear();
        e.pair(repaired("id-new", "Pixel", "tok-new", "10.0.0.7"));
        assert_eq!(e.count("show_issue same_phone"), 1);
        assert!(e.issue("same_phone").unwrap().text.starts_with("Is this Pixel again?"));
        assert_eq!(e.ids(), ["id-old", "id-b", "id-new"], "saved before it's answered, with the old one still there");
        assert!(e.called("save_now") && !e.called("move_device_settings"));
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-new"));
        e.press("same_phone", 0);
        assert_eq!(e.ids(), ["id-new", "id-b"]); // in the old one's place
        assert_eq!(e.shared.phones()[0].token, "tok-new");
        assert_eq!(e.count("move_device_settings id-old id-new"), 1);
        let moved = |ev: &Event| matches!(ev, Event::Custom { name, data } if name == telescope_core::event::SOURCE_MOVED && *data == json!({"old": "id-old", "new": "id-new"}));
        assert!(e.host.events.iter().any(moved), "for what names the phone by its id");
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-new"));
        assert_eq!(e.switches(), ["switch_device Some(\"id-b\") Some(\"id-new\")"]);
        assert!(e.link.unpaired.lock().unwrap().is_empty()); // nothing to unpair: the phone forgot it already
    }

    #[test]
    fn a_reinstalled_phone_stays_in_the_list_whatever_happens_to_the_question() {
        let asked = || {
            let mut e = env();
            e.add("id-old", "Pixel");
            e.pair(repaired("id-new", "Pixel", "tok-new", "10.0.0.7"));
            assert!(e.issue("same_phone").is_some());
            e
        };
        let mut no = asked();
        no.press("same_phone", 1);
        assert_eq!(no.ids(), ["id-old", "id-new"]);
        assert!(!no.called("move_device_settings"));

        let mut closed = asked();
        closed.plugin.shutdown(&mut closed.host);
        assert_eq!(closed.ids(), ["id-old", "id-new"]);

        // Removing either one ends the question, and a Yes that was on its way does nothing
        for (removed, left) in [("id-old", "id-new"), ("id-new", "id-old")] {
            let mut e = asked();
            e.plugin.forget_phone(&mut e.host, removed);
            assert!(e.issue("same_phone").is_none());
            e.plugin.on_issue_action(&mut e.host, "same_phone", "same_phone:yes");
            assert_eq!(e.ids(), [left]);
            assert!(!e.called("move_device_settings"));
        }

        // Another phone with that name before the answer: the question is about that one now, and the first stays too
        let mut e = asked();
        e.pair(repaired("id-third", "Pixel", "tok-3", "10.0.0.8"));
        e.press("same_phone", 0);
        assert_eq!(e.ids(), ["id-third", "id-new"]);
    }

    #[test]
    fn a_reinstalled_phone_keeps_the_pick_when_the_old_entry_was_picked_again() {
        let mut e = env();
        e.add("id-old", "Pixel");
        e.pair(repaired("id-new", "Pixel", "tok-new", "10.0.0.7"));
        e.ui("header", "picked", vec![json!(0)]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-old"));
        e.host.calls.clear();
        e.press("same_phone", 0);
        assert_eq!(e.ids(), ["id-new"]);
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-new"));
        assert_eq!(e.switches(), Vec::<&str>::new()); // the panels hold its settings already
    }

    #[test]
    fn a_second_phone_with_the_same_name_that_still_answers_is_not_asked_about() {
        let mut e = env();
        e.add("id-old", "Pixel");
        e.resolve(ready(wifi())); // its last check is enough
        e.link.checks.lock().unwrap().clear();
        e.pair(repaired("id-new", "Pixel", "tok-new", "10.0.0.7"));
        assert!(!e.called("show_issue same_phone"));
        assert_eq!(e.ids(), ["id-old", "id-new"]);
        assert!(!e.link.checks.lock().unwrap().iter().any(|id| id == "id-old"));
    }

    #[test]
    fn a_new_connect_via_is_offered_back_when_the_phone_cant_be_reached_that_way() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "u".into(), session: 0 });
        e.host.streaming = true;
        e.host.focused = Some("id-a".into());
        e.link.answer(Resolution::new(PhoneStatus::Unreachable));
        e.ui("card", "route-picked", vec![json!(1)]);
        e.settle();
        assert!(e.called("show_issue route Can't reach Pixel over USB"));
        assert_eq!(e.plugin.get_config()["route"], "auto");
    }

    /// As _probe_now: the check answers with what the link says.
    fn pick_route(e: &mut Env, index: i64) {
        e.ui("card", "route-picked", vec![json!(index)]);
        e.settle();
    }

    fn streaming_on(e: &mut Env, route: RouteSpec) {
        e.shared.conn().set_stream_route(Some(route));
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "u".into(), session: 0 });
        e.host.streaming = true;
        e.host.focused = e.shared.picked_source();
    }

    #[test]
    fn a_connect_via_the_phone_cant_be_reached_on_keeps_the_stream() {
        let mut e = env();
        e.add("id-a", "Pixel");
        streaming_on(&mut e, usb());
        pick_route(&mut e, 2);
        assert!(!e.called("reconnect_stream") && !e.called("stop_stream"));
        assert_eq!(e.plugin.get_config()["route"], "auto");
        assert_eq!(e.props("card")["route-current"], 0);
        let issue = e.issue("route").unwrap();
        assert_eq!(issue.title, "Can't reach Pixel over Wi-Fi");
        assert!(issue.text.contains("The stream is still running over USB and Connect via is still set to Auto."));
        e.link.answer(ready(wifi())); // on the same Wi-Fi now
        e.press("route", 0);
        e.settle();
        assert_eq!(e.count("reconnect_stream"), 1);
        assert_eq!(e.plugin.get_config()["route"], "wifi");
        assert!(e.issue("route").is_none());
    }

    #[test]
    fn a_connect_via_check_for_one_phone_leaves_the_next_one_shown_alone() {
        for res in [Resolution::new(PhoneStatus::Unreachable), ready(usb())] {
            // USB picked for A, then the panels move to B streaming over Wi-Fi: A's answer mustn't reconnect B
            let mut e = env();
            e.add("id-b", "B");
            e.add("id-a", "A");
            streaming_on(&mut e, wifi());
            e.link.answer(res);
            e.plugin.on_ui(&mut e.host, &UiEvent { ui: "card".into(), callback: "route-picked".into(), args: vec![json!(1)] });
            e.plugin.show_selected(&mut e.host, Some("id-b"));
            assert_eq!(e.props("card")["route-current"], 0);
            e.settle();
            assert!(!e.called("reconnect_stream"));
            assert_eq!(e.plugin.get_config()["route"], "auto");
            assert!(e.issue("route").is_none());
        }
    }

    #[test]
    fn changing_the_route_saves_and_reconnects_a_live_stream() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "u".into(), session: 0 });
        e.ui("card", "route-picked", vec![json!(1)]);
        assert_eq!(e.plugin.get_config()["route"], "usb");
        assert_eq!(e.count("reconnect_stream"), 1);
        e.plugin.set_route_preference(&mut e.host, RoutePreference::Wifi);
        assert_eq!(e.props("card")["route-current"], 2);
        assert_eq!(connection::route_choice_label(e.shared.conn().route_pref), "Wi-Fi");
    }

    #[test]
    fn a_failed_hand_over_lets_go_of_usb_and_offers_the_button_instead() {
        let tunnels = Arc::new(HeldTunnels::default());
        let mut e = env_over(tunnels.clone());
        e.add("id-a", "Pixel");
        e.shared.conn().set_stream_route(Some(wifi()));
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "u".into(), session: 0 });
        e.shared.conn().set_hold("id-a", Some(wifi()), None);
        assert!(e.shared.prepare_route("id-a", &usb()).is_some());
        e.shared.drop_route("id-a", true);
        e.settle();
        assert_eq!(*tunnels.held.lock().unwrap(), 0);
        assert_eq!(e.shared.conn().hold("id-a"), Some(&(Some(wifi()), None)));
        assert_eq!(e.props("card")["switch-usb-shown"], true);
        e.shared.conn().watch_id = 4;
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_USB.into(), data: json!({"watch_id": 4, "phone_id": "id-a", "route": usb()}) });
        e.settle();
        assert!(!e.called("hand_over_stream")); // USB sits out, and the button does it by hand
        e.ui("card", "switch-usb", vec![]);
        assert_eq!(e.count("reconnect_stream"), 1);
        assert_eq!(e.props("card")["switch-usb-shown"], false);
    }

    #[test]
    fn a_phone_that_got_a_new_address_takes_its_controls_and_sound_along() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let address = "10.9.8.7"; // no other test streams from here
        e.shared.conn().set_hold("id-a", Some(RouteSpec::Network { address: address.into() }), None);
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: format!("https://{address}:8080/v1/video.udp"), session: 0 });
        assert!(e.host.is_scheduled(T_MOVED));
        e.plugin.follow_moved(&mut e.host);
        assert!(!e.called("hand_over_stream"));
        e.host.hands_over = true;
        crate::udp::set_moved(address, "10.9.8.70".parse().unwrap());
        e.plugin.follow_moved(&mut e.host);
        assert!(e.host.calls.iter().any(|c| c.starts_with("hand_over_stream") && c.contains("10.9.8.70") && c.ends_with(" id-a")), "{:?}", e.host.calls);
        assert!(!e.shared.conn().switch_usb_visible);
        // An address that never takes it, such as a VPN's in front of the phone, is tried ever more rarely for the rest of the stream
        (0..600).for_each(|_| e.plugin.follow_moved(&mut e.host));
        assert!((8..=20).contains(&e.count("hand_over_stream")), "{} tries in ten minutes", e.count("hand_over_stream"));
        // Over TCP the video can't have moved
        e.plugin.on_stream_stop(&mut e.host);
        assert!(!e.host.is_scheduled(T_MOVED));
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "https://10.0.0.5:8080/v1/video.h264".into(), session: 0 });
        assert!(!e.host.is_scheduled(T_MOVED));
    }

    #[test]
    fn a_lost_stream_says_reconnecting_until_frames_return() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.stream_over(wifi());
        assert_eq!(e.status(), "Streaming over Wi-Fi");
        assert!(e.host.is_scheduled(T_USB_WATCH));

        e.plugin.on_event(&mut e.host, &Event::StreamLost { source_id: String::new() });
        assert_eq!(e.status(), "Reconnecting");
        assert!(!e.host.is_scheduled(T_USB_WATCH)); // recovery picks USB up by itself

        e.plugin.on_event(&mut e.host, &Event::StreamConnected { source_id: String::new() });
        assert_eq!(e.status(), "Streaming over Wi-Fi");
    }

    #[test]
    fn another_streams_drop_leaves_the_card_alone() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.stream_over(wifi());
        e.plugin.on_event(&mut e.host, &Event::StreamLost { source_id: "id-b".into() });
        assert_eq!(e.status(), "Streaming over Wi-Fi");
    }

    #[test]
    fn recovery_moves_a_usb_stream_to_wifi_and_lets_go_of_the_forward() {
        let tunnels = Arc::new(HeldTunnels::default());
        let mut e = env_over(tunnels.clone());
        e.add("id-a", "Pixel");
        e.stream_over(usb());
        assert_eq!(*tunnels.held.lock().unwrap(), 1);
        assert_eq!(e.shared.adopt_route(None, &wifi()).as_deref(), Some("https://10.0.0.5:8080/v1/video"));
        e.settle();
        assert_eq!(*tunnels.held.lock().unwrap(), 0);
        assert_eq!(e.props("card")["using-text"], "Wi-Fi · 10.0.0.5");
        e.plugin.on_stream_stop(&mut e.host);
        assert_eq!(*tunnels.held.lock().unwrap(), 0);
    }

    #[test]
    fn computer_name_is_cleaned_and_capped() {
        let mut e = env();
        e.plugin.set_computer_name(&mut e.host, &("A".repeat(500) + "\0<b>"));
        let name = |e: &Env| e.plugin.get_config()["computer_name"].as_str().unwrap().to_string();
        assert_eq!(name(&e), "A".repeat(crate::util::MAX_NAME_CHARS));
        e.plugin.set_config(&json!({"computer_name": format!("Desk\0 <PC>{}", "x".repeat(200))})).unwrap();
        assert!(name(&e).starts_with("Desk PC"), "{}", name(&e));
        assert_eq!(name(&e).chars().count(), crate::util::MAX_NAME_CHARS);
        let kept = name(&e);
        e.plugin.set_computer_name(&mut e.host, "\0<>");
        assert_eq!(name(&e), kept); // nothing printable left keeps the old name
    }

    #[test]
    fn idle_checks_tell_whether_the_phone_is_ready() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let seen = |e: &Env| e.host.events.iter().filter_map(|ev| match ev { Event::PhoneReady { ready, .. } => Some(*ready), _ => None }).collect::<Vec<_>>();
        e.host.events.clear();
        e.resolve(ready(wifi()));
        e.resolve(Resolution::new(PhoneStatus::Unreachable));
        assert_eq!(seen(&e), [true, false]);
        e.link.answer(ready(wifi()));
        e.ask_start(); // Start's own resolve must not announce it (it would start again)
        assert_eq!(seen(&e), [true, false]);
    }

    #[test]
    fn udp_is_used_on_wifi_unless_switched_off() {
        let h264 = telescope_core::link::StreamFormat { h264: true, fixed: false };
        let mut e = env();
        e.add("id-a", "Pixel");
        e.shared.set_format(h264);
        e.stream_config(json!({"format": "h264"}));
        e.stream_over(usb());
        let adopt = |e: &Env, route: &RouteSpec| e.shared.adopt_route(Some("id-a"), route).unwrap();
        assert!(adopt(&e, &wifi()).ends_with("/v1/video.udp")); // left alone

        let sections = e.plugin.settings_sections(); // in the Settings window, not on the card
        let udp = sections.iter().find(|s| s.id == "udp").unwrap();
        assert_eq!((udp.tab.as_str(), &udp.ui.props["udp"]), ("streaming", &json!(true)));
        assert_eq!(sections.iter().find(|s| s.id == "sources").map(|s| s.tab.as_str()), Some("sources"));
        e.ui("udp", "udp-toggled", vec![json!(false)]);
        assert!(adopt(&e, &wifi()).ends_with("/v1/video.h264"));
        e.ui("udp", "udp-toggled", vec![json!(true)]);
        assert_eq!(e.plugin.get_config()["udp"], true);
        assert_eq!(adopt(&e, &wifi()), "https://10.0.0.5:8080/v1/video.udp");
        assert!(adopt(&e, &usb()).ends_with("/v1/video.h264")); // a cable: TCP
        e.shared.conn().set_hold("id-a", Some(wifi()), None);
        assert!(e.shared.prepare_route("id-a", &usb()).unwrap().ends_with("/v1/video.h264")); // handing over to the cable too
        e.shared.drop_route("id-a", false);

        e.stream_config(json!({"format": "mjpeg"}));
        e.plugin.on_event(&mut e.host, &Event::StreamTransportChanged);
        assert!(adopt(&e, &wifi()).ends_with("/v1/video")); // Heavy is never UDP
    }

    #[test]
    fn a_phone_shown_again_comes_back_in_its_own_format_after_a_drop() {
        let mut e = env();
        e.add("id-b", "Galaxy");
        e.add("id-a", "Pixel"); // added last, so it's the one picked
        e.stream_config(json!({"format": "h264"}));
        e.stream_over(wifi());
        e.shared.set_format(telescope_core::link::StreamFormat { h264: true, fixed: false }); // the other phone started last
        e.stream_config(json!({"format": "mjpeg"}));
        e.plugin.on_focus_gained(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "https://10.0.0.5:8080/v1/video".into(), session: 0 });
        assert!(e.shared.adopt_route(Some("id-a"), &wifi()).unwrap().ends_with("/v1/video"));
    }

    #[test]
    fn udp_switch_reconnects_a_running_wifi_stream() {
        let mut e = env();
        e.stream_config(json!({"format": "h264", "bitrate_mbps": 0}));
        e.shared.conn().set_stream_route(Some(wifi()));
        e.plugin.on_stream_start(&mut e.host, &StreamInfo { source_id: String::new(), url: "https://phone/v1/video.h264".into(), session: 0 });
        e.ui("udp", "udp-toggled", vec![json!(false)]);
        e.ui("udp", "udp-toggled", vec![json!(true)]);
        assert_eq!(e.count("reconnect_stream"), 1);
    }

    #[test]
    fn the_udp_switch_is_read_from_the_settings() {
        let mut e = env();
        e.stream_config(json!({"format": "h264", "bitrate_mbps": 0}));
        e.ui("udp", "udp-toggled", vec![json!(false)]);
        e.ui("udp", "udp-toggled", vec![json!(true)]);
        let mut cfg = e.plugin.get_config();
        cfg["udp"] = json!(false);
        cfg["udp_off"] = json!(true);
        e.plugin.set_config(&cfg).unwrap();
        e.settle();
        e.plugin.on_event(&mut e.host, &Event::WindowShown { shown: true });
        assert_eq!(e.props("udp")["udp"], false); // the switch on screen follows
    }

    #[test]
    fn the_udp_switch_saves_and_lives_in_the_streaming_tab() {
        let mut e = env();
        let sections = e.plugin.settings_sections();
        assert_eq!((sections[0].tab.as_str(), sections[0].ui.component.as_str()), ("streaming", "ConnectionSettings"));
        e.ui("udp", "udp-toggled", vec![json!(false)]);
        e.ui("udp", "udp-toggled", vec![json!(true)]);
        assert_eq!(e.plugin.get_config()["udp"], true);
        assert!(e.called("schedule_save"));
    }

    #[test]
    fn the_phone_shortcut_picks_the_next_phone() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        assert_eq!(e.plugin.actions()[0].id, "phone.pick");
        assert_eq!(e.plugin.run_action(&mut e.host, "phone.pick", &json!({"op": "next"})).as_deref(), Some("Phone: Pixel"));
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
        assert_eq!(e.plugin.run_action(&mut e.host, "phone.pick", &json!({"op": "set", "option": "Galaxy"})).as_deref(), Some("Phone: Galaxy"));
    }

    #[test]
    fn a_phone_that_arrives_is_offered_to_the_pick_shortcut() {
        let mut e = env();
        e.add("id-a", "Pixel");
        let listed = e.host.calls.iter().filter(|c| *c == "refresh_actions").count();
        e.add("id-b", "Galaxy");
        assert!(e.host.calls.iter().filter(|c| *c == "refresh_actions").count() > listed, "the window lists the actions again");
        assert_eq!(e.plugin.actions()[0].params[1]["choices"], json!([["id-a", "Pixel"], ["id-b", "Galaxy"]]));
    }

    #[test]
    fn moving_the_panels_to_another_running_stream_shows_it_as_picked() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        let switches = e.host.calls.iter().filter(|c| c.starts_with("switch_device")).count();
        e.plugin.on_focus_gained(&mut e.host, &StreamInfo { source_id: "id-a".into(), url: "u".into(), session: 0 });
        assert_eq!(e.shared.picked_source().as_deref(), Some("id-a"));
        // The window swapped the settings itself
        assert_eq!(e.host.calls.iter().filter(|c| c.starts_with("switch_device")).count(), switches);
    }

    #[test]
    fn phones_are_checked_over_presence_and_on_the_timer_where_udp_is_blocked() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.link.checks.lock().unwrap().clear();
        *e.link.presence_generation.lock().unwrap() = Some(1);
        e.plugin.on_timer(&mut e.host, T_POLL);
        e.settle();
        assert!(e.link.checks.lock().unwrap().is_empty());
        e.link.answer(ready(wifi()));
        e.link.presence_updates.lock().unwrap().push(telescope_core::link::PresenceUpdate::Probe { phone_id: "id-a".into() });
        e.plugin.on_posted(&mut e.host, POST_PRESENCE, &serde_json::Value::Null);
        e.settle_until(|e| e.shared.conn().resolution.as_ref().is_some_and(|r| r.status == PhoneStatus::Ready));
        assert_eq!(*e.link.checks.lock().unwrap(), ["id-a"]);
        *e.link.presence_generation.lock().unwrap() = None;
        e.plugin.on_timer(&mut e.host, T_POLL);
        e.settle();
        assert_eq!(*e.link.checks.lock().unwrap(), ["id-a", "id-a"]);
    }

    #[test]
    fn presence_only_checks_the_selected_phone_and_reports_bind_degradation() {
        let mut e = env();
        e.add("id-a", "Pixel");
        e.link.checks.lock().unwrap().clear();
        e.link.presence_updates.lock().unwrap().extend([
            telescope_core::link::PresenceUpdate::Reachable { phone_id: "id-b".into(), address: "10.0.0.6".into(), addresses: vec![] },
            telescope_core::link::PresenceUpdate::Degraded("bind failed".into()),
        ]);
        e.plugin.on_posted(&mut e.host, POST_PRESENCE, &serde_json::Value::Null);
        e.settle();
        assert!(e.link.checks.lock().unwrap().is_empty());
        let issue = e.issue("presence").unwrap();
        assert_eq!((issue.title.as_str(), issue.details.as_str()), ("Phones may take longer to show up", ""), "the raw reason is for the log");
        e.link.presence_updates.lock().unwrap().push(telescope_core::link::PresenceUpdate::Restored);
        e.plugin.on_posted(&mut e.host, POST_PRESENCE, &serde_json::Value::Null);
        assert!(e.issue("presence").is_none());
    }

    #[test]
    fn the_status_poll_keeps_itself_going() {
        let mut e = env();
        assert!(e.host.is_scheduled(T_POLL));
        e.host.scheduled.clear();
        e.plugin.on_event(&mut e.host, &Event::TimerFired { owner: NAME.into(), token: T_POLL.into() });
        assert!(e.host.is_scheduled(T_POLL));
    }

    fn usb_state(e: &mut Env, states: Value) {
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_USB_STATE.into(), data: states });
    }

    fn offer(e: &Env) -> Arc<FakeOffer> {
        e.link.offer.lock().unwrap().clone().unwrap()
    }

    fn offered(e: &Env) -> Vec<String> {
        e.wait_for_work();
        offer(e).offered.lock().unwrap().clone()
    }

    #[test]
    fn closing_stops_the_pairing_server() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        let held = offer(&e);
        e.ui("card", "add-closed", vec![]);
        // Revoked while something else still holds the offer, as a stalled USB broadcast would
        assert!(held.revoked.load(std::sync::atomic::Ordering::SeqCst));
        assert!(!e.host.is_scheduled(T_PAIR_POLL) && !e.host.is_scheduled(T_PAIR_USB));
    }

    #[test]
    fn pairing_revokes_the_offer() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        let held = offer(&e);
        *held.paired.lock().unwrap() = Some(phone("id-a", "Pixel"));
        e.plugin.on_event(&mut e.host, &Event::TimerFired { owner: NAME.into(), token: T_PAIR_POLL.into() });
        assert!(held.revoked.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn with_several_phones_plugged_in_only_the_picked_one_pairs() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        let two = json!([{"serial": "s1", "state": "device", "model": "Pixel 8"}, {"serial": "s2", "state": "device", "model": "Galaxy"}]);
        usb_state(&mut e, two.clone());
        assert!(offered(&e).is_empty()); // a phone left plugged in never pairs by itself
        e.ui("card", "pick", vec![json!("s2")]);
        assert_eq!(offered(&e), vec!["s2".to_string()]);
        assert_eq!(e.props("card")["picks"][1]["enabled"], false);
    }

    #[test]
    fn a_picked_phone_gets_the_pairing_offer_over_usb() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        usb_state(&mut e, json!([{"serial": "s1", "state": "device", "model": "Pixel 8"}]));
        e.ui("card", "pick", vec![json!("s1")]);
        // Sent again only after a few seconds: the next poll doesn't repeat it straight away
        usb_state(&mut e, json!([{"serial": "s1", "state": "device", "model": "Pixel 8"}]));
        assert_eq!(offered(&e), vec!["s1".to_string()]);
    }

    #[test]
    fn a_picked_phone_that_never_pairs_ends_with_what_to_do() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        let pixel = json!([{"serial": "s1", "state": "device", "model": "Pixel 8"}]);
        usb_state(&mut e, pixel.clone());
        e.ui("card", "pick", vec![json!("s1")]);
        assert_eq!(offered(&e), vec!["s1".to_string()]);
        let long_ago = Instant::now() - Duration::from_secs_f64(USB_PAIR_WAIT_S + 1.0);
        e.plugin.add.as_mut().unwrap().chosen_at = long_ago;
        usb_state(&mut e, pixel.clone());
        assert_eq!(e.props("card")["usb-text"], "Pixel 8 didn't pair. Open Telescope on it, keep it on screen and click Pair again.");
        assert_eq!((e.props("card")["usb-kind"].clone(), e.props("card")["picks"][0]["enabled"].clone()), (json!("status_warn"), json!(true)));
        usb_state(&mut e, pixel.clone());
        assert_eq!(e.props("card")["usb-kind"], "status_warn", "it stays said until the next pick");
        // Nothing got through adb at all: another adb took over, or the phone left adb's hands
        e.ui("card", "pick", vec![json!("s1")]);
        assert_eq!(e.props("card")["usb-text"], "Pairing Pixel 8. Keep the app open.");
        let add = e.plugin.add.as_mut().unwrap();
        add.reached.store(false, std::sync::atomic::Ordering::SeqCst);
        add.chosen_at = long_ago;
        usb_state(&mut e, pixel);
        assert_eq!(e.props("card")["usb-text"], "Couldn't reach Pixel 8 through adb. Unplug it, plug it back in and click Pair again.");
    }

    #[test]
    fn unplugging_the_picked_phone_forgets_the_pick() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        usb_state(&mut e, json!([{"serial": "s1", "state": "device", "model": "Pixel 8"}]));
        e.ui("card", "pick", vec![json!("s1")]);
        usb_state(&mut e, json!([]));
        assert_eq!(e.props("card")["usb-text"], "Or plug the phone in over USB. This needs USB debugging.");
        assert_eq!(e.props("card")["usb-link-text"], "How to turn on USB debugging");
        e.ui("card", "usb-link-clicked", vec![]);
        assert!(e.host.calls.iter().any(|c| c == &format!("open_url {}", site_page(USB_DEBUGGING_PAGE))), "{:?}", e.host.calls);
        e.ui("card", "add-link", vec![]);
        assert!(e.host.calls.iter().any(|c| c == &format!("open_url {}", site_page(PAIRING_FAILS_PAGE))), "the pairing step's help");
        usb_state(&mut e, json!([{"serial": "s1", "state": "device", "model": "Pixel 8"}]));
        assert_eq!(e.props("card")["usb-text"], "Pick a phone to pair over USB.");
    }

    #[test]
    fn a_scanned_phone_pairs_while_another_is_plugged_in() {
        let mut e = env();
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        usb_state(&mut e, json!([{"serial": "s1", "state": "device", "model": "Galaxy"}]));
        *offer(&e).paired.lock().unwrap() = Some(phone("id-a", "Pixel"));
        e.plugin.on_event(&mut e.host, &Event::TimerFired { owner: NAME.into(), token: T_PAIR_POLL.into() });
        e.settle();
        assert_eq!(e.props("card")["result-text"], "Paired with Pixel");
        assert!(offered(&e).is_empty());
    }

    #[test]
    fn without_a_network_it_steers_to_usb() {
        let mut e = env();
        *e.link.offline.lock().unwrap() = true;
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        assert_eq!(e.props("card")["wifi-text"], "This computer isn't on a network right now. Pair over USB.");
        assert_eq!(e.props("card")["qr-size"], 0);
    }

    #[test]
    fn the_code_comes_up_once_the_network_is_back() {
        let mut e = env();
        *e.link.offline.lock().unwrap() = true;
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        let poll = |e: &mut Env| e.plugin.on_event(&mut e.host, &Event::TimerFired { owner: NAME.into(), token: T_PAIR_POLL.into() });
        poll(&mut e);
        assert_eq!(e.props("card")["qr-size"], 0, "still the same addresses");
        *e.link.offline.lock().unwrap() = false;
        e.plugin.add.as_mut().unwrap().addresses = vec!["none of today's".into()];
        poll(&mut e);
        assert!(e.props("card")["qr-size"].as_u64().unwrap() > 0);
        assert_eq!(e.props("card")["wifi-text"], "Scan this in the phone app");
        assert!(e.host.is_scheduled(T_PAIR_POLL) && e.host.is_scheduled(T_PAIR_USB));
    }

    #[test]
    fn without_adb_usb_says_so() {
        let mut e = env();
        *e.link.adb.lock().unwrap() = false;
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        let text = e.props("card")["usb-text"].as_str().unwrap().to_string();
        assert!(text.starts_with("adb is required for USB"), "{text}");
        assert!(!e.host.is_scheduled(T_PAIR_USB));
    }

    #[test]
    fn a_failed_adb_download_says_why_and_offers_another_go() {
        let mut e = env();
        *e.link.adb.lock().unwrap() = false;
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_ADB.into(),
                                                         data: json!({"ok": false, "detail": "Couldn't reach Google."}) });
        assert_eq!(e.props("card")["usb-text"], "Couldn't reach Google.");
        assert_eq!(e.props("card")["usb-kind"], "status_err");
        assert_eq!(e.props("card")["usb-action"], "Try again");
        assert_eq!(e.props("card")["usb-pick-action"], "Pick an adb you already have");
        assert!(!e.host.is_scheduled(T_PAIR_USB));

        // An adb.exe the person has already, which doesn't work out here
        e.ui("card", "usb-pick-clicked", vec![]);
        assert!(e.called(&format!("pick_file Open Pick {} or the platform-tools zip", adb_download::Target::here().exe)));
        let request = e.plugin.adb_asked.unwrap();
        e.plugin.on_event(&mut e.host, &Event::RequestDone { request, ok: true, message: String::new(), data: json!({"path": "/nonexistent/adb.exe"}) });
        assert!(e.host.calls.iter().any(|c| c.contains("Copying adb…")));
        assert_eq!(e.props("card")["usb-action"], "");
        e.settle_until(|e| e.props("card")["usb-kind"] == "status_err");
        assert!(!e.host.is_scheduled(T_PAIR_USB));
    }

    #[test]
    fn links_become_plain_text_and_button_labels() {
        let text = "adb is required for USB and Telescope can <a href=\"{link}\">get it from Google</a>. Wi-Fi works without it.";
        assert_eq!(without_links(text), "adb is required for USB and Telescope can get it from Google. Wi-Fi works without it.");
        assert_eq!(link_label(text, "{link}").as_deref(), Some("get it from Google"));
        assert_eq!(link_label(text, "{pick}"), None);
    }

    fn held_downloader() -> (adb_download::AdbDownloader, std::sync::mpsc::Sender<()>) {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let rx = Mutex::new(rx);
        let downloader = adb_download::AdbDownloader::new(Arc::new(move |_say| {
            rx.lock().unwrap().recv_timeout(Duration::from_secs(5)).ok();
            Ok("37.0.1".into())
        }));
        (downloader, tx)
    }

    #[test]
    fn on_windows_without_adb_it_offers_to_get_it_and_then_pairs_over_usb() {
        let link = FakeLink::new();
        *link.adb.lock().unwrap() = false;
        let shared = Shared::new(Arc::new(NoTunnels));
        let (downloader, release) = held_downloader();
        let mut e = Env { plugin: ConnectionPlugin::new(link.clone(), shared.clone()).with_downloader(downloader), host: FakeHost::new(), link, shared };
        e.plugin.setup(&mut e.host);
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        e.ui("card", "usb-action-clicked", vec![]);
        assert_eq!(e.props("card")["usb-action"], "Agree and download");
        let props = e.props("card");
        assert!(props["usb-text"].as_str().unwrap().ends_with("their Android SDK License applies."), "{}", props["usb-text"]);
        assert_eq!((props["usb-link-text"].as_str(), props["usb-link-tail"].as_str(), props["usb-after"].as_str()), (Some("Read it here"), Some(""), Some("Wi-Fi works without adb.")));
        assert!(!format!("{props:?}").contains("<a") && !format!("{props:?}").contains("<br"));
        e.ui("card", "usb-link-clicked", vec![]);
        assert!(e.host.calls.iter().any(|c| c == &format!("open_url {}", adb_download::LICENSE_URL)));
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "card".into(), callback: "usb-action-clicked".into(), args: vec![] });
        assert_eq!(e.props("card")["usb-text"], "Getting adb from Google…");
        assert_eq!((e.props("card")["usb-link-text"].as_str(), e.props("card")["usb-after"].as_str()), (Some(""), Some("")), "the link goes with the question");
        *e.link.adb.lock().unwrap() = true;
        release.send(()).unwrap();
        e.settle_until(|e| e.host.is_scheduled(T_PAIR_USB));
        assert_eq!(e.props("card")["usb-text"], "Or plug the phone in over USB. This needs USB debugging.");
    }

    #[test]
    fn asking_while_a_download_runs_doesn_t_ask_or_start_another() {
        let link = FakeLink::new();
        *link.adb.lock().unwrap() = false;
        let shared = Shared::new(Arc::new(NoTunnels));
        let calls = Arc::new(Mutex::new(0));
        let (release, held) = std::sync::mpsc::channel::<()>();
        let held = Mutex::new(held);
        let counted = calls.clone();
        let downloader = adb_download::AdbDownloader::new(Arc::new(move |_say| {
            *counted.lock().unwrap() += 1;
            held.lock().unwrap().recv_timeout(Duration::from_secs(5)).ok();
            Ok("37.0.1".into())
        }));
        let mut e = Env { plugin: ConnectionPlugin::new(link.clone(), shared.clone()).with_downloader(downloader), host: FakeHost::new(), link, shared };
        e.plugin.setup(&mut e.host);
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        e.ui("card", "usb-action-clicked", vec![]);
        assert_eq!(e.props("card")["usb-action"], "Agree and download", "it asks first");
        assert!(!e.plugin.downloader.running() && *calls.lock().unwrap() == 0, "nothing starts before the answer");
        e.ui("card", "usb-action-clicked", vec![]);
        assert!(e.plugin.downloader.running());
        // Asking again while it runs: no question and no second download
        e.ui("card", "usb-action-clicked", vec![]);
        assert_eq!(e.props("card")["usb-action"], "");
        assert_eq!(e.props("card")["usb-text"], "Getting adb from Google…");
        *e.link.adb.lock().unwrap() = true;
        release.send(()).unwrap();
        e.settle_until(|e| !e.plugin.downloader.running());
        assert_eq!(*calls.lock().unwrap(), 1);
    }

    #[test]
    fn reopened_mid_download_it_says_so_instead_of_offering_it_again() {
        let link = FakeLink::new();
        *link.adb.lock().unwrap() = false;
        let shared = Shared::new(Arc::new(NoTunnels));
        let (downloader, release) = held_downloader();
        let mut e = Env { plugin: ConnectionPlugin::new(link.clone(), shared.clone()).with_downloader(downloader), host: FakeHost::new(), link, shared };
        e.plugin.setup(&mut e.host);
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        e.ui("card", "usb-action-clicked", vec![]);
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "card".into(), callback: "usb-action-clicked".into(), args: vec![] });
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "card".into(), callback: "add-closed".into(), args: vec![] });
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "card".into(), callback: "add-kind-picked".into(), args: vec![json!("phone")] });
        assert_eq!(e.props("card")["usb-text"], "Getting adb from Google…");
        assert_eq!(e.props("card")["usb-action"], "");
        release.send(()).unwrap();
    }

    #[test]
    fn an_adb_download_that_ends_after_closing_doesn_t_poll_usb() {
        let link = FakeLink::new();
        *link.adb.lock().unwrap() = false;
        let shared = Shared::new(Arc::new(NoTunnels));
        let (downloader, release) = held_downloader();
        let mut e = Env { plugin: ConnectionPlugin::new(link.clone(), shared.clone()).with_downloader(downloader), host: FakeHost::new(), link, shared };
        e.plugin.setup(&mut e.host);
        e.ui("card", "add-kind-picked", vec![json!("phone")]);
        e.ui("card", "usb-action-clicked", vec![]);
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "card".into(), callback: "usb-action-clicked".into(), args: vec![] });
        e.plugin.on_ui(&mut e.host, &UiEvent { ui: "card".into(), callback: "add-closed".into(), args: vec![] });
        *e.link.adb.lock().unwrap() = true;
        release.send(()).unwrap();
        e.settle_until(|e| !e.plugin.downloader.running());
        e.settle();
        assert!(!e.host.is_scheduled(T_PAIR_USB));
    }

    #[test]
    fn qr_widget_builds_matrix_and_renders() {
        let (cells, size) = qr("{\"v\":4,\"nonce\":\"abc\"}");
        assert!(size >= 21 && !cells.is_empty() && cells.iter().all(|&i| i < size * size));
        // The finder pattern's corner is dark
        assert!(cells.contains(&0));
    }

    /// Counts forwards and says which thread opened them.
    #[derive(Default)]
    struct WatchedTunnels {
        seen: Mutex<Vec<String>>,
        test_thread: Option<std::thread::ThreadId>,
    }

    impl Tunnels for WatchedTunnels {
        fn acquire(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
            let on_ui = Some(std::thread::current().id()) == self.test_thread;
            self.seen.lock().unwrap().push(format!("acquire on_ui={on_ui}"));
            Some(41000)
        }
        fn release(&self, _serial: &str, _remote_port: u16) {
            self.seen.lock().unwrap().push("release".into());
        }
    }

    #[test]
    fn plugging_in_while_streaming_opens_the_usb_forward_off_the_ui_thread() {
        let tunnels = Arc::new(WatchedTunnels { test_thread: Some(std::thread::current().id()), ..Default::default() });
        let link = FakeLink::new();
        let shared = Shared::new(tunnels.clone());
        let mut plugin = ConnectionPlugin::new(link.clone(), shared.clone());
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        let mut e = Env { plugin, host, link, shared };
        e.add("id-a", "Pixel");
        let watch_id = {
            let mut c = e.shared.conn();
            c.streaming = true;
            c.usb_watch_active = true;
            c.watch_usb().unwrap().0
        };
        let data = json!({"watch_id": watch_id, "phone_id": "id-a", "route": usb()});
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_USB.into(), data });
        assert!(!e.called("hand_over_stream"), "waits for the forward first");
        e.settle();
        assert!(e.called("hand_over_stream"));
        assert_eq!(*tunnels.seen.lock().unwrap(), ["acquire on_ui=false", "release"]);
        // FakeHost refuses the hand-over, so the button shows to try by hand
        assert!(e.shared.conn().switch_usb_visible);
    }

    #[test]
    fn a_usb_hand_over_found_for_one_phone_never_moves_the_phone_selected_since() {
        let tunnels = Arc::new(WatchedTunnels::default());
        let link = FakeLink::new();
        let shared = Shared::new(tunnels.clone());
        let mut plugin = ConnectionPlugin::new(link.clone(), shared.clone());
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        let mut e = Env { plugin, host, link, shared };
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        let watch_id = {
            let mut c = e.shared.conn();
            c.selected_id = Some("id-a".into());
            c.streaming = true;
            c.usb_watch_active = true;
            c.watch_usb().unwrap().0
        };
        let data = json!({"watch_id": watch_id, "phone_id": "id-a", "route": usb()});
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_USB.into(), data });
        // The forward is still opening when the other phone comes to the front
        e.shared.conn().selected_id = Some("id-b".into());
        e.settle();
        assert!(!e.called("hand_over_stream"), "{:?}", e.host.calls);
        assert_eq!(*tunnels.seen.lock().unwrap(), ["acquire on_ui=false", "release"]);
    }

    #[test]
    fn a_usb_forward_that_opens_after_wifi_only_was_chosen_moves_nothing() {
        let tunnels = Arc::new(WatchedTunnels::default());
        let link = FakeLink::new();
        let shared = Shared::new(tunnels.clone());
        let mut plugin = ConnectionPlugin::new(link.clone(), shared.clone());
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        let mut e = Env { plugin, host, link, shared };
        e.add("id-a", "Pixel");
        let watch_id = {
            let mut c = e.shared.conn();
            c.selected_id = Some("id-a".into());
            c.streaming = true;
            c.usb_watch_active = true;
            c.watch_usb().unwrap().0
        };
        let data = json!({"watch_id": watch_id, "phone_id": "id-a", "route": usb()});
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_USB.into(), data });
        // The forward is still opening when the stream is reconnected under Wi-Fi only
        {
            let mut c = e.shared.conn();
            c.use_route_preference(RoutePreference::Wifi, 1.0);
            c.on_stream_start("url");
        }
        e.settle();
        assert!(!e.called("hand_over_stream"), "{:?}", e.host.calls);
        assert!(!e.shared.conn().switch_usb_visible);
        assert_eq!(*tunnels.seen.lock().unwrap(), ["acquire on_ui=false", "release"]);
    }

    #[test]
    fn a_usb_hand_over_names_the_phone_it_was_found_for() {
        let tunnels = Arc::new(WatchedTunnels::default());
        let link = FakeLink::new();
        let shared = Shared::new(tunnels.clone());
        let mut plugin = ConnectionPlugin::new(link.clone(), shared.clone());
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        let mut e = Env { plugin, host, link, shared };
        e.add("id-a", "Pixel");
        e.add("id-b", "Galaxy");
        let watch_id = {
            let mut c = e.shared.conn();
            c.selected_id = Some("id-b".into());
            c.streaming = true;
            c.usb_watch_active = true;
            c.watch_usb().unwrap().0
        };
        let data = json!({"watch_id": watch_id, "phone_id": "id-b", "route": usb()});
        e.plugin.on_event(&mut e.host, &Event::Posted { owner: NAME.into(), token: P_USB.into(), data });
        e.settle();
        assert!(e.host.calls.iter().any(|c| c.starts_with("hand_over_stream") && c.ends_with(" id-b")), "{:?}", e.host.calls);
    }

    #[test]
    fn a_link_leaves_its_brackets_only_when_both_are_there() {
        let parts = |before: &str, link: &str, tail: &str| out_of_brackets((before.into(), link.into(), tail.into(), String::new()));
        assert_eq!(parts("The License applies (", "read it here", ")."), ("The License applies.".into(), "Read it here".into(), String::new(), String::new()));
        assert_eq!(parts("适用许可(", "在此阅读", ")。"), ("适用许可。".into(), "在此阅读".into(), String::new(), String::new()));
        assert_eq!(parts("The License applies, ", "read it here", "."), ("The License applies, ".into(), "read it here".into(), ".".into(), String::new()));
    }
}
