//! What the plugins for camera apps on an iPhone share for its USB cable: one watcher of usbmuxd, the Plugged in rows in Add a
//! source and the card's line while the cable doesn't get through.

use crate::usbmux::{self, Cable, Daemon, Device, Error};
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::event::{Event, FoundSource};
use telescope_core::i18n::{tr, Fields};
use telescope_core::media::OpenStop;
use telescope_core::names::{tag_for, with_tag};
use telescope_core::{Host, Value};

/// Keeps the plugged-in phones' names and udids out of logs and Copy diagnostics, whichever plugin is on.
fn hide(phones: &[Plugged]) {
    let mut names: Vec<String> = phones.iter().flat_map(|p| [p.name.clone(), p.device.udid.clone()]).collect();
    names.retain(|n| !n.is_empty() && n != "iPhone");
    telescope_core::redact::set_hidden("iphone", &names);
}

/// How long asking whether a phone trusts this computer may take.
const TRUST_TIME: Duration = Duration::from_secs(3);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// name, with a number after it when that's taken.
pub(crate) fn unused(name: &str, taken: impl Fn(&str) -> bool) -> String {
    with_tag(name, &tag_for(name, &[], taken))
}

/// What a phone is called: one that only says "iPhone", as they do to apps they don't know, by the app it runs as well.
pub(crate) fn phone_name(name: &str, app: &str) -> String {
    let (device, tag) = name.split_once(" (").map_or((name, ""), |(device, tag)| (device, tag.trim_end_matches(')')));
    let numbered = tag.is_empty() || tag.bytes().all(|b| b.is_ascii_digit());
    if !matches!(device, "iPhone" | "iPad") || !numbered {
        return name.into();
    }
    with_tag(&tr("{device} with {app}").field("device", device).field("app", app), tag)
}

/// A phone on a cable now, with the name it gave ("" when it wouldn't say).
#[derive(Clone)]
pub(crate) struct Plugged {
    pub device: Device,
    pub name: String,
}

impl Plugged {
    pub fn shown_name(&self) -> &str {
        if self.name.is_empty() { "iPhone" } else { &self.name }
    }
}

/// What the watcher of the cables saw last.
#[derive(Clone, Default)]
pub(crate) enum State {
    #[default]
    Unknown,
    /// The service can't be reached.
    Unreachable,
    /// The service answers with something that can't be used.
    Broken,
    Phones(Vec<Plugged>),
}

type Changed = Box<dyn Fn() + Send>;

#[derive(Default)]
struct Shared {
    state: State,
    followers: BTreeMap<u64, Changed>,
    next: u64,
    watcher: Option<usbmux::Watcher>,
    /// Which watcher may write the state: a dropped one may still be finishing.
    run: u64,
}

/// This computer's cables. One watcher serves every plugin that follows them and runs while one does.
#[derive(Clone)]
pub struct Cables {
    daemon: Daemon,
    shared: Arc<Mutex<Shared>>,
}

impl Default for Cables {
    fn default() -> Self {
        Self::of(Daemon::system())
    }
}

impl Cables {
    /// The cables this service knows about.
    pub(crate) fn of(daemon: Daemon) -> Self {
        Self { daemon, shared: Arc::default() }
    }

    pub(crate) fn daemon(&self) -> &Daemon {
        &self.daemon
    }

    /// Calls `changed` whenever the phones on a cable change, until the result is dropped. `changed` mustn't come back here.
    fn follow(&self, changed: Changed) -> Following {
        let mut shared = locked(&self.shared);
        if !matches!(shared.state, State::Unknown) {
            changed();
        }
        let id = shared.next;
        shared.next += 1;
        shared.followers.insert(id, changed);
        if shared.watcher.is_none() {
            shared.watcher = Some(self.watch(shared.run));
        }
        Following { cables: self.clone(), id }
    }

    fn watch(&self, run: u64) -> usbmux::Watcher {
        // Not the Arc itself: the watcher is kept inside it
        let (daemon, weak) = (self.daemon.clone(), Arc::downgrade(&self.shared));
        usbmux::watch(self.daemon.clone(), move |attached| {
            let Some(shared) = weak.upgrade() else { return };
            let known = locked(&shared).state.clone();
            let now = match attached {
                Cable::Missing => State::Unreachable,
                Cable::Broken => State::Broken,
                Cable::Phones(devices) => State::Phones(devices.into_iter().map(|device| {
                    // A phone that was here already keeps the name it gave
                    let name = match &known {
                        State::Phones(phones) => phones.iter().find(|p| p.device == device).map(|p| p.name.clone()),
                        _ => None,
                    };
                    let name = name.unwrap_or_else(|| usbmux::device_name(&daemon, device.id, &OpenStop::default()).unwrap_or_default());
                    Plugged { device, name }
                }).collect()),
            };
            if let State::Phones(phones) = &now {
                hide(phones);
            }
            let mut shared = locked(&shared);
            if shared.run == run {
                shared.state = now;
                shared.followers.values().for_each(|changed| changed());
            }
        })
    }
}

/// One follower of the cables; the last one to go stops the watcher.
struct Following {
    cables: Cables,
    id: u64,
}

impl Drop for Following {
    fn drop(&mut self) {
        let mut shared = locked(&self.cables.shared);
        shared.followers.remove(&self.id);
        if shared.followers.is_empty() {
            shared.run += 1;
            shared.state = State::Unknown;
            shared.watcher = None;
        }
    }
}

/// One plugin's side of the cables: its Plugged in rows and what its added phones' cards say.
pub(crate) struct Cabled {
    /// The kind in Add a source. A row's id is "<kind>:usb:<number>", since a udid never goes into an event.
    kind: &'static str,
    pub cables: Cables,
    following: Option<Following>,
    /// The added phones whose card says their cable is missing, with what it says.
    away: BTreeMap<String, String>,
    pub windows: bool,
    /// Whether the service's program is there to be started, which only Linux can lack.
    pub installed: bool,
}

impl Cabled {
    pub fn new(kind: &'static str, cables: Cables) -> Self {
        let installed = cables.daemon().installed();
        Self { kind, cables, following: None, away: BTreeMap::new(), windows: cfg!(windows), installed }
    }

    /// Follows which phones are on a cable, posting `token` to the plugin when that changes.
    pub fn follow(&mut self, host: &mut dyn Host, token: &'static str) {
        let Some(poster) = host.poster() else { return };
        // The udids stay here: the event only says to look
        self.following = Some(self.cables.follow(Box::new(move || poster.post(token, Value::Null))));
    }

    #[cfg(test)]
    pub fn follows(&self) -> bool {
        self.following.is_some()
    }

    fn state(&self) -> State {
        locked(&self.cables.shared).state.clone()
    }

    fn row_prefix(&self) -> String {
        format!("{}:usb:", self.kind)
    }

    /// The phones on a cable that aren't added yet.
    pub fn rows(&self, label: &str, icon: &str, added: impl Fn(&str) -> bool) -> Vec<FoundSource> {
        let State::Phones(phones) = self.state() else { return Vec::new() };
        let mut rows: Vec<FoundSource> = Vec::new();
        for phone in phones.iter().filter(|p| !p.device.udid.is_empty() && !added(&p.device.udid)) {
            let name = unused(phone.shown_name(), |name| rows.iter().any(|r| r.name == name));
            rows.push(FoundSource { id: format!("{}{}", self.row_prefix(), phone.device.id), name, kind: label.into(), address: "USB".into(), icon: icon.into() });
        }
        rows
    }

    /// The phone a row is about, while it's still plugged in.
    pub fn phone(&self, row_id: &str) -> Option<Plugged> {
        let number = row_id.strip_prefix(&self.row_prefix())?.to_string();
        let State::Phones(phones) = self.state() else { return None };
        phones.into_iter().find(|p| p.device.id.to_string() == number && !p.device.udid.is_empty())
    }

    /// What the cable still needs, for the step. Elsewhere a service that can't be reached mostly means nothing is plugged in.
    pub fn note(&self) -> String {
        match self.state() {
            State::Unreachable if self.windows => tr("Install Apple Devices or iTunes to use a USB cable."),
            State::Unreachable if !self.installed => tr("Install usbmuxd to use a USB cable."),
            State::Broken => Error::Protocol(String::new()).what_to_do(String::new()),
            _ => String::new(),
        }
    }

    /// Says on the card that an added phone's cable is missing or takes that back. `added` is each one's source id and udid.
    pub fn report<'a>(&mut self, host: &mut dyn Host, added: impl Iterator<Item = (&'a str, &'a str)>) {
        let state = self.state();
        for (id, udid) in added {
            let problem = match &state {
                State::Unknown => None,
                State::Unreachable => Some(Error::Daemon(io::ErrorKind::NotFound.into())),
                State::Broken => Some(Error::Protocol(String::new())),
                State::Phones(phones) => (!phones.iter().any(|p| p.device.udid == udid)).then_some(Error::NoDevice),
            };
            let detail = problem.map(|error| error.what_to_do(String::new()));
            if self.away.get(id) == detail.as_ref() {
                continue;
            }
            match detail {
                Some(detail) => {
                    self.away.insert(id.into(), detail.clone());
                    host.emit(Event::SourceStatus { source_id: id.into(), kind: "warn".into(), text: tr("Not plugged in"), detail });
                }
                None => {
                    self.away.remove(id);
                    clear_status(host, id);
                }
            }
        }
    }

    /// Takes back what a removed source's card says.
    pub fn forget(&mut self, host: &mut dyn Host, source_id: &str) {
        if self.away.remove(source_id).is_some() {
            clear_status(host, source_id);
        }
    }

    /// Stops following and takes back what the cards say.
    pub fn stop(&mut self, host: &mut dyn Host) {
        self.following = None;
        for source_id in std::mem::take(&mut self.away).into_keys() {
            clear_status(host, &source_id);
        }
    }
}

fn clear_status(host: &mut dyn Host, source_id: &str) {
    host.emit(Event::SourceStatus { source_id: source_id.into(), kind: String::new(), text: String::new(), detail: String::new() });
}

pub(crate) fn untrusted(app: &str) -> String {
    tr("Tap Trust on the iPhone and open {app}.").field("app", app)
}

/// What to do about a cable that doesn't get through to the app on the phone. `refused` is for an app that isn't listening.
pub(crate) fn problem(daemon: &Daemon, udid: Option<&str>, error: &Error, app: &str, refused: String, open: &OpenStop) -> String {
    let refuses = matches!(error, Error::Refused | Error::Failed(_))
        && udid.is_some_and(|udid| usbmux::trusted(daemon, udid, Instant::now() + TRUST_TIME, open) == Some(false));
    if refuses {
        untrusted(app)
    } else {
        error.what_to_do(refused)
    }
}

#[cfg(test)]
mod name_tests {
    #[test]
    fn a_phone_that_only_says_iphone_is_called_by_its_app_too() {
        for (name, shown) in [("iPhone", "iPhone with Moblin"), ("iPad (2)", "iPad with Moblin (2)"), ("Desk iPhone", "Desk iPhone"), ("iPhone (work)", "iPhone (work)"), ("", "")] {
            assert_eq!(super::phone_name(name, "Moblin"), shown);
        }
    }
}
