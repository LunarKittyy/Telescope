//! Linux: the phone's session and video over the USB cable without adb forward, through Android Open Accessory.
//!
//! A phone is asked to switch into accessory mode by itself only when it was on this computer's cable before and its serial number
//! was kept (remember). Any other phone only when somebody picked it (link_now). Never one that adb uses or could use (adb_leaves):
//! switching it would cut adb off under whatever runs over it, a pairing or a stream included. Telescope's app
//! opens by itself (the first time the phone asks to), and from then on forwards to the phone's ports are loopback listeners here
//! that carry their bytes over the accessory's bulk pipes. That link has a lower and steadier round trip than adb's. Everything
//! about it can fail without anyone noticing: a missing udev rule, a phone that doesn't ask, an app that was closed. Then
//! `forward` says no and the caller uses adb as before.
//!
//! Switching a phone, either way, makes it re-enumerate and drops every forward to it. So it only happens with the cable
//! claimed (phones.rs SwitchGate: no stream starting or running), only when this user can open the accessory afterwards, and
//! a switch that leads nowhere is undone.

pub mod find;
mod mux;
mod rules;
mod usb;
pub mod wire;

pub use rules::access;

use crate::phones::{SwitchClaim, SwitchGate};
use mux::{Link, Timing};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use telescope_core::link::{CableAccess, CablePhone};
pub use usb::Fail;
use usb::{Found, Strings};

/// Tries per time a phone appears on the bus (and per time a link that worked has ended).
const QUIET_ATTEMPTS: u32 = 3;

/// Short-lived links in a row before the next one is made to wait, twice as long each time after that.
const SHORT_LINKS: u32 = 3;

/// The same for links that ended with the phone off the bus. A loose plug does that a few times and is worth trying again at once,
/// but a phone that keeps throwing itself off the bus looks the same from here.
const LOOSE_LINKS: u32 = 8;

/// Cooldowns after which the limit on tries lapses (8 minutes); also the longest the back-off gets.
const LAPSE: u32 = 16;

/// Every wait here, so tests can shorten them.
#[derive(Clone, Copy)]
struct Waits {
    /// Between two tries that failed for one phone, counted from the end of the last.
    cooldown: Duration,
    /// A link that lasted this long worked: when it ends it's tried again at once, a shorter one counts as a failed try.
    healthy: Duration,
    /// A link that lasted this long clears the count of short-lived ones.
    stable: Duration,
    /// How long the bus may take to show that the phone whose link ended has left it.
    gone: Duration,
    /// Off the bus for less than this, a phone left alone for its files is changing its USB mode and wasn't unplugged.
    unplugged: Duration,
    /// A phone asked to switch that's back in its usual mode for this long was plugged in again meanwhile, or doesn't do it.
    back: Duration,
    /// A phone just asked to switch may be showing "Open Telescope?" and wait for a tap.
    prompt: Duration,
    /// The same for a phone somebody picked, who may have to find it, unlock it and read the question first.
    picked: Duration,
    /// A phone that was in accessory mode already has an app attached or doesn't.
    attached: Duration,
    /// The same, after a link that worked ended: most likely the app is gone.
    returning: Duration,
    /// How long a switch waits for a check to let go of the cable.
    claim: Duration,
    switch: Duration,
    reset: Duration,
    /// Once the window has gone, quitting waits this long at most for switches under way to be undone.
    rollback: Duration,
}

impl Default for Waits {
    fn default() -> Waits {
        let secs = Duration::from_secs;
        Waits { cooldown: secs(30), healthy: secs(10), stable: secs(60), gone: secs(1), unplugged: Duration::from_millis(1500), back: secs(2), prompt: secs(25), picked: secs(60), attached: secs(4), returning: secs(1),
                claim: secs(2), switch: secs(10), reset: secs(20), rollback: secs(20) }
    }
}

/// Names one phone's place on the bus, so a phone that was unplugged and plugged back in is told from one that stayed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seat(pub String);

pub enum Place {
    Accessory(Seat),
    Normal(Seat),
    Absent,
}

/// What the link needs from the USB bus, so tests can stand in for it.
pub trait Bus: Send + Sync {
    fn place(&self, serial: &str) -> Place;
    /// Whether this user can open a phone once it's in accessory mode.
    fn accessible(&self) -> bool;
    /// Changes when what this user may open does.
    fn access_stamp(&self) -> u64;
    /// Asks a phone in its usual mode to come back as an accessory; it re-enumerates afterwards. `go` is called right before the
    /// request that switches it: false stops there, and after true the phone may switch whatever this returns.
    fn switch(&self, serial: &str, purpose: Purpose, go: &mut dyn FnMut() -> bool) -> Result<(), Fail>;
    fn open(&self, serial: &str) -> Result<(Box<dyn mux::Sink>, Box<dyn mux::Source>), Fail>;
    /// The USB reset that takes a phone out of accessory mode; it re-enumerates afterwards.
    fn reset(&self, serial: &str) -> Result<(), Fail>;
    /// Whether the phone shares its internet with this computer over the cable.
    fn tethering(&self, _serial: &str) -> bool {
        false
    }
    /// The Android phones on the USB ports, told without opening any.
    fn phones(&self) -> Vec<CablePhone> {
        Vec::new()
    }
    /// Whether the phone, in its usual mode, has USB debugging on: adb's interface is there. Told without opening it.
    fn debugging(&self, _serial: &str) -> bool {
        false
    }
    /// What adb lists on the cable right now: (serial, state).
    fn adb_states(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// Whether adb leaves this phone to the accessory link. debugging: adb's interface is on it. adb_state: what adb lists for it,
/// None when it isn't listed. One adb uses (or is connecting to) never is. One waiting for this computer to be allowed is, as
/// before. One with debugging on that adb doesn't list isn't either: adb may be starting again, or another adb has it.
fn adb_leaves(debugging: bool, adb_state: Option<&str>) -> bool {
    match adb_state {
        Some(state) => state == "unauthorized" || state.starts_with("no permissions"),
        None => !debugging,
    }
}

fn state_of<'a>(adb: &'a [(String, String)], serial: &str) -> Option<&'a str> {
    adb.iter().find(|(s, _)| s == serial).map(|(_, state)| state.as_str())
}

struct RealBus {
    /// Asks for the dev app, which runs next to the real one.
    dev: bool,
}

fn seat_of(d: &nusb::DeviceInfo) -> Seat {
    Seat(format!("{}:{}", d.bus_id(), d.device_address()))
}

impl Bus for RealBus {
    fn place(&self, serial: &str) -> Place {
        match usb::locate(serial) {
            Found::Accessory(d) => Place::Accessory(seat_of(&d)),
            Found::Normal(d) => Place::Normal(seat_of(&d)),
            Found::Absent => Place::Absent,
        }
    }

    fn accessible(&self) -> bool {
        rules::access() == CableAccess::Allowed
    }

    fn access_stamp(&self) -> u64 {
        rules::stamp()
    }

    fn switch(&self, serial: &str, purpose: Purpose, go: &mut dyn FnMut() -> bool) -> Result<(), Fail> {
        let Found::Normal(info) = usb::locate(serial) else { return Err(Fail::Other("the phone isn't in its usual mode".into())) };
        usb::request(&info, &strings(self.dev, purpose), serial, go)
    }

    fn tethering(&self, serial: &str) -> bool {
        matches!(usb::locate(serial), Found::Normal(info) if usb::tethering(&info))
    }

    fn phones(&self) -> Vec<CablePhone> {
        find::phones_in(&usb::devices())
    }

    fn debugging(&self, serial: &str) -> bool {
        matches!(usb::locate(serial), Found::Normal(info) if usb::debugging(&info))
    }

    fn adb_states(&self) -> Vec<(String, String)> {
        let adb = crate::adb::Adb::system();
        if adb.available() { adb.device_states() } else { Vec::new() }
    }

    fn open(&self, serial: &str) -> Result<(Box<dyn mux::Sink>, Box<dyn mux::Source>), Fail> {
        // The interface may still be claimed for a moment by the phone's own re-enumeration
        let mut last = Fail::Other("no accessory".into());
        for _ in 0..50 {
            let Found::Accessory(info) = usb::locate(serial) else { break };
            match usb::open(&info) {
                Ok(pipes) => return Ok(pipes),
                Err(Fail::Denied) => return Err(Fail::Denied),
                Err(e) => last = e,
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(last)
    }

    fn reset(&self, serial: &str) -> Result<(), Fail> {
        let Found::Accessory(info) = usb::locate(serial) else { return Ok(()) };
        usb::reset(&info)
    }
}

enum State {
    Idle,
    Linking,
    Up(u64, Arc<Link>),
    Down,
}

struct Phone {
    state: State,
    /// Tries since the phone appeared or the last link that worked ended.
    attempts: u32,
    failed_at: Option<Instant>,
    seat: Option<Seat>,
    generation: u64,
    up_since: Instant,
    /// Has been linked in this run, so it can be linked again without adb.
    known: bool,
    /// The last link worked and ended.
    ended: bool,
    /// Links in a row that ended before they counted as stable, with the phone still on the bus.
    short: u32,
    /// The same with the phone off the bus.
    loose: u32,
    /// When such a link ended and the seat it had, until it's clear which of the two it was.
    fell: Option<(Instant, Option<Seat>)>,
    /// No try before this: the links keep falling over.
    not_before: Option<Instant>,
    /// What this user could open when the phone last refused it.
    denied: Option<u64>,
    /// Asked to switch by this run, so it may be an accessory because of it.
    switched: bool,
    /// The person chose file transfer: left alone until the phone is unplugged.
    released: bool,
    /// Its reset out of accessory mode for that is under way: off the bus for a moment, which isn't being unplugged.
    releasing: bool,
    /// Since when every look found it off the bus.
    absent: Option<Instant>,
    /// Loopback ports the link handed out.
    ports: Vec<u16>,
}

impl Phone {
    fn new() -> Phone {
        Phone { state: State::Idle, attempts: 0, failed_at: None, seat: None, generation: 0, up_since: Instant::now(), known: false,
                ended: false, short: 0, loose: 0, fell: None, not_before: None, denied: None, switched: false,
                released: false, releasing: false, absent: None, ports: Vec::new() }
    }

    /// Notes whether this look found it on the bus: a phone left alone for its files is offered the link again only once it was really unplugged.
    fn seen(&mut self, plugged: bool, waits: &Waits) {
        if plugged {
            self.absent = None;
        } else if self.absent.get_or_insert_with(Instant::now).elapsed() >= waits.unplugged && !self.releasing {
            self.released = false;
        }
    }

    /// How long the links that didn't last make the next one wait, twice as long each time.
    fn rest(&self, waits: &Waits) -> Option<Instant> {
        let over = self.short.checked_sub(SHORT_LINKS).max(self.loose.checked_sub(LOOSE_LINKS))?;
        Some(Instant::now() + waits.cooldown * (1 << over.min(4)).min(LAPSE))
    }

    /// Sorts the last link that didn't last by where the phone is now: gone or in another seat, its cable was out.
    fn sort_fall(&mut self, place: &Place, waits: &Waits) {
        let Some((at, had)) = &self.fell else { return };
        let left = match place {
            Place::Absent => true,
            Place::Accessory(seat) | Place::Normal(seat) => had.as_ref() != Some(seat),
        };
        if left {
            (self.short, self.loose, self.fell) = (self.short.saturating_sub(1), self.loose + 1, None);
            self.not_before = self.rest(waits);
        } else if at.elapsed() >= waits.gone {
            self.fell = None;
        }
    }

    fn up(&self) -> Option<&Arc<Link>> {
        match &self.state {
            State::Up(_, link) if link.alive() => Some(link),
            _ => None,
        }
    }
}

struct Shared {
    bus: Box<dyn Bus>,
    phones: Mutex<HashMap<String, Phone>>,
    /// Serial numbers of paired phones that have been on this computer's cable: the only ones asked to switch without adb or a click.
    remembered: Mutex<HashSet<String>>,
    /// Loopback ports this hands out, to tell them from adb's when one is given back.
    ports: Mutex<HashSet<u16>>,
    only: Option<String>,
    timing: Timing,
    waits: Waits,
    /// Set once the forward table exists (tests may go without).
    gate: OnceLock<SwitchGate>,
    quitting: AtomicBool,
    /// A phone this asked to switch then couldn't be opened: asking another would strand it the same way, until what this user
    /// may open changes (the access stamp then).
    refused: Mutex<Option<u64>>,
    /// Attempts and resets under way, for quitting to wait out.
    working: Mutex<u32>,
    worked: Condvar,
}

/// One of the things quitting waits for.
struct Work(Arc<Shared>);

impl Work {
    fn new(shared: &Arc<Shared>) -> Work {
        *shared.working.lock().unwrap() += 1;
        Work(shared.clone())
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        *self.0.working.lock().unwrap() -= 1;
        self.0.worked.notify_all();
    }
}

pub struct Accessories {
    shared: Arc<Shared>,
}

/// Why a phone is asked to switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// For a phone that's paired: its app stays out of the way.
    Link,
    /// Somebody picked this phone to pair it: its app comes to the front, where the question is asked.
    Pair,
}

/// Names the phone app the accessory is for: a dev build runs next to the real one and answers to its own model. The phone asks
/// "Open Telescope to handle <description>?", and the app knows by it what the link is for (AccessoryLink.kt, PAIRING).
pub fn strings(dev: bool, purpose: Purpose) -> Strings {
    Strings {
        manufacturer: "Telescope",
        model: if dev { "TelescopeDev" } else { "Telescope" },
        description: if purpose == Purpose::Pair { "pairing with a computer" } else { "Telescope USB link" },
        version: "1",
        uri: telescope_core::version::release_asset_url("Telescope.apk"),
    }
}

impl Accessories {
    /// The real bus. TELESCOPE_AOA_SERIAL limits it to one phone, for trying with several plugged in.
    pub fn system() -> Accessories {
        let only = std::env::var("TELESCOPE_AOA_SERIAL").ok().filter(|s| !s.is_empty());
        let dev = telescope_core::config::dev_profile().is_some();
        Accessories::with_bus(Box::new(RealBus { dev }), only)
    }

    pub fn with_bus(bus: Box<dyn Bus>, only: Option<String>) -> Accessories {
        Accessories {
            shared: Arc::new(Shared {
                bus, phones: Mutex::default(), remembered: Mutex::default(), ports: Mutex::default(), only, timing: Timing::default(), waits: Waits::default(),
                gate: OnceLock::new(), quitting: AtomicBool::new(false), refused: Mutex::default(), working: Mutex::new(0),
                worked: Condvar::new(),
            }),
        }
    }

    /// The say over when a phone may be switched.
    pub fn set_gate(&self, gate: SwitchGate) {
        let _ = self.shared.gate.set(gate);
    }

    #[cfg(test)]
    fn quick(mut self) -> Accessories {
        let shared = Arc::get_mut(&mut self.shared).unwrap();
        let ms = Duration::from_millis;
        shared.timing = Timing { beat: ms(30), dead_after: ms(200) };
        shared.waits = Waits { cooldown: ms(0), healthy: ms(0), stable: ms(0), gone: ms(0), unplugged: ms(0), back: ms(50), prompt: ms(500), picked: ms(1500), attached: ms(300), returning: ms(150),
                               claim: ms(150), switch: ms(1000), reset: ms(1000), rollback: ms(3000) };
        self
    }

    #[cfg(test)]
    fn waits(mut self, change: impl FnOnce(&mut Waits)) -> Accessories {
        change(&mut Arc::get_mut(&mut self.shared).unwrap().waits);
        self
    }

    /// A remembered phone adb doesn't reach: time to get it on the cable link, if it isn't. Returns at once.
    pub fn offer(&self, serial: &str) {
        let shared = &self.shared;
        if shared.only.as_deref().is_some_and(|only| only != serial) || shared.quitting.load(Ordering::SeqCst) {
            return;
        }
        // A link that died is taken down before anything can take its place
        retire(shared, serial, None);
        let refused = *shared.refused.lock().unwrap();
        if let Some(then) = refused {
            if shared.bus.access_stamp() == then {
                return;
            }
            *shared.refused.lock().unwrap() = None;
        }
        // What this user may open is asked with the phones unlocked: it can take a while, and the window's thread wants that lock
        let denied = shared.phones.lock().unwrap().get(serial).and_then(|p| p.denied);
        let changed = denied.is_some_and(|then| shared.bus.access_stamp() != then);
        let (ended, usual) = {
            let mut phones = shared.phones.lock().unwrap();
            let phone = phones.entry(serial.to_string()).or_insert_with(Phone::new);
            // A link still in the state is retire's to take down, also one that has died since it looked
            if matches!(phone.state, State::Linking | State::Up(..)) {
                return;
            }
            // Gone from the bus, or a different seat than the last time: plugged in again
            let place = shared.bus.place(serial);
            phone.sort_fall(&place, &shared.waits);
            phone.seen(!matches!(place, Place::Absent), &shared.waits);
            let (seat, usual) = match place {
                Place::Absent => {
                    *phone = Phone { known: phone.known, generation: phone.generation, short: phone.short, loose: phone.loose, not_before: phone.not_before,
                                     released: phone.released, releasing: phone.releasing, absent: phone.absent, ..Phone::new() };
                    return;
                }
                Place::Accessory(seat) => (seat, false),
                Place::Normal(seat) => (seat, true),
            };
            if phone.seat.as_ref().is_some_and(|last| *last != seat) {
                phone.attempts = 0;
                phone.failed_at = None;
            }
            phone.seat = Some(seat);
            if phone.released {
                return;
            }
            if changed {
                (phone.attempts, phone.failed_at, phone.denied) = (0, None, None);
            }
            // The limit lapses for a phone that's still an accessory or has linked before. One that never has may have said no to
            // the prompt, and asking again is left to a replug.
            if phone.attempts >= QUIET_ATTEMPTS && (!usual || phone.known) && phone.denied.is_none()
                && phone.failed_at.is_some_and(|at| at.elapsed() >= shared.waits.cooldown * LAPSE) {
                phone.attempts = QUIET_ATTEMPTS - 1;
            }
            if phone.attempts >= QUIET_ATTEMPTS || phone.failed_at.is_some_and(|at| at.elapsed() < shared.waits.cooldown)
                || phone.not_before.is_some_and(|at| Instant::now() < at) {
                return;
            }
            phone.attempts += 1;
            phone.state = State::Linking;
            (phone.ended, usual)
        };
        if usual && !shared.bus.accessible() {
            not_a_try(shared, serial);
            return;
        }
        let work = Work::new(shared);
        let (shared, serial) = (self.shared.clone(), serial.to_string());
        let name = serial.clone();
        let spawned = std::thread::Builder::new().name("aoa-link".into()).spawn({
            let shared = shared.clone();
            move || {
                let _ = attempt(&shared, &serial, ended, &Ask::by_itself());
                drop(work);
            }
        });
        if spawned.is_err() {
            self.shared.phones.lock().unwrap().entry(name).or_insert_with(Phone::new).state = State::Down;
        }
    }

    /// The paired phones that have been on this computer's cable, by serial number. One taken off the list isn't asked again.
    pub fn remember(&self, serials: impl IntoIterator<Item = String>) {
        let serials: HashSet<String> = serials.into_iter().collect();
        let mut remembered = self.shared.remembered.lock().unwrap();
        for (serial, phone) in self.shared.phones.lock().unwrap().iter_mut() {
            if remembered.contains(serial) && !serials.contains(serial) {
                phone.known = false;
            }
        }
        *remembered = serials;
    }

    /// The Android phones on the USB ports.
    pub fn phones(&self) -> Vec<CablePhone> {
        let mut phones = self.shared.bus.phones();
        phones.retain(|p| self.shared.only.as_ref().is_none_or(|only| *only == p.serial));
        phones
    }

    /// Whether a remembered phone is plugged in, has no link and wasn't left alone for its files.
    pub fn waiting(&self) -> bool {
        let remembered = self.shared.remembered.lock().unwrap().clone();
        remembered.iter().any(|serial| {
            let plugged = self.plugged_in(serial);
            let mut phones = self.shared.phones.lock().unwrap();
            if let Some(phone) = phones.get_mut(serial) {
                phone.seen(plugged, &self.shared.waits);
                if phone.released {
                    return false;
                }
            }
            drop(phones);
            plugged && !self.linked(serial)
        })
    }

    /// Whether a phone with this serial number is on a USB port, so it's no wireless adb name.
    pub fn plugged_in(&self, serial: &str) -> bool {
        !matches!(self.shared.bus.place(serial), Place::Absent)
    }

    /// Links a phone somebody picked, however the tries before went, and says why when it doesn't come up. Blocking, for as long as
    /// the question on the phone may take. give_up ends it early, and the phone goes back to its usual mode.
    pub fn link_now(&self, serial: &str, purpose: Purpose, give_up: Arc<AtomicBool>) -> Result<(), Fail> {
        let shared = &self.shared;
        if shared.only.as_deref().is_some_and(|only| only != serial) {
            return Err(Fail::Absent);
        }
        let ask = Ask { purpose, prompt: shared.waits.picked, give_up };
        let until = Instant::now() + shared.waits.picked;
        let ended = loop {
            if ask.over(shared) {
                return Err(Fail::GivenUp);
            }
            retire(shared, serial, None);
            {
                let mut phones = shared.phones.lock().unwrap();
                let phone = phones.entry(serial.to_string()).or_insert_with(Phone::new);
                match phone.state {
                    State::Up(..) if phone.up().is_some() => return Ok(()),
                    // A try of its own is under way, and may be all it takes
                    State::Up(..) | State::Linking => {}
                    State::Idle | State::Down => {
                        (phone.attempts, phone.failed_at, phone.not_before, phone.denied) = (1, None, None, None);
                        (phone.short, phone.loose, phone.fell) = (0, 0, None);
                        phone.released = false;
                        phone.state = State::Linking;
                        break phone.ended;
                    }
                }
            }
            if Instant::now() >= until {
                return Err(Fail::Busy);
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let _work = Work::new(shared);
        attempt(shared, serial, ended, &ask)?;
        if purpose == Purpose::Pair && !shared.remembered.lock().unwrap().contains(serial) {
            // Nobody's phone yet: it isn't asked again by itself should this link end
            if let Some(phone) = shared.phones.lock().unwrap().get_mut(serial) {
                phone.known = false;
            }
        }
        Ok(())
    }

    /// Ends the link to a phone that was picked and then not paired, and sends it back to its usual mode.
    pub fn let_go(&self, serial: &str) {
        let shared = &self.shared;
        let link = {
            // In the order `remember` takes them, or the two could wait for each other for good
            let remembered = shared.remembered.lock().unwrap();
            let mut phones = shared.phones.lock().unwrap();
            let Some(phone) = phones.get_mut(serial).filter(|p| !p.known && !remembered.contains(serial)) else { return };
            match &phone.state {
                State::Up(_, link) => link.clone(),
                _ => return,
            }
        };
        let _work = Work::new(shared);
        link.close();
        retire(shared, serial, None);
        if let Err(why) = to_normal(shared, serial) {
            log::info!("The phone {serial} stays in accessory mode for now: {why}");
        }
    }

    /// The phones on the cable link, given what adb lists. One linked earlier or remembered that adb leaves alone (debugging is
    /// off) is offered the link, as nothing else would. Not one that shares its internet over the cable, which that would cut.
    pub fn reachable(&self, adb: &[(String, String)]) -> Vec<String> {
        let mut linked = Vec::new();
        let mut lost = self.shared.remembered.lock().unwrap().clone();
        for (serial, phone) in self.shared.phones.lock().unwrap().iter() {
            if phone.up().is_some() {
                linked.push(serial.clone());
            } else if phone.known {
                lost.insert(serial.clone());
            }
        }
        lost.retain(|serial| !linked.contains(serial) && adb_leaves(self.shared.bus.debugging(serial), state_of(adb, serial)));
        for serial in lost {
            if !self.shared.bus.tethering(&serial) {
                self.offer(&serial);
            }
        }
        linked.sort();
        linked
    }

    /// A loopback port that reaches the phone's `remote` port over the cable, or None while the phone isn't linked.
    pub fn forward(&self, serial: &str, remote: u16) -> Option<u16> {
        let link = self.shared.phones.lock().unwrap().get(serial)?.up()?.clone();
        let port = link.forward(remote).ok()?;
        let mut phones = self.shared.phones.lock().unwrap();
        // Checked under the lock the link's end takes, so a port is either told about then or not handed out
        let phone = phones.get_mut(serial).filter(|_| link.alive())?;
        phone.ports.push(port);
        self.shared.ports.lock().unwrap().insert(port);
        Some(port)
    }

    /// Gives a port back. False when it wasn't one of this: adb's to remove.
    pub fn unforward(&self, port: u16) -> bool {
        if !self.shared.ports.lock().unwrap().remove(&port) {
            return false;
        }
        for phone in self.shared.phones.lock().unwrap().values_mut() {
            phone.ports.retain(|p| *p != port);
            if let State::Up(_, link) = &phone.state {
                link.unforward(port);
            }
        }
        true
    }

    /// Whether the phone is on the cable link right now.
    pub fn linked(&self, serial: &str) -> bool {
        self.shared.phones.lock().unwrap().get(serial).is_some_and(|p| p.up().is_some())
    }

    /// Whether the phone has no link and the last few didn't last.
    pub fn keeps_dropping(&self, serial: &str) -> bool {
        self.shared.phones.lock().unwrap().get(serial).is_some_and(|p| p.up().is_none() && p.short + p.loose >= SHORT_LINKS)
    }

    /// Quitting: ends the links and sends each phone back to its usual USB mode, which leaves file transfer working. Switches
    /// under way are undone. Returns by `deadline` whatever is left (finish_rollbacks sees to that).
    pub fn shutdown(&self, deadline: Instant) {
        let shared = &self.shared;
        shared.quitting.store(true, Ordering::SeqCst);
        // The linked phones, and those of ours whose link has dropped and left them an accessory. A switch under way is its
        // own thread's to undo.
        let ours: Vec<(String, Option<Arc<Link>>)> = {
            let mut phones = shared.phones.lock().unwrap();
            let mut ours = Vec::new();
            for (serial, phone) in phones.iter_mut() {
                match std::mem::replace(&mut phone.state, State::Idle) {
                    State::Up(_, link) => ours.push((serial.clone(), Some(link))),
                    State::Linking => phone.state = State::Linking,
                    _ if phone.known || phone.switched => ours.push((serial.clone(), None)),
                    _ => {}
                }
            }
            ours
        };
        // Outside the lock: ending a link calls back into the state
        for (serial, link) in ours {
            match link {
                Some(link) => link.close(),
                None if !matches!(shared.bus.place(&serial), Place::Accessory(_)) => continue,
                None => {}
            }
            let work = Work::new(shared);
            let _ = std::thread::Builder::new().name("aoa-quit".into()).spawn(move || {
                let _ = work.0.bus.reset(&serial);
            });
        }
        self.wait_for_work(deadline.saturating_duration_since(Instant::now()));
    }

    /// After shutdown, once the window has gone: waits for the switches still under way to be undone, so ending the process
    /// doesn't leave a phone an accessory.
    pub fn finish_rollbacks(&self) {
        if self.shared.quitting.load(Ordering::SeqCst) {
            self.wait_for_work(self.shared.waits.rollback);
        }
    }

    fn wait_for_work(&self, wait: Duration) {
        let working = self.shared.working.lock().unwrap();
        drop(self.shared.worked.wait_timeout_while(working, wait, |n| *n > 0));
    }
}

/// Nothing was tried after all, so it doesn't count.
fn not_a_try(shared: &Shared, serial: &str) {
    if let Some(phone) = shared.phones.lock().unwrap().get_mut(serial) {
        phone.attempts = phone.attempts.saturating_sub(1);
        phone.state = State::Idle;
    }
}

/// Stores how the attempt went. Hands the link back when Telescope is quitting and it mustn't be kept.
fn finish(shared: &Shared, serial: &str, generation: u64, linked: Option<Arc<Link>>) -> Option<Arc<Link>> {
    {
        let mut phones = shared.phones.lock().unwrap();
        let phone = phones.entry(serial.to_string()).or_insert_with(Phone::new);
        if shared.quitting.load(Ordering::SeqCst) {
            phone.state = State::Idle;
            return linked;
        }
        match linked {
            Some(link) => {
                (phone.attempts, phone.failed_at, phone.known, phone.ended, phone.up_since) = (0, None, true, false, Instant::now());
                phone.state = State::Up(generation, link);
            }
            None => {
                phone.failed_at = Some(Instant::now());
                phone.state = State::Down;
            }
        }
        let place = shared.bus.place(serial);
        phone.sort_fall(&place, &shared.waits);
        if let Place::Accessory(seat) | Place::Normal(seat) = place {
            phone.seat = Some(seat);
        }
        phone.up()?;
    }
    // Forwards left from before the link go, so the next one takes it
    if let Some(gate) = shared.gate.get() {
        gate.drop_idle(serial);
    }
    None
}

/// How a phone is being asked for its link.
struct Ask {
    purpose: Purpose,
    prompt: Duration,
    give_up: Arc<AtomicBool>,
}

impl Ask {
    fn by_itself() -> Ask {
        Ask { purpose: Purpose::Link, prompt: Duration::ZERO, give_up: Arc::default() }
    }

    fn over(&self, shared: &Shared) -> bool {
        shared.quitting.load(Ordering::SeqCst) || self.give_up.load(Ordering::SeqCst)
    }
}

fn attempt(shared: &Arc<Shared>, serial: &str, ended: bool, ask: &Ask) -> Result<(), Fail> {
    let generation = {
        let mut phones = shared.phones.lock().unwrap();
        let phone = phones.entry(serial.to_string()).or_insert_with(Phone::new);
        phone.generation += 1;
        phone.generation
    };
    let failed = match try_link(shared, serial, generation, ended, ask) {
        Ok((link, claim)) => {
            log::info!("USB accessory link to {serial} is up");
            if let Some(link) = finish(shared, serial, generation, Some(Arc::new(link))) {
                link.close();
                let _ = shared.bus.reset(serial);
            }
            // Only now: a start waiting on the cable finds the link published
            drop(claim);
            return Ok(());
        }
        Err(e) => e,
    };
    match &failed {
        // The next offer finds the cable free, or doesn't. adb using it isn't the link failing either
        Fail::Busy | Fail::GivenUp | Fail::Debugging => not_a_try(shared, serial),
        Fail::Denied | Fail::Closed => {
            log::info!("USB accessory link isn't used: no permission to open the phone (the udev rule isn't installed)");
            // Asking again would only meet the same wall, until what this user may open changes
            let stamp = shared.bus.access_stamp();
            if let Some(phone) = shared.phones.lock().unwrap().get_mut(serial) {
                (phone.attempts, phone.denied) = (QUIET_ATTEMPTS, Some(stamp));
            }
            finish(shared, serial, generation, None);
        }
        e => {
            log::info!("USB accessory link to {serial} didn't come up: {e}");
            finish(shared, serial, generation, None);
            // Tried again at once when it's back, up to the usual number of tries
            if let (Fail::Absent, Some(phone)) = (e, shared.phones.lock().unwrap().get_mut(serial)) {
                phone.failed_at = phone.failed_at.filter(|_| phone.attempts >= QUIET_ATTEMPTS);
            }
        }
    }
    Err(failed)
}

/// A new link, and the cable still claimed when it was just switched.
type Linked = (Link, Option<SwitchClaim>);

fn try_link(shared: &Arc<Shared>, serial: &str, generation: u64, ended: bool, ask: &Ask) -> Result<Linked, Fail> {
    match shared.bus.place(serial) {
        Place::Absent => Err(Fail::Absent),
        Place::Normal(_) => switch_and_link(shared, serial, generation, ask),
        Place::Accessory(_) => {
            let link = open_link(shared, serial, generation)?;
            let wait = if ended { shared.waits.returning } else { shared.waits.attached };
            if link.handshake(wait, || ask.over(shared)) {
                return Ok((link, None));
            }
            drop(link);
            if ask.give_up.load(Ordering::SeqCst) {
                return Err(Fail::GivenUp);
            }
            // In accessory mode with nobody attached (the app was closed, or started after): back to normal mode and ask again
            to_normal(shared, serial)?;
            switch_and_link(shared, serial, generation, ask)
        }
    }
}

/// The phone's cable for a re-enumeration; Busy while a stream uses it. None when there's no forward table to ask.
fn claim(shared: &Shared, serial: &str) -> Result<Option<SwitchClaim>, Fail> {
    match shared.gate.get() {
        Some(gate) => gate.claim(serial, shared.waits.claim).map(Some).ok_or(Fail::Busy),
        None => Ok(None),
    }
}

fn wait_for_place(shared: &Shared, within: Duration, serial: &str, mut there: impl FnMut(Place) -> bool) -> bool {
    let until = Instant::now() + within;
    while Instant::now() < until {
        if there(shared.bus.place(serial)) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// Resets the phone out of accessory mode, holding the cable until it's back.
fn to_normal(shared: &Shared, serial: &str) -> Result<(), Fail> {
    // Quitting has stopped the streams, and the phone goes back whatever still holds a forward
    let _claim = if shared.quitting.load(Ordering::SeqCst) { None } else { claim(shared, serial)? };
    // Its next seat is this reset's doing: a link that ended before it ended with the phone still there
    if let Some(phone) = shared.phones.lock().unwrap().get_mut(serial) {
        phone.fell = None;
    }
    shared.bus.reset(serial)?;
    // Quitting only has to send it back, not see it arrive
    let back = |p: Place| matches!(p, Place::Normal(_)) || shared.quitting.load(Ordering::SeqCst);
    if wait_for_place(shared, shared.waits.reset, serial, back) {
        Ok(())
    } else {
        Err(Fail::Other("the phone didn't come back after a reset".into()))
    }
}

/// Asks a phone in its usual mode to switch and links it. Whatever goes wrong after asking, it's sent back.
fn switch_and_link(shared: &Arc<Shared>, serial: &str, generation: u64, ask: &Ask) -> Result<Linked, Fail> {
    if shared.quitting.load(Ordering::SeqCst) {
        return Err(Fail::Other("quitting".into()));
    }
    // Without permission it could be neither opened nor reset afterwards
    if !shared.bus.accessible() {
        return Err(Fail::NoRule);
    }
    // Asked last, right before the switch, whoever wanted it
    if !adb_leaves(shared.bus.debugging(serial), state_of(&shared.bus.adb_states(), serial)) {
        return Err(Fail::Debugging);
    }
    let mut claim = claim(shared, serial)?;
    let linked = link_switched(shared, serial, generation, &mut claim, ask);
    match linked {
        Ok(link) => Ok((link, claim)),
        Err(e) => {
            drop(claim);
            if matches!(shared.bus.place(serial), Place::Accessory(_)) {
                if matches!(e, Fail::Denied) {
                    *shared.refused.lock().unwrap() = Some(shared.bus.access_stamp());
                }
                // In use: adb works in accessory mode too, so it stays until the next offer
                if let Err(why) = to_normal(shared, serial) {
                    log::info!("The phone {serial} stays in accessory mode for now: {why}");
                }
            }
            Err(e)
        }
    }
}

fn link_switched(shared: &Arc<Shared>, serial: &str, generation: u64, claim: &mut Option<SwitchClaim>, ask: &Ask) -> Result<Link, Fail> {
    let over = || ask.over(shared);
    let had = shared.bus.place(serial);
    let mut sent = false;
    let asked = shared.bus.switch(serial, ask.purpose, &mut || {
        sent = !over();
        sent
    });
    if let Some(phone) = shared.phones.lock().unwrap().get_mut(serial).filter(|_| sent) {
        phone.switched = true;
    }
    if let Err(e) = asked {
        if !sent {
            return Err(match e {
                _ if ask.give_up.load(Ordering::SeqCst) => Fail::GivenUp,
                Fail::Denied => Fail::Closed,
                e => e,
            });
        }
        // The phone may have taken the request all the same, and switch a moment later
        log::info!("Asking {serial} to switch ended in an error, waiting to see whether it did: {e}");
    }
    // Waited for even when quitting: it has to be there to be sent back
    let mut back = None;
    wait_for_place(shared, shared.waits.switch, serial, |p| {
        match (&had, &p) {
            (Place::Normal(old), Place::Normal(new)) if old != new => { back.get_or_insert_with(Instant::now); }
            _ => back = None,
        }
        matches!(p, Place::Accessory(_)) || back.is_some_and(|at| at.elapsed() >= shared.waits.back)
    });
    match shared.bus.place(serial) {
        Place::Accessory(_) => {}
        // Out for a moment in the middle of it, and nobody's asking it to switch any more
        Place::Absent => return Err(Fail::Absent),
        Place::Normal(_) if back.is_some() => return Err(Fail::Absent),
        Place::Normal(_) => return Err(Fail::Other("the phone didn't come back as an accessory".into())),
    }
    let until = Instant::now() + shared.waits.prompt.max(ask.prompt);
    let mut link = open_link(shared, serial, generation)?;
    // An app that's been allowed before attaches by itself in this first wait, with the cable held for it
    let mut wait = shared.waits.attached;
    loop {
        if link.handshake(wait, over) {
            return Ok(link);
        }
        // The prompt may be waiting for a tap. adb works in accessory mode too, so streams needn't wait for it
        drop(claim.take());
        wait = until.saturating_duration_since(Instant::now());
        if over() {
            return Err(Fail::GivenUp);
        }
        if wait.is_zero() {
            return Err(Fail::NoAnswer);
        }
        if matches!(shared.bus.place(serial), Place::Absent) {
            return Err(Fail::Absent);
        }
        // Nobody reading the pipe ends the link; the app may still come
        if !link.alive() {
            drop(link);
            std::thread::sleep(Duration::from_millis(100));
            link = open_link(shared, serial, generation)?;
        }
    }
}

fn open_link(shared: &Arc<Shared>, serial: &str, generation: u64) -> Result<Link, Fail> {
    let (sink, source) = shared.bus.open(serial)?;
    let (weak, serial) = (Arc::downgrade(shared), serial.to_string());
    Ok(Link::new(sink, source, shared.timing, move || {
        // Whoever holds the link finds out when it is next asked; the state says so for the ones that ask
        let Some(shared) = weak.upgrade() else { return };
        link_ended(&shared, &serial, generation);
    }))
}

/// The link of this generation is gone, and its ports with it.
fn link_ended(shared: &Arc<Shared>, serial: &str, generation: u64) {
    retire(shared, serial, Some(generation));
}

/// Takes a link that's gone out of the phone's state, forwards and all: the given generation, or whichever has died.
fn retire(shared: &Arc<Shared>, serial: &str, generation: Option<u64>) {
    let (old, releasing) = {
        let mut phones = shared.phones.lock().unwrap();
        let Some(phone) = phones.get_mut(serial) else { return };
        if !matches!(&phone.state, State::Up(g, link) if generation.map_or_else(|| !link.alive(), |ours| *g == ours)) {
            return;
        }
        let old = std::mem::replace(&mut phone.state, State::Down);
        if let State::Up(_, link) = &old {
            phone.released = link.released();
            phone.releasing = phone.released && !shared.quitting.load(Ordering::SeqCst);
        }
        let lived = phone.up_since.elapsed();
        // One that worked is tried again at once, one that fell straight over waits like any failed try
        if lived >= shared.waits.healthy {
            phone.ended = true;
            phone.failed_at = None;
        } else {
            phone.failed_at = Some(Instant::now());
        }
        // One that keeps dying waits longer each time, however long each link just about lasted
        if lived >= shared.waits.stable {
            (phone.short, phone.loose, phone.fell, phone.not_before) = (0, 0, None, None);
        } else {
            phone.short += 1;
            phone.fell = Some((Instant::now(), phone.seat.clone()));
            phone.not_before = phone.rest(&shared.waits);
        }
        let ports = std::mem::take(&mut phone.ports);
        // Marked under this lock: whoever sees the new state finds the old forwards dead already
        if let Some(gate) = shared.gate.get() {
            gate.mark_dead(serial, &ports);
        }
        (old, phone.releasing)
    };
    // Outside the lock: both can call back into the state
    drop(old);
    if let Some(gate) = shared.gate.get() {
        gate.drop_idle(serial);
    }
    // The person wants the cable for files: the phone goes back to its usual mode, and isn't switched again
    if releasing {
        let work = Work::new(shared);
        let (shared, serial) = (shared.clone(), serial.to_string());
        std::thread::Builder::new().name("aoa-release".into()).spawn(move || {
            if let Err(why) = to_normal(&shared, &serial) {
                log::info!("The phone {serial} stays in accessory mode for now: {why}");
            }
            if let Some(phone) = shared.phones.lock().unwrap().get_mut(&serial) {
                phone.releasing = false;
            }
            drop(work);
        }).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::mux::tests::fake_phone;
    use telescope_core::link::CableRefused;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    /// A phone on a fake bus: where it is, whether its app is attached, and how often it was switched and reset.
    struct FakePhone {
        place: Mutex<&'static str>,
        seat: AtomicU32,
        app_attached: AtomicBool,
        denied: AtomicBool,
        /// Whether asking again makes the app attach (a closed app never does)
        attaches: AtomicBool,
        switches: AtomicU32,
        resets: AtomicU32,
        silent: Mutex<Vec<Arc<AtomicBool>>>,
        speakers: Mutex<Vec<std::sync::mpsc::Sender<Vec<u8>>>>,
        /// No udev rule: not to be switched at all.
        no_rule: AtomicBool,
        /// Switches all right, but the accessory can't be opened (no active seat, say).
        open_denied: AtomicBool,
        /// The request to switch waits here before it goes out, while this is on.
        switch_held: AtomicBool,
        /// Requests that were called off before they went out.
        not_sent: AtomicU32,
        reset_hangs: AtomicBool,
        /// How long a reset keeps the phone off the bus.
        reset_takes: AtomicU32,
        /// How long after the request that switches it the phone shows up as an accessory.
        appears_after: AtomicU32,
        /// It doesn't show up at all while this is on.
        appears_held: AtomicBool,
        /// The request reaches the phone and the transfer still ends in an error.
        start_errors: AtomicBool,
        /// Times more that the cable is out for a moment in the middle of a switch.
        pulled_in_switch: AtomicU32,
        access: AtomicU32,
        reset_fails: AtomicBool,
        tethers: AtomicBool,
        /// USB debugging is on: adb's interface is there.
        debugging: AtomicBool,
        /// What adb lists for it, if anything.
        adb_state: Mutex<Option<&'static str>>,
        asked_for: Mutex<Option<Purpose>>,
        /// Run once, from inside the next access_stamp.
        on_stamp: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl FakePhone {
        fn new(place: &'static str, attached: bool) -> Arc<FakePhone> {
            Arc::new(FakePhone {
                place: Mutex::new(place), seat: AtomicU32::new(1), app_attached: AtomicBool::new(attached), denied: AtomicBool::new(false),
                attaches: AtomicBool::new(true), switches: AtomicU32::new(0), resets: AtomicU32::new(0), silent: Mutex::default(), speakers: Mutex::default(),
                 no_rule: AtomicBool::new(false), open_denied: AtomicBool::new(false), switch_held: AtomicBool::new(false), not_sent: AtomicU32::new(0),
                 reset_hangs: AtomicBool::new(false), reset_takes: AtomicU32::new(0), appears_after: AtomicU32::new(0), appears_held: AtomicBool::new(false), start_errors: AtomicBool::new(false), pulled_in_switch: AtomicU32::new(0),
                access: AtomicU32::new(0), reset_fails: AtomicBool::new(false), tethers: AtomicBool::new(false), debugging: AtomicBool::new(false), adb_state: Mutex::default(),
                asked_for: Mutex::default(), on_stamp: Mutex::default(),
            })
        }

        fn at(&self) -> &'static str {
            *self.place.lock().unwrap()
        }

        /// The app is gone: nothing answers on any link, and nothing attaches until the phone is asked again.
        fn kill_app(&self) {
            self.app_attached.store(false, Ordering::SeqCst);
            for silent in self.silent.lock().unwrap().iter() {
                silent.store(true, Ordering::SeqCst);
            }
        }
    }

    impl FakePhone {
        /// The cable is out: the app's end is gone too, and the computer's reads end at once.
        fn unplug(&self) {
            self.kill_app();
            for speaker in self.speakers.lock().unwrap().iter() {
                let _ = speaker.send(Vec::new());
            }
        }

        /// The person taps "Use USB for files" on the phone.
        fn release(&self) {
            for speaker in self.speakers.lock().unwrap().iter() {
                let _ = speaker.send(wire::encode(wire::Kind::Release, 0, &[]));
            }
        }
    }

    struct FakeBus(Arc<FakePhone>);

    impl Bus for FakeBus {
        fn place(&self, _serial: &str) -> Place {
            let seat = Seat(self.0.seat.load(Ordering::SeqCst).to_string());
            match *self.0.place.lock().unwrap() {
                "accessory" => Place::Accessory(seat),
                "normal" => Place::Normal(seat),
                _ => Place::Absent,
            }
        }
        fn accessible(&self) -> bool {
            !self.0.no_rule.load(Ordering::SeqCst)
        }
        fn access_stamp(&self) -> u64 {
            let hook = self.0.on_stamp.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            self.0.access.load(Ordering::SeqCst).into()
        }
        fn phones(&self) -> Vec<CablePhone> {
            ["a", "s"].map(|serial| CablePhone { serial: serial.into(), name: "Pixel 8".into() }).into()
        }
        fn tethering(&self, _serial: &str) -> bool {
            self.0.tethers.load(Ordering::SeqCst)
        }
        fn debugging(&self, _serial: &str) -> bool {
            self.0.debugging.load(Ordering::SeqCst) && self.0.at() == "normal"
        }
        fn adb_states(&self) -> Vec<(String, String)> {
            self.0.adb_state.lock().unwrap().iter().map(|state| ("s".to_string(), state.to_string())).collect()
        }
        fn switch(&self, _serial: &str, purpose: Purpose, go: &mut dyn FnMut() -> bool) -> Result<(), Fail> {
            *self.0.asked_for.lock().unwrap() = Some(purpose);
            while self.0.switch_held.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
            if self.0.denied.load(Ordering::SeqCst) {
                return Err(Fail::Denied);
            }
            if !go() {
                self.0.not_sent.fetch_add(1, Ordering::SeqCst);
                return Err(Fail::Other("not sent".into()));
            }
            self.0.switches.fetch_add(1, Ordering::SeqCst);
            if self.0.pulled_in_switch.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                self.0.seat.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
            let (phone, after) = (self.0.clone(), self.0.appears_after.load(Ordering::SeqCst));
            let appear = move || {
                std::thread::sleep(Duration::from_millis(after.into()));
                while phone.appears_held.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                phone.seat.fetch_add(1, Ordering::SeqCst);
                *phone.place.lock().unwrap() = "accessory";
            };
            if after == 0 && !self.0.appears_held.load(Ordering::SeqCst) {
                appear();
            } else {
                std::thread::spawn(appear);
            }
            if self.0.start_errors.load(Ordering::SeqCst) {
                return Err(Fail::Other("start: the transfer failed".into()));
            }
            Ok(())
        }
        fn open(&self, _serial: &str) -> Result<(Box<dyn mux::Sink>, Box<dyn mux::Source>), Fail> {
            if self.0.open_denied.load(Ordering::SeqCst) {
                return Err(Fail::Denied);
            }
            let (sink, source, phone) = fake_phone();
            // An app that isn't attached takes nothing and answers nothing
            phone.silent.store(!self.0.app_attached.load(Ordering::SeqCst), Ordering::SeqCst);
            self.0.silent.lock().unwrap().push(phone.silent.clone());
            self.0.speakers.lock().unwrap().push(phone.to_host.clone());
            Ok((sink, source))
        }
        fn reset(&self, _serial: &str) -> Result<(), Fail> {
            if self.0.reset_hangs.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_secs(30));
            }
            if self.0.reset_fails.load(Ordering::SeqCst) {
                return Err(Fail::Other("reset: it didn't".into()));
            }
            self.0.resets.fetch_add(1, Ordering::SeqCst);
            *self.0.place.lock().unwrap() = "gone";
            std::thread::sleep(Duration::from_millis(self.0.reset_takes.load(Ordering::SeqCst).into()));
            *self.0.place.lock().unwrap() = "normal";
            self.0.seat.fetch_add(1, Ordering::SeqCst);
            self.0.app_attached.store(self.0.attaches.load(Ordering::SeqCst), Ordering::SeqCst);
            Ok(())
        }
    }

    fn rig(place: &'static str, attached: bool) -> (Accessories, Arc<FakePhone>) {
        let phone = FakePhone::new(place, attached);
        (Accessories::with_bus(Box::new(FakeBus(phone.clone())), None).quick(), phone)
    }

    fn wait_for(what: &str, ok: impl Fn() -> bool) {
        for _ in 0..2000 {
            if ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        panic!("never happened: {what}");
    }

    #[test]
    fn a_phone_in_its_usual_mode_is_switched_and_linked() {
        let (aoa, phone) = rig("normal", true);
        assert_eq!(aoa.forward("s", 7480), None, "nothing before the first offer");
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        assert_eq!(phone.switches.load(Ordering::SeqCst), 1);
        let port = aoa.forward("s", 7480).expect("a port");
        assert!(aoa.unforward(port));
        assert!(!aoa.unforward(port), "given back once");
    }

    fn wanted() -> Arc<AtomicBool> {
        Arc::default()
    }

    #[test]
    fn a_phone_nobody_paired_or_picked_is_never_switched() {
        let (aoa, phone) = rig("normal", true);
        assert_eq!(aoa.phones().len(), 2, "they can be listed");
        for _ in 0..3 {
            assert!(aoa.reachable(&[]).is_empty());
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!aoa.waiting());
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_remembered_phone_links_by_itself_without_adb() {
        let (aoa, phone) = rig("normal", true);
        aoa.remember(["s".to_string()]);
        assert!(aoa.waiting());
        aoa.reachable(&[]);
        wait_for("linked", || aoa.reachable(&[]) == ["s"]);
        assert_eq!(*phone.asked_for.lock().unwrap(), Some(Purpose::Link), "its app stays out of the way");
        assert!(!aoa.waiting());
        // Plugged in again later
        phone.kill_app();
        *phone.place.lock().unwrap() = "gone";
        wait_for("gone", || !aoa.linked("s"));
        aoa.reachable(&[]);
        *phone.place.lock().unwrap() = "normal";
        phone.seat.fetch_add(1, Ordering::SeqCst);
        phone.app_attached.store(true, Ordering::SeqCst);
        wait_for("linked again", || aoa.reachable(&[]) == ["s"]);
    }

    #[test]
    fn a_remembered_phone_adb_lists_is_left_to_the_check_over_adb() {
        let (aoa, phone) = rig("normal", true);
        aoa.remember(["s".to_string()]);
        aoa.reachable(&[("s".into(), "device".into())]);
        settle(&aoa);
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0);
        aoa.reachable(&[("s".into(), "unauthorized".into())]);
        wait_for("linked", || aoa.linked("s"));
    }

    #[test]
    fn adb_leaves_a_phone_only_when_it_cant_use_it() {
        assert!(adb_leaves(false, None), "debugging off");
        assert!(!adb_leaves(true, Some("device")));
        assert!(!adb_leaves(false, Some("device")), "listed is enough, whatever the interfaces say");
        assert!(!adb_leaves(true, Some("offline")), "adb is connecting to it");
        assert!(!adb_leaves(true, Some("authorizing")));
        assert!(adb_leaves(true, Some("unauthorized")), "nobody allowed this computer");
        assert!(adb_leaves(true, Some("no permissions (missing udev rules?)")));
        assert!(!adb_leaves(true, None), "debugging on and adb not listing it: adb starting again, or another adb has it");
    }

    #[test]
    fn a_phone_adb_uses_is_never_switched() {
        let (aoa, phone) = rig("normal", true);
        phone.debugging.store(true, Ordering::SeqCst);
        *phone.adb_state.lock().unwrap() = Some("device");
        aoa.remember(["s".to_string()]);
        // Listed as usable, then adb restarting (another adb of another version, say) and listing nothing for a moment
        aoa.reachable(&[("s".into(), "device".into())]);
        aoa.reachable(&[("s".into(), "offline".into())]);
        aoa.reachable(&[]);
        // A try that got under way before adb listed it stops right before the switch
        aoa.offer("s");
        settle(&aoa);
        let why = aoa.link_now("s", Purpose::Pair, wanted()).unwrap_err();
        assert_eq!(why.refused(|| CableAccess::Allowed), CableRefused::Debugging, "picked in Telescope app over USB");
        *phone.adb_state.lock().unwrap() = None;
        assert!(matches!(aoa.link_now("s", Purpose::Pair, wanted()), Err(Fail::Debugging)), "adb not listing it doesn't make it free");
        assert_eq!((phone.switches.load(Ordering::SeqCst), aoa.linked("s")), (0, false));
        assert!(aoa.waiting(), "nothing counted against it once adb lets go");
    }

    #[test]
    fn a_remembered_phone_with_debugging_on_that_this_computer_may_not_use_links() {
        let (aoa, phone) = rig("normal", true);
        phone.debugging.store(true, Ordering::SeqCst);
        *phone.adb_state.lock().unwrap() = Some("unauthorized");
        aoa.remember(["s".to_string()]);
        aoa.reachable(&[("s".into(), "unauthorized".into())]);
        wait_for("linked", || aoa.linked("s"));
    }

    #[test]
    fn a_phone_that_shares_its_internet_over_the_cable_isnt_switched_by_itself() {
        let (aoa, phone) = rig("normal", true);
        phone.tethers.store(true, Ordering::SeqCst);
        aoa.remember(["s".to_string()]);
        aoa.reachable(&[]);
        settle(&aoa);
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0);
        assert!(aoa.link_now("s", Purpose::Link, wanted()).is_ok(), "somebody picked it");
    }

    #[test]
    fn a_forgotten_phone_isnt_asked_again() {
        let (aoa, phone) = rig("normal", true);
        aoa.remember(["s".to_string()]);
        aoa.reachable(&[]);
        wait_for("linked", || aoa.linked("s"));
        aoa.remember([]);
        phone.kill_app();
        wait_for("noticed", || !aoa.linked("s"));
        aoa.reachable(&[]);
        settle(&aoa);
        assert_eq!((phone.switches.load(Ordering::SeqCst), aoa.linked("s")), (1, false));
    }

    #[test]
    fn a_picked_phone_is_asked_however_the_tries_before_went() {
        let (aoa, phone) = rig("normal", false);
        let aoa = aoa.waits(|w| w.cooldown = Duration::from_secs(60));
        phone.attaches.store(false, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("turned down", || phone.resets.load(Ordering::SeqCst) == 1);
        assert!(matches!(aoa.link_now("s", Purpose::Pair, wanted()), Err(Fail::NoAnswer)));
        assert_eq!((phone.at(), phone.switches.load(Ordering::SeqCst)), ("normal", 2), "and it's sent back");
        phone.app_attached.store(true, Ordering::SeqCst);
        assert!(aoa.link_now("s", Purpose::Pair, wanted()).is_ok() && aoa.linked("s"));
        assert_eq!(*phone.asked_for.lock().unwrap(), Some(Purpose::Pair));
        assert!(aoa.link_now("s", Purpose::Pair, wanted()).is_ok(), "linked already");
        assert_eq!(phone.switches.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_picked_phone_that_cant_be_linked_says_why() {
        let says = |change: &dyn Fn(&FakePhone)| {
            let (aoa, phone) = rig("normal", true);
            change(&phone);
            let why = aoa.link_now("s", Purpose::Pair, wanted()).unwrap_err().refused(|| CableAccess::NoRule);
            (why, phone.switches.load(Ordering::SeqCst), phone.at())
        };
        assert_eq!(says(&|p| p.no_rule.store(true, Ordering::SeqCst)), (CableRefused::NoRule, 0, "normal"));
        assert_eq!(says(&|p| p.denied.store(true, Ordering::SeqCst)), (CableRefused::Closed, 0, "normal"));
        assert_eq!(says(&|p| *p.place.lock().unwrap() = "gone"), (CableRefused::Unplugged, 0, "gone"));
        let (aoa, _) = rig("normal", true);
        let (tunnels, _) = tunnels_for(&aoa);
        tunnels.acquire("s", 8080).unwrap();
        assert!(matches!(aoa.link_now("s", Purpose::Pair, wanted()), Err(Fail::Busy)), "a stream runs over the cable");
        assert_eq!(Fail::NoRule.refused(|| CableAccess::SeatOnly), CableRefused::SeatOnly);
    }

    #[test]
    fn a_picked_phone_that_wasnt_paired_goes_back_and_is_left_alone() {
        let (aoa, phone) = rig("normal", true);
        aoa.link_now("s", Purpose::Pair, wanted()).unwrap();
        aoa.let_go("s");
        assert_eq!((aoa.linked("s"), phone.at()), (false, "normal"));
        aoa.reachable(&[]);
        settle(&aoa);
        assert_eq!(phone.switches.load(Ordering::SeqCst), 1, "nobody paired it, so nothing asks it again");
        aoa.link_now("s", Purpose::Pair, wanted()).unwrap();
        aoa.remember(["s".to_string()]);
        aoa.let_go("s");
        assert!(aoa.linked("s"), "paired meanwhile: it stays");
    }

    #[test]
    fn giving_up_on_a_picked_phone_sends_it_back_at_once() {
        let (aoa, phone) = rig("normal", false);
        let aoa = aoa.waits(|w| w.picked = Duration::from_secs(30));
        phone.attaches.store(false, Ordering::SeqCst);
        let give_up = wanted();
        let stop = give_up.clone();
        std::thread::scope(|s| {
            let picked = s.spawn(|| aoa.link_now("s", Purpose::Pair, stop));
            wait_for("switched", || phone.at() == "accessory");
            give_up.store(true, Ordering::SeqCst);
            let before = Instant::now();
            assert!(matches!(picked.join().unwrap(), Err(Fail::GivenUp)));
            assert!(before.elapsed() < Duration::from_secs(5));
        });
        assert_eq!(phone.at(), "normal");
    }

    #[test]
    fn a_port_adb_gave_is_not_ours_to_remove() {
        let (aoa, _) = rig("normal", true);
        assert!(!aoa.unforward(41000));
    }

    #[test]
    fn a_phone_left_in_accessory_mode_with_its_app_attached_is_linked_without_a_switch() {
        let (aoa, phone) = rig("accessory", true);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        assert_eq!((phone.switches.load(Ordering::SeqCst), phone.resets.load(Ordering::SeqCst)), (0, 0));
    }

    #[test]
    fn a_phone_left_in_accessory_mode_with_no_app_attached_is_reset_and_asked_again() {
        let (aoa, phone) = rig("accessory", false);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        assert_eq!((phone.resets.load(Ordering::SeqCst), phone.switches.load(Ordering::SeqCst)), (1, 1));
    }

    #[test]
    fn a_prompt_nobody_answers_leaves_adb_in_charge_and_stops_after_a_few_tries() {
        let (aoa, phone) = rig("normal", false);
        let aoa = aoa.waits(|w| (w.prompt, w.attached) = (Duration::from_millis(100), Duration::from_millis(100)));
        phone.attaches.store(false, Ordering::SeqCst);
        for _ in 0..8 {
            aoa.offer("s");
            settle(&aoa);
        }
        assert!(!aoa.linked("s"));
        assert_eq!(aoa.forward("s", 7480), None);
        // The first try asks; the next ones find it in accessory mode, reset it and ask again
        assert!(phone.switches.load(Ordering::SeqCst) <= 1 + QUIET_ATTEMPTS, "gave up after a few tries");
    }

    #[test]
    fn no_permission_is_quiet_and_not_retried() {
        let (aoa, phone) = rig("normal", true);
        phone.denied.store(true, Ordering::SeqCst);
        aoa.offer("s");
        settle(&aoa);
        aoa.offer("s");
        settle(&aoa);
        assert!(!aoa.linked("s"));
        assert_eq!(aoa.forward("s", 7480), None);
        phone.denied.store(false, Ordering::SeqCst);
        aoa.offer("s");
        settle(&aoa);
        assert!(!aoa.linked("s"), "not asked again while this phone stays plugged in");
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn an_app_that_dies_while_linked_ends_the_link_and_a_new_offer_recovers_it() {
        let (aoa, phone) = rig("normal", true);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        let port = aoa.forward("s", 7480).unwrap();
        phone.kill_app();
        wait_for("noticed", || !aoa.linked("s"));
        assert_eq!(aoa.forward("s", 7480), None);
        // The adb forward is the one to use meanwhile, and giving this port back is still ours to do
        assert!(aoa.unforward(port));
        aoa.offer("s");
        wait_for("linked again", || aoa.linked("s"));
        assert!(phone.resets.load(Ordering::SeqCst) >= 1, "reset, then asked again");
    }

    #[test]
    fn a_quick_unplug_and_replug_links_again() {
        let (aoa, phone) = rig("normal", true);
        aoa.remember(["s".to_string()]);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        phone.kill_app();
        *phone.place.lock().unwrap() = "gone";
        wait_for("ended", || !aoa.linked("s"));
        aoa.offer("s");
        *phone.place.lock().unwrap() = "normal";
        phone.seat.fetch_add(1, Ordering::SeqCst);
        phone.app_attached.store(true, Ordering::SeqCst);
        assert!(aoa.waiting());
        aoa.offer("s");
        wait_for("linked again", || aoa.linked("s"));
        assert_eq!(phone.switches.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_phone_that_lets_go_is_sent_back_and_left_alone_until_unplugged() {
        let (aoa, phone) = rig("normal", true);
        aoa.remember(["s".to_string()]);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        phone.reset_takes.store(200, Ordering::SeqCst);
        phone.release();
        // Looked at the whole time it's off the bus, as the window does every few seconds
        wait_for("sent back", || {
            let back = !aoa.linked("s") && phone.at() == "normal";
            aoa.offer("s");
            aoa.waiting();
            back
        });
        assert!(phone.resets.load(Ordering::SeqCst) >= 1);
        for _ in 0..5 {
            aoa.offer("s");
            std::thread::sleep(Duration::from_millis(30));
        }
        assert_eq!(phone.switches.load(Ordering::SeqCst), 1);
        assert!(!aoa.waiting());
        // Unplugged and plugged in again it's offered the link as before
        *phone.place.lock().unwrap() = "gone";
        assert!(!aoa.waiting());
        *phone.place.lock().unwrap() = "normal";
        assert!(aoa.waiting());
        // Picked by hand on the computer it links again
        aoa.link_now("s", Purpose::Link, wanted()).unwrap();
        assert!(aoa.linked("s"));
    }

    #[test]
    fn a_phone_left_alone_for_its_files_can_change_its_usb_mode() {
        let (aoa, phone) = rig("normal", true);
        let aoa = aoa.waits(|w| w.unplugged = Duration::from_millis(400));
        let looks = || {
            aoa.offer("s");
            aoa.waiting()
        };
        aoa.remember(["s".to_string()]);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        phone.release();
        wait_for("sent back", || !aoa.linked("s") && phone.at() == "normal");
        // The person picks File transfer, then Photos: off the bus for a moment each time, and back in another seat
        for _ in 0..2 {
            *phone.place.lock().unwrap() = "gone";
            assert!(!looks());
            phone.seat.fetch_add(1, Ordering::SeqCst);
            *phone.place.lock().unwrap() = "normal";
            assert!(!looks(), "the cable was given back for files");
        }
        settle(&aoa);
        assert_eq!((phone.switches.load(Ordering::SeqCst), phone.at()), (1, "normal"));
        // Really unplugged it's offered the link again
        *phone.place.lock().unwrap() = "gone";
        looks();
        std::thread::sleep(Duration::from_millis(500));
        looks();
        *phone.place.lock().unwrap() = "normal";
        assert!(looks());
        wait_for("linked again", || aoa.linked("s"));
    }

    #[test]
    fn a_phone_off_the_bus_is_forgotten_and_tried_afresh_when_it_comes_back() {
        let (aoa, phone) = rig("normal", false);
        aoa.offer("s");
        settle(&aoa);
        *phone.place.lock().unwrap() = "gone";
        aoa.offer("s");
        *phone.place.lock().unwrap() = "normal";
        phone.seat.fetch_add(1, Ordering::SeqCst);
        phone.app_attached.store(true, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
    }

    #[test]
    fn only_the_named_phone_is_ever_touched() {
        let phone = FakePhone::new("normal", true);
        let aoa = Accessories::with_bus(Box::new(FakeBus(phone.clone())), Some("mine".into())).quick();
        aoa.offer("someone-elses");
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0);
        assert!(!aoa.linked("someone-elses"));
        aoa.offer("mine");
        wait_for("linked", || aoa.linked("mine"));
    }

    #[test]
    fn quitting_sends_a_linked_phone_back_to_its_usual_mode() {
        let (aoa, phone) = rig("normal", true);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        aoa.shutdown(Instant::now() + Duration::from_secs(1));
        assert_eq!(phone.resets.load(Ordering::SeqCst), 1);
        assert!(!aoa.linked("s"));
    }

    /// The forward table over a fake adb, with this cable link deciding through its gate.
    fn tunnels_for(aoa: &Accessories) -> (Arc<crate::phones::UsbTunnels>, Arc<Mutex<Vec<String>>>) {
        let calls: Arc<Mutex<Vec<String>>> = Arc::default();
        let (opened, removed) = (calls.clone(), calls.clone());
        let tunnels = crate::phones::UsbTunnels::new(move |_, remote| {
            opened.lock().unwrap().push(format!("adb forward {remote}"));
            Some(39000)
        }, move |_, local| removed.lock().unwrap().push(format!("adb remove {local}"))).with_linger(7480, Duration::from_secs(30));
        aoa.set_gate(tunnels.gate());
        (Arc::new(tunnels), calls)
    }

    /// Until every try and reset that was begun is over.
    fn settle(aoa: &Accessories) {
        wait_for("nothing under way", || *aoa.shared.working.lock().unwrap() == 0);
    }

    /// As if the last try had failed that much earlier.
    fn age(aoa: &Accessories, by: Duration) {
        aoa.shared.phones.lock().unwrap().get_mut("s").unwrap().failed_at.iter_mut().for_each(|at| *at -= by);
    }

    #[test]
    fn a_phone_this_user_couldnt_open_is_never_switched() {
        let (aoa, phone) = rig("normal", true);
        phone.no_rule.store(true, Ordering::SeqCst);
        aoa.offer("s");
        settle(&aoa);
        assert_eq!((phone.switches.load(Ordering::SeqCst), phone.at()), (0, "normal"));
        // The rule is set up: the next offer goes ahead
        phone.no_rule.store(false, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
    }

    #[test]
    fn a_switch_nobody_answers_ends_back_in_the_usual_mode() {
        let (aoa, phone) = rig("normal", false);
        phone.attaches.store(false, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("switched and back", || phone.resets.load(Ordering::SeqCst) == 1 && phone.at() == "normal");
        assert_eq!(phone.switches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_phone_that_cant_be_opened_after_the_switch_is_sent_back_and_not_asked_again() {
        let (aoa, phone) = rig("normal", true);
        phone.open_denied.store(true, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("sent back", || phone.resets.load(Ordering::SeqCst) == 1 && phone.at() == "normal");
        // Plugged in again, or another phone: the same wall
        phone.seat.fetch_add(1, Ordering::SeqCst);
        aoa.offer("s");
        aoa.offer("other");
        settle(&aoa);
        assert_eq!(phone.switches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn no_switch_while_a_stream_holds_the_cable_or_is_starting() {
        let (aoa, phone) = rig("normal", true);
        let (tunnels, _) = tunnels_for(&aoa);
        tunnels.acquire("s", 8080).unwrap();
        aoa.offer("s");
        settle(&aoa);
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0, "a stream is running over adb");
        tunnels.release("s", 8080);
        let starting = tunnels.hold_off_switching();
        aoa.offer("s");
        settle(&aoa);
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0, "a stream is starting");
        drop(starting);
        // Those didn't count as tries
        for _ in 0..QUIET_ATTEMPTS {
            let held = tunnels.acquire("s", 8080).unwrap();
            aoa.offer("s");
            settle(&aoa);
            tunnels.release("s", 8080);
            assert_eq!(held, 39000);
        }
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
    }

    #[test]
    fn a_forward_asked_for_during_a_switch_waits_and_the_old_ones_are_gone() {
        let (aoa, phone) = rig("normal", true);
        let (tunnels, calls) = tunnels_for(&aoa);
        // A lingering adb forward from the check that offered the phone the link
        tunnels.acquire("s", 7480).unwrap();
        tunnels.release("s", 7480);
        phone.switch_held.store(true, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("a switch under way", || phone.asked_for.lock().unwrap().is_some());
        let asking = std::thread::spawn(move || tunnels.acquire("s", 7480).unwrap());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!asking.is_finished(), "handed out a forward mid-switch");
        phone.switch_held.store(false, Ordering::SeqCst);
        asking.join().unwrap();
        assert_eq!(*calls.lock().unwrap(), ["adb forward 7480", "adb remove 39000", "adb forward 7480"]);
    }

    #[test]
    fn a_link_that_ends_lets_the_phone_be_switched_even_with_its_forwards_still_held() {
        let (aoa, phone) = rig("normal", true);
        let aoa = Arc::new(aoa);
        let cable = aoa.clone();
        let tunnels = crate::phones::UsbTunnels::new(move |serial, remote| cable.forward(serial, remote).or(Some(39000)), |_, _| {});
        aoa.set_gate(tunnels.gate());
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        let over_the_cable = tunnels.acquire("s", 8080).unwrap();
        assert_ne!(over_the_cable, 39000);
        phone.kill_app();
        wait_for("noticed", || !aoa.linked("s"));
        wait_for("a forward through the dead link to go", || tunnels.held_port("s", 8080).is_none());
        aoa.offer("s");
        wait_for("linked again", || aoa.linked("s"));
        // The stream's holder and a new one, over the new link
        let again = tunnels.acquire("s", 8080).unwrap();
        assert!(again != over_the_cable && again != 39000);
        tunnels.release("s", 8080);
        assert_eq!(tunnels.held_port("s", 8080), Some(again));
        tunnels.release("s", 8080);
        assert_eq!(tunnels.held_port("s", 8080), None);
    }

    #[test]
    fn a_link_that_worked_is_tried_again_at_once_and_a_failed_try_is_not() {
        let (aoa, phone) = rig("normal", true);
        let aoa = aoa.waits(|w| w.cooldown = Duration::from_secs(60));
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        phone.kill_app();
        wait_for("noticed", || !aoa.linked("s"));
        aoa.offer("s");
        wait_for("linked again", || aoa.linked("s"));
        // This one falls over before it counts as working, and the next try after it fails
        phone.attaches.store(false, Ordering::SeqCst);
        phone.kill_app();
        wait_for("noticed", || !aoa.linked("s"));
        aoa.offer("s");
        wait_for("sent back", || phone.at() == "normal");
        settle(&aoa);
        let tried = phone.switches.load(Ordering::SeqCst);
        age(&aoa, Duration::from_secs(50));
        aoa.offer("s");
        settle(&aoa);
        assert_eq!(phone.switches.load(Ordering::SeqCst), tried, "cooling down");
        // Plugged in again: no waiting
        phone.attaches.store(true, Ordering::SeqCst);
        phone.app_attached.store(true, Ordering::SeqCst);
        phone.seat.fetch_add(1, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("linked after replug", || aoa.linked("s"));
    }

    #[test]
    fn a_link_that_fell_straight_over_waits_like_a_failed_try() {
        let (aoa, phone) = rig("normal", true);
        let aoa = aoa.waits(|w| (w.cooldown, w.healthy) = (Duration::from_secs(60), Duration::from_secs(60)));
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        phone.kill_app();
        wait_for("noticed", || !aoa.linked("s"));
        age(&aoa, Duration::from_secs(50));
        aoa.offer("s");
        settle(&aoa);
        assert_eq!(phone.resets.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_phone_linked_before_is_relinked_when_adb_stops_listing_it() {
        let (aoa, phone) = rig("normal", true);
        let listed = [("s".to_string(), "device".to_string())];
        assert!(aoa.reachable(&[]).is_empty(), "nothing is known yet");
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        assert_eq!(aoa.reachable(&[]), ["s"]);
        // Unplugged, then back with debugging switched off
        phone.kill_app();
        wait_for("noticed", || !aoa.linked("s"));
        *phone.place.lock().unwrap() = "gone";
        assert!(aoa.reachable(&[]).is_empty());
        *phone.place.lock().unwrap() = "normal";
        phone.seat.fetch_add(1, Ordering::SeqCst);
        phone.app_attached.store(true, Ordering::SeqCst);
        // While adb lists it, its own check does the offering
        aoa.reachable(&listed);
        settle(&aoa);
        assert!(!aoa.linked("s"));
        aoa.reachable(&[]);
        wait_for("linked again", || aoa.linked("s"));
    }

    #[test]
    fn quitting_doesnt_wait_for_a_phone_that_hangs() {
        let (aoa, phone) = rig("normal", true);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        phone.reset_hangs.store(true, Ordering::SeqCst);
        let before = Instant::now();
        aoa.shutdown(Instant::now() + Duration::from_secs(1));
        assert!(before.elapsed() < Duration::from_secs(5), "waited {:?}", before.elapsed());
    }

    #[test]
    fn quitting_undoes_a_switch_under_way() {
        for (appears_after, attached) in [(300, true), (0, false)] {
            let (aoa, phone) = rig("normal", attached);
            let aoa = aoa.waits(|w| w.prompt = Duration::from_secs(20));
            phone.appears_after.store(appears_after, Ordering::SeqCst);
            aoa.offer("s");
            wait_for("the request to go out", || phone.switches.load(Ordering::SeqCst) == 1);
            let deadline = Instant::now() + Duration::from_secs(20);
            aoa.shutdown(deadline);
            assert!(Instant::now() < deadline, "waited for longer than the switch took");
            assert_eq!((phone.at(), phone.resets.load(Ordering::SeqCst)), ("normal", 1));
            assert!(!aoa.linked("s"));
            aoa.offer("s");
            settle(&aoa);
            assert_eq!(phone.switches.load(Ordering::SeqCst), 1, "nothing is switched after quitting");
        }
    }

    #[test]
    fn nothing_is_switched_when_quitting_starts_before_the_request_goes_out() {
        let (aoa, phone) = rig("normal", true);
        phone.switch_held.store(true, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("a switch under way", || phone.asked_for.lock().unwrap().is_some());
        aoa.shutdown(Instant::now());
        phone.switch_held.store(false, Ordering::SeqCst);
        wait_for("the request to be called off or sent", || phone.not_sent.load(Ordering::SeqCst) + phone.switches.load(Ordering::SeqCst) == 1);
        assert_eq!((phone.switches.load(Ordering::SeqCst), phone.at()), (0, "normal"));
    }

    #[test]
    fn a_switch_slower_than_shutdown_is_still_undone_before_the_process_ends() {
        let (aoa, phone) = rig("normal", true);
        phone.appears_held.store(true, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("the request to go out", || phone.switches.load(Ordering::SeqCst) == 1);
        // It would wait for the phone for good if it didn't keep to its deadline
        aoa.shutdown(Instant::now() + Duration::from_millis(100));
        assert_eq!(phone.resets.load(Ordering::SeqCst), 0);
        phone.appears_held.store(false, Ordering::SeqCst);
        aoa.finish_rollbacks();
        assert_eq!((phone.at(), phone.resets.load(Ordering::SeqCst)), ("normal", 1));
    }

    #[test]
    fn a_request_that_ends_in_an_error_may_still_switch_the_phone() {
        for attached in [true, false] {
            let (aoa, phone) = rig("normal", attached);
            phone.attaches.store(false, Ordering::SeqCst);
            phone.start_errors.store(true, Ordering::SeqCst);
            phone.appears_after.store(150, Ordering::SeqCst);
            aoa.offer("s");
            if attached {
                wait_for("linked", || aoa.linked("s"));
            } else {
                wait_for("sent back", || phone.resets.load(Ordering::SeqCst) == 1 && phone.at() == "normal");
            }
        }
    }

    #[test]
    fn a_start_waiting_on_the_cable_finds_the_link_it_waited_for() {
        let (aoa, phone) = rig("normal", true);
        let (tunnels, _) = tunnels_for(&aoa);
        phone.switch_held.store(true, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("a switch under way", || phone.asked_for.lock().unwrap().is_some());
        // Holds up the moment the link is published
        let publishing = aoa.shared.phones.lock().unwrap();
        phone.switch_held.store(false, Ordering::SeqCst);
        let (done, settled) = std::sync::mpsc::channel();
        let waiting = tunnels.clone();
        std::thread::spawn(move || {
            waiting.settle();
            done.send(()).unwrap();
        });
        assert!(settled.recv_timeout(Duration::from_millis(800)).is_err(), "the cable was let go before the link was there");
        drop(publishing);
        settled.recv_timeout(Duration::from_secs(20)).expect("let go");
        assert!(aoa.linked("s"));
    }

    fn current_link(aoa: &Accessories) -> Arc<Link> {
        aoa.shared.phones.lock().unwrap()["s"].up().expect("linked").clone()
    }

    #[test]
    fn a_dead_link_is_taken_down_before_another_offer_replaces_it() {
        let (aoa, _) = rig("normal", true);
        let aoa = Arc::new(aoa.waits(|w| (w.cooldown, w.healthy) = (Duration::from_secs(60), Duration::from_secs(60))));
        let cable = aoa.clone();
        let tunnels = crate::phones::UsbTunnels::new(move |serial, remote| cable.forward(serial, remote).or(Some(39000)), |_, _| {});
        aoa.set_gate(tunnels.gate());
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        tunnels.acquire("s", 8080).unwrap();
        // Dead, and nobody told yet
        current_link(&aoa).die_unheard();
        aoa.offer("s");
        assert_eq!(tunnels.held_port("s", 8080), None, "a forward through a dead link isn't one");
        assert!(aoa.shared.phones.lock().unwrap()["s"].failed_at.is_some(), "it fell over, so the next try waits");
    }

    #[test]
    fn a_forward_through_a_link_that_ends_while_it_opens_isnt_handed_out() {
        let (aoa, phone) = rig("normal", true);
        let aoa = Arc::new(aoa);
        let (cable, app) = (aoa.clone(), phone.clone());
        let tunnels = crate::phones::UsbTunnels::new(move |serial, remote| {
            let port = cable.forward(serial, remote);
            if port.is_some() {
                app.kill_app();
                wait_for("noticed", || !cable.linked(serial));
                // Long enough for the link's end to have been told
                std::thread::sleep(Duration::from_millis(100));
            }
            port.or(Some(39000))
        }, |_, _| {});
        aoa.set_gate(tunnels.gate());
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        assert_eq!(tunnels.acquire("s", 8080), Some(39000));
    }

    #[test]
    fn a_refusal_is_tried_again_once_what_this_user_may_open_changes() {
        let (aoa, phone) = rig("normal", true);
        phone.open_denied.store(true, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("sent back", || phone.resets.load(Ordering::SeqCst) == 1 && phone.at() == "normal");
        phone.open_denied.store(false, Ordering::SeqCst);
        aoa.offer("s");
        settle(&aoa);
        assert_eq!(phone.switches.load(Ordering::SeqCst), 1, "nothing changed");
        phone.access.fetch_add(1, Ordering::SeqCst);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
    }

    #[test]
    fn links_that_keep_dying_soon_after_they_come_up_are_tried_less_often() {
        let (aoa, phone) = rig("normal", true);
        let aoa = aoa.waits(|w| (w.cooldown, w.stable) = (Duration::from_secs(60), Duration::from_secs(60)));
        for _ in 0..SHORT_LINKS {
            aoa.offer("s");
            wait_for("linked", || aoa.linked("s"));
            phone.kill_app();
            wait_for("noticed", || !aoa.linked("s"));
        }
        let tried = phone.switches.load(Ordering::SeqCst);
        aoa.offer("s");
        // Plugged out and in again, as a bad cable does
        *phone.place.lock().unwrap() = "gone";
        aoa.offer("s");
        *phone.place.lock().unwrap() = "normal";
        phone.seat.fetch_add(1, Ordering::SeqCst);
        aoa.offer("s");
        settle(&aoa);
        assert!(!aoa.linked("s"));
        assert_eq!(phone.switches.load(Ordering::SeqCst), tried, "backing off");
    }

    /// One pull of the cable with the app fine, seen by an offer meanwhile or not, and the cable back in.
    fn pull_and_plug(aoa: &Accessories, phone: &FakePhone, seen: bool) {
        *phone.place.lock().unwrap() = "gone";
        phone.unplug();
        wait_for("noticed", || !aoa.linked("s"));
        if seen {
            aoa.offer("s");
        }
        phone.seat.fetch_add(1, Ordering::SeqCst);
        phone.app_attached.store(true, Ordering::SeqCst);
        *phone.place.lock().unwrap() = "normal";
    }

    fn waits(aoa: &Accessories) -> bool {
        aoa.shared.phones.lock().unwrap()["s"].not_before.is_some()
    }

    #[test]
    fn a_loose_plug_is_linked_again_at_once() {
        for seen in [true, false] {
            let (aoa, phone) = rig("normal", true);
            let aoa = aoa.waits(|w| (w.cooldown, w.stable) = (Duration::from_secs(60), Duration::from_secs(60)));
            for _ in 0..LOOSE_LINKS {
                aoa.offer("s");
                wait_for("linked", || aoa.linked("s"));
                pull_and_plug(&aoa, &phone, seen);
            }
            let tried = phone.switches.load(Ordering::SeqCst);
            aoa.offer("s");
            settle(&aoa);
            assert!(aoa.keeps_dropping("s"));
            assert_eq!(phone.switches.load(Ordering::SeqCst), tried, "one that never stops waits too");
        }
    }

    #[test]
    fn a_cable_pulled_during_a_switch_is_tried_again_at_once() {
        let (aoa, phone) = rig("normal", true);
        let aoa = aoa.waits(|w| (w.cooldown, w.switch) = (Duration::from_secs(60), Duration::from_secs(60)));
        phone.pulled_in_switch.store(1, Ordering::SeqCst);
        wait_for("linked", || {
            aoa.offer("s");
            aoa.linked("s")
        });
        assert_eq!(phone.switches.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_phone_that_never_switches_is_left_alone_after_three_tries() {
        let (aoa, phone) = rig("normal", true);
        let aoa = aoa.waits(|w| (w.cooldown, w.switch) = (Duration::from_secs(60), Duration::from_secs(60)));
        phone.pulled_in_switch.store(u32::MAX, Ordering::SeqCst);
        for _ in 0..40 {
            aoa.offer("s");
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(phone.switches.load(Ordering::SeqCst), QUIET_ATTEMPTS);
    }

    #[test]
    fn pulling_the_cable_doesnt_make_up_for_links_that_fell_over() {
        let (aoa, phone) = rig("normal", true);
        let aoa = aoa.waits(|w| (w.cooldown, w.stable) = (Duration::from_secs(60), Duration::from_secs(60)));
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        pull_and_plug(&aoa, &phone, true);
        for n in 0..SHORT_LINKS {
            assert!(!waits(&aoa), "after {n}");
            aoa.offer("s");
            wait_for("linked", || aoa.linked("s"));
            phone.kill_app();
            wait_for("noticed", || !aoa.linked("s"));
        }
        assert!(waits(&aoa));
    }

    #[test]
    fn a_link_dying_while_an_offer_looks_is_not_overwritten() {
        let (aoa, phone) = rig("normal", true);
        let aoa = Arc::new(aoa);
        let cable = aoa.clone();
        let tunnels = crate::phones::UsbTunnels::new(move |serial, remote| cable.forward(serial, remote).or(Some(39000)), |_, _| {});
        aoa.set_gate(tunnels.gate());
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        tunnels.acquire("s", 8080).unwrap();
        // Dies after the offer has looked for a dead link and before it looks at the state
        *aoa.shared.refused.lock().unwrap() = Some(99);
        let link = current_link(&aoa);
        *phone.on_stamp.lock().unwrap() = Some(Box::new(move || link.die_unheard()));
        aoa.offer("s");
        aoa.offer("s");
        assert_eq!(tunnels.held_port("s", 8080), None, "a forward through a dead link isn't one");
    }

    #[test]
    fn the_access_stamp_is_asked_with_no_lock_held() {
        let (aoa, phone) = rig("normal", true);
        let aoa = Arc::new(aoa);
        *aoa.shared.refused.lock().unwrap() = Some(0);
        let (cable, free) = (aoa.clone(), Arc::new(AtomicBool::new(false)));
        let seen = free.clone();
        *phone.on_stamp.lock().unwrap() = Some(Box::new(move || {
            seen.store(cable.shared.refused.try_lock().is_ok() && cable.shared.phones.try_lock().is_ok(), Ordering::SeqCst);
        }));
        aoa.offer("s");
        assert!(free.load(Ordering::SeqCst));
    }

    #[test]
    fn quitting_sends_back_a_phone_whose_link_has_dropped() {
        let (aoa, phone) = rig("normal", true);
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
        phone.kill_app();
        wait_for("noticed", || !aoa.linked("s"));
        aoa.shutdown(Instant::now() + Duration::from_secs(2));
        assert_eq!((phone.at(), phone.resets.load(Ordering::SeqCst)), ("normal", 1));
    }

    #[test]
    fn the_limit_on_tries_lapses_for_a_phone_that_is_still_an_accessory() {
        let (aoa, phone) = rig("accessory", false);
        let cooldown = Duration::from_secs(30);
        let aoa = aoa.waits(|w| (w.cooldown, w.attached) = (cooldown, Duration::from_millis(100)));
        phone.reset_fails.store(true, Ordering::SeqCst);
        for _ in 0..QUIET_ATTEMPTS {
            aoa.offer("s");
            settle(&aoa);
            age(&aoa, cooldown);
        }
        // The app is opened
        phone.app_attached.store(true, Ordering::SeqCst);
        aoa.offer("s");
        settle(&aoa);
        assert!(!aoa.linked("s"), "not yet");
        age(&aoa, cooldown * (LAPSE - 1));
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
    }

    #[test]
    fn a_look_at_the_cable_and_a_dialog_that_closes_dont_lock_each_other_out() {
        let (cable, _phone) = rig("normal", false);
        let cable = Arc::new(cable);
        cable.shared.phones.lock().unwrap().insert("s".into(), Phone::new());
        let (ended, both) = std::sync::mpsc::channel();
        let phones = cable.shared.phones.lock().unwrap();
        // The dialog closes: waits for the phones
        let (closing, done) = (cable.clone(), ended.clone());
        std::thread::spawn(move || {
            closing.let_go("s");
            let _ = done.send("let_go");
        });
        std::thread::sleep(Duration::from_millis(100));
        // The two-second look: has the remembered phones and waits for the phones too
        let (looking, done) = (cable.clone(), ended);
        std::thread::spawn(move || {
            looking.remember(["t".to_string()]);
            let _ = done.send("remember");
        });
        std::thread::sleep(Duration::from_millis(100));
        drop(phones);
        let finished: Vec<_> = (0..2).map_while(|_| both.recv_timeout(Duration::from_secs(3)).ok()).collect();
        assert_eq!(finished.len(), 2, "still stuck after 3 s, only these came back: {finished:?}");
    }
}
