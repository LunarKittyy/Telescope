// A source without a picture says why everywhere: the banner, its tile and what the plugins hear agree with the status bar.
use crate::rig;

use rig::{FakeSource, FakeWorker, Rig};
use std::sync::{Arc, Mutex};
use telescope_core::event::Event;
use telescope_core::{Host, Plugin, PluginInfo};
use telescope_core::source::{Mends, Trouble};
use telescope_shell::sources::UNREACHABLE_AFTER;

const PAGE: &str = "That address is a web page.";

struct Camera {
    r: Rig,
    source: Arc<FakeSource>,
}

impl Camera {
    fn new(name: &str) -> Camera {
        let r = Rig::new(name);
        let source = r.offer(FakeSource { name: "Front door".into(), hint: "Check the network.".into(), ..FakeSource::new("network:1") });
        r.pick("network:1");
        r.start();
        Camera { r, source }
    }

    fn worker(&self) -> Arc<FakeWorker> {
        self.r.last_worker()
    }

    /// An open that fails with this reason, as its worker reports it.
    fn fails(&self, trouble: Option<(&str, Mends)>) {
        *self.source.trouble.lock().unwrap() = trouble.map(|(text, mends)| Trouble { text: text.into(), mends });
        self.worker().says("waiting", trouble.map_or("Can't reach the camera.", |(text, _)| text));
        self.r.pump();
    }

    /// The banner's title, text and buttons.
    fn banner(&self) -> Option<(String, String, usize)> {
        let state = self.r.w.state.borrow();
        state.banners.issue("stopped:network:1").map(|i| (i.title.clone(), i.text.clone(), i.actions.len()))
    }

    fn word(&self) -> String {
        let flow = self.r.source("network:1");
        let state = flow.state.borrow();
        state.trouble.as_ref().map(|t| t.text.clone()).unwrap_or_default()
    }

    fn waits_long(&self) {
        self.r.skip(UNREACHABLE_AFTER.as_millis() as u64 + 100);
    }
}

fn says(title: &str, text: &str, buttons: usize) -> Option<(String, String, usize)> {
    Some((title.into(), text.into(), buttons))
}

#[test]
fn a_reason_waiting_wont_mend_shows_at_once_and_follows_until_the_picture_comes() {
    let c = Camera::new("no-video-at-once");
    c.fails(Some((PAGE, Mends::Address)));
    assert_eq!(c.banner(), says("No video from Front door", PAGE, 1));
    assert_eq!((c.r.text("status"), c.word()), (PAGE.to_string(), PAGE.to_string()));
    c.fails(Some(("It's in AV1.", Mends::Person)));
    assert_eq!(c.banner(), says("No video from Front door", "It's in AV1.", 0));
    assert_eq!(c.r.banners_up().len(), 1);
    *c.source.trouble.lock().unwrap() = None;
    c.worker().says("ok", "Streaming");
    c.r.pump();
    assert_eq!((c.banner(), c.word()), (None, String::new()));
}

#[test]
fn a_reason_that_may_pass_waits_and_one_that_never_answered_cant_be_reached() {
    let c = Camera::new("no-video-later");
    c.fails(Some(("The camera answered with an error (503).", Mends::Waiting)));
    assert_eq!(c.banner(), None);
    c.waits_long();
    assert_eq!(c.banner(), says("No video from Front door", "The camera answered with an error (503).", 0));
    c.fails(None);
    assert_eq!(c.banner(), says("Can't reach Front door", "Check the network.", 0));
}

#[test]
fn a_reason_that_is_over_takes_its_banner_along() {
    let c = Camera::new("no-video-over");
    c.fails(Some((PAGE, Mends::Address)));
    c.fails(None);
    assert_eq!(c.banner(), None, "not gone for long yet");
    c.waits_long();
    assert_eq!(c.banner(), says("Can't reach Front door", "Check the network.", 0));
}

#[test]
fn a_closed_banner_only_returns_with_another_reason() {
    let c = Camera::new("no-video-closed");
    c.fails(Some((PAGE, Mends::Address)));
    c.r.w.state.borrow_mut().banners.dismiss("stopped:network:1");
    c.fails(Some((PAGE, Mends::Address)));
    c.waits_long();
    assert_eq!(c.banner(), None);
    c.fails(Some(("It's in AV1.", Mends::Person)));
    assert!(c.banner().is_some());
}

#[test]
fn a_camera_that_isnt_shown_has_its_own_banner_and_tile() {
    let r = Rig::new("no-video-behind");
    let source = r.offer(FakeSource { name: "Front door".into(), ..FakeSource::new("network:1") });
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.add("network:1");
    let c = Camera { r, source };
    c.fails(Some((PAGE, Mends::Address)));
    assert_eq!(c.banner(), says("No video from Front door", PAGE, 1));
    assert_eq!(c.r.tile("network:1").unwrap()["state"], "No video");
    assert_eq!(c.r.tile("pixel").unwrap()["state"], "Live");
    c.r.stop(Some("network:1"));
    assert_eq!(c.banner(), None);
}

#[test]
fn a_key_asked_for_while_opening_has_a_banner() {
    let c = Camera::new("no-video-key");
    *c.source.trouble.lock().unwrap() = Some(Trouble { text: "Enter the key.".into(), mends: Mends::Person });
    c.worker().says("warn", "Enter the key.");
    c.r.pump();
    assert_eq!(c.banner(), says("No video from Front door", "Enter the key.", 0));
    *c.source.trouble.lock().unwrap() = None;
    c.worker().says("info", "Connecting to the camera");
    c.r.pump();
    assert_eq!(c.banner(), None);
}

/// The network plugin's part in Change address.
struct Asked(Arc<Mutex<Vec<String>>>);

impl Plugin for Asked {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "asked".into(), title: "Asked".into(), ..Default::default() }
    }
    fn on_event(&mut self, _host: &mut dyn Host, event: &Event) {
        if let Event::SourceAddressRequested { source_id } = event {
            self.0.lock().unwrap().push(source_id.clone());
        }
    }
}

#[test]
fn change_address_opens_the_sources_tab_and_asks_for_that_source() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let hears = asked.clone();
    let r = Rig::with("no-video-change", move |_, _| vec![Box::new(Asked(hears)) as Box<dyn Plugin>]);
    let source = r.offer(FakeSource { name: "Front door".into(), ..FakeSource::new("network:1") });
    r.pick("network:1");
    r.start();
    let c = Camera { r, source };
    c.fails(Some((PAGE, Mends::Address)));
    let key = slint_interpreter::Value::String("stopped:network:1".into());
    c.r.w.ui.invoke("banner-action", &[key, slint_interpreter::Value::Number(0.0)]).unwrap();
    c.r.pump();
    assert!(telescope_shell::settings::current().is_some());
    assert_eq!(*asked.lock().unwrap(), ["network:1"]);
}

#[test]
fn a_new_start_with_the_same_reason_says_it_again() {
    let c = Camera::new("no-video-again");
    c.fails(Some((PAGE, Mends::Address)));
    c.r.w.state.borrow_mut().banners.dismiss("stopped:network:1");
    let workers = c.r.workers_made();
    c.r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some("network:1")));
    c.r.until("the new worker", |r| r.workers_made() > workers);
    c.r.pump();
    c.fails(Some((PAGE, Mends::Address)));
    assert_eq!(c.banner(), says("No video from Front door", PAGE, 1));
}
