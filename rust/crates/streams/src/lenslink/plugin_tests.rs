use super::*;
use telescope_core::testing::FakeHost;

fn seen(name: &str, address: &str) -> discovery::Found {
    discovery::Found { name: name.into(), address: address.parse().unwrap() }
}

fn entered(address: &str) -> Event {
    Event::SourceAddressEntered { kind: KIND.into(), address: address.into() }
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
        Event::FoundSources { sources } => Some(sources.clone()),
        _ => None,
    }).expect("a list")
}

#[test]
fn an_address_adds_a_phone_that_survives_a_restart_and_can_be_removed() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    plugin.setup(&mut host);
    assert!(offered(&host).sources.is_empty());

    plugin.on_event(&mut host, &entered("  192.168.1.20 "));
    assert!(matches!(host.events.last(), Some(Event::SourceAdded { source_id }) if source_id == "lenslink:1"));
    plugin.on_event(&mut host, &entered("192.168.1.21"));
    let names: Vec<String> = plugin.saved.iter().map(|s| s.name.clone()).collect();
    assert_eq!(names, ["LensLink Camera", "LensLink Camera (192.168.1.21)"]);

    // The same address again picks the one there
    plugin.on_event(&mut host, &entered("192.168.1.20"));
    assert!(matches!(host.events.last(), Some(Event::SourceAdded { source_id }) if source_id == "lenslink:1"));

    let mut again = LensLinkPlugin::new(None).without_discovery();
    again.set_config(&plugin.get_config()).unwrap();
    assert_eq!(again.saved, plugin.saved);

    plugin.on_event(&mut host, &Event::ForgetSourceRequested { source_id: "lenslink:1".into() });
    assert_eq!(offered(&host).sources.len(), 1);
    assert!(host.calls.iter().any(|c| c.contains("forget_device_settings lenslink:1")), "{:?}", host.calls);
    plugin.on_event(&mut host, &Event::ForgetSourceRequested { source_id: "lenslink:2".into() });
    assert_eq!(plugin.get_config(), json!({}));
}

#[test]
fn anything_but_an_address_is_refused() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    for text in ["", "my phone", "192.168.1", "0.0.0.0", "224.0.0.1"] {
        plugin.on_event(&mut host, &entered(text));
        assert!(matches!(host.events.last(), Some(Event::SourceRefused { kind, .. }) if kind == KIND), "{text}");
    }
    assert!(plugin.saved.is_empty());
}

#[test]
fn a_found_phone_is_added_in_one_press_and_followed_to_a_new_address() {
    let (mut plugin, mut host) = (LensLinkPlugin::new(None).without_discovery(), FakeHost::new());
    announce(&mut plugin, &mut host, &[seen("Test iPhone", "192.168.1.30")]);
    assert_eq!(found(&host)[0].id, "lenslink:Test iPhone");

    plugin.on_event(&mut host, &Event::FoundSourceAdded { source_id: "lenslink:Test iPhone".into() });
    assert_eq!(plugin.saved[0].name, "Test iPhone");
    assert!(found(&host).is_empty(), "an added one isn't offered again");

    announce(&mut plugin, &mut host, &[seen("Test iPhone", "192.168.1.31")]);
    assert_eq!(offered(&host).sources[0].sub, "iPhone with LensLink \u{b7} 192.168.1.31");
    let source = LensLinkSource::saved(&plugin.saved[0], plugin.seen.clone());
    assert_eq!(source.resolve(&OpenStop::default()).unwrap(), "192.168.1.31:9979".parse().unwrap());
}

#[test]
fn the_dev_launchers_source_is_listed_and_another_finder_is_not_taken() {
    let target = Target::Address("192.168.1.40:9979".parse().unwrap());
    let (mut plugin, mut host) = (LensLinkPlugin::new(Some(target)).without_discovery(), FakeHost::new());
    plugin.setup(&mut host);
    assert_eq!(offered(&host).sources[0].id, "lenslink:camera");
    plugin.on_event(&mut host, &Event::FoundSourceAdded { source_id: "other:phone".into() });
    assert!(plugin.saved.is_empty());
    assert_eq!(plugin.get_config(), json!({}), "the launcher's phone isn't saved");
}
