use super::*;
use std::time::Duration;
use telescope_core::testing::FakeHost;

fn seen(name: &str, address: &str) -> discovery::Found {
    discovery::Found { name: name.into(), address: address.parse().unwrap() }
}

fn entered(address: &str) -> Event {
    Event::SourceAddressEntered { kind: KIND.into(), address: address.into(), choice: String::new() }
}

fn announce(plugin: &mut LensLinkPlugin, host: &mut FakeHost, found: &[discovery::Found]) {
    plugin.on_event(host, &Event::Posted { owner: PLUGIN_NAME.into(), token: P_FOUND.into(), data: json!(found) });
}

fn offered(host: &FakeHost) -> SourceKindOffer {
    host.events.iter().rev().find_map(|e| match e {
        Event::SourceKindOffered { offer } => Some(offer.clone()),
        _ => None,
    }).expect("an offer")
}

fn found(host: &FakeHost) -> Vec<FoundSource> {
    host.events.iter().rev().find_map(|e| match e {
        Event::FoundKindSources { kind, sources } if kind == KIND => Some(sources.clone()),
        _ => None,
    }).expect("a list")
}

#[test]
fn an_address_adds_a_phone_that_survives_a_restart_and_can_be_removed() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    plugin.setup(&mut host);
    assert!(offered(&host).sources.is_empty());

    plugin.on_event(&mut host, &entered("  192.168.1.20 "));
    let first = plugin.added.saved[0].id.clone();
    assert!(matches!(host.events.last(), Some(Event::SourceAdded { source_id }) if *source_id == first && first.starts_with("lenslink:")));
    plugin.on_event(&mut host, &entered("192.168.1.21"));
    let second = plugin.added.saved[1].id.clone();
    assert_ne!(first, second);
    let names: Vec<String> = plugin.added.saved.iter().map(Saved::shown_name).collect();
    assert_eq!(names, ["LensLink Camera", "LensLink Camera (192.168.1.21)"]);

    assert!(plugin.added.saved.iter().all(|s| s.name.is_empty()), "a generated name is stored as a marker, not in one language");

    // The same address again picks the one there
    plugin.on_event(&mut host, &entered("192.168.1.20"));
    assert!(matches!(host.events.last(), Some(Event::SourceAdded { source_id }) if *source_id == first));

    let mut again = LensLinkPlugin::new(None).without_discovery();
    again.set_config(&plugin.get_config()).unwrap();
    assert_eq!(again.added.saved, plugin.added.saved);

    plugin.on_event(&mut host, &Event::ForgetSourceRequested { source_id: first.clone() });
    assert_eq!(offered(&host).sources.len(), 1);
    assert!(host.calls.iter().any(|c| c.contains(&format!("forget_device_settings {first}"))), "{:?}", host.calls);
    plugin.on_event(&mut host, &Event::ForgetSourceRequested { source_id: second });
    assert_eq!(plugin.get_config(), json!({}));
}

#[test]
fn anything_but_an_address_is_refused() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    for text in ["", "my phone", "192.168.1", "0.0.0.0", "224.0.0.1", "255.255.255.255", "::ffff:255.255.255.255", "::ffff:0.0.0.0", "fe80::1"] {
        plugin.on_event(&mut host, &entered(text));
        assert!(matches!(host.events.last(), Some(Event::SourceRefused { kind, .. }) if kind == KIND), "{text}");
    }
    assert!(plugin.added.saved.is_empty());
}

#[test]
fn a_found_phone_is_added_in_one_press_and_followed_to_a_new_address() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    announce(&mut plugin, &mut host, &[seen("Test iPhone", "192.168.1.30")]);
    assert_eq!(found(&host)[0].id, "lenslink:Test iPhone");

    plugin.on_event(&mut host, &Event::FoundSourceAdded { source_id: "lenslink:Test iPhone".into() });
    assert_eq!(plugin.added.saved[0].name, "Test iPhone");
    assert!(found(&host).is_empty(), "an added one isn't offered again");

    announce(&mut plugin, &mut host, &[seen("Test iPhone", "192.168.1.31")]);
    assert_eq!(offered(&host).sources[0].sub, "iPhone with LensLink \u{b7} 192.168.1.31");
    let source = LensLinkSource::saved(&plugin.added.saved[0], plugin.seen.clone(), plugin.mics.of(&plugin.added.saved[0].id, mic_kind(false)), usbmux::Daemon::system());
    assert_eq!(source.resolve(&OpenStop::default()).unwrap(), "192.168.1.31:9979".parse().unwrap());
}

#[test]
fn a_phone_saved_with_an_escaped_name_reads_cleanly_and_is_still_followed() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    let saved = |name: &str| json!({"id": "lenslink:1", "name": name, "numbered": false, "address": "192.168.1.30", "announced": name});
    // What 5.3.0 wrote for "Luna 12.5", then what this version writes back
    for name in [r"Luna 12\.5", "Luna 12.5"] {
        plugin.set_config(&json!({"phones": [saved(name)]})).unwrap();
        assert_eq!((plugin.added.saved[0].name.as_str(), plugin.added.saved[0].announced.as_str()), ("Luna 12.5", "Luna 12.5"));
    }
    announce(&mut plugin, &mut host, &[seen("Luna 12.5", "192.168.1.31")]);
    assert!(found(&host).is_empty(), "it's the one already added");
    assert_eq!(offered(&host).sources[0].sub, "iPhone with LensLink \u{b7} 192.168.1.31");
}

#[test]
fn an_added_phone_has_its_own_mic_until_it_is_removed() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    let mics = plugin.mics();
    plugin.on_event(&mut host, &entered("192.168.1.20"));
    let id = plugin.added.saved[0].id.clone();
    assert!(mics.has(&id));
    assert_eq!(mics.key(&id), "lenslink://wifi/audio");

    plugin.on_event(&mut host, &Event::ForgetSourceRequested { source_id: id.clone() });
    assert!(!mics.has(&id));
}

#[test]
fn an_ipv4_mapped_address_is_kept_as_ipv4() {
    assert_eq!(typed_address("::ffff:192.168.1.20"), Some("192.168.1.20".parse().unwrap()));
}

#[test]
fn a_followed_phone_that_stops_announcing_is_waited_for_before_its_old_address_is_tried() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    announce(&mut plugin, &mut host, &[seen("Test iPhone", "192.168.1.30")]);
    plugin.on_event(&mut host, &Event::FoundSourceAdded { source_id: "lenslink:Test iPhone".into() });
    announce(&mut plugin, &mut host, &[]);
    let source = LensLinkSource::saved(&plugin.added.saved[0], plugin.seen.clone(), plugin.mics.of(&plugin.added.saved[0].id, mic_kind(false)), usbmux::Daemon::system());

    // It waits for the phone, wherever that turns up
    let seen_now = plugin.seen.clone();
    let back = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        *locked(&seen_now) = vec![seen("Test iPhone", "192.168.1.31")];
    });
    assert_eq!(source.resolve(&OpenStop::default()).unwrap(), "192.168.1.31:9979".parse().unwrap());
    back.join().unwrap();

    announce(&mut plugin, &mut host, &[]);
    let stopped = OpenStop::default();
    stopped.stop();
    assert!(source.resolve(&stopped).is_err());

    // Whoever has its old address now is another phone
    plugin.on_event(&mut host, &entered("192.168.1.30"));
    assert_eq!(plugin.added.saved.len(), 2);
}

#[test]
fn a_network_that_stays_silent_gets_the_last_known_address() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    announce(&mut plugin, &mut host, &[seen("Test iPhone", "192.168.1.30")]);
    plugin.on_event(&mut host, &Event::FoundSourceAdded { source_id: "lenslink:Test iPhone".into() });
    announce(&mut plugin, &mut host, &[]);
    let source = LensLinkSource::saved(&plugin.added.saved[0], plugin.seen.clone(), plugin.mics.of(&plugin.added.saved[0].id, mic_kind(false)), usbmux::Daemon::system());
    assert_eq!(source.resolve(&OpenStop::default()).unwrap(), "192.168.1.30:9979".parse().unwrap());
}

#[test]
fn an_ipv6_address_from_bonjour_is_kept_on_the_added_phone() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    announce(&mut plugin, &mut host, &[seen("Test iPhone", "2001:db8::7")]);
    plugin.on_event(&mut host, &Event::FoundSourceAdded { source_id: "lenslink:Test iPhone".into() });
    assert_eq!(plugin.added.saved[0].address, Some("2001:db8::7".parse().unwrap()));
}

#[test]
fn the_dev_launchers_source_is_listed_and_another_finder_is_not_taken() {
    let target = Target::Address("192.168.1.40:9979".parse().unwrap());
    let (mut plugin, mut host) = (LensLinkPlugin::new(Some(target)).without_discovery(), FakeHost::new());
    plugin.setup(&mut host);
    assert_eq!(offered(&host).sources[0].id, "lenslink:camera");
    plugin.on_event(&mut host, &Event::FoundSourceAdded { source_id: "other:phone".into() });
    assert!(plugin.added.saved.is_empty());
    assert_eq!(plugin.get_config(), json!({}), "the launcher's phone isn't saved");
}
