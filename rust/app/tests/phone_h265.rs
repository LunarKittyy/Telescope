// Whether a phone may send H.265: only while the graphics card takes it, not from an app that doesn't know it, and not for a while after it went badly.
use crate::rig;

use rig::{state_with, Listener, Rig};
use serde_json::{json, Value};
use telescope_core::event::Event;
use telescope_core::media::{H265Card, H265Trouble};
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

fn takes(r: &Rig, card: H265Card) {
    r.last_worker().event(WorkerEvent::TakesH265(card));
    r.pump();
}

fn trouble(r: &Rig, trouble: H265Trouble) {
    r.last_worker().event(WorkerEvent::H265Trouble(trouble));
    r.pump();
}

/// What the plugins were last told about this phone's rest, "" for none.
fn listed(r: &Rig) -> String {
    r.heard.lock().unwrap().iter().rev().find_map(|line| line.strip_prefix("setup rests ")).unwrap_or_default().to_string()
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
    takes(&r, H265Card::No);
    says(&r, json!({}));
    assert!(told(&r).is_empty(), "H.264 is what a phone does unasked");
    takes(&r, H265Card::Yes);
    assert_eq!(told(&r), [json!(1)]);
    says(&r, json!({"h265": true}));
    assert!(told(&r).is_empty(), "said once");

    trouble(&r, H265Trouble::TooSlow);
    assert_eq!(told(&r), [json!(0)]);
    assert_eq!(listed(&r), "computer_slow");
    assert_eq!((&rests(&r)[&id]["why"], &rests(&r)[&id]["times"]), (&json!("computer_slow"), &json!(1)));

    // The next stream stays in H.264, until someone tries again
    r.stop(None);
    r.start();
    takes(&r, H265Card::Yes);
    says(&r, json!({}));
    assert!(told(&r).is_empty());
    r.emit(Event::H265Again { source_id: id.clone() });
    r.pump();
    assert_eq!(told(&r), [json!(1)]);
    assert_eq!((rests(&r).get(&id), listed(&r).as_str()), (None, ""));
}

#[test]
fn an_app_that_doesnt_know_h265_never_hears_of_it() {
    let r = with_a_stream("h265-old-phone");
    let id = r.shown().unwrap();
    takes(&r, H265Card::Yes);
    r.phone_says(&id, state_with(json!({"codecs": ["mjpeg", "h264"]})));
    r.emit(Event::SettingsSaved);
    r.emit(Event::H265Again { source_id: id.clone() });
    r.pump();
    trouble(&r, H265Trouble::CardStuck);
    r.phone_says(&id, state_with(json!({"codecs": ["mjpeg", "h264"]})));
    assert!(told(&r).is_empty());
    assert_eq!((rests(&r).get(&id), listed(&r).as_str()), (None, ""));
}

#[test]
fn without_a_card_for_h265_nothing_is_asked_and_nothing_can_be_tried_again() {
    let r = with_a_stream("h265-no-card");
    let id = r.shown().unwrap();
    says(&r, json!({}));
    takes(&r, H265Card::Yes);
    trouble(&r, H265Trouble::Card);
    assert_eq!((told(&r), listed(&r).as_str()), (vec![json!(1), json!(0)], "card"));
    // Hardware acceleration was switched off since, or the card changed
    r.stop(None);
    r.start();
    says(&r, json!({"h265_helps": true}));
    takes(&r, H265Card::No);
    assert_eq!(listed(&r), "", "Try again couldn't do a thing");
    assert_eq!(rests(&r)[&id]["why"], "card", "it's still remembered for when there is one");
    r.emit(Event::H265Again { source_id: id.clone() });
    r.pump();
    assert!(told(&r).is_empty());
}

#[test]
fn try_again_brings_back_a_card_that_failed_this_run() {
    let r = with_a_stream("h265-card-failed");
    let id = r.shown().unwrap();
    says(&r, json!({}));
    takes(&r, H265Card::Yes);
    trouble(&r, H265Trouble::Card);
    assert_eq!(told(&r), [json!(1), json!(0)]);
    r.stop(None);
    r.start();
    says(&r, json!({}));
    takes(&r, H265Card::Failed);
    assert_eq!((told(&r), listed(&r).as_str()), (vec![], "card"), "the new stream stays in H.264 and can try again");
    r.emit(Event::H265Again { source_id: id.clone() });
    r.pump();
    assert_eq!((told(&r), listed(&r).as_str()), (vec![json!(1)], ""));
    // It fails once more: H.264 again, and one failure on the list, not two
    trouble(&r, H265Trouble::Card);
    assert_eq!((told(&r), listed(&r).as_str()), (vec![json!(0)], "card"));
    assert_eq!(rests(&r)[&id]["times"], 1);
}

#[test]
fn a_stuck_card_ends_h265_without_blaming_the_phone() {
    let r = with_a_stream("h265-card-stuck");
    let id = r.shown().unwrap();
    says(&r, json!({}));
    takes(&r, H265Card::Yes);
    says(&r, json!({"h265": true}));
    assert_eq!(told(&r), [json!(1)]);
    trouble(&r, H265Trouble::CardStuck);
    assert_eq!(told(&r), [json!(0)], "the stream goes back to H.264");
    says(&r, json!({"h265_helps": true}));
    assert!(told(&r).is_empty());
    assert_eq!((rests(&r).get(&id), listed(&r).as_str()), (None, ""));
}

#[test]
fn a_phone_that_gives_h265_up_by_itself_is_remembered_once() {
    let r = with_a_stream("h265-phone");
    let id = r.shown().unwrap();
    says(&r, json!({"h265_error": "silent"}));
    takes(&r, H265Card::Yes);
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
    takes(&r, H265Card::Yes);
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
