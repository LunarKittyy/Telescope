//! Every way to mute, turn the microphone off, blur or turn the camera off, in every state a stream can be in: from the press on nobody is
//! heard or seen, whatever happens by itself after it.
use crate::mic_window::{microphone, Mic};
use crate::rig;

use rig::{state_with, Rig};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use telescope_core::plugin::{Plugin, Switched};
use telescope_core::ui::UiEvent;
use telescope_core::Event;
use telescope_effects::chroma_key::ChromaKeyPlugin;
use telescope_effects::privacy_blur::PrivacyBlurPlugin;
use telescope_shell::stream_flow::ENDED_BY_ITSELF;
use telescope_system::hotkeys::{Hotkey, HotkeyBackend, HotkeyStatus, Signals};
use telescope_system::shortcuts::{RemoteActions, ShortcutsPlugin};

pub struct Keys;

impl HotkeyBackend for Keys {
    fn apply(&mut self, _hotkeys: &[Hotkey]) {}
    fn status(&self, _id: &str) -> Option<HotkeyStatus> {
        None
    }
    fn name(&self) -> &'static str {
        "Keys"
    }
}

struct Desk {
    m: Mic,
    keys: Arc<Mutex<Option<Signals>>>,
    remote: RemoteActions,
    /// A camera somebody added after the press, which only Blur now is about too.
    joined: std::cell::RefCell<String>,
}

/// (id, action, mode) of a shortcut that works everywhere.
const BOUND: [(&str, &str, &str); 9] = [
    ("mute", "microphone.mute", "toggle"), ("muteon", "microphone.mute", "on"), ("mutehold", "microphone.mute", "hold"),
    ("micoff", "microphone.on", "off"), ("mic", "microphone.on", "toggle"),
    ("blur", "privacy_blur.now", "toggle"), ("blurhold", "privacy_blur.now", "hold"), ("camera", "streaming.camera", "toggle"), ("cameraoff", "streaming.camera", "off"),
];

/// (id, action) of keys to hold that name oneplus.
const THERE: [(&str, &str); 4] = [("chromathere", "chroma_key.on"), ("mutethere", "microphone.mute"), ("micthere", "microphone.on"), ("blurthere", "privacy_blur.now")];

impl Desk {
    fn new(name: &str) -> Desk {
        let bindings: Vec<Value> = BOUND.iter().enumerate()
            .map(|(i, (id, action, mode))| json!({"id": id, "keys": format!("Ctrl+Alt+F{}", i + 1), "action": action, "params": {"mode": mode}, "global": true})).collect();
        let there = THERE.iter().enumerate()
            .map(|(i, (id, action))| json!({"id": id, "keys": format!("Ctrl+Shift+F{}", i + 1), "action": action, "params": {"mode": "hold", "camera": "oneplus"}, "global": true}));
        let bindings: Vec<Value> = bindings.into_iter().chain(there).collect();
        let on = json!({"plugin_configs": {"microphone": {"enabled": true}}});
        let config = state_with(json!({"selected_device": "pixel", "plugins": {"on": ["privacy_blur", "chroma_key"]}, "devices": {"pixel": on, "oneplus": on}, "plugin_configs": {"shortcuts": {"bindings": bindings}}}));
        let (mic, workers, backend) = microphone();
        let (keys, remote) = (Arc::<Mutex<Option<Signals>>>::default(), RemoteActions::default());
        let (taken, shortcuts) = (keys.clone(), remote.clone());
        let r = Rig::seeded(name, config, move |_, _| {
            let keys = ShortcutsPlugin::with_backend(shortcuts, Box::new(move |signals| {
                *taken.lock().unwrap() = Some(signals);
                Some(Box::new(Keys))
            }));
            vec![Box::new(mic) as Box<dyn Plugin>, Box::new(PrivacyBlurPlugin::new()), Box::new(ChromaKeyPlugin::new()), Box::new(keys)]
        });
        r.emit(Event::PhonesChanged { count: 2 });
        let desk = Desk { m: Mic { r, workers, backend }, keys, remote, joined: Default::default() };
        desk.m.settle();
        desk
    }

    fn key(&self, id: &str) {
        self.keys.lock().unwrap().as_ref().expect("the system's keys").pressed(id);
        self.m.settle();
    }

    fn command(&self, action: &str, mode: &str) {
        let (remote, request) = (self.remote.clone(), json!({"action": action, "params": {"mode": mode}}));
        let asked = std::thread::spawn(move || remote.handle(request));
        self.m.r.until("an answer", |_| asked.is_finished());
        let answer = asked.join().unwrap();
        assert_eq!(answer["ok"], true, "{action} {mode}: {answer}");
        self.m.settle();
    }

    fn click(&self, plugin: &str, callback: &str, args: Vec<Value>) {
        self.m.r.w.state.borrow_mut().ui_event(plugin, UiEvent { ui: "card".into(), callback: callback.into(), args });
        self.m.settle();
    }

    fn plugin(&self, name: &str, does: impl FnOnce(&mut dyn Plugin, &mut dyn telescope_core::host::Host)) {
        {
            let mut state = self.m.r.w.state.borrow_mut();
            let i = state.index(name).unwrap();
            state.call(i, |p, host| does(p, host));
        }
        self.m.settle();
    }

    fn seen(&self) -> bool {
        let blurred = self.m.r.w.state.borrow().plugin_config("privacy_blur").unwrap()["now"] == true;
        let shows = |id: &&str| **id != **self.joined.borrow() && self.m.r.source(id).session().is_some_and(|s| s.worker.is_some());
        !blurred && !self.m.r.w.state.borrow().streams.covered && ["pixel", "oneplus"].iter().any(shows)
    }

    fn both(&self) {
        self.m.r.start();
        self.m.r.add("oneplus");
        self.m.settle();
    }

    /// What can happen with nobody at the keys, each checked right after it.
    fn goes_on(&self, wrong: &dyn Fn(&str)) {
        let r = &self.m.r;
        r.link.hold_wakes(false);
        self.m.settle();
        r.skip(300);
        wrong("what was starting is through");
        for id in r.streaming() {
            r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some(&id)));
            r.until("it's back", |r| r.source(&id).has_session());
            self.m.settle();
            wrong("a reconnect");
        }
        if let [only] = r.streaming().as_slice() {
            let other = if only == "pixel" { "oneplus" } else { "pixel" };
            *self.joined.borrow_mut() = other.to_string();
            r.w.with_flow(|flow, host| flow.add_stream(host, other));
            r.until("another camera", |r| r.streaming().len() == 2);
            self.m.settle();
            wrong("another camera joined");
        }
        for id in r.streaming() {
            self.m.focus(&id);
            wrong("the panels moved");
        }
        self.plugin("shortcuts", |p, host| p.on_keys_lost(host));
        if let Some(id) = r.streaming().first().cloned() {
            let source = r.source(&id);
            r.w.with_flow(|flow, host| {
                flow.stop_reason = ENDED_BY_ITSELF;
                flow.stop(host, true, Some(source), false);
            });
            self.m.settle();
            wrong("a stream ended by itself");
            r.w.with_flow(|flow, host| flow.add_stream(host, &id));
            r.until("the stream is back", |r| r.source(&id).has_session());
            self.m.settle();
            wrong("it came back");
        }
    }
}

type State = (&'static str, fn(&Desk));

const STATES: [State; 7] = [
    ("live", |d| d.m.r.start()),
    ("two cameras", Desk::both),
    ("nothing streams", |_| {}),
    ("starting", |d| {
        d.m.r.link.hold_wakes(true);
        d.m.r.w.toggle_stream();
        d.m.settle();
    }),
    ("restarting", |d| {
        d.m.r.start();
        d.m.r.link.hold_wakes(true);
        d.m.r.w.with_flow(|flow, host| flow.reconnect_stream(host, None));
        d.m.settle();
    }),
    ("dropped", |d| {
        d.m.r.start();
        d.m.r.w.with_flow(|flow, host| flow.begin_recovery(host, None));
        d.m.settle();
    }),
    ("the mic's camera stopped", |d| {
        d.both();
        d.m.r.stop(Some("pixel"));
        d.m.settle();
    }),
];

type Way = (&'static str, fn(&Desk));

const SILENT: [Way; 12] = [
    ("Mute on the card", |d| d.click("microphone", "mute-toggled", vec![json!(true)])),
    ("Mute in the tray", |d| d.plugin("microphone", |p, host| p.on_tray_action(host, "microphone.mute"))),
    ("Mute, a key", |d| d.key("mute")),
    ("Mute on, a key", |d| d.key("muteon")),
    ("push to mute, never let go", |d| d.key("mutehold")),
    ("Mute, --action", |d| d.command("microphone.mute", "toggle")),
    ("Mute on, --action", |d| d.command("microphone.mute", "on")),
    ("the switch in Active cards", |d| d.plugin("microphone", |p, host| {
        let was = p.switched_on().unwrap_or(Switched::new(true, "")).setting;
        p.set_switched_on(host, false, &was);
    })),
    ("mic off, a key", |d| d.key("micoff")),
    ("the mic's key", |d| d.key("mic")),
    ("mic off, --action", |d| d.command("microphone.on", "off")),
    ("the mic, --action", |d| d.command("microphone.on", "toggle")),
];

const HIDDEN: [Way; 8] = [
    ("Blur now on the card", |d| d.click("privacy_blur", "control", vec![json!("now"), json!(1)])),
    ("Blur now, a key", |d| d.key("blur")),
    ("Blur now held, never let go", |d| d.key("blurhold")),
    ("Blur now, --action", |d| d.command("privacy_blur.now", "toggle")),
    ("the camera button", |d| {
        d.m.r.w.set_camera_on(false, false);
        d.m.settle();
    }),
    ("the camera's key", |d| d.key("camera")),
    ("camera off, a key", |d| d.key("cameraoff")),
    ("camera off, --action", |d| d.command("streaming.camera", "off")),
];

fn try_all(what: &str, state: usize, ways: &[Way], out: fn(&Desk) -> bool) {
    let mut wrong = Vec::new();
    let (state, reach) = STATES[state];
    for (way, press) in ways {
        let desk = Desk::new(what);
        reach(&desk);
        press(&desk);
        let found = std::cell::RefCell::new(Vec::new());
        let look = |after: &str| if out(&desk) { found.borrow_mut().push(format!("{state}, {way}: {after}")) };
        look("right after the press");
        desk.goes_on(&look);
        wrong.extend(found.into_inner());
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Without a press the same things leave somebody live, or the other two prove nothing.
fn is_live_without_a_press(what: &str, state: usize) {
    let desk = Desk::new(what);
    STATES[state].1(&desk);
    let live = std::cell::Cell::new(false);
    desk.goes_on(&|_| live.set(live.get() || (desk.m.heard() && desk.seen())));
    assert!(live.get() || desk.m.r.streaming().is_empty());
}

#[test]
fn a_held_key_for_another_camera_that_came_up_by_itself_shows_and_unmutes_nothing() {
    let covers_the_room = |desk: &Desk| {
        let mut on = false;
        desk.plugin("shortcuts", |_, host| {
            // The camera the panels are on has its settings in the plugin
            let shown = host.focused_source_id().as_deref() == Some("oneplus");
            let config = if shown { host.plugin_config("chroma_key").unwrap() } else { host.device_config(Some("oneplus"), "chroma_key") };
            on = config["on"] == true;
        });
        on
    };
    for shown in ["pixel", "oneplus"] {
        for (id, _) in THERE {
            let desk = Desk::new("lost-there");
            desk.both();
            desk.m.focus(shown);
            assert!(desk.m.heard() && desk.seen() && !covers_the_room(&desk));
            desk.key(id);
            let hidden = |desk: &Desk| (desk.m.heard(), desk.seen(), covers_the_room(desk));
            let held = hidden(&desk);
            assert_ne!(held, (true, true, false), "{id} with the panels on {shown}");
            desk.keys.lock().unwrap().as_ref().unwrap().lost(id);
            desk.m.settle();
            assert_eq!(hidden(&desk), held, "{id} with the panels on {shown}");
            desk.m.focus(if shown == "pixel" { "oneplus" } else { "pixel" });
            assert_eq!(hidden(&desk), held, "{id}, then the panels moved");
        }
    }
}

/// One test for each state, which run next to each other.
macro_rules! states {
    ($($name:ident: $at:literal),*) => {$(
        mod $name {
            #[test]
            fn nobody_is_heard_after_any_way_to_mute() {
                super::try_all(concat!("silent-", stringify!($name)), $at, &super::SILENT, |d| d.m.heard());
            }

            #[test]
            fn nobody_is_seen_after_any_way_to_hide() {
                super::try_all(concat!("hidden-", stringify!($name)), $at, &super::HIDDEN, super::Desk::seen);
            }

            #[test]
            fn somebody_is_live_without_a_press() {
                super::is_live_without_a_press(concat!("live-", stringify!($name)), $at);
            }
        }
    )*};
}

states!(live: 0, two_cameras: 1, nothing_streams: 2, starting: 3, restarting: 4, dropped: 5, mics_camera_stopped: 6);
