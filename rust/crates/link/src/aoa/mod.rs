//! Linux: the phone's session and video over the USB cable without adb forward, through Android Open Accessory.
//!
//! Once a paired phone has answered over adb and isn't streaming, the phone is asked to switch into accessory mode. Telescope's app
//! opens by itself (the first time the phone asks to), and from then on forwards to the phone's ports are loopback listeners here
//! that carry their bytes over the accessory's bulk pipes. That link has a lower and steadier round trip than adb's. Everything
//! about it can fail without anyone noticing: a missing udev rule, a phone that doesn't ask, an app that was closed. Then
//! `forward` says no and the caller uses adb as before.

mod mux;
mod usb;
pub mod wire;

use mux::{Link, Timing};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
pub use usb::Fail;
use usb::{Found, Strings};

/// Tries per time a phone appears on the bus (and per time a link that worked has ended).
const QUIET_ATTEMPTS: u32 = 3;
/// Between two tries for one phone, counted from the end of the last.
const COOLDOWN: Duration = Duration::from_secs(30);
/// A phone just asked to switch may be showing "Open Telescope?" and wait for a tap.
const PROMPT_WAIT: Duration = Duration::from_secs(25);
/// A phone that was in accessory mode already has an app attached or doesn't.
const ATTACHED_WAIT: Duration = Duration::from_secs(4);
const SWITCH_WAIT: Duration = Duration::from_secs(10);
const RESET_WAIT: Duration = Duration::from_secs(20);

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
    /// Normal mode to accessory mode, returning once the phone is there.
    fn switch(&self, serial: &str) -> Result<(), Fail>;
    fn open(&self, serial: &str) -> Result<(Box<dyn mux::Sink>, Box<dyn mux::Source>), Fail>;
    /// Accessory mode back to normal mode, returning once the phone has left accessory mode.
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

    fn switch(&self, serial: &str) -> Result<(), Fail> {
        let Found::Normal(info) = usb::locate(serial) else { return Err(Fail::Other("the phone isn't in its usual mode".into())) };
        usb::request(&info, &self.strings, serial)?;
        usb::wait_accessory(serial, SWITCH_WAIT).map(|_| ()).ok_or_else(|| Fail::Other("the phone didn't come back as an accessory".into()))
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
        usb::reset(&info)?;
        if usb::wait_not_accessory(serial, RESET_WAIT) { Ok(()) } else { Err(Fail::Other("the phone stayed in accessory mode".into())) }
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
    last_end: Option<Instant>,
    seat: Option<Seat>,
    generation: u64,
}

impl Phone {
    fn new() -> Phone {
        Phone { state: State::Idle, attempts: 0, last_end: None, seat: None, generation: 0 }
    }
}

struct Shared {
    bus: Box<dyn Bus>,
    phones: Mutex<HashMap<String, Phone>>,
    /// Loopback ports this hands out, to tell them from adb's when one is given back.
    ports: Mutex<HashSet<u16>>,
    only: Option<String>,
    timing: Timing,
    prompt_wait: Duration,
    attached_wait: Duration,
    cooldown: Duration,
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
                bus, phones: Mutex::default(), ports: Mutex::default(), only, timing: Timing::default(), prompt_wait: PROMPT_WAIT,
                attached_wait: ATTACHED_WAIT, cooldown: COOLDOWN,
            }),
        }
    }

    #[cfg(test)]
    fn quick(mut self) -> Accessories {
        let shared = Arc::get_mut(&mut self.shared).unwrap();
        shared.timing = Timing { beat: Duration::from_millis(30), dead_after: Duration::from_millis(200) };
        shared.prompt_wait = Duration::from_millis(500);
        shared.attached_wait = Duration::from_millis(300);
        shared.cooldown = Duration::from_millis(0);
        self
    }

    /// A paired phone answered over adb and isn't streaming: time to get it on the cable link, if it isn't. Returns at once.
    pub fn offer(&self, serial: &str) {
        let shared = &self.shared;
        if shared.only.as_deref().is_some_and(|only| only != serial) {
            return;
        }
        {
            let mut phones = shared.phones.lock().unwrap();
            let phone = phones.entry(serial.to_string()).or_insert_with(Phone::new);
            if matches!(phone.state, State::Linking) || matches!(&phone.state, State::Up(_, link) if link.alive()) {
                return;
            }
            // Gone from the bus, or a different seat than the last time: plugged in again
            let seat = match shared.bus.place(serial) {
                Place::Absent => {
                    *phone = Phone::new();
                    return;
                }
                Place::Accessory(seat) | Place::Normal(seat) => seat,
            };
            if phone.seat.as_ref().is_some_and(|last| *last != seat) {
                phone.attempts = 0;
            }
            phone.seat = Some(seat);
            if phone.attempts >= QUIET_ATTEMPTS || phone.last_end.is_some_and(|at| at.elapsed() < shared.cooldown) {
                return;
            }
            phone.attempts += 1;
            phone.state = State::Linking;
        }
        let (shared, serial) = (self.shared.clone(), serial.to_string());
        let name = serial.clone();
        let spawned = std::thread::Builder::new().name("aoa-link".into()).spawn({
            let shared = shared.clone();
            move || attempt(&shared, &serial)
        });
        if spawned.is_err() {
            self.shared.phones.lock().unwrap().entry(name).or_insert_with(Phone::new).state = State::Down;
        }
    }

    /// A loopback port that reaches the phone's `remote` port over the cable, or None while the phone isn't linked.
    pub fn forward(&self, serial: &str, remote: u16) -> Option<u16> {
        let link = match &self.shared.phones.lock().unwrap().get(serial)?.state {
            State::Up(_, link) if link.alive() => link.clone(),
            _ => return None,
        };
        let port = link.forward(remote).ok()?;
        self.shared.ports.lock().unwrap().insert(port);
        Some(port)
    }

    /// Gives a port back. False when it wasn't one of this: adb's to remove.
    pub fn unforward(&self, port: u16) -> bool {
        if !self.shared.ports.lock().unwrap().remove(&port) {
            return false;
        }
        for phone in self.shared.phones.lock().unwrap().values() {
            if let State::Up(_, link) = &phone.state {
                link.unforward(port);
            }
        }
        true
    }

    /// Whether the phone is on the cable link right now.
    pub fn linked(&self, serial: &str) -> bool {
        self.shared.phones.lock().unwrap().get(serial).is_some_and(|p| matches!(&p.state, State::Up(_, link) if link.alive()))
    }

    /// Quitting: ends the links and sends each phone back to its usual USB mode, which leaves file transfer working.
    pub fn shutdown(&self) {
        let linked: Vec<(String, Arc<Link>)> = {
            let mut phones = self.shared.phones.lock().unwrap();
            let mut linked = Vec::new();
            for (serial, phone) in phones.iter_mut() {
                if let State::Up(_, link) = std::mem::replace(&mut phone.state, State::Idle) {
                    linked.push((serial.clone(), link));
                }
            }
            linked
        };
        // Outside the lock: ending a link calls back into the state
        for (serial, link) in linked {
            link.close();
            let _ = self.shared.bus.reset(&serial);
        }
    }
}

fn finish(shared: &Shared, serial: &str, linked: Option<(u64, Arc<Link>)>) {
    let mut phones = shared.phones.lock().unwrap();
    let phone = phones.entry(serial.to_string()).or_insert_with(Phone::new);
    phone.last_end = Some(Instant::now());
    match linked {
        Some((generation, link)) => {
            phone.attempts = 0;
            phone.state = State::Up(generation, link);
        }
        None => phone.state = State::Down,
    }
    if let Place::Accessory(seat) | Place::Normal(seat) = shared.bus.place(serial) {
        phone.seat = Some(seat);
    }
}

fn attempt(shared: &Arc<Shared>, serial: &str) {
    let generation = {
        let mut phones = shared.phones.lock().unwrap();
        let phone = phones.entry(serial.to_string()).or_insert_with(Phone::new);
        phone.generation += 1;
        phone.generation
    };
    match try_link(shared, serial, generation) {
        Ok(link) => {
            log::info!("USB accessory link to {serial} is up");
            finish(shared, serial, Some((generation, link)));
        }
        Err(Fail::Denied) => {
            log::info!("USB accessory link isn't used: no permission to open the phone (the udev rule isn't installed)");
            // Asking again would only meet the same wall
            shared.phones.lock().unwrap().entry(serial.to_string()).or_insert_with(Phone::new).attempts = QUIET_ATTEMPTS;
            finish(shared, serial, None);
        }
        Err(e) => {
            log::info!("USB accessory link to {serial} didn't come up: {e}");
            finish(shared, serial, None);
        }
    }
}

fn try_link(shared: &Arc<Shared>, serial: &str, generation: u64) -> Result<Arc<Link>, Fail> {
    let bus = &shared.bus;
    // True when this try asked the phone, so its dialog may be waiting for a tap
    let asked = match bus.place(serial) {
        Place::Absent => return Err(Fail::Other("not on the bus".into())),
        Place::Normal(_) => {
            bus.switch(serial)?;
            true
        }
        Place::Accessory(_) => false,
    };
    let mut link = open_link(shared, serial, generation)?;
    if link.handshake(if asked { shared.prompt_wait } else { shared.attached_wait }) {
        return Ok(Arc::new(link));
    }
    link.close();
    if asked {
        return Err(Fail::Other("the phone's app didn't answer (the prompt may be waiting)".into()));
    }
    // In accessory mode with nobody attached (the app was closed, or started after): back to normal mode and ask again
    bus.reset(serial)?;
    if usb_wait_normal(shared, serial).is_none() {
        return Err(Fail::Other("the phone didn't come back after a reset".into()));
    }
    bus.switch(serial)?;
    link = open_link(shared, serial, generation)?;
    if link.handshake(shared.prompt_wait) {
        return Ok(Arc::new(link));
    }
    link.close();
    Err(Fail::Other("the phone's app didn't answer after a new request".into()))
}

fn usb_wait_normal(shared: &Shared, serial: &str) -> Option<()> {
    let until = Instant::now() + RESET_WAIT.min(shared.prompt_wait.max(Duration::from_secs(1)) * 2);
    while Instant::now() < until {
        if matches!(shared.bus.place(serial), Place::Normal(_)) {
            return Some(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

fn open_link(shared: &Arc<Shared>, serial: &str, generation: u64) -> Result<Link, Fail> {
    let (sink, source) = shared.bus.open(serial)?;
    let (weak, serial) = (Arc::downgrade(shared), serial.to_string());
    Ok(Link::new(sink, source, shared.timing, move || {
        // Whoever holds the link finds out when it is next asked; the state says so for the ones that ask
        let Some(shared) = weak.upgrade() else { return };
        let mut phones = shared.phones.lock().unwrap();
        if let Some(phone) = phones.get_mut(&serial) {
            if matches!(&phone.state, State::Up(g, _) if *g == generation) {
                phone.state = State::Down;
                phone.last_end = Some(Instant::now());
            }
        }
    }))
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
        fn switch(&self, _serial: &str) -> Result<(), Fail> {
            if self.0.denied.load(Ordering::SeqCst) {
                return Err(Fail::Denied);
            }
            self.0.switches.fetch_add(1, Ordering::SeqCst);
            *self.0.place.lock().unwrap() = "accessory";
            self.0.seat.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn open(&self, _serial: &str) -> Result<(Box<dyn mux::Sink>, Box<dyn mux::Source>), Fail> {
            let (sink, source, phone) = fake_phone();
            // An app that isn't attached takes nothing and answers nothing
            phone.silent.store(!self.0.app_attached.load(Ordering::SeqCst), Ordering::SeqCst);
            self.0.silent.lock().unwrap().push(phone.silent.clone());
            Ok((sink, source))
        }
        fn reset(&self, _serial: &str) -> Result<(), Fail> {
            self.0.resets.fetch_add(1, Ordering::SeqCst);
            *self.0.place.lock().unwrap() = "normal";
            self.0.seat.fetch_add(1, Ordering::SeqCst);
            self.0.app_attached.store(self.0.attaches.load(Ordering::SeqCst), Ordering::SeqCst);
            Ok(())
        }
    }

    fn rig(place: &'static str, attached: bool) -> (Accessories, Arc<FakePhone>) {
        let phone = Arc::new(FakePhone {
            place: Mutex::new(place), seat: AtomicU32::new(1), app_attached: AtomicBool::new(attached), denied: AtomicBool::new(false), attaches: AtomicBool::new(true),
            switches: AtomicU32::new(0), resets: AtomicU32::new(0), silent: Mutex::default(),
        });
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
        // The app is gone: nothing answers on this link, and nothing is attached to a new one until the phone is asked again
        phone.app_attached.store(false, Ordering::SeqCst);
        for silent in phone.silent.lock().unwrap().iter() {
            silent.store(true, Ordering::SeqCst);
        }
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
        let phone = Arc::new(FakePhone {
            place: Mutex::new("normal"), seat: AtomicU32::new(1), app_attached: AtomicBool::new(true), denied: AtomicBool::new(false), attaches: AtomicBool::new(true),
            switches: AtomicU32::new(0), resets: AtomicU32::new(0), silent: Mutex::default(),
        });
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
        aoa.shutdown();
        assert_eq!(phone.resets.load(Ordering::SeqCst), 1);
        assert!(!aoa.linked("s"));
    }
}
