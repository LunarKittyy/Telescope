// The Spout send card is in the window once the plugin is on, and the plugin can switch it off and on like any card.
use crate::rig;

use rig::{Listener, Rig};
use serde_json::{json, Value};
use std::sync::Arc;
use telescope_core::event::Event;
use telescope_core::plugin::Plugin;
use telescope_core::ui::UiEvent;
use telescope_link::connection::Tunnels;
use telescope_link::plugin::ConnectionPlugin;
use telescope_link::shared::Shared;
use telescope_outputs::spout_send::SpoutSendPlugin;

fn rig(name: &str) -> Rig {
    Rig::seeded(name, json!({"plugins": {"on": ["spout_send"]}}), |_, heard| vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(SpoutSendPlugin::new(None))])
}

#[test]
fn the_card_is_there_for_the_stream_in_focus() {
    let r = rig("spout-send-card");
    r.start();
    r.pump();
    assert!(!r.w.card_shown("spout_send"), "nothing to share before a stream is picked");
    r.emit(Event::SourceSelected { source_id: "pixel".into() });
    assert!(r.w.card_shown("spout_send"), "a Spout send card in the window");
}

#[test]
fn the_plugin_can_switch_its_card_off() {
    let r = rig("spout-send-card-enabled");
    for prop in ["enabled", "blocked", "idle"] {
        assert!(r.w.set_card_property("spout_send", "card", prop, &json!(prop != "enabled")), "the card has {prop}");
    }
}

struct NoForwards;

impl Tunnels for NoForwards {
    fn acquire(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
        None
    }
    fn release(&self, _serial: &str, _remote_port: u16) {}
}

fn ui(r: &Rig, plugin: &str, which: &str, callback: &str, args: Vec<Value>) {
    let event = UiEvent { ui: which.into(), callback: callback.into(), args };
    let mut state = r.w.state.borrow_mut();
    let at = state.index(plugin).unwrap();
    state.call(at, |p, host| p.on_ui(host, &event)).unwrap();
    drop(state);
    r.w.process();
    r.pump();
}

/// Switches on "Share this stream" and says which streams are shared after it.
fn share(r: &Rig) -> Vec<String> {
    ui(r, "spout_send", "card", "toggled", vec![json!(true)]);
    r.w.state.borrow().plugin_config("spout_send").unwrap()["streams"].as_object().unwrap().keys().cloned().collect()
}

/// The real Connection with two saved phones, the first picked, and Spout send (under the ids the rig's link has).
fn two_phones(name: &str) -> Rig {
    let phone = |id: &str| json!({"id": id, "name": id, "token": "t", "ips": ["10.0.0.5"], "cert_sha256": "ab".repeat(32)});
    let seed = json!({"plugins": {"on": ["spout_send"]},
                      "plugin_configs": {"connection": {"phones": [phone("pixel"), phone("oneplus")], "selected_phone": "pixel"}}});
    let r = Rig::seeded(name, seed, |link, _| {
        vec![Box::new(ConnectionPlugin::new(link.clone(), Shared::new(Arc::new(NoForwards)))) as Box<dyn Plugin>, Box::new(SpoutSendPlugin::new(None))]
    });
    r.pump();
    r
}

/// Connection names only a plugin's source in SourceSelected, so a phone has to be found another way.
#[test]
fn the_card_is_there_for_the_picked_phone() {
    let r = two_phones("spout-send-card-phone");
    assert!(r.w.card_shown("spout_send"), "the saved phone is picked at start");
    assert_eq!(share(&r), ["pixel"]);
    ui(&r, "connection", "header", "picked", vec![json!(1)]);
    assert_eq!(share(&r), ["oneplus", "pixel"], "the card is for the phone picked now");
    r.start();
    r.pump();
    assert!(r.w.card_shown("spout_send"));
}

/// Picking another phone mid-stream stops the old stream first, so the window still says the old phone when Connection announces the new one.
#[test]
fn the_card_follows_a_phone_picked_while_the_other_streams() {
    let r = two_phones("spout-send-card-mid-stream");
    r.start();
    r.pump();
    let made = r.workers_made();
    r.pick("oneplus"); // the real link reads Connection's pick
    ui(&r, "connection", "header", "picked", vec![json!(1)]);
    r.until("the new phone's stream", |r| r.workers_made() > made);
    r.pump();
    assert_eq!(r.w.state.borrow().selected.as_deref(), Some("oneplus"));
    assert_eq!(share(&r), ["oneplus"]);
}
