//! Linux: the phone's session and video over the USB cable without adb forward, through Android Open Accessory.
//!
//! Once a paired phone has answered over adb and isn't streaming, the phone is asked to switch into accessory mode. Telescope's app
//! opens by itself (the first time the phone asks to), and from then on forwards to the phone's ports are loopback listeners here
//! that carry their bytes over the accessory's bulk pipes. That link has a lower and steadier round trip than adb's. Everything
//! about it can fail without anyone noticing: a missing udev rule, a phone that doesn't ask, an app that was closed. Then
//! `forward` says no and the caller uses adb as before.
//!
//! Switching a phone, either way, makes it re-enumerate and drops every forward to it. So it only happens with the cable
//! claimed (phones.rs SwitchGate: no stream starting or running), only when this user can open the accessory afterwards, and
//! a switch that leads nowhere is undone.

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
use telescope_core::link::CableAccess;
pub use usb::Fail;
use usb::{Found, Strings};

/// Tries per time a phone appears on the bus (and per time a link that worked has ended).
const QUIET_ATTEMPTS: u32 = 3;

/// Short-lived links in a row before the next one is made to wait, twice as long each time after that.
const SHORT_LINKS: u32 = 3;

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
    /// A phone just asked to switch may be showing "Open Telescope?" and wait for a tap.
    prompt: Duration,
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
        Waits { cooldown: secs(30), healthy: secs(10), stable: secs(60), prompt: secs(25), attached: secs(4), returning: secs(1),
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
    fn switch(&self, serial: &str, go: &mut dyn FnMut() -> bool) -> Result<(), Fail>;
    fn open(&self, serial: &str) -> Result<(Box<dyn mux::Sink>, Box<dyn mux::Source>), Fail>;
    /// The USB reset that takes a phone out of accessory mode; it re-enumerates afterwards.
    fn reset(&self, serial: &str) -> Result<(), Fail>;
}

struct RealBus {
    strings: Strings,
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

    fn switch(&self, serial: &str, go: &mut dyn FnMut() -> bool) -> Result<(), Fail> {
        let Found::Normal(info) = usb::locate(serial) else { return Err(Fail::Other("the phone isn't in its usual mode".into())) };
        usb::request(&info, &self.strings, serial, go)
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
    /// Links in a row that ended before they counted as stable.
    short: u32,
    /// No try before this: the links keep falling over.
    not_before: Option<Instant>,
    /// What this user could open when the phone last refused it.
    denied: Option<u64>,
    /// Asked to switch by this run, so it may be an accessory because of it.
    switched: bool,
    /// Loopback ports the link handed out.
    ports: Vec<u16>,
}

impl Phone {
    fn new() -> Phone {
        Phone { state: State::Idle, attempts: 0, failed_at: None, seat: None, generation: 0, up_since: Instant::now(), known: false,
                ended: false, short: 0, not_before: None, denied: None, switched: false,
                ports: Vec::new() }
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

/// Names the phone app the accessory is for: a dev build runs next to the real one and answers to its own model.
pub fn strings(dev: bool) -> Strings {
    Strings {
        manufacturer: "Telescope",
        model: if dev { "TelescopeDev" } else { "Telescope" },
        description: "Telescope USB link",
        version: "1",
        uri: "https://github.com/LunarKittyy/Telescope",
    }
}

impl Accessories {
    /// The real bus. TELESCOPE_AOA_SERIAL limits it to one phone, for trying with several plugged in.
    pub fn system() -> Accessories {
        let only = std::env::var("TELESCOPE_AOA_SERIAL").ok().filter(|s| !s.is_empty());
        let dev = telescope_core::config::dev_profile().is_some();
        Accessories::with_bus(Box::new(RealBus { strings: strings(dev) }), only)
    }

    pub fn with_bus(bus: Box<dyn Bus>, only: Option<String>) -> Accessories {
        Accessories {
            shared: Arc::new(Shared {
                bus, phones: Mutex::default(), ports: Mutex::default(), only, timing: Timing::default(), waits: Waits::default(),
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
        shared.waits = Waits { cooldown: ms(0), healthy: ms(0), stable: ms(0), prompt: ms(500), attached: ms(300), returning: ms(150),
                               claim: ms(150), switch: ms(1000), reset: ms(1000), rollback: ms(3000) };
        self
    }

    #[cfg(test)]
    fn waits(mut self, change: impl FnOnce(&mut Waits)) -> Accessories {
        change(&mut Arc::get_mut(&mut self.shared).unwrap().waits);
        self
    }

    /// A paired phone answered over adb and isn't streaming: time to get it on the cable link, if it isn't. Returns at once.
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
            let (seat, usual) = match shared.bus.place(serial) {
                Place::Absent => {
                    *phone = Phone { known: phone.known, generation: phone.generation, short: phone.short, not_before: phone.not_before,
                                     ..Phone::new() };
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
                attempt(&shared, &serial, ended);
                drop(work);
            }
        });
        if spawned.is_err() {
            self.shared.phones.lock().unwrap().entry(name).or_insert_with(Phone::new).state = State::Down;
        }
    }

    /// The phones on the cable link, given what adb lists. One linked earlier that adb no longer lists (debugging switched
    /// off) is offered the link again, as nothing else would.
    pub fn reachable(&self, adb: &[(String, String)]) -> Vec<String> {
        let (mut linked, mut lost) = (Vec::new(), Vec::new());
        for (serial, phone) in self.shared.phones.lock().unwrap().iter() {
            if phone.up().is_some() {
                linked.push(serial.clone());
            } else if phone.known && !adb.iter().any(|(s, state)| s == serial && state == "device") {
                lost.push(serial.clone());
            }
        }
        for serial in lost {
            self.offer(&serial);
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
        if let Place::Accessory(seat) | Place::Normal(seat) = shared.bus.place(serial) {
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

fn attempt(shared: &Arc<Shared>, serial: &str, ended: bool) {
    let generation = {
        let mut phones = shared.phones.lock().unwrap();
        let phone = phones.entry(serial.to_string()).or_insert_with(Phone::new);
        phone.generation += 1;
        phone.generation
    };
    match try_link(shared, serial, generation, ended) {
        Ok((link, claim)) => {
            log::info!("USB accessory link to {serial} is up");
            if let Some(link) = finish(shared, serial, generation, Some(Arc::new(link))) {
                link.close();
                let _ = shared.bus.reset(serial);
            }
            // Only now: a start waiting on the cable finds the link published
            drop(claim);
        }
        // The next offer finds the cable free, or doesn't
        Err(Fail::Busy) => not_a_try(shared, serial),
        Err(Fail::Denied) => {
            log::info!("USB accessory link isn't used: no permission to open the phone (the udev rule isn't installed)");
            // Asking again would only meet the same wall, until what this user may open changes
            let stamp = shared.bus.access_stamp();
            if let Some(phone) = shared.phones.lock().unwrap().get_mut(serial) {
                (phone.attempts, phone.denied) = (QUIET_ATTEMPTS, Some(stamp));
            }
            finish(shared, serial, generation, None);
        }
        Err(e) => {
            log::info!("USB accessory link to {serial} didn't come up: {e}");
            finish(shared, serial, generation, None);
        }
    }
}

/// A new link, and the cable still claimed when it was just switched.
type Linked = (Link, Option<SwitchClaim>);

fn try_link(shared: &Arc<Shared>, serial: &str, generation: u64, ended: bool) -> Result<Linked, Fail> {
    match shared.bus.place(serial) {
        Place::Absent => Err(Fail::Other("not on the bus".into())),
        Place::Normal(_) => switch_and_link(shared, serial, generation),
        Place::Accessory(_) => {
            let link = open_link(shared, serial, generation)?;
            let wait = if ended { shared.waits.returning } else { shared.waits.attached };
            if link.handshake(wait, || shared.quitting.load(Ordering::SeqCst)) {
                return Ok((link, None));
            }
            drop(link);
            // In accessory mode with nobody attached (the app was closed, or started after): back to normal mode and ask again
            to_normal(shared, serial)?;
            switch_and_link(shared, serial, generation)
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

fn wait_for_place(shared: &Shared, within: Duration, serial: &str, there: impl Fn(Place) -> bool) -> bool {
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
fn switch_and_link(shared: &Arc<Shared>, serial: &str, generation: u64) -> Result<Linked, Fail> {
    if shared.quitting.load(Ordering::SeqCst) {
        return Err(Fail::Other("quitting".into()));
    }
    // Without permission it could be neither opened nor reset afterwards
    if !shared.bus.accessible() {
        return Err(Fail::Other("no permission to open an accessory".into()));
    }
    let mut claim = claim(shared, serial)?;
    let linked = link_switched(shared, serial, generation, &mut claim);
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

fn link_switched(shared: &Arc<Shared>, serial: &str, generation: u64, claim: &mut Option<SwitchClaim>) -> Result<Link, Fail> {
    let quitting = || shared.quitting.load(Ordering::SeqCst);
    let mut sent = false;
    let asked = shared.bus.switch(serial, &mut || {
        sent = !quitting();
        sent
    });
    if let Some(phone) = shared.phones.lock().unwrap().get_mut(serial).filter(|_| sent) {
        phone.switched = true;
    }
    if let Err(e) = asked {
        if !sent {
            return Err(e);
        }
        // The phone may have taken the request all the same, and switch a moment later
        log::info!("Asking {serial} to switch ended in an error, waiting to see whether it did: {e}");
    }
    // Waited for even when quitting: it has to be there to be sent back
    if !wait_for_place(shared, shared.waits.switch, serial, |p| matches!(p, Place::Accessory(_))) {
        return Err(Fail::Other("the phone didn't come back as an accessory".into()));
    }
    let until = Instant::now() + shared.waits.prompt;
    let mut link = open_link(shared, serial, generation)?;
    // An app that's been allowed before attaches by itself in this first wait, with the cable held for it
    let mut wait = shared.waits.attached;
    loop {
        if link.handshake(wait, quitting) {
            return Ok(link);
        }
        // The prompt may be waiting for a tap. adb works in accessory mode too, so streams needn't wait for it
        drop(claim.take());
        wait = until.saturating_duration_since(Instant::now());
        if quitting() || wait.is_zero() {
            return Err(Fail::Other("the phone's app didn't answer (the prompt may be waiting)".into()));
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
fn link_ended(shared: &Shared, serial: &str, generation: u64) {
    retire(shared, serial, Some(generation));
}

/// Takes a link that's gone out of the phone's state, forwards and all: the given generation, or whichever has died.
fn retire(shared: &Shared, serial: &str, generation: Option<u64>) {
    let old = {
        let mut phones = shared.phones.lock().unwrap();
        let Some(phone) = phones.get_mut(serial) else { return };
        if !matches!(&phone.state, State::Up(g, link) if generation.map_or_else(|| !link.alive(), |ours| *g == ours)) {
            return;
        }
        let old = std::mem::replace(&mut phone.state, State::Down);
        let lived = phone.up_since.elapsed();
        // One that worked is tried again at once, one that fell straight over waits like any failed try
        if lived >= shared.waits.healthy {
            phone.ended = true;
            phone.failed_at = None;
        } else {
            phone.failed_at = Some(Instant::now());
        }
        // One that keeps dying waits longer each time, however long each link just about lasted
        phone.short = if lived >= shared.waits.stable { 0 } else { phone.short + 1 };
        phone.not_before = (phone.short >= SHORT_LINKS)
            .then(|| Instant::now() + shared.waits.cooldown * (1 << (phone.short - SHORT_LINKS).min(4)).min(LAPSE));
        let ports = std::mem::take(&mut phone.ports);
        // Marked under this lock: whoever sees the new state finds the old forwards dead already
        if let Some(gate) = shared.gate.get() {
            gate.mark_dead(serial, &ports);
        }
        old
    };
    // Outside the lock: both can call back into the state
    drop(old);
    if let Some(gate) = shared.gate.get() {
        gate.drop_idle(serial);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::mux::tests::fake_phone;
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
        /// No udev rule: not to be switched at all.
        no_rule: AtomicBool,
        /// Switches all right, but the accessory can't be opened (no active seat, say).
        open_denied: AtomicBool,
        switch_takes: AtomicU32,
        reset_hangs: AtomicBool,
        /// How long after the request that switches it the phone shows up as an accessory.
        appears_after: AtomicU32,
        /// The request reaches the phone and the transfer still ends in an error.
        start_errors: AtomicBool,
        access: AtomicU32,
        reset_fails: AtomicBool,
        /// Run once, from inside the next access_stamp.
        on_stamp: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl FakePhone {
        fn new(place: &'static str, attached: bool) -> Arc<FakePhone> {
            Arc::new(FakePhone {
                place: Mutex::new(place), seat: AtomicU32::new(1), app_attached: AtomicBool::new(attached), denied: AtomicBool::new(false),
                attaches: AtomicBool::new(true), switches: AtomicU32::new(0), resets: AtomicU32::new(0), silent: Mutex::default(),
                no_rule: AtomicBool::new(false), open_denied: AtomicBool::new(false), switch_takes: AtomicU32::new(0),
                reset_hangs: AtomicBool::new(false), appears_after: AtomicU32::new(0), start_errors: AtomicBool::new(false),
                access: AtomicU32::new(0), reset_fails: AtomicBool::new(false), on_stamp: Mutex::default(),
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
        fn switch(&self, _serial: &str, go: &mut dyn FnMut() -> bool) -> Result<(), Fail> {
            std::thread::sleep(Duration::from_millis(self.0.switch_takes.load(Ordering::SeqCst).into()));
            if self.0.denied.load(Ordering::SeqCst) {
                return Err(Fail::Denied);
            }
            if !go() {
                return Err(Fail::Other("not sent".into()));
            }
            self.0.switches.fetch_add(1, Ordering::SeqCst);
            let (phone, after) = (self.0.clone(), self.0.appears_after.load(Ordering::SeqCst));
            let appear = move || {
                std::thread::sleep(Duration::from_millis(after.into()));
                phone.seat.fetch_add(1, Ordering::SeqCst);
                *phone.place.lock().unwrap() = "accessory";
            };
            if after == 0 {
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
        for _ in 0..200 {
            if ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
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
        phone.attaches.store(false, Ordering::SeqCst);
        for _ in 0..8 {
            aoa.offer("s");
            std::thread::sleep(Duration::from_millis(700));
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
        std::thread::sleep(Duration::from_millis(200));
        aoa.offer("s");
        std::thread::sleep(Duration::from_millis(200));
        assert!(!aoa.linked("s"));
        assert_eq!(aoa.forward("s", 7480), None);
        phone.denied.store(false, Ordering::SeqCst);
        aoa.offer("s");
        std::thread::sleep(Duration::from_millis(200));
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
    fn a_phone_off_the_bus_is_forgotten_and_tried_afresh_when_it_comes_back() {
        let (aoa, phone) = rig("normal", false);
        aoa.offer("s");
        std::thread::sleep(Duration::from_millis(700));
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

    fn settle() {
        std::thread::sleep(Duration::from_millis(600));
    }

    #[test]
    fn a_phone_this_user_couldnt_open_is_never_switched() {
        let (aoa, phone) = rig("normal", true);
        phone.no_rule.store(true, Ordering::SeqCst);
        aoa.offer("s");
        settle();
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
        settle();
        assert_eq!(phone.switches.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn no_switch_while_a_stream_holds_the_cable_or_is_starting() {
        let (aoa, phone) = rig("normal", true);
        let (tunnels, _) = tunnels_for(&aoa);
        tunnels.acquire("s", 8080).unwrap();
        aoa.offer("s");
        settle();
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0, "a stream is running over adb");
        tunnels.release("s", 8080);
        let starting = tunnels.hold_off_switching();
        aoa.offer("s");
        settle();
        assert_eq!(phone.switches.load(Ordering::SeqCst), 0, "a stream is starting");
        drop(starting);
        // Those didn't count as tries
        for _ in 0..QUIET_ATTEMPTS {
            let held = tunnels.acquire("s", 8080).unwrap();
            aoa.offer("s");
            settle();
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
        phone.switch_takes.store(400, Ordering::SeqCst);
        aoa.offer("s");
        std::thread::sleep(Duration::from_millis(100));
        let before = Instant::now();
        tunnels.acquire("s", 7480).unwrap();
        assert!(before.elapsed() >= Duration::from_millis(200), "handed out a forward mid-switch: {:?}", before.elapsed());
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
        assert_eq!(tunnels.held_port("s", 8080), None, "a forward through a dead link isn't one");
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
        std::thread::sleep(Duration::from_millis(200));
        let tried = phone.switches.load(Ordering::SeqCst);
        aoa.offer("s");
        settle();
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
        aoa.offer("s");
        settle();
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
        settle();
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
        for (switch_takes, attached) in [(300, true), (0, false)] {
            let (aoa, phone) = rig("normal", attached);
            let aoa = aoa.waits(|w| w.prompt = Duration::from_secs(20));
            phone.appears_after.store(switch_takes, Ordering::SeqCst);
            aoa.offer("s");
            std::thread::sleep(Duration::from_millis(150));
            let before = Instant::now();
            aoa.shutdown(Instant::now() + Duration::from_secs(1));
            assert!(before.elapsed() < Duration::from_secs(4), "waited {:?}", before.elapsed());
            assert_eq!((phone.at(), phone.resets.load(Ordering::SeqCst)), ("normal", 1));
            assert!(!aoa.linked("s"));
            aoa.offer("s");
            settle();
            assert_eq!(phone.switches.load(Ordering::SeqCst), 1, "nothing is switched after quitting");
        }
    }

    #[test]
    fn nothing_is_switched_when_quitting_starts_before_the_request_goes_out() {
        let (aoa, phone) = rig("normal", true);
        phone.switch_takes.store(400, Ordering::SeqCst);
        aoa.offer("s");
        std::thread::sleep(Duration::from_millis(100));
        aoa.shutdown(Instant::now() + Duration::from_secs(2));
        assert_eq!((phone.switches.load(Ordering::SeqCst), phone.at()), (0, "normal"));
    }

    #[test]
    fn a_switch_slower_than_shutdown_is_still_undone_before_the_process_ends() {
        let (aoa, phone) = rig("normal", true);
        phone.appears_after.store(600, Ordering::SeqCst);
        aoa.offer("s");
        std::thread::sleep(Duration::from_millis(100));
        let before = Instant::now();
        aoa.shutdown(Instant::now() + Duration::from_millis(100));
        assert!(before.elapsed() < Duration::from_millis(400), "waited {:?}", before.elapsed());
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
        phone.switch_takes.store(300, Ordering::SeqCst);
        aoa.offer("s");
        std::thread::sleep(Duration::from_millis(100));
        // Holds up the moment the link is published
        let publishing = aoa.shared.phones.lock().unwrap();
        let (done, settled) = std::sync::mpsc::channel();
        let waiting = tunnels.clone();
        std::thread::spawn(move || {
            waiting.settle();
            done.send(()).unwrap();
        });
        assert!(settled.recv_timeout(Duration::from_millis(800)).is_err(), "the cable was let go before the link was there");
        drop(publishing);
        settled.recv_timeout(Duration::from_secs(2)).expect("let go");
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
        settle();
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
        settle();
        assert!(!aoa.linked("s"));
        assert_eq!(phone.switches.load(Ordering::SeqCst), tried, "backing off");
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
        let aoa = aoa.waits(|w| w.cooldown = Duration::from_millis(100));
        phone.reset_fails.store(true, Ordering::SeqCst);
        for _ in 0..QUIET_ATTEMPTS {
            aoa.offer("s");
            std::thread::sleep(Duration::from_millis(600));
        }
        // The app is opened
        phone.app_attached.store(true, Ordering::SeqCst);
        aoa.offer("s");
        settle();
        assert!(!aoa.linked("s"), "not yet");
        std::thread::sleep(Duration::from_millis(1100));
        aoa.offer("s");
        wait_for("linked", || aoa.linked("s"));
    }
}
