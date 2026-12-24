// Whether a phone may send H.265: only while the graphics card takes it, and not for a while after it went badly.
use crate::rig;

use rig::{state_with, Listener, Rig};
use serde_json::{json, Value};
use telescope_core::event::Event;
use telescope_core::media::H265Trouble;
use telescope_core::plugin::Plugin;
use telescope_shell::worker::WorkerEvent;

fn with_a_stream(name: &str) -> Rig {
    let r = Rig::with(name, |link, heard| {
        let list: Vec<Box<dyn Plugin>> = vec![Box::new(Listener::new("setup", heard)), Box::new(rig::Picker(link.clone()))];
        list
    });
    r.start();
    r
}

/// What the phone was told about H.265, in order, since the last look.
fn told(r: &Rig) -> Vec<Value> {
    let id = r.shown().unwrap();
    let said = r.link.control(&id).actions().into_iter().filter(|(action, _)| action == "h265").map(|(_, value)| value).collect();
    r.link.control(&id).sent.lock().unwrap().clear();
    said
}

fn takes(r: &Rig, takes: bool) {
    r.last_worker().event(WorkerEvent::TakesH265(takes));
    r.pump();
}

fn rests(r: &Rig) -> Value {
    r.w.state.borrow().file.load()["h265_rests"].clone()
}

/// The phone says how it goes, from an app that knows H.265.
fn says(r: &Rig, extra: Value) {
    let mut state = state_with(json!({"codecs": ["mjpeg", "h264", "h265"]}));
    state.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    r.phone_says(&r.shown().unwrap(), state);
}

#[test]
fn a_phone_gets_h265_only_where_the_card_takes_it_and_rests_after_it_went_badly() {
    let r = with_a_stream("h265");
    let id = r.shown().unwrap();
    takes(&r, true);
    r.phone_says(&id, state_with(json!({"codecs": ["mjpeg", "h264"]})));
    assert!(told(&r).is_empty(), "an app that has never heard of it");
    takes(&r, false);
    says(&r, json!({}));
    assert!(told(&r).is_empty(), "H.264 is what a phone does unasked");
    takes(&r, true);
    assert_eq!(told(&r), [json!(1)]);
    says(&r, json!({"h265": true}));
    assert!(told(&r).is_empty(), "said once");

    r.last_worker().event(WorkerEvent::H265Trouble(H265Trouble::TooSlow));
    r.pump();
    assert_eq!(told(&r), [json!(0)]);
    assert_eq!((&rests(&r)[&id]["why"], &rests(&r)[&id]["times"]), (&json!("computer_slow"), &json!(1)));

    // The next stream stays in H.264, until someone tries again
    r.stop(None);
    r.start();
    takes(&r, true);
    says(&r, json!({}));
    assert!(told(&r).is_empty());
    r.emit(Event::H265Again { source_id: id.clone() });
    r.pump();
    assert_eq!(told(&r), [json!(1)]);
    assert_eq!(rests(&r).get(&id), None);
}

#[test]
fn a_phone_that_gives_h265_up_by_itself_is_remembered_once() {
    let r = with_a_stream("h265-phone");
    let id = r.shown().unwrap();
    says(&r, json!({"h265_error": "silent"}));
    takes(&r, true);
    assert_eq!(told(&r), [json!(1)]);
    says(&r, json!({"h265_error": "silent"}));
    assert!(rests(&r).get(&id).is_none(), "that may be from before it was asked");
    says(&r, json!({"h265": true}));
    says(&r, json!({"h265_error": "late"}));
    says(&r, json!({"h265_error": "late"}));
    assert_eq!((&rests(&r)[&id]["why"], &rests(&r)[&id]["times"]), (&json!("late"), &json!(1)));
    assert_eq!(told(&r), [json!(0)]);
}

#[test]
fn always_h264_is_followed_while_a_stream_runs() {
    let r = Rig::with("h265-never", |link, _| {
        let list: Vec<Box<dyn Plugin>> = vec![Box::new(Setting(false)), Box::new(rig::Picker(link.clone()))];
        list
    });
    r.start();
    says(&r, json!({}));
    takes(&r, true);
    assert_eq!(told(&r), [json!(1)]);
    r.configure("setup", json!({"h265": "never"}));
    r.emit(Event::SettingsSaved);
    r.pump();
    assert_eq!(told(&r), [json!(0)]);
    r.configure("setup", json!({}));
    r.emit(Event::SettingsSaved);
    r.pump();
    assert_eq!(told(&r), [json!(1)]);
}

/// Stands in for Settings: whether it says Always H.264.
struct Setting(bool);

impl Plugin for Setting {
    fn info(&self) -> telescope_core::plugin::PluginInfo {
        telescope_core::plugin::PluginInfo { name: "setup".into(), ..Default::default() }
    }
    fn get_config(&self) -> Value {
        if self.0 { json!({"h265": "never"}) } else { json!({}) }
    }
    fn set_config(&mut self, cfg: &Value) -> Result<(), telescope_core::plugin::ConfigRejected> {
        self.0 = cfg.get("h265").is_some();
        Ok(())
    }
}
