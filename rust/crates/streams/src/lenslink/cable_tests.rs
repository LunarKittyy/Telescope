//! LensLink over a cable, against the stand-in usbmuxd.

use super::*;
use crate::usbmux::fake::{self, usb_phone, FakeMux, Phone};
use std::io::{Read, Write};
use std::net::TcpStream;
use telescope_core::testing::FakeHost;

const HELLO: &[u8] = br#"{"app":"LensLink","protocol":1,"kind":"camera"}"#;
const CONFIG: &[u8] = br#"{"codec":"h264","width":1280,"height":720,"fps":30,"kind":"camera"}"#;
// Baseline 1280x720 SPS, PPS and IDR NALs.
const KEYFRAME: &[u8] = &[0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xf4, 0x02, 0x80, 0x2d, 0xc8, 0, 0, 1, 0x68, 0xce, 0x06, 0xe2, 0, 0, 1, 0x65, 0x80];

/// The app on the other end of a cable: it sends one picture and waits until the connection ends.
fn app(mut socket: TcpStream) {
    for (kind, keyframe, data) in [(1, 0, HELLO), (2, 0, CONFIG), (3, 1, KEYFRAME)] {
        let mut packet = vec![b'O', b'B', b'S', b'C', 1, kind, 0, keyframe];
        packet.extend_from_slice(&0u64.to_be_bytes());
        packet.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        packet.extend_from_slice(data);
        let _ = socket.write_all(&packet);
    }
    let _ = socket.read_to_end(&mut Vec::new());
}

fn named(id: i64, name: &'static str) -> Phone {
    Phone { name, ..usb_phone(id) }
}

fn plugin(mux: &FakeMux) -> (LensLinkPlugin, FakeHost) {
    let mut plugin = LensLinkPlugin::new(None).without_discovery().with_usb(mux.daemon.clone());
    let mut host = FakeHost::new();
    plugin.setup(&mut host);
    (plugin, host)
}

/// Hands the watcher's posts to the plugin until `done`.
fn wait(plugin: &mut LensLinkPlugin, host: &mut FakeHost, done: impl Fn(&FakeHost) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(host) {
        assert!(Instant::now() < deadline, "{:?}", host.events);
        for (token, data) in host.take_posted() {
            plugin.on_event(host, &Event::Posted { owner: PLUGIN_NAME.into(), token, data });
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn plugged(host: &FakeHost) -> Vec<FoundSource> {
    host.events.iter().rev().find_map(|e| match e {
        Event::PluggedKindSources { sources, .. } => Some(sources.clone()),
        _ => None,
    }).unwrap_or_default()
}

fn names(host: &FakeHost) -> Vec<String> {
    plugged(host).into_iter().map(|row| row.name).collect()
}

/// What the card of this source was last told.
fn status(host: &FakeHost, id: &str) -> Option<String> {
    host.events.iter().rev().find_map(|e| match e {
        Event::SourceStatus { source_id, text, .. } if source_id == id => Some(text.clone()),
        _ => None,
    })
}

fn add(plugin: &mut LensLinkPlugin, host: &mut FakeHost, name: &str) -> Saved {
    let row = plugged(host).into_iter().find(|row| row.name == name).unwrap();
    plugin.on_event(host, &Event::FoundSourceAdded { source_id: row.id });
    plugin.added.saved.last().unwrap().clone()
}

#[test]
fn a_plugged_in_phone_is_added_survives_a_restart_and_streams_over_its_cable() {
    let mux = fake::start(vec![named(1, "Desk iPhone")], app);
    let (mut plugin, mut host) = self::plugin(&mux);
    wait(&mut plugin, &mut host, |host| names(host) == ["Desk iPhone"]);
    let row = plugged(&host)[0].clone();
    assert_eq!((row.kind.as_str(), row.address.as_str()), ("iPhone with LensLink", "USB"));

    let saved = add(&mut plugin, &mut host, "Desk iPhone");
    assert_eq!((saved.name.as_str(), saved.address, saved.cabled()), ("Desk iPhone", None, true));
    assert!(plugged(&host).is_empty(), "an added one isn't offered again");
    assert!(plugin.mics().has(&saved.id));
    assert_eq!(plugin.mics().key(&saved.id), "lenslink://127.0.0.1/audio");
    // The udid is in the settings file and nowhere else
    let udid = saved.udid.clone();
    assert!(!format!("{:?}{:?}", host.events, host.calls).contains(&udid));

    let mut again = LensLinkPlugin::new(None).without_discovery().with_usb(mux.daemon.clone());
    again.set_config(&plugin.get_config()).unwrap();
    assert_eq!(again.added.saved, plugin.added.saved);
    let source = again.source(&again.added.saved[0]);
    assert_eq!((source.url().as_str(), source.name().as_str()), ("lenslink://usb", "Desk iPhone"));
    let (_, mut feed) = source.open_feed().unwrap();
    assert!(feed.read().unwrap().data.starts_with(KEYFRAME));
}

#[test]
fn a_pulled_cable_is_said_and_the_stream_comes_back_when_it_is_in_again() {
    let mux = fake::start(vec![named(1, "Desk iPhone")], app);
    let (mut plugin, mut host) = self::plugin(&mux);
    wait(&mut plugin, &mut host, |host| !names(host).is_empty());
    let saved = add(&mut plugin, &mut host, "Desk iPhone");
    let source = plugin.source(&saved);
    let (_, mut feed) = source.open_feed().unwrap();
    feed.read().unwrap();

    mux.unplug(1);
    assert!(feed.read().is_err());
    wait(&mut plugin, &mut host, |host| status(host, &saved.id).as_deref() == Some("Not plugged in"));
    assert!(source.open_feed().is_err());
    assert_eq!(source.waiting_text(), "Plug in the iPhone with a USB cable. Unlock it and tap Trust.");
    assert_eq!(source.lost_hint(), "Check the cable and start the camera in LensLink");

    // The service numbers it anew
    mux.plug(Phone { id: 5, ..named(1, "Desk iPhone") });
    wait(&mut plugin, &mut host, |host| status(host, &saved.id).as_deref() == Some(""));
    let (_, mut feed) = source.open_feed().unwrap();
    feed.read().unwrap();
    assert_eq!(source.waiting_text(), "");
}

#[test]
fn a_closed_app_and_a_phone_that_does_not_trust_this_computer_are_told_apart() {
    let mux = fake::start(vec![Phone { result: 3, trusted: false, ..named(1, "Desk iPhone") }], app);
    let (mut plugin, mut host) = self::plugin(&mux);
    wait(&mut plugin, &mut host, |host| !names(host).is_empty());
    let saved = add(&mut plugin, &mut host, "Desk iPhone");
    let source = plugin.source(&saved);
    assert!(source.open_feed().is_err());
    assert_eq!(source.waiting_text(), "Tap Trust on the iPhone and open LensLink.");

    mux.change(1, |phone| phone.trusted = true);
    assert!(source.open_feed().is_err());
    assert_eq!(source.waiting_text(), "Open LensLink on the iPhone.");

    mux.change(1, |phone| phone.result = 0);
    source.open_feed().unwrap();
    assert_eq!(source.waiting_text(), "");
}

#[test]
fn a_missing_service_is_said_and_only_windows_is_told_what_to_install() {
    // Nothing listens there
    let nobody = usbmux::Daemon::Tcp(std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap());
    let note = |host: &FakeHost| host.events.iter().rev().find_map(|e| match e {
        Event::PluggedKindSources { note, .. } => Some(note.clone()),
        _ => None,
    });
    for (windows, installed) in [(false, true), (true, true), (false, false)] {
        let mut plugin = LensLinkPlugin::new(None).without_discovery().with_usb(nobody.clone());
        plugin.cable.windows = windows;
        plugin.cable.installed = installed;
        plugin.set_config(&json!({"phones": [{"id": "lenslink:1", "name": "Desk iPhone", "udid": usb_phone(1).udid}]})).unwrap();
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        plugin.on_plugins_ready(&mut host);
        wait(&mut plugin, &mut host, |host| status(host, "lenslink:1").as_deref() == Some("Not plugged in"));
        let expected = if windows { "Install Apple Devices or iTunes to use a USB cable." } else if !installed { "Install usbmuxd to use a USB cable." } else { "" };
        assert_eq!(note(&host).as_deref(), Some(expected));
        assert!(plugged(&host).is_empty());

        let source = plugin.source(&plugin.added.saved[0]);
        assert!(source.open_feed().err().unwrap().starts_with("LensLink: usbmuxd can't be reached"));
        assert!(source.waiting_text().starts_with("Plug in the iPhone. If it already is, check that "));

        // Forgetting it takes the card's line with it
        plugin.on_event(&mut host, &Event::ForgetSourceRequested { source_id: "lenslink:1".into() });
        assert_eq!(status(&host, "lenslink:1").as_deref(), Some(""));
    }
}

#[test]
fn with_two_iphones_each_added_one_reaches_its_own() {
    let mux = fake::start(vec![usb_phone(1), usb_phone(2)], app);
    let (mut plugin, mut host) = self::plugin(&mux);
    // Neither says its name
    wait(&mut plugin, &mut host, |host| names(host).len() == 2);
    assert_eq!(names(&host), ["iPhone", "iPhone (2)"]);
    let second = add(&mut plugin, &mut host, "iPhone (2)");
    assert_eq!((second.name.as_str(), second.udid.as_str()), ("iPhone", usb_phone(2).udid.as_str()));
    let first = add(&mut plugin, &mut host, "iPhone");
    assert_eq!((first.name.as_str(), first.udid.as_str()), ("iPhone (2)", usb_phone(1).udid.as_str()));

    mux.requests.lock().unwrap().clear();
    plugin.source(&second).open_feed().unwrap();
    let asked: Vec<i64> = mux.requests.lock().unwrap().iter().filter_map(|r| r["DeviceID"].as_i64()).collect();
    assert_eq!(asked, [2]);
}

#[test]
fn a_phone_added_over_wifi_keeps_working_beside_the_same_one_on_a_cable() {
    let mux = fake::start(vec![named(1, "Desk iPhone")], app);
    let mut plugin = LensLinkPlugin::new(None).without_discovery().with_usb(mux.daemon.clone());
    // As the version before cables saved it
    let old = json!({"phones": [{"id": "lenslink:1", "name": "Desk iPhone", "numbered": false, "address": "192.168.1.20", "announced": "Desk iPhone"}]});
    plugin.set_config(&old).unwrap();
    assert_eq!(plugin.get_config(), old);
    let mut host = FakeHost::new();
    plugin.setup(&mut host);
    wait(&mut plugin, &mut host, |host| !names(host).is_empty());
    let cabled = add(&mut plugin, &mut host, "Desk iPhone");
    assert_eq!(cabled.name, "Desk iPhone (2)");
    assert_eq!(plugin.added.saved.len(), 2);
    assert_eq!(status(&host, "lenslink:1"), None);
    assert_eq!(plugin.source(&plugin.added.saved[0]).url(), "lenslink://192.168.1.20:9979");

    plugin.shutdown(&mut host);
    assert!(!plugin.cable.follows());
}
