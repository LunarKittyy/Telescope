//! Add a source's cable step, and the cable looking after itself, through a stand-in link.

use super::*;
use crate::connection::Tunnels;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::Mutex;
use telescope_core::link::{CableAccess, CableRefused, PhoneSession, RoutePrefs, Unreachable};
use telescope_core::output::{SetupStatus, Slot, VideoOutput};
use telescope_core::testing::FakeHost;
use telescope_core::PixelFormat;

const CERT: &str = "abababababababababababababababababababababababababababababababab";

struct NoTunnels;

impl Tunnels for NoTunnels {
    fn acquire(&self, _: &str, _: u16) -> Option<u16> {
        None
    }
    fn release(&self, _: &str, _: u16) {}
}

/// What the phone's person answers, in order; Pending once there's nothing left.
#[derive(Default)]
struct Request {
    answers: Mutex<Vec<PairAnswer>>,
    confirmed: AtomicBool,
    cancelled: AtomicBool,
}

impl NetworkPairing for Request {
    fn code(&self) -> String {
        "123456".into()
    }
    fn confirm(&self) -> bool {
        self.confirmed.store(true, SeqCst);
        true
    }
    fn wait(&self) -> PairAnswer {
        std::thread::sleep(Duration::from_millis(5));
        // Accept is only worth something once Codes match was clicked
        let mut answers = self.answers.lock().unwrap();
        if matches!(answers.last(), Some(PairAnswer::Accepted { .. })) && !self.confirmed.load(SeqCst) { PairAnswer::Pending }
        else { answers.pop().unwrap_or(PairAnswer::Pending) }
    }
    fn cancel(&self) {
        self.cancelled.store(true, SeqCst);
    }
}

struct CableLink {
    access: Mutex<Option<CableAccess>>,
    phones: Mutex<Vec<CablePhone>>,
    refuse: Mutex<Option<CableRefused>>,
    /// Waits here until this is let go, as a phone that's showing its question does.
    asking: AtomicBool,
    hello: Mutex<Option<UsbHello>>,
    status: Mutex<PhoneStatus>,
    request: Arc<Request>,
    refuse_pair: Mutex<Option<PairRefused>>,
    learned: Mutex<Vec<(String, String)>>,
    remembered: Mutex<Vec<String>>,
    linked: Mutex<Vec<String>>,
    unlinked: Mutex<Vec<String>>,
    offers: AtomicU32,
    none: AtomicBool,
}

fn hello() -> UsbHello {
    UsbHello { phone_id: "px".into(), name: "Pixel 8".into(), pairable: true, cert_sha256: CERT.into(), outdated: false, accessory: true, pairs_over_cable: true,
               protocol: crate::session_client::SESSION_PROTOCOL }
}

fn saved(cert: &str) -> PairedPhone {
    PairedPhone { id: "px".into(), name: "Pixel 8".into(), token: "tok".into(), ips: Vec::new(), active_ip: None, cert_sha256: cert.into() }
}

impl Link for CableLink {
    fn new_identity(&self) -> (String, String) {
        ("computer-id".into(), "Desk".into())
    }
    fn resolve(&self, _: &PairedPhone, _: RoutePrefs) -> Result<Box<dyn PhoneSession>, Unreachable> {
        Err(Unreachable::NoAnswer)
    }
    fn pair(&self, _: &str, _: &str) -> Result<Arc<dyn PairingOffer>, String> {
        Err("not here".into())
    }
    fn check(&self, _: &PairedPhone, _: RoutePreference) -> Resolution {
        Resolution::new(*self.status.lock().unwrap())
    }
    fn has_cable_link(&self) -> bool {
        !self.none.load(SeqCst)
    }
    fn cable_access(&self) -> Option<CableAccess> {
        *self.access.lock().unwrap()
    }
    fn cable_phones(&self) -> Vec<CablePhone> {
        self.phones.lock().unwrap().clone()
    }
    fn remember_cables(&self, serials: Vec<String>) {
        *self.remembered.lock().unwrap() = serials;
    }
    fn learned_cables(&self) -> Vec<(String, String)> {
        std::mem::take(&mut *self.learned.lock().unwrap())
    }
    fn offer_cables(&self) {
        self.offers.fetch_add(1, SeqCst);
    }
    fn link_cable(&self, serial: &str, _pairing: bool, give_up: Arc<AtomicBool>) -> Result<(), CableRefused> {
        self.linked.lock().unwrap().push(serial.into());
        while self.asking.load(SeqCst) {
            if give_up.load(SeqCst) {
                return Err(CableRefused::GivenUp);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        self.refuse.lock().unwrap().map_or(Ok(()), Err)
    }
    fn unlink_cable(&self, serial: &str) {
        self.unlinked.lock().unwrap().push(serial.into());
    }
    fn usb_hello(&self, _: &str) -> Option<UsbHello> {
        self.hello.lock().unwrap().clone()
    }
    fn ask_over_cable(&self, _: &str, _: &UsbHello, _: &str, _: &str) -> Result<Arc<dyn NetworkPairing>, PairRefused> {
        self.refuse_pair.lock().unwrap().clone().map_or_else(|| Ok(self.request.clone() as Arc<dyn NetworkPairing>), Err)
    }
}

/// Setting up the rule, which opens the cable when it works.
struct Rule {
    link: Arc<CableLink>,
    result: Mutex<SetupResult>,
    asked: Mutex<Vec<SetupAction>>,
}

impl Outputs for Rule {
    fn slots(&self) -> Vec<Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        Vec::new()
    }
    fn open(&self, _: u32, _: u32, _: u32, _: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no camera".into())
    }
    fn setup_status(&self) -> SetupStatus {
        SetupStatus::default()
    }
    fn set_up(&self, action: SetupAction, _: &dyn Fn(&str)) -> SetupResult {
        self.asked.lock().unwrap().push(action);
        let result = self.result.lock().unwrap().clone();
        if result.ok {
            *self.link.access.lock().unwrap() = Some(CableAccess::Allowed);
        }
        result
    }
}

struct Rig {
    plugin: ConnectionPlugin,
    host: FakeHost,
    link: Arc<CableLink>,
    rule: Arc<Rule>,
    shared: Arc<Shared>,
}

impl Rig {
    fn new(access: CableAccess) -> Rig {
        let link = Arc::new(CableLink {
            access: Mutex::new(Some(access)), phones: Mutex::new(vec![CablePhone { serial: "S1".into(), name: "Google Pixel 8".into() }]),
            refuse: Mutex::default(), asking: AtomicBool::new(false), hello: Mutex::new(Some(hello())), status: Mutex::new(PhoneStatus::Unreachable),
            request: Arc::default(), refuse_pair: Mutex::default(), learned: Mutex::default(), remembered: Mutex::default(), linked: Mutex::default(),
            unlinked: Mutex::default(), offers: AtomicU32::new(0), none: AtomicBool::new(false),
        });
        let rule = Arc::new(Rule { link: link.clone(), result: Mutex::new(SetupResult { ok: true, message: "ok".into(), command: None }), asked: Mutex::default() });
        let shared = Shared::new(Arc::new(NoTunnels));
        let plugin = ConnectionPlugin::new(link.clone(), shared.clone()).with_outputs(rule.clone());
        let mut r = Rig { plugin, host: FakeHost::new(), link, rule, shared };
        r.plugin.setup(&mut r.host);
        r
    }

    fn open(access: CableAccess) -> Rig {
        let mut r = Rig::new(access);
        r.ui("add-source", "");
        r.ui("add-kind-picked", cable_pair::KIND);
        r
    }

    fn ui(&mut self, callback: &str, arg: &str) {
        let args = if arg.is_empty() { vec![] } else { vec![json!(arg)] };
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "sources".into(), callback: callback.into(), args });
    }

    fn tick(&mut self, token: &str) {
        self.plugin.on_timer(&mut self.host, token);
    }

    fn pump(&mut self) {
        for (token, data) in self.host.take_posted() {
            self.plugin.on_event(&mut self.host, &Event::Posted { owner: NAME.into(), token, data });
        }
    }

    /// Hands the plugin what its threads post until this holds.
    fn until(&mut self, what: &str, done: impl Fn(&Rig) -> bool) {
        for _ in 0..2000 {
            self.pump();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("never happened: {what}\n{:#?}", self.view());
    }

    fn view(&self) -> cable_pair::View {
        self.plugin.cable.as_ref().map(|c| c.view(self.plugin.now())).unwrap_or_default()
    }

    fn props(&self) -> Value {
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props sources "))
            .filter_map(|c| serde_json::from_str::<Value>(c).ok()).find_map(|v| v.get("add").cloned()).unwrap()
    }

    fn pick(&mut self) {
        self.until("the list", |r| !r.view().rows.is_empty());
        self.ui("pick", "S1");
    }

    fn says(&mut self, part: &str) {
        self.until(part, |r| r.view().status.contains(part));
    }
}

#[test]
fn a_new_phone_pairs_with_nothing_but_the_cable() {
    let mut r = Rig::open(CableAccess::Allowed);
    r.link.asking.store(true, SeqCst);
    r.pick();
    r.says("Unlock Google Pixel 8");
    assert_eq!(r.props()["kind"], "phone-usb");
    r.link.asking.store(false, SeqCst);
    r.until("the code", |r| r.view().code == "123 456");
    assert!(r.view().confirm && r.shared.phones().is_empty());
    r.link.request.answers.lock().unwrap().push(PairAnswer::Accepted { phone: saved(CERT) });
    r.ui("add-confirm", "");
    r.until("paired", |r| r.view().done == "Paired with Pixel 8");
    assert_eq!(r.shared.phones()[0].id, "px");
    assert_eq!(r.shared.conn().usb_serials["px"], "S1", "from now on it's asked by itself");
    assert_eq!(*r.link.remembered.lock().unwrap(), ["S1"]);
    r.ui("add-closed", "");
    std::thread::sleep(Duration::from_millis(50));
    assert!(r.link.unlinked.lock().unwrap().is_empty(), "the link stays");
}

#[test]
fn a_phone_that_accepted_as_the_step_closed_is_kept() {
    let mut r = Rig::open(CableAccess::Allowed);
    r.pick();
    r.until("the code", |r| r.view().code == "123 456");
    r.link.request.answers.lock().unwrap().push(PairAnswer::Accepted { phone: saved(CERT) });
    r.ui("add-confirm", "");
    // The answer is on its way to the window as the step closes
    std::thread::sleep(Duration::from_millis(100));
    r.ui("add-closed", "");
    r.until("the phone in the list", |r| r.shared.phones().iter().any(|p| p.id == "px"));
    assert_eq!(r.shared.conn().usb_serials["px"], "S1");
}

#[test]
fn a_phone_that_is_saved_connects_without_pairing_again() {
    let mut r = Rig::new(CableAccess::Allowed);
    r.plugin.phone_paired(&mut r.host, saved(CERT));
    r.shared.conn().route_pref = RoutePreference::Wifi;
    *r.link.status.lock().unwrap() = PhoneStatus::Ready;
    r.ui("add-kind-picked", cable_pair::KIND);
    r.pick();
    r.until("connected", |r| r.view().done == "Pixel 8 is connected over the cable");
    let c = r.shared.conn();
    assert_eq!((c.phones.len(), c.usb_serials["px"].as_str(), c.route_pref), (1, "S1", RoutePreference::Auto), "Wi-Fi only would keep the cable unused");
}

#[test]
fn a_saved_phone_with_another_certificate_is_never_replaced() {
    let mut r = Rig::new(CableAccess::Allowed);
    r.plugin.phone_paired(&mut r.host, saved(&"cd".repeat(32)));
    r.ui("add-kind-picked", cable_pair::KIND);
    r.pick();
    r.says("has changed since you paired it");
    assert_eq!(r.shared.phones()[0].cert_sha256, "cd".repeat(32));
    assert!(r.shared.conn().usb_serials.is_empty());
}

#[test]
fn a_computer_without_the_rule_gets_one_more_step_first() {
    let mut r = Rig::open(CableAccess::NoRule);
    let set_up = |r: &Rig| r.view().title == "Just one more step" && r.view().set_up;
    r.until("the step", set_up);
    assert_eq!((r.props()["usb-action"].as_str(), r.props()["step-plugged"].as_array().map(Vec::len)), (Some("Set up"), Some(0)));
    // Said no at the password question
    *r.rule.result.lock().unwrap() = SetupResult { ok: false, message: SETUP_CANCELLED.into(), command: None };
    r.ui("usb-action-clicked", "");
    assert!(!r.view().set_up, "once at a time");
    r.until("the step again", set_up);
    assert_eq!((r.view().kind, r.view().hint.as_str()), ("", ""));
    // No way to ask for it
    *r.rule.result.lock().unwrap() = SetupResult { ok: false, message: "No password prompt here.".into(), command: Some("sudo tee".into()) };
    r.ui("usb-action-clicked", "");
    r.until("why", |r| r.view().hint == "No password prompt here.");
    assert_eq!((r.view().command.as_str(), r.view().set_up, r.props()["step-command"].as_str()), ("sudo tee", true, Some("sudo tee")));
    *r.rule.result.lock().unwrap() = SetupResult { ok: true, message: "ok".into(), command: None };
    r.ui("usb-action-clicked", "");
    r.until("the list, by itself", |r| r.view().title == "Telescope app over USB" && r.view().rows.len() == 1);
    assert!(r.rule.asked.lock().unwrap().iter().all(|a| *a == SetupAction::UsbRule { on: true }));
    assert!(r.link.linked.lock().unwrap().is_empty(), "nothing is switched before somebody picks it");
}

#[test]
fn the_step_never_shows_where_the_rule_is_there() {
    let mut r = Rig::open(CableAccess::Allowed);
    assert_ne!(r.view().title, "Just one more step");
    r.says("Pick your phone");
    let mut r = Rig::open(CableAccess::SeatOnly);
    r.says("Only the person signed in at this computer");
    assert!(!r.view().set_up);
    *r.link.access.lock().unwrap() = Some(CableAccess::Allowed);
    r.ui("add-retry", "");
    r.says("Pick your phone");
}

#[test]
fn no_phone_on_the_cable_says_what_to_try_until_one_shows_up() {
    let mut r = Rig::new(CableAccess::Allowed);
    let phones = std::mem::take(&mut *r.link.phones.lock().unwrap());
    r.ui("add-kind-picked", cable_pair::KIND);
    r.says("Plug your phone in");
    assert!(r.view().hint.contains("only charge") && r.view().hint.contains("File transfer"));
    *r.link.phones.lock().unwrap() = phones;
    // The timer repeats: a look that's still running skips one
    for _ in 0..200 {
        r.tick(T_CABLE);
        r.pump();
        if !r.view().rows.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    r.says("Pick your phone");
}

#[test]
fn every_way_it_can_fail_says_what_to_do() {
    for (why, says, retry) in [
        (CableRefused::NoAnswer, "installed and up to date", true), (CableRefused::Closed, "pick File transfer", true), (CableRefused::Busy, "Stop the stream", true),
        (CableRefused::Unplugged, "was unplugged", true), (CableRefused::Unsupported, "over Wi-Fi", false), (CableRefused::Failed, "plug it back in", true),
        (CableRefused::NoRule, "plug it back in", true), (CableRefused::Debugging, "pick Telescope app", false),
    ] {
        let mut r = Rig::open(CableAccess::Allowed);
        *r.link.refuse.lock().unwrap() = Some(why);
        r.pick();
        r.says(says);
        assert_eq!((r.view().retry, r.view().kind == "warn" || r.view().kind == "err"), (retry, true), "{why:?}");
        // And again, with whatever it was out of the way
        if retry {
            *r.link.refuse.lock().unwrap() = None;
            r.ui("add-retry", "");
            r.until("the code", |r| !r.view().code.is_empty());
        }
    }
}

#[test]
fn an_app_that_is_too_old_or_too_new_says_which_to_update() {
    let protocol = crate::session_client::SESSION_PROTOCOL;
    for (answer, says) in [
        (UsbHello { pairs_over_cable: false, ..hello() }, "too old for this"),
        (UsbHello { protocol: protocol - 1, ..hello() }, "too old for this"),
        (UsbHello { protocol: protocol + 1, ..hello() }, "Update Telescope on this computer"),
    ] {
        let mut r = Rig::open(CableAccess::Allowed);
        *r.link.hello.lock().unwrap() = Some(answer);
        r.pick();
        r.says(says);
        assert!(!r.link.request.confirmed.load(SeqCst) && r.view().code.is_empty());
    }
    let mut r = Rig::open(CableAccess::Allowed);
    *r.link.hello.lock().unwrap() = None;
    r.pick();
    r.says("doesn't answer");
}

#[test]
fn a_phone_whose_app_isnt_in_front_is_waited_for() {
    let mut r = Rig::open(CableAccess::Allowed);
    *r.link.hello.lock().unwrap() = Some(UsbHello { pairable: false, ..hello() });
    r.pick();
    r.says("Open Telescope on Pixel 8");
    *r.link.hello.lock().unwrap() = Some(hello());
    r.until("the code", |r| !r.view().code.is_empty());
}

#[test]
fn a_no_on_the_phone_ends_it_and_can_be_tried_again() {
    let mut r = Rig::open(CableAccess::Allowed);
    r.link.request.answers.lock().unwrap().push(PairAnswer::Declined);
    r.pick();
    r.says("Pixel 8 declined");
    assert!(r.view().retry && r.shared.phones().is_empty());
    r.ui("add-retry", "");
    r.until("the code", |r| !r.view().code.is_empty());
}

#[test]
fn an_accept_without_codes_match_here_saves_nothing() {
    let mut r = Rig::open(CableAccess::Allowed);
    r.link.request.confirmed.store(true, SeqCst); // a phone that says so by itself
    r.link.request.answers.lock().unwrap().push(PairAnswer::Accepted { phone: saved(CERT) });
    r.pick();
    r.says("didn't work");
    assert!(r.shared.phones().is_empty());
}

#[test]
fn going_back_takes_the_request_back_and_lets_the_phone_go() {
    let mut r = Rig::open(CableAccess::Allowed);
    r.pick();
    r.until("the code", |r| !r.view().code.is_empty());
    r.ui("add-back", "");
    r.until("let go", |r| *r.link.unlinked.lock().unwrap() == ["S1"]);
    assert!(r.link.request.cancelled.load(SeqCst) && r.plugin.cable.is_none());
    // Also while the phone is still asking
    r.ui("add-kind-picked", cable_pair::KIND);
    r.link.asking.store(true, SeqCst);
    r.pick();
    r.ui("add-closed", "");
    r.until("let go again", |r| r.link.unlinked.lock().unwrap().len() >= 2);
}

#[test]
fn only_linux_offers_it() {
    let kinds = |r: &Rig| r.plugin.add_kinds().iter().map(|k| k.id.clone()).collect::<Vec<_>>();
    let mut r = Rig::new(CableAccess::Allowed);
    assert_eq!(kinds(&r), ["phone", "phone-usb"]);
    r.link.none.store(true, SeqCst);
    assert_eq!(kinds(&r), ["phone"]);
    r.tick(T_LOOK);
    std::thread::sleep(Duration::from_millis(30));
    r.pump();
    assert_eq!(r.link.offers.load(SeqCst), 0);
}

#[test]
fn a_phone_that_answered_on_a_cable_is_asked_by_itself_from_then_on() {
    let mut r = Rig::new(CableAccess::Allowed);
    r.plugin.phone_paired(&mut r.host, saved(CERT));
    r.link.learned.lock().unwrap().extend([("px".to_string(), "S1".to_string()), ("stranger".to_string(), "S2".to_string())]);
    r.tick(T_LOOK);
    r.until("learned", |r| r.shared.conn().usb_serials.get("px").is_some_and(|s| s == "S1"));
    r.tick(T_LOOK);
    r.until("told", |r| *r.link.remembered.lock().unwrap() == ["S1"]);
    assert_eq!(r.shared.conn().usb_serials.len(), 1, "only saved phones");
    r.plugin.forget_phone(&mut r.host, "px");
    r.tick(T_LOOK);
    r.until("forgotten", |r| r.link.remembered.lock().unwrap().is_empty());
}

#[test]
fn a_phone_paired_over_wifi_is_asked_about_once_when_its_plugged_in() {
    let mut r = Rig::new(CableAccess::Allowed);
    r.plugin.phone_paired(&mut r.host, saved(CERT));
    r.tick(T_LOOK);
    let up = |r: &Rig| r.host.issues.iter().any(|(k, _)| k == "usb_phone");
    r.until("the question", up);
    assert!(r.link.linked.lock().unwrap().is_empty(), "nothing is switched before the answer");
    *r.link.status.lock().unwrap() = PhoneStatus::Ready;
    r.plugin.on_issue_action(&mut r.host, "usb_phone", "usb_phone:yes");
    r.until("connected", |r| r.view().done.contains("is connected"));
    assert_eq!(r.shared.conn().usb_serials["px"], "S1");
    // Turned down: not asked again
    let mut r = Rig::new(CableAccess::Allowed);
    r.plugin.phone_paired(&mut r.host, saved(CERT));
    r.shared.conn().usb_asked.push("S1".into());
    r.tick(T_LOOK);
    r.until("looked", |r| r.link.offers.load(SeqCst) > 0 && !r.plugin.cable_looking);
    assert!(!up(&r));
}
