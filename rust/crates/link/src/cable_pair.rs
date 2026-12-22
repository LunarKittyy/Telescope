//! Linux: pairing a phone over the USB cable with USB debugging off, as Add a source shows it. The person picks a phone on the cable,
//! the phone opens Telescope, and from there it's the network's pairing (net_pair.rs): a code on both screens, Codes match here and
//! Accept on the phone. Flow says what the step shows, run does the talking on a thread of its own. The plugin ties them together.

use crate::net_pair;
use crate::session_client::SESSION_PROTOCOL;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telescope_core::i18n::{tr, Fields};
use telescope_core::link::{CableAccess, CablePhone, CableRefused, FoundPhone, Link, NetworkPairing, PairAnswer, PairRefused, PhoneStatus, RoutePreference, UsbHello};
use telescope_core::output::{SetupResult, SETUP_CANCELLED};
use telescope_core::source::PairedPhone;

/// The kind's id in Add a source.
pub const KIND: &str = "phone-usb";

/// The phone has had this long to ask about opening Telescope before the step says what else it may be.
const SLOW_S: f64 = 10.0;
/// Asking the phone's app who it is, after the link came up: its server may still be starting.
const HELLO_TRIES: u32 = 15;
/// Looks at whether the app is in front, about a second apart, before this gives up.
const FRONT_TRIES: u32 = 120;
/// An app that just came to the front may take requests a moment later.
const ASK_TRIES: u32 = 4;

/// Why a linked phone isn't paired.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Blocked {
    OldApp,
    OldDesktop,
    /// Saved here with another certificate.
    OtherCertificate,
    /// The link is up and the app doesn't answer over it.
    Silent,
    /// Its app never came to the front.
    NotOpened,
}

/// What run posts back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum News {
    NoLink(CableRefused),
    /// The app answers, under this name.
    Named(FoundPhone),
    OpenApp,
    Blocked(Blocked),
    /// Saved already, and it answers over the cable: nothing to pair.
    Known(String),
    Asked(String),
    NotAsked(PairRefused),
    Answer(PairAnswer),
}

/// What run needs, and what ends it.
pub struct Job {
    pub serial: String,
    pub saved: Vec<PairedPhone>,
    pub computer_id: String,
    pub computer_name: String,
    pub end: End,
    /// Between two looks at the phone.
    pub pace: Duration,
}

/// The hold the window has on a try: stop it, and the request on the phone once there is one.
#[derive(Clone, Default)]
pub struct End {
    pub stop: Arc<AtomicBool>,
    pub asked: Arc<Mutex<Option<Arc<dyn NetworkPairing>>>>,
}

impl End {
    fn over(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }
}

/// One try with the picked phone, from the link to its answer. Blocking.
pub fn run(link: &dyn Link, job: &Job, post: &dyn Fn(News)) {
    if let Err(why) = link.link_cable(&job.serial, true, job.end.stop.clone()) {
        return post(News::NoLink(why));
    }
    if job.end.over() {
        return link.unlink_cable(&job.serial);
    }
    let Some(mut hello) = wait_hello(link, job, HELLO_TRIES, |_| true) else { return post(News::Blocked(Blocked::Silent)) };
    post(News::Named(FoundPhone { id: hello.phone_id.clone(), name: hello.name.clone(), address: String::new() }));
    if let Some(saved) = job.saved.iter().find(|p| p.id == hello.phone_id) {
        if saved.cert_sha256 != hello.cert_sha256 {
            return post(News::Blocked(Blocked::OtherCertificate));
        }
        match link.check(saved, RoutePreference::Usb).status {
            PhoneStatus::Ready => return post(News::Known(saved.id.clone())),
            PhoneStatus::NotPaired => {} // unpaired on the phone: it pairs again
            PhoneStatus::PhoneOutdated => return post(News::Blocked(Blocked::OldApp)),
            PhoneStatus::DesktopOutdated => return post(News::Blocked(Blocked::OldDesktop)),
            _ => return post(News::Blocked(Blocked::Silent)),
        }
    }
    if hello.protocol > SESSION_PROTOCOL {
        return post(News::Blocked(Blocked::OldDesktop));
    }
    if !hello.pairs_over_cable || hello.protocol < SESSION_PROTOCOL {
        return post(News::Blocked(Blocked::OldApp));
    }
    if !hello.pairable {
        post(News::OpenApp);
        let Some(front) = wait_hello(link, job, FRONT_TRIES, |h| h.pairable) else { return post(News::Blocked(Blocked::NotOpened)) };
        if (&front.phone_id, &front.cert_sha256) != (&hello.phone_id, &hello.cert_sha256) {
            return post(News::Blocked(Blocked::Silent));
        }
        hello = front;
    }
    let mut tries = ASK_TRIES;
    let asked = loop {
        tries -= 1;
        match link.ask_over_cable(&job.serial, &hello, &job.computer_id, &job.computer_name) {
            Ok(asked) => break asked,
            Err(PairRefused::Unavailable) if tries > 0 && !job.end.over() => std::thread::sleep(job.pace),
            Err(why) => return post(News::NotAsked(why)),
        }
    };
    *job.end.asked.lock().unwrap() = Some(asked.clone());
    if job.end.over() {
        return asked.cancel();
    }
    post(News::Asked(asked.code()));
    while !job.end.over() {
        let answer = asked.wait();
        let pending = answer == PairAnswer::Pending;
        post(News::Answer(answer));
        if !pending {
            return;
        }
    }
}

fn wait_hello(link: &dyn Link, job: &Job, tries: u32, good: impl Fn(&UsbHello) -> bool) -> Option<UsbHello> {
    for _ in 0..tries {
        if job.end.over() {
            return None;
        }
        if let Some(hello) = link.usb_hello(&job.serial).filter(|h| good(h)) {
            return Some(hello);
        }
        std::thread::sleep(job.pace);
    }
    None
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    /// Finding out whether this computer may use the cable.
    Starting,
    /// It mayn't yet: one click and a password away.
    SetUp { busy: bool, said: String, command: String },
    /// Set up, for somebody else at this computer.
    SeatOnly,
    Pick,
    Linking { since: f64 },
    OpenApp,
    Pairing(net_pair::Flow),
    /// A phone that was saved already.
    Connected,
    Failed { why: String, kind: &'static str, retry: bool },
}

/// The step while it's open.
pub struct Flow {
    pub stage: Stage,
    pub phones: Vec<CablePhone>,
    pub picked: Option<CablePhone>,
    /// Who the picked phone's app said it is.
    pub named: Option<FoundPhone>,
    /// Ties what a thread posts to the try it was for.
    pub try_id: u64,
    pub end: End,
}

/// What the step shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub title: String,
    pub status: String,
    /// "", "ok", "warn" or "err".
    pub kind: &'static str,
    /// A second line, dim.
    pub hint: String,
    pub rows: Vec<CablePhone>,
    pub code: String,
    pub confirm: bool,
    pub retry: bool,
    pub set_up: bool,
    pub command: String,
    /// Set once it's done.
    pub done: String,
}

/// What a piece of news asks of the plugin.
#[derive(Debug, PartialEq)]
pub enum Next {
    Nothing,
    /// The try is over: whatever it left on the phone goes.
    End,
    Save(PairedPhone),
    Use(String),
}

impl Flow {
    pub fn new(wanted: Option<CablePhone>) -> Flow {
        Flow { stage: Stage::Starting, phones: Vec::new(), picked: wanted, named: None, try_id: 0, end: End::default() }
    }

    /// What this computer allows, asked when the step opens and again after Set up. True when a phone picked before can go ahead.
    pub fn allowed(&mut self, access: Option<CableAccess>) -> bool {
        if !matches!(self.stage, Stage::Starting | Stage::SetUp { .. } | Stage::SeatOnly) {
            return false;
        }
        self.stage = match access {
            Some(CableAccess::Allowed) => Stage::Pick,
            Some(CableAccess::SeatOnly) => Stage::SeatOnly,
            _ => match &self.stage {
                // Set up said it worked, and the rule still isn't there
                Stage::SetUp { busy: true, .. } => Stage::SetUp { busy: false, said: tr("Telescope still can't use the cable. Remove the USB link in Settings, then set it up here again."), command: String::new() },
                _ => Stage::SetUp { busy: false, said: String::new(), command: String::new() },
            },
        };
        self.stage == Stage::Pick && self.picked.is_some()
    }

    /// Set up was clicked: true when the password question should come up.
    pub fn set_up(&mut self) -> bool {
        match &mut self.stage {
            Stage::SetUp { busy, said, command } if !*busy => {
                (*busy, *said, *command) = (true, String::new(), String::new());
                true
            }
            _ => false,
        }
    }

    /// How the setup went: true when it worked and the access is worth another look.
    pub fn was_set_up(&mut self, result: SetupResult) -> bool {
        let Stage::SetUp { busy, said, command } = &mut self.stage else { return false };
        if result.ok {
            return true;
        }
        *busy = false;
        if result.message != SETUP_CANCELLED {
            *said = result.message;
            *command = result.command.unwrap_or_default();
        }
        false
    }

    /// The phones on the cable now; true when that changes what shows.
    pub fn found(&mut self, phones: Vec<CablePhone>) -> bool {
        let changed = self.phones != phones;
        self.phones = phones;
        changed && self.stage == Stage::Pick
    }

    /// A phone was picked: a new try with it. False when it isn't there or one is under way.
    pub fn pick(&mut self, serial: &str, now: f64) -> bool {
        if !matches!(self.stage, Stage::Pick | Stage::Failed { .. } | Stage::Pairing(_)) || self.waiting() {
            return false;
        }
        let Some(phone) = self.phones.iter().find(|p| p.serial == serial).cloned() else { return false };
        (self.picked, self.named, self.end) = (Some(phone), None, End::default());
        self.try_id += 1;
        self.stage = Stage::Linking { since: now };
        true
    }

    /// Try again: the picked phone's serial number to pick once more, or None to choose from the list.
    pub fn again(&mut self) -> Option<String> {
        let serial = self.picked.as_ref().map(|p| p.serial.clone()).filter(|s| self.phones.iter().any(|p| p.serial == *s));
        if serial.is_none() {
            self.stage = Stage::Pick;
        }
        serial
    }

    /// The phone has a request up, or this is on its way to one.
    pub fn waiting(&self) -> bool {
        match &self.stage {
            Stage::Linking { .. } | Stage::OpenApp => true,
            Stage::Pairing(flow) => matches!(flow.step, net_pair::Step::Asking | net_pair::Step::Showing { .. }),
            _ => false,
        }
    }

    /// The serial number this step has to itself: nothing else pairs that phone meanwhile.
    pub fn busy_with(&self) -> Option<&str> {
        self.picked.as_ref().filter(|_| self.waiting()).map(|p| p.serial.as_str())
    }

    pub fn done(&self) -> bool {
        self.stage == Stage::Connected || matches!(&self.stage, Stage::Pairing(flow) if flow.step == net_pair::Step::Paired)
    }

    pub fn news(&mut self, try_id: u64, news: News, now: f64) -> Next {
        if try_id != self.try_id || !self.waiting() {
            return Next::Nothing;
        }
        match news {
            News::Named(phone) => self.named = Some(phone),
            News::OpenApp => self.stage = Stage::OpenApp,
            News::Known(id) => {
                self.stage = Stage::Connected;
                return Next::Use(id);
            }
            News::NoLink(why) => {
                self.stage = self.no_link(why);
                return Next::End;
            }
            News::Blocked(why) => {
                self.stage = self.blocked(why);
                return Next::End;
            }
            News::Asked(code) => {
                let mut flow = self.pairing();
                flow.asked(try_id, Ok(code), now);
                self.stage = Stage::Pairing(flow);
            }
            News::NotAsked(why) => {
                let mut flow = self.pairing();
                flow.asked(try_id, Err(why), now);
                self.stage = Stage::Pairing(flow);
                return Next::End;
            }
            News::Answer(answer) => {
                let Stage::Pairing(flow) = &mut self.stage else { return Next::Nothing };
                if let Some(phone) = flow.answered(try_id, answer, now) {
                    return Next::Save(phone);
                }
                if !flow.waiting() {
                    return Next::End;
                }
            }
        }
        Next::Nothing
    }

    /// Codes match, clicked: true when the token should go to the phone.
    pub fn confirmed(&mut self) -> bool {
        let try_id = self.try_id;
        match &mut self.stage {
            Stage::Pairing(flow) => flow.confirmed(try_id),
            _ => false,
        }
    }

    fn pairing(&self) -> net_pair::Flow {
        let phone = FoundPhone { name: self.name(), ..self.named.clone().unwrap_or(FoundPhone { id: String::new(), name: String::new(), address: String::new() }) };
        net_pair::Flow::new(phone, self.try_id)
    }

    /// The picked phone, by the name its app gives or the one USB does.
    pub fn name(&self) -> String {
        self.named.as_ref().map(|p| p.name.clone()).filter(|n| !n.is_empty())
            .or_else(|| self.picked.as_ref().map(|p| p.name.clone())).unwrap_or_default()
    }

    fn no_link(&self, why: CableRefused) -> Stage {
        let name = self.name();
        let says = |text: String, kind: &'static str, retry: bool| Stage::Failed { why: text.field("phone", &name), kind, retry };
        match why {
            CableRefused::SeatOnly => Stage::SeatOnly,
            CableRefused::NoRule => says(tr("This computer couldn't open {phone}. Unplug it, plug it back in and try again."), "err", true),
            CableRefused::Closed => says(tr("This computer can't reach {phone} yet. Unlock it, tap the USB notification, pick File transfer and try again."), "warn", true),
            CableRefused::Busy => says(tr("{phone} is streaming over the cable. Stop the stream and try again."), "warn", true),
            CableRefused::NoAnswer => says(tr("Telescope didn't open on {phone}. Make sure it's installed and up to date, unlock the phone and try again."), "warn", true),
            CableRefused::Unplugged => says(tr("{phone} was unplugged. Plug it back in and try again."), "warn", true),
            CableRefused::Unsupported => says(tr("{phone} can't connect this way. Click Back and pick Telescope app to pair it over Wi-Fi."), "warn", false),
            CableRefused::Debugging => says(tr("{phone} has USB debugging on. Click Back and pick Telescope app to pair it over the cable."), "warn", false),
            CableRefused::GivenUp | CableRefused::Failed => says(tr("Couldn't connect to {phone}. Unplug it, plug it back in and try again."), "err", true),
        }
    }

    fn blocked(&self, why: Blocked) -> Stage {
        let name = self.name();
        let says = |text: String, retry: bool| Stage::Failed { why: text.field("phone", &name), kind: "warn", retry };
        match why {
            Blocked::OldApp => says(tr("Telescope on {phone} is too old for this. Update it on the phone and try again."), true),
            Blocked::OldDesktop => says(tr("Telescope on {phone} is newer than this one. Update Telescope on this computer."), false),
            Blocked::OtherCertificate => says(tr("{phone} has changed since you paired it. Remove it in Settings under Sources, then add it again."), false),
            Blocked::Silent => says(tr("Telescope on {phone} doesn't answer. On the phone, swipe Telescope away from the recent apps. Then unplug the phone, plug it back in and try again."), true),
            Blocked::NotOpened => says(tr("Telescope wasn't open on {phone}. Open it there and try again."), true),
        }
    }

    pub fn view(&self, now: f64) -> View {
        let title = tr("Telescope app over USB");
        let name = self.name();
        let blank = View { title: title.clone(), ..View::default() };
        match &self.stage {
            Stage::Starting => View { status: tr("Looking for phones…"), ..blank },
            Stage::SetUp { busy, said, command } => View {
                title: tr("Just one more step"),
                status: tr("Linux has to allow Telescope to use your phone over USB. It asks for your password once."),
                hint: if *busy { tr("Waiting for your password…") } else { said.clone() },
                kind: if said.is_empty() { "" } else { "err" },
                set_up: !busy, command: command.clone(), ..blank
            },
            Stage::SeatOnly => View { kind: "warn", retry: true,
                status: tr("Only the person signed in at this computer can use a phone over USB. Sign in there and try again."), ..blank },
            Stage::Pick if self.phones.is_empty() => View { status: tr("Plug your phone in and unlock it."),
                hint: tr("Nothing showing up? Try another cable, some only charge. On the phone, tap the USB notification and pick File transfer so the computer can see it. Telescope takes over the cable after that."), ..blank },
            Stage::Pick => View { status: tr("Pick your phone."), rows: self.phones.clone(), ..blank },
            Stage::Linking { since } => View {
                status: tr("Unlock {phone}. When it asks to open Telescope, tick Always open and tap OK.").field("phone", &name),
                hint: if now - since < SLOW_S { String::new() }
                    else { tr("If the phone finds no app for this accessory, install Telescope on it first.") },
                ..blank
            },
            Stage::OpenApp => View { status: tr("Open Telescope on {phone}.").field("phone", &name), ..blank },
            Stage::Pairing(flow) if flow.step == net_pair::Step::Paired => View { done: tr("Paired with {name}").field("name", &name),
                hint: tr("From now on it connects when you plug it in."), ..blank },
            Stage::Pairing(flow) => {
                let view = flow.view();
                let status = match &flow.step {
                    net_pair::Step::Refused(PairRefused::LocalOnly | PairRefused::Outdated) =>
                        tr("Telescope on {phone} is too old for this. Update it on the phone and try again.").field("phone", &name),
                    _ => view.status,
                };
                View { status, kind: view.kind, code: view.code, confirm: view.confirm, retry: view.retry, ..blank }
            }
            Stage::Connected => View { done: tr("{phone} is connected over the cable").field("phone", &name),
                hint: tr("From now on it connects when you plug it in."), ..blank },
            Stage::Failed { why, kind, retry } => View { status: why.clone(), kind, retry: *retry, ..blank },
        }
    }
}
