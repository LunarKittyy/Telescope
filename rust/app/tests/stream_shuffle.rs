//! Three phones and a browser camera switched, added, dropped and stopped in any order: what holds whatever was pressed.
use crate::rig;

use rig::{FakeSource, Listener, Rig};
use serde_json::{json, Value};
use slint_interpreter::Value as SValue;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use telescope_core::event::Event;
use telescope_core::link::{Link, PairingOffer, PhoneSession, PhoneStatus, Resolution, RoutePreference, RoutePrefs, Unreachable};
use telescope_core::plugin::Plugin;
use telescope_core::source::PairedPhone;
use telescope_core::ui::UiEvent;
use telescope_link::connection::Tunnels;
use telescope_link::plugin::ConnectionPlugin;
use telescope_link::shared::Shared;
use telescope_shell::worker::WorkerEvent;

const PHONES: [&str; 3] = ["pixel", "oneplus", "third"];

struct NoForwards;

impl Tunnels for NoForwards {
    fn acquire(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
        None
    }
    fn release(&self, _serial: &str, _remote_port: u16) {}
}

/// Connection's own link: it pairs what it's told to, and no check reaches a phone.
#[derive(Default)]
struct Pairs(Mutex<Option<PairedPhone>>);

struct Offer(Mutex<Option<PairedPhone>>);

impl PairingOffer for Offer {
    fn payload(&self) -> String {
        "{}".into()
    }
    fn port(&self) -> u16 {
        7479
    }
    fn addresses(&self) -> Vec<String> {
        Vec::new()
    }
    fn offer_over_usb(&self, _package: &str) -> usize {
        0
    }
    fn poll(&self) -> Option<PairedPhone> {
        self.0.lock().unwrap().take()
    }
}

impl Link for Pairs {
    fn new_identity(&self) -> (String, String) {
        ("computer".into(), "Desk".into())
    }
    fn resolve(&self, _phone: &PairedPhone, _prefs: RoutePrefs) -> Result<Box<dyn PhoneSession>, Unreachable> {
        Err(Unreachable::NoAnswer)
    }
    fn pair(&self, _computer_id: &str, _computer_name: &str) -> Result<Arc<dyn PairingOffer>, String> {
        Ok(Arc::new(Offer(Mutex::new(self.0.lock().unwrap().take()))))
    }
    fn check(&self, _phone: &PairedPhone, _preference: RoutePreference) -> Resolution {
        Resolution::new(PhoneStatus::Unreachable)
    }
}

/// The same numbers for the same seed.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % sides
    }
}

struct Show {
    r: Rig,
    pairs: Arc<Pairs>,
    shared: Arc<Shared>,
    /// Each camera's own setting, for the panels' plugin and the mic's.
    zoom: BTreeMap<String, u64>,
    gain: BTreeMap<String, u64>,
    counter: u64,
    held: bool,
    /// The Cameras window is used too.
    grid: bool,
    did: Vec<String>,
}

impl Show {
    fn new(name: &str) -> Show {
        let show = Show::opened(name, json!({}));
        for id in PHONES {
            show.pair(id);
        }
        show
    }

    /// Telescope opened with these settings.
    fn opened(name: &str, config: Value) -> Show {
        let pairs = Arc::new(Pairs::default());
        let shared = Shared::new(Arc::new(NoForwards));
        let (l, s) = (pairs.clone(), shared.clone());
        let r = Rig::seeded(name, config, move |_, heard| {
            vec![Box::new(ConnectionPlugin::new(l, s)) as Box<dyn Plugin>, Box::new(Listener::new("panel", heard)),
                 Box::new(Listener::new("microphone", heard))]
        });
        let picks = shared.clone();
        *r.link.picks.lock().unwrap() = Some(Box::new(move || picks.picked_source()));
        r.link.pair("third", "Third");
        Show { r, pairs, shared, zoom: BTreeMap::new(), gain: BTreeMap::new(), counter: 0, held: false, grid: false, did: Vec::new() }
    }

    fn pair(&self, id: &str) {
        *self.pairs.0.lock().unwrap() = Some(PairedPhone { id: id.into(), name: id.into(), token: format!("tok-{id}"), ips: vec!["10.0.0.5".into()],
                                                          active_ip: None, cert_sha256: "ab".repeat(32) });
        self.ui("card", "add-source", vec![]);
        self.ui("card", "add-kind-picked", vec![json!("phone")]);
        self.connection(|p, host| p.on_event(host, &Event::TimerFired { owner: "connection".into(), token: "pair_poll".into() }));
        self.ui("card", "add-closed", vec![]);
    }

    fn connection(&self, f: impl FnOnce(&mut dyn Plugin, &mut dyn telescope_core::host::Host)) {
        let mut state = self.r.w.state.borrow_mut();
        let at = state.index("connection").unwrap();
        state.call(at, |p, host| f(p, host)).unwrap();
        drop(state);
        self.r.w.process();
        self.r.pump();
    }

    fn ui(&self, which: &str, callback: &str, args: Vec<Value>) {
        let event = UiEvent { ui: which.into(), callback: callback.into(), args };
        self.connection(|p, host| p.on_ui(host, &event));
    }

    fn selected(&self) -> Option<String> {
        self.r.w.state.borrow().selected.clone()
    }

    fn main(&self) -> Option<String> {
        self.r.w.streams.flow.borrow().sessions.main.as_ref().map(|m| m.id_str().to_string())
    }

    fn setting(&self, plugin: &str, key: &str) -> Option<u64> {
        self.r.w.state.borrow().plugin_config(plugin).unwrap()[key].as_u64()
    }

    /// One thing someone presses, or that happens. Returns the streams it may stop, None for any.
    fn act(&mut self, dice: &mut Dice) -> Option<Vec<String>> {
        // Often slow to start and never for long, as most of what goes wrong does so next to a camera still starting
        if dice.roll(4) == 0 {
            self.held = !self.held;
            self.r.link.hold_wakes(self.held);
            self.did.push(format!("phones {}", if self.held { "slow to wake" } else { "awake" }));
        }
        if self.grid && dice.roll(3) == 0 {
            return self.arrange(dice);
        }
        let streaming = self.r.streaming();
        let waking = PHONES.into_iter().find(|id| self.r.w.streams.flow.borrow().sessions.is_waking(Some(id)));
        // Half the time a phone that isn't up, and mostly Start with nothing up
        let down: Vec<&str> = PHONES.into_iter().filter(|id| Some(*id) != waking && !streaming.iter().any(|s| s == id)).collect();
        let from = if down.is_empty() || dice.roll(2) == 0 { PHONES.to_vec() } else { down };
        let phone = from[dice.roll(from.len())].to_string();
        let idle = streaming.is_empty() && waking.is_none();
        let (what, may_stop) = match if idle && dice.roll(4) > 0 { 0 } else { dice.roll(15) } {
            0 => {
                self.r.w.toggle_stream();
                ("Start or Stop".to_string(), None)
            }
            1..=3 => {
                let at = PHONES.iter().position(|p| *p == phone).unwrap();
                let shown = { let flow = self.r.w.streams.flow.borrow(); let s = &flow.sessions; (if s.waking { &s.wake_source } else { &s.focus }).as_ref().map(|f| f.id_str().to_string()) };
                self.ui("header", "picked", vec![json!(at)]);
                (format!("pick {phone}"), Some(shown.into_iter().filter(|_| !streaming.contains(&phone)).collect()))
            }
            4..=6 => {
                if self.grid {
                    self.r.w.start_source(Some(phone.clone()), None);
                } else {
                    self.r.w.with_flow(|flow, host| flow.add_stream(host, &phone));
                }
                (format!("add {phone}"), Some(vec![]))
            }
            7 | 8 => {
                self.r.w.with_flow(|flow, host| flow.focus_stream(host, &phone));
                (format!("tile {phone}"), Some(vec![]))
            }
            9 => {
                self.r.w.ui.invoke("tile-stop", &[SValue::String(phone.as_str().into())]).unwrap();
                (format!("stop {phone}"), Some(vec![phone]))
            }
            10 => {
                self.r.w.with_flow(|flow, host| { flow.make_main(host, &phone); });
                (format!("mic to {phone}"), Some(vec![]))
            }
            11 => {
                self.r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some(&phone)));
                (format!("restart {phone}"), Some(vec![]))
            }
            12 => {
                let worker = self.r.workers.lock().unwrap().iter().rev().find(|w| !w.is_stopped()).cloned();
                if let Some(w) = worker {
                    w.says("reconnecting", "Lost it");
                    self.r.pump();
                    if dice.roll(2) == 0 {
                        w.event(WorkerEvent::Reconnected);
                    }
                }
                ("a drop".to_string(), Some(vec![]))
            }
            13 => {
                self.counter += 1;
                let n = self.counter;
                if let Some(id) = self.selected() {
                    self.r.configure("panel", json!({"zoom": n}));
                    self.zoom.insert(id.clone(), n);
                    (format!("zoom of {id} is {n}"), Some(vec![]))
                } else {
                    ("nothing".into(), Some(vec![]))
                }
            }
            _ => {
                self.counter += 1;
                let n = self.counter;
                if let Some(id) = self.main().or_else(|| self.selected()) {
                    self.r.configure("microphone", json!({"gain": n}));
                    self.gain.insert(id.clone(), n);
                    (format!("gain of {id} is {n}"), Some(vec![]))
                } else {
                    ("nothing".into(), Some(vec![]))
                }
            }
        };
        self.did.push(what);
        may_stop
    }

    /// One thing someone does in the Cameras window.
    fn arrange(&mut self, dice: &mut Dice) -> Option<Vec<String>> {
        let (at, phone) = (dice.roll(4) as u32, PHONES[dice.roll(PHONES.len())]);
        let (what, may_stop) = match dice.roll(4) {
            0 | 1 => {
                self.r.w.put_camera(at, phone);
                (format!("{phone} to camera {at}"), None)
            }
            2 => {
                let to = dice.roll(4) as u32;
                self.r.w.swap_cameras(at, to);
                (format!("swap {at} and {to}"), Some(vec![]))
            }
            _ => {
                self.r.w.ui.invoke("camera-remove", &[SValue::Number(at.into())]).unwrap();
                (format!("empty {at}"), None)
            }
        };
        self.did.push(what);
        may_stop
    }

    fn settle(&mut self) {
        if self.held {
            self.held = false;
            self.r.link.hold_wakes(false);
        }
        self.r.until("every start through", |r| {
            r.pump();
            let flow = r.w.streams.flow.borrow();
            let s = &flow.sessions;
            !s.waking && !s.preparing && s.start_later.is_empty() && s.restart_later.is_empty()
        });
        self.r.pump();
    }

    /// The stream a plugin thinks it's on, from the hooks it heard.
    fn on(&self, plugin: &str) -> Option<String> {
        let mut on = None;
        for l in self.r.heard() {
            let Some(what) = l.strip_prefix(plugin).and_then(|l| l.strip_prefix(' ')) else { continue };
            if let Some(id) = what.strip_prefix("start ").or_else(|| what.strip_prefix("focus ")) {
                on = Some(id.to_string());
            } else if what == "stop" || what == "left" {
                on = None;
            }
        }
        on
    }

    /// What holds with no start under way.
    fn check(&self) -> Result<(), String> {
        let same = |what: &str, a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| {
            let (a, b) = (format!("{a:?}"), format!("{b:?}"));
            if a == b { Ok(()) } else { Err(format!("{what}: {a}, not {b}")) }
        };
        let streaming = self.r.streaming();
        let (slots, live): (Vec<u32>, Vec<String>) = {
            let flow = self.r.w.streams.flow.borrow();
            let running: Vec<_> = self.r.workers.lock().unwrap().iter().filter(|w| !w.is_stopped()).cloned().collect();
            same("workers running", &running.len(), &streaming.len())?;
            (flow.sessions.streams.iter().map(|s| s.slot()).collect(), streaming.clone())
        };
        for (id, slot) in live.iter().zip(&slots) {
            let picked = self.r.w.state.borrow().grid.borrow().output_of(id).filter(|_| self.grid);
            same(&format!("{id}'s virtual camera"), slot, &picked.unwrap_or(*slot))?;
        }
        let mut apart = slots.clone();
        apart.sort();
        apart.dedup();
        same("a virtual camera each", &apart.len(), &slots.len())?;
        let shown = self.r.shown();
        same("the panels are on a stream", &shown.as_ref().is_some_and(|s| live.contains(s)), &!live.is_empty())?;
        same("the panels' plugin follows", &self.on("panel"), &shown)?;
        same("the mic is on a stream", &self.main().is_some_and(|s| live.contains(&s)), &!live.is_empty())?;
        same("the mic's plugin follows", &self.on("microphone"), &self.main())?;
        if let Some(shown) = &shown {
            same("the picker", &self.shared.picked_source().as_ref(), &Some(shown))?;
        }
        same("the picker and the window", &self.shared.picked_source(), &self.selected())?;
        if let Some(id) = self.selected() {
            same(&format!("{id}'s own zoom"), &self.setting("panel", "zoom"), &self.zoom.get(&id).copied())?;
        }
        if let Some(id) = self.main().or_else(|| self.selected()) {
            same(&format!("{id}'s own gain"), &self.setting("microphone", "gain"), &self.gain.get(&id).copied())?;
        }
        Ok(())
    }
}

fn shuffle(seed: u64, presses: usize, grid: bool) -> Result<(), String> {
    let mut show = Show::new(&format!("shuffle-{seed}-{grid}"));
    show.grid = grid;
    let mut dice = Dice(seed.wrapping_mul(7919).wrapping_add(1));
    let mut result = Ok(());
    for _ in 0..presses {
        let before = show.r.streaming();
        let may_stop = show.act(&mut dice);
        show.r.pump();
        let after = show.r.streaming();
        let is_waking = |id: &String| show.r.w.streams.flow.borrow().sessions.is_waking(Some(id));
        if let Some(may) = may_stop {
            if let Some(gone) = before.iter().find(|id| !after.contains(id) && !may.contains(id) && !is_waking(id)) {
                result = Err(format!("{gone} stopped"));
            }
        }
        if result.is_ok() && !show.held {
            show.settle();
            result = show.check();
        }
        if result.is_err() {
            break;
        }
    }
    if result.is_ok() {
        show.settle();
        result = show.check();
    }
    show.r.link.hold_wakes(false);
    result.map_err(|why| format!("seed {seed}: {why} after {}", show.did.join(", ")))
}

/// Goes through these seeds, or as many as TELESCOPE_SHUFFLES says.
fn shuffles(seeds: &[u64], grid: bool) {
    let rounds = std::env::var("TELESCOPE_SHUFFLES").ok().and_then(|n| n.parse().ok()).map_or(seeds.to_vec(), |n: u64| (0..n).collect());
    let wrong: Vec<String> = rounds.iter().filter_map(|seed| shuffle(*seed, 40, grid).err()).collect();
    assert!(wrong.is_empty(), "{} of {}:\n{}", wrong.len(), rounds.len(), wrong.join("\n"));
}

/// Start with several cameras goes on to the next one, and the panels with it.
#[test]
fn a_camera_keeps_its_settings_when_the_one_started_before_it_doesnt_answer() {
    let show = Show::new("shuffle-no-answer");
    let zoom_of = |id: &str| show.r.w.state.borrow().file.load()["devices"][id]["plugin_configs"]["panel"]["zoom"].clone();
    show.r.w.put_camera(0, "pixel");
    show.r.w.put_camera(1, "oneplus");
    for (id, zoom) in [("pixel", 1), ("oneplus", 2)] {
        show.ui("header", "picked", vec![json!(PHONES.iter().position(|p| *p == id).unwrap())]);
        assert_eq!(show.selected().as_deref(), Some(id));
        show.r.configure("panel", json!({"zoom": zoom}));
    }
    *show.r.link.wake_error.lock().unwrap() = Some("The phone doesn't answer.".into());
    show.r.w.toggle_stream();
    show.r.until("both have had their turn", |r| ["pixel", "oneplus"].iter().all(|id| r.link.logged(&format!("wake {id}")) > 0) && !r.w.streams.flow.borrow().sessions.is_starting());
    show.r.pump();
    assert!(show.r.w.state.borrow_mut().save_now());
    assert_eq!((zoom_of("pixel"), zoom_of("oneplus")), (json!(1), json!(2)));
}

#[test]
fn whatever_is_pressed_each_camera_keeps_its_own_stream_settings_and_virtual_camera() {
    // The three always run are ones that fail when a pick stops every camera or the mic's settings go to another phone
    shuffles(&[4, 9, 12], false);
}

#[test]
fn whatever_is_done_in_the_cameras_window_each_camera_goes_where_it_was_put() {
    // Three that fail when a camera changes places while another is still starting, or the mic's settings go to another phone
    shuffles(&[11, 20, 29], true);
}

/// Two webcams in the Cameras window, neither plugged in, and this one picked at the last quit, with these phones paired.
fn without_webcams(name: &str, picked: &str, phones: &[&str]) -> Show {
    let phones: Vec<Value> = phones.iter().map(|id| json!({"id": id, "name": id, "token": "t"})).collect();
    Show::opened(name, json!({"selected_device": picked, "plugin_configs": {"connection": {"phones": phones, "selected_phone": picked}},
        "cameras": [{"source": picked, "output": 0, "name": "Desk"}, {"source": "webcam:clip", "output": 1, "name": "Clip"}]}))
}

impl Show {
    /// Which source goes to which virtual camera, as the Cameras window has it.
    fn places(&self) -> Vec<(String, u32)> {
        let mut all: Vec<_> = self.r.w.state.borrow().grid.borrow().saved().iter().map(|c| (c.source.clone(), c.output.unwrap())).collect();
        all.sort_by_key(|(_, output)| *output);
        all
    }

    fn going(&self) -> Vec<(String, u32)> {
        self.r.w.streams.flow.borrow().sessions.streams.iter().map(|s| (s.id_str().to_string(), s.slot())).collect()
    }

    fn start(&self) {
        self.r.w.toggle_stream();
        self.r.until("the start is through", |r| !r.w.streams.flow.borrow().sessions.is_starting());
        self.r.pump();
    }
}

fn at(places: &[(&str, u32)]) -> Vec<(String, u32)> {
    places.iter().map(|(id, output)| (id.to_string(), *output)).collect()
}

/// The phone shown while no picked camera is there streams on Start, and is still none of the picked ones.
#[test]
fn start_streams_the_phone_that_is_shown_while_none_of_the_picked_cameras_is_there() {
    let show = without_webcams("shuffle-stand-in", "webcam:desk", &["pixel", "oneplus"]);
    let picked = at(&[("webcam:desk", 0), ("webcam:clip", 1)]);
    assert_eq!(show.selected().as_deref(), Some("pixel"));
    for _ in 0..2 {
        show.start();
        assert_eq!((show.going(), show.places()), (at(&[("pixel", 0)]), picked.clone()));
        show.r.w.stop_all_streams();
        show.r.pump();
        assert_eq!((show.going(), show.selected().as_deref()), (vec![], Some("pixel")));
    }
    show.start();
    show.r.offer(FakeSource::new("webcam:desk"));
    show.r.pump();
    assert_eq!((show.going(), show.selected().as_deref()), (at(&[("pixel", 0)]), Some("pixel")), "a webcam plugged in starts and stops nothing");
    show.r.w.stop_all_streams();
    show.r.pump();
    show.start();
    assert_eq!((show.going(), show.places()), (at(&[("webcam:desk", 0)]), picked));
}

/// Telescope's camera and one that is only in the joined picture, neither here yet at the start or only the second, with either one's cards on show at the last quit.
#[test]
fn a_camera_shown_until_the_picked_one_is_here_leaves_telescope_alone() {
    let on_telescope = |show: &Show| show.r.w.state.borrow().grid.borrow().at(0).map(|c| c.source.clone());
    for (picked, other) in [("webcam:desk", "webcam:desk"), ("webcam:door", "webcam:desk"), ("webcam:door", "pixel")] {
        let show = Show::opened(&format!("shuffle-in-picture-{}-{}", &picked[7..], &other[other.len() - 4..]), json!({"selected_device": picked,
            "plugin_configs": {"connection": {"phones": [{"id": "pixel", "name": "pixel", "token": "t"}], "selected_phone": picked}},
            "cameras": [{"source": "webcam:door", "output": 0, "name": "Door"}, {"source": other, "output": null, "name": "Desk"}]}));
        assert_eq!((show.selected().as_deref(), on_telescope(&show).as_deref()), (Some("pixel"), Some("webcam:door")));
        ["webcam:desk", "webcam:door"].iter().for_each(|id| { show.r.offer(FakeSource::new(id)); });
        show.r.pump();
        assert_eq!((show.selected().as_deref(), on_telescope(&show).as_deref()), (Some(picked), Some("webcam:door")));
        assert!(show.r.w.state.borrow().grid.borrow().only_in_picture(other));
    }
}

/// A phone picked by hand takes the place of the camera that was picked, also when it's the one shown already.
#[test]
fn a_phone_picked_by_hand_takes_the_place_of_the_camera_that_isnt_there() {
    for (row, id) in ["pixel", "oneplus"].into_iter().enumerate() {
        let show = without_webcams(&format!("shuffle-by-hand-{id}"), "webcam:desk", &["pixel", "oneplus"]);
        show.ui("header", "picked", vec![json!(row)]);
        assert_eq!((show.selected().as_deref(), show.places()), (Some(id), at(&[(id, 0), ("webcam:clip", 1)])));
        show.r.offer(FakeSource::new("webcam:clip"));
        show.start();
        assert_eq!(show.going(), at(&[(id, 0), ("webcam:clip", 1)]));
    }
}

/// The first phone paired while nothing at all is there is picked, not only shown.
#[test]
fn a_phone_paired_while_nothing_is_there_takes_the_place_of_the_camera_that_isnt() {
    for (n, gone) in ["webcam:desk", "browser"].into_iter().enumerate() {
        let show = without_webcams(&format!("shuffle-nothing-{n}"), gone, &[]);
        show.pair("pixel");
        assert_eq!((show.selected().as_deref(), show.places()), (Some("pixel"), at(&[("pixel", 0), ("webcam:clip", 1)])), "{gone}");
        show.start();
        assert_eq!(show.going(), at(&[("pixel", 0)]));
    }
}

#[test]
fn removing_the_phone_that_streams_shows_another_and_starts_none() {
    for (n, places) in [json!([]), json!([{"source": "pixel", "output": 1}, {"source": "oneplus", "output": 0}])].into_iter().enumerate() {
        let show = Show::opened(&format!("shuffle-remove-{n}"), json!({"cameras": places}));
        for id in ["pixel", "oneplus"] {
            show.pair(id);
        }
        show.r.w.start_source(Some("oneplus".into()), None);
        show.r.until("oneplus streams", |r| r.streaming() == ["oneplus"]);
        show.ui("sources", "remove", vec![json!("oneplus")]);
        assert_eq!((show.shared.phones().len(), show.r.streaming()), (1, vec![]), "{places}");
        assert_eq!((show.selected().as_deref(), show.shared.picked_source().as_deref()), (Some("pixel"), Some("pixel")), "{places}");
        assert!(show.r.w.state.borrow().file.load()["devices"].get("oneplus").is_none());
        show.start();
        assert_eq!(show.r.streaming(), ["pixel"], "{places}");
    }
}

/// Start for two cameras goes back to the one it began with when neither runs, unless that one was removed meanwhile.
#[test]
fn a_phone_removed_while_it_starts_isnt_shown_again_after() {
    let show = Show::opened("shuffle-remove-starting", json!({"cameras": [{"source": "pixel", "output": 0}, {"source": "oneplus", "output": 1}]}));
    for id in ["oneplus", "pixel"] {
        show.pair(id);
    }
    show.r.cameras.extras.store(0, std::sync::atomic::Ordering::SeqCst); // OnePlus' virtual camera isn't set up
    show.r.link.hold_wakes_of("pixel", true);
    show.r.w.toggle_stream();
    show.r.pump();
    show.r.link.unpair("pixel"); // the rig's link has a list of its own
    show.ui("sources", "remove", vec![json!("pixel")]);
    show.r.link.hold_wakes_of("pixel", false);
    show.r.until("nothing starts any more", |r| !r.w.streams.flow.borrow().sessions.is_starting());
    show.r.tick(200);
    assert_eq!((show.going(), show.shared.phones().len()), (vec![], 1));
    assert_eq!((show.selected().as_deref(), show.shared.picked_source().as_deref(), show.places()), (Some("oneplus"), Some("oneplus"), at(&[("oneplus", 1)])));
}
