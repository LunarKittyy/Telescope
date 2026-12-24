//! Added iPhones with Moblin, against the stand-in usbmuxd.

use super::fake_phone::{config, frame_at, hello, CLOCK_US};
use super::*;
use crate::lenslink::LensLinkPlugin;
use crate::usbmux::fake::{self, usb_phone, FakeMux, Phone};
use std::io::{Read, Write};
use std::net::TcpStream;
use telescope_core::event::FoundSource;
use telescope_core::json;
use telescope_core::testing::FakeHost;

// Baseline 1280x720 SPS and PPS in an avcC record, then an IDR picture.
const RECORD: &[u8] = &[1, 0x42, 0, 0x1f, 0xff, 0xe1, 0, 10, 0x67, 0x42, 0, 0x1f, 0xf4, 0x02, 0x80, 0x2d, 0xc8, 0, 1, 0, 4, 0x68, 0xce, 0x06, 0xe2];
const IDR: &[u8] = &[0, 0, 0, 2, 0x65, 0x80];

/// Moblin on the other end of a cable: it sends one picture and waits until the connection ends.
fn app(mut socket: TcpStream) {
    let _ = socket.read_exact(&mut [0; 6]);
    let _ = socket.write_all(&[hello(), config(0, (1280, 720), RECORD), frame_at(CLOCK_US, IDR, true)].concat());
    let _ = socket.read_to_end(&mut Vec::new());
}

fn named(id: i64, name: &'static str) -> Phone {
    Phone { name, ..usb_phone(id) }
}

fn plugin(cables: &Cables) -> (MobcamPlugin, FakeHost) {
    let mut plugin = MobcamPlugin::new(Arc::new(telescope_media::FfmpegMedia), false).with_cables(cables.clone());
    let mut host = FakeHost::new();
    plugin.setup(&mut host);
    (plugin, host)
}

/// Hands the watcher's posts to the plugin until `done`.
fn wait(plugin: &mut dyn Plugin, host: &mut FakeHost, done: impl Fn(&FakeHost) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(host) {
        assert!(Instant::now() < deadline, "{:?}", host.events);
        for (token, data) in host.take_posted() {
            let owner = plugin.info().name;
            plugin.on_event(host, &Event::Posted { owner, token, data });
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

fn add(plugin: &mut MobcamPlugin, host: &mut FakeHost, name: &str) -> Saved {
    let row = plugged(host).into_iter().find(|row| row.name == name).unwrap();
    plugin.on_event(host, &Event::FoundSourceAdded { source_id: row.id });
    plugin.added.saved.last().unwrap().clone()
}

#[test]
fn a_plugged_in_phone_is_added_survives_a_restart_and_streams_over_its_cable() {
    let mux = fake::start(vec![named(1, "Desk iPhone")], app);
    let (mut plugin, mut host) = self::plugin(&Cables::of(mux.daemon.clone()));
    wait(&mut plugin, &mut host, |host| names(host) == ["Desk iPhone"]);
    let row = plugged(&host)[0].clone();
    assert_eq!((row.id.as_str(), row.kind.as_str(), row.address.as_str()), ("mobcam:usb:1", "iPhone with Moblin", "USB"));

    let saved = add(&mut plugin, &mut host, "Desk iPhone");
    assert!(plugged(&host).is_empty(), "an added one isn't offered again");
    // The udid is in the settings file and nowhere else
    assert!(!format!("{:?}{:?}", host.events, host.calls).contains(&saved.udid));

    let mut again = MobcamPlugin::new(Arc::new(telescope_media::FfmpegMedia), false).without_discovery().with_cables(Cables::of(mux.daemon.clone()));
    again.set_config(&plugin.get_config()).unwrap();
    assert_eq!(again.added.saved, plugin.added.saved);
    let source = again.source(Some(&again.added.saved[0]));
    assert_eq!((source.id(), source.name(), source.url()), (saved.id, "Desk iPhone".into(), "mobcam://usb".into()));
    let (_, mut feed) = source.open_feed().unwrap();
    feed.read().unwrap();
}

#[test]
fn a_pulled_cable_is_said_and_the_stream_comes_back_when_it_is_in_again() {
    let mux = fake::start(vec![named(1, "Desk iPhone")], app);
    let (mut plugin, mut host) = self::plugin(&Cables::of(mux.daemon.clone()));
    wait(&mut plugin, &mut host, |host| !names(host).is_empty());
    let saved = add(&mut plugin, &mut host, "Desk iPhone");
    let source = plugin.source(Some(&saved));
    let (_, mut feed) = source.open_feed().unwrap();
    feed.read().unwrap();

    mux.unplug(1);
    wait(&mut plugin, &mut host, |host| status(host, &saved.id).as_deref() == Some("Not plugged in"));
    assert!(source.open_feed().is_err());
    assert_eq!(source.waiting_text(), "Plug in the iPhone with a USB cable. Unlock it and tap Trust.");
    assert_eq!(source.lost_hint(), "Check the cable and go live in Moblin");

    // The service numbers it anew
    mux.plug(Phone { id: 5, ..named(1, "Desk iPhone") });
    wait(&mut plugin, &mut host, |host| status(host, &saved.id).as_deref() == Some(""));
    let (_, mut feed) = source.open_feed().unwrap();
    feed.read().unwrap();
    assert_eq!(source.waiting_text(), "");
}

#[test]
fn moblin_not_live_and_a_phone_that_does_not_trust_this_computer_are_told_apart() {
    let mux = fake::start(vec![Phone { result: 3, trusted: false, ..named(1, "Desk iPhone") }], app);
    let (mut plugin, mut host) = self::plugin(&Cables::of(mux.daemon.clone()));
    wait(&mut plugin, &mut host, |host| !names(host).is_empty());
    let saved = add(&mut plugin, &mut host, "Desk iPhone");
    let source = plugin.source(Some(&saved));
    assert!(source.open_feed().is_err());
    assert_eq!(source.waiting_text(), "Tap Trust on the iPhone and open Moblin.");

    mux.change(1, |phone| phone.trusted = true);
    assert!(source.open_feed().is_err());
    assert_eq!(source.waiting_text(), "Go live in Moblin with a Mobcam stream on port 7790 (mobcam://localhost:7790)");
}

#[test]
fn a_missing_service_is_said_and_only_windows_is_told_what_to_install() {
    // Nothing listens there
    let nobody = usbmux::Daemon::Tcp(([127, 0, 0, 1], telescope_core::testing::free_port()).into());
    for (windows, installed) in [(false, true), (true, true), (false, false)] {
        let mut plugin = MobcamPlugin::new(Arc::new(telescope_media::FfmpegMedia), false).with_cables(Cables::of(nobody.clone()));
        plugin.cable.windows = windows;
        plugin.cable.installed = installed;
        plugin.set_config(&json!({"phones": [{"id": "mobcam:1", "name": "Desk iPhone", "udid": usb_phone(1).udid}]})).unwrap();
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        plugin.on_plugins_ready(&mut host);
        wait(&mut plugin, &mut host, |host| status(host, "mobcam:1").as_deref() == Some("Not plugged in"));
        let note = host.events.iter().rev().find_map(|e| match e {
            Event::PluggedKindSources { note, .. } => Some(note.clone()),
            _ => None,
        });
        assert_eq!(note.as_deref(), Some(if windows { "Install Apple Devices or iTunes to use a USB cable." } else if !installed { "Install usbmuxd to use a USB cable." } else { "" }));
        assert!(plugged(&host).is_empty());

        // Forgetting it takes the card's line with it
        plugin.on_event(&mut host, &Event::ForgetSourceRequested { source_id: "mobcam:1".into() });
        assert_eq!(status(&host, "mobcam:1").as_deref(), Some(""));
        assert!(plugin.added.saved.is_empty());
    }
}

#[test]
fn with_two_iphones_each_added_one_reaches_its_own() {
    let mux = fake::start(vec![usb_phone(1), usb_phone(2)], app);
    let (mut plugin, mut host) = self::plugin(&Cables::of(mux.daemon.clone()));
    // Neither says its name
    wait(&mut plugin, &mut host, |host| names(host).len() == 2);
    let second = add(&mut plugin, &mut host, "iPhone (2)");
    assert_eq!(second.udid, usb_phone(2).udid);

    mux.requests.lock().unwrap().clear();
    plugin.source(Some(&second)).open_feed().unwrap();
    let asked: Vec<i64> = mux.requests.lock().unwrap().iter().filter_map(|r| r["DeviceID"].as_i64()).collect();
    assert_eq!(asked, [2]);
}

fn listens(mux: &FakeMux) -> usize {
    mux.requests.lock().unwrap().iter().filter(|r| r["MessageType"] == "Listen").count()
}

#[test]
fn moblin_and_lenslink_share_one_watcher_and_each_carries_on_without_the_other() {
    let mux = fake::start(vec![named(1, "Desk iPhone")], app);
    let cables = Cables::of(mux.daemon.clone());
    let mut lenslink = LensLinkPlugin::new(None).with_cables(cables.clone()).without_network();
    let mut lens_host = FakeHost::new();
    lenslink.setup(&mut lens_host);
    wait(&mut lenslink, &mut lens_host, |host| !names(host).is_empty());

    // The second one hears what's plugged in already, over the same connection
    let (mut moblin, mut host) = plugin(&cables);
    wait(&mut moblin, &mut host, |host| names(host) == ["Desk iPhone"]);
    assert_eq!(listens(&mux), 1);
    assert_eq!(plugged(&lens_host)[0].id, "lenslink:usb:1");

    lenslink.shutdown(&mut lens_host);
    mux.plug(named(2, "Spare iPhone"));
    wait(&mut moblin, &mut host, |host| names(host).len() == 2);
    assert_eq!(listens(&mux), 1);

    // With nobody following, the next one starts afresh
    moblin.shutdown(&mut host);
    let (mut moblin, mut host) = plugin(&cables);
    wait(&mut moblin, &mut host, |host| names(host).len() == 2);
    assert_eq!(listens(&mux), 2);
}
