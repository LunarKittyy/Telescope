use super::*;
use serde_json::json;
use telescope_core::testing::FakeHost;

fn plugin(dev: Option<NetworkStream>) -> NetworkStreamPlugin {
    NetworkStreamPlugin::new(tests::Scripted::new(vec![]), dev)
}

fn entered(protocol: &str, address: &str) -> Event {
    Event::SourceAddressEntered { kind: KIND.into(), address: address.into(), choice: protocol.into() }
}

fn offered(host: &FakeHost) -> SourceKindOffer {
    host.events.iter().rev().find_map(|e| match e {
        Event::SourceKindOffered { offer } => Some(offer.clone()),
        _ => None,
    }).expect("an offer")
}

#[test]
fn each_protocol_is_added_kept_over_a_restart_and_removed() {
    let (mut p, mut host) = (plugin(None), FakeHost::new());
    p.setup(&mut host);
    assert!(offered(&host).sources.is_empty());

    p.on_event(&mut host, &entered("rtsp", " rtsp://admin:hunter2@192.168.1.20:8554/live "));
    assert!(matches!(host.events.last(), Some(Event::SourceAdded { source_id }) if *source_id == p.added.saved[0].id && source_id.starts_with("network:")));
    p.on_event(&mut host, &entered("srt", "9000"));
    p.on_event(&mut host, &entered("rtmp", "1935"));
    p.on_event(&mut host, &entered("srt", "9001"));
    let names: Vec<String> = p.added.saved.iter().map(Saved::name).collect();
    assert_eq!(names, ["Stream from 192.168.1.20", "SRT stream on port 9000", "RTMP stream on port 1935", "SRT stream on port 9001"]);
    let subs: Vec<String> = offered(&host).sources.into_iter().map(|s| s.sub).collect();
    assert_eq!(subs, ["RTSP \u{b7} rtsp://192.168.1.20:8554/live", "SRT \u{b7} port 9000", "RTMP \u{b7} port 1935", "SRT \u{b7} port 9001"], "no password shown");

    // The same stream again picks the one there
    p.on_event(&mut host, &entered("srt", "9000"));
    let srt = p.added.saved[1].id.clone();
    assert!(matches!(host.events.last(), Some(Event::SourceAdded { source_id }) if *source_id == srt));
    assert_eq!(p.added.saved.len(), 4);

    let mut again = plugin(None);
    again.set_config(&p.get_config()).unwrap();
    assert_eq!(again.added.saved, p.added.saved);

    p.on_event(&mut host, &Event::ForgetSourceRequested { source_id: srt.clone() });
    assert_eq!(offered(&host).sources.len(), 3);
    assert!(host.calls.iter().any(|c| c.contains(&format!("forget_device_settings {srt}"))), "{:?}", host.calls);
    p.shutdown(&mut host);
    assert!(matches!(host.events.last(), Some(Event::SourceKindRemoved { kind }) if kind == KIND));
}

#[test]
fn what_cannot_be_used_is_refused_and_says_what_to_enter() {
    let (mut p, mut host) = (plugin(None), FakeHost::new());
    let why = |p: &mut NetworkStreamPlugin, host: &mut FakeHost, protocol: &str, text: &str| {
        p.on_event(host, &entered(protocol, text));
        match host.events.last() {
            Some(Event::SourceRefused { kind, text }) if kind == KIND => text.clone(),
            other => panic!("{protocol} {text:?} gave {other:?}"),
        }
    };
    for text in ["", "192.168.1.20 8080", "http://camera/x", "rtsp://255.255.255.255/x", "rtsp://host:0/x"] {
        assert!(why(&mut p, &mut host, "rtsp", text).contains("rtsp://192.168.1.20:8554/stream"), "{text}");
    }
    assert!(why(&mut p, &mut host, "rtsp", "RTSPS://camera/x").contains("isn't supported"));
    for protocol in ["srt", "rtmp", ""] {
        for text in ["", "0", "80", "1023", "65536", "9000a"] {
            assert!(why(&mut p, &mut host, protocol, text).contains("1024 to 65535"), "{protocol} {text}");
        }
    }
    assert!(p.added.saved.is_empty());
}

#[test]
fn a_settings_entry_that_cannot_be_opened_is_left_out() {
    let mut p = plugin(None);
    p.set_config(&json!({"streams": [
        {"id": "network:1", "protocol": "srt", "address": "9000"},
        {"id": "network:2", "protocol": "srt", "address": "nine"},
        {"id": "network:stream", "protocol": "srt", "address": "9002"},
        {"id": "other:1", "protocol": "srt", "address": "9003"},
        {"id": "network:3"},
    ]})).unwrap();
    assert_eq!(p.added.saved.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["network:1"]);
}

#[test]
fn the_dev_launchers_source_is_listed_but_not_saved() {
    let (mut p, mut host) = (plugin(Some(NetworkStream::SrtListen { port: 9000 })), FakeHost::new());
    p.setup(&mut host);
    assert_eq!(offered(&host).sources[0].id, "network:stream");
    assert_eq!(p.get_config(), json!({}));
    p.on_event(&mut host, &Event::ForgetSourceRequested { source_id: "network:stream".into() });
    assert!(offered(&host).sources.is_empty());
}

#[test]
fn a_port_starts_at_the_usual_one_and_says_where_to_send_at_the_address_this_computer_has_now() {
    let web = Arc::new(telescope_core::testing::FakeWeb { addresses: vec!["192.0.2.10".into(), "100.64.0.7".into()].into(), ..Default::default() });
    let (mut p, mut host) = (plugin(None).with_web(web.clone()), FakeHost::new());
    p.setup(&mut host);
    let send_to = |host: &FakeHost| offered(host).choices.into_iter().map(|c| (c.id, c.value, c.send_to)).collect::<Vec<_>>();
    assert_eq!(send_to(&host), [
        ("rtsp".into(), "".into(), "".into()),
        ("srt".into(), "9000".into(), "srt://192.0.2.10:{entered}".into()),
        ("rtmp".into(), "1935".into(), "rtmp://192.0.2.10:{entered}/live/telescope".into()),
        ("http".into(), "".into(), "".into()),
    ]);

    *web.addresses.lock().unwrap() = vec!["192.0.2.11".into()];
    p.on_event(&mut host, &Event::SourceKindStepOpened { kind: "lenslink".into() });
    assert_eq!(send_to(&host)[1].2, "srt://192.0.2.10:{entered}", "another kind's step");
    p.on_event(&mut host, &Event::SourceKindStepOpened { kind: KIND.into() });
    assert_eq!(send_to(&host)[1].2, "srt://192.0.2.11:{entered}");

    web.addresses.lock().unwrap().clear();
    p.on_event(&mut host, &Event::SourceKindStepOpened { kind: KIND.into() });
    assert_eq!(send_to(&host)[1], ("srt".into(), "9000".into(), "".into()), "no address, no line");
}

#[test]
fn srt_is_only_offered_where_it_can_be_received_and_a_saved_one_stays_listed() {
    let (mut p, mut host) = (NetworkStreamPlugin::new(tests::Scripted::without_srt(), None), FakeHost::new());
    p.set_config(&json!({"streams": [{"id": "network:1", "protocol": "srt", "address": "9000"}, {"id": "network:2", "protocol": "rtmp", "address": "1935"}]})).unwrap();
    p.setup(&mut host);
    let offer = offered(&host);
    assert_eq!(offer.choices.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["rtsp", "rtmp", "http"]);
    assert_eq!(offer.sub, "RTSP, RTMP or HTTP");
    assert!(!p.info().about.contains("SRT"));
    assert_eq!(offer.sources.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["network:1", "network:2"]);
    assert_eq!(offer.addressable, ["network:2"]);
}

fn changed(source_id: &str, address: &str) -> Event {
    Event::SourceAddressChanged { source_id: source_id.into(), address: address.into() }
}

fn refusal(host: &FakeHost) -> Option<String> {
    match host.events.last() {
        Some(Event::SourceRefused { kind, text }) if kind == KIND => Some(text.clone()),
        _ => None,
    }
}

#[test]
fn changing_the_address_keeps_the_id_and_the_settings() {
    let (mut p, mut host) = (plugin(None), FakeHost::new());
    p.setup(&mut host);
    p.on_event(&mut host, &entered("rtsp", "rtsp://admin:hunter2@192.0.2.20:8554/live"));
    p.on_event(&mut host, &entered("rtsp", "rtsp://192.0.2.21/other"));
    let id = p.added.saved[0].id.clone();
    assert!(offered(&host).addressable.contains(&id));

    // The field opens with the password hidden
    p.on_event(&mut host, &Event::SourceAddressRequested { source_id: id.clone() });
    let Some(Event::SourceAddressOffered { choice, address, .. }) = host.events.last().cloned() else { panic!("{:?}", host.events.last()) };
    assert_eq!((choice.as_str(), address.as_str()), ("rtsp", "rtsp://admin:*****@192.0.2.20:8554/live"));

    // Saved as it came back: the stars are the old password again
    host.calls.clear();
    p.on_event(&mut host, &changed(&id, "rtsp://admin:*****@192.0.2.99:8554/live"));
    assert!(matches!(host.events.last(), Some(Event::SourceEdited { source_id }) if *source_id == id));
    assert_eq!(p.added.saved.len(), 2);
    assert_eq!((p.added.saved[0].id.as_str(), p.added.saved[0].name()), (id.as_str(), "Stream from 192.0.2.99".into()), "an address in a name follows it");
    assert_eq!(p.added.saved[0].address, "rtsp://admin:hunter2@192.0.2.99:8554/live");
    assert!(host.calls.iter().any(|c| c.contains("save_now")), "{:?}", host.calls);
    // A stream that isn't running isn't started
    assert!(!host.calls.iter().any(|c| c.contains("reconnect_source")), "{:?}", host.calls);
    assert!(offered(&host).sources[0].sub.contains("192.0.2.99") && !offered(&host).sources[0].sub.contains("hunter2"));
    // A new password is taken as typed
    p.on_event(&mut host, &changed(&id, "rtsp://admin:fresh@192.0.2.99:8554/live"));
    assert_eq!(p.added.saved[0].address, "rtsp://admin:fresh@192.0.2.99:8554/live");
}

#[test]
fn a_running_stream_restarts_on_its_new_address_and_one_that_isnt_changed_does_not() {
    let (mut p, mut host) = (plugin(None), FakeHost::new());
    p.setup(&mut host);
    p.on_event(&mut host, &entered("srt", "9000"));
    let id = p.added.saved[0].id.clone();
    host.live.push(id.clone());
    host.calls.clear();
    p.on_event(&mut host, &changed(&id, "9000"));
    assert!(matches!(host.events.last(), Some(Event::SourceEdited { .. })));
    assert!(!host.calls.iter().any(|c| c.contains("reconnect_source")), "{:?}", host.calls);
    p.on_event(&mut host, &changed(&id, "9100"));
    assert_eq!(p.added.saved[0].address, "9100");
    assert!(host.calls.iter().any(|c| c == &format!("reconnect_source {id}")), "{:?}", host.calls);
}

#[test]
fn a_bad_address_is_refused_with_the_words_adding_uses_and_nothing_changes() {
    let (mut p, mut host) = (plugin(None), FakeHost::new());
    p.setup(&mut host);
    p.on_event(&mut host, &entered("rtsp", "rtsp://192.0.2.20/a"));
    p.on_event(&mut host, &entered("srt", "9000"));
    let (rtsp, srt) = (p.added.saved[0].id.clone(), p.added.saved[1].id.clone());
    let before = p.added.saved.clone();
    for (id, protocol, text) in [(&rtsp, "rtsp", ""), (&rtsp, "rtsp", "http://camera/x"), (&rtsp, "rtsp", "RTSPS://camera/x"), (&srt, "srt", "80"), (&srt, "srt", "nine")] {
        p.on_event(&mut host, &entered(protocol, text));
        let adding = refusal(&host).expect("adding is refused");
        p.on_event(&mut host, &changed(id, text));
        assert_eq!(refusal(&host), Some(adding), "{text}");
    }
    // Another stream's address
    p.on_event(&mut host, &entered("srt", "9001"));
    let other = p.added.saved[2].id.clone();
    p.on_event(&mut host, &changed(&other, "9000"));
    assert!(refusal(&host).unwrap().contains("already uses"));
    assert_eq!(p.added.saved[..2], before[..]);
    // Not one of ours
    let count = host.events.len();
    p.on_event(&mut host, &changed("browser:1", "9005"));
    assert_eq!(host.events.len(), count);
}

#[test]
fn an_http_camera_is_added_named_kept_and_refused_with_a_reason() {
    let (mut p, mut host) = (plugin(None), FakeHost::new());
    p.setup(&mut host);
    p.on_event(&mut host, &entered("http", " http://admin:hunter2@192.168.1.20:8080/video?key=abc "));
    assert!(matches!(host.events.last(), Some(Event::SourceAdded { .. })));
    p.on_event(&mut host, &entered("http", "https://camera.local/mjpeg"));
    let names: Vec<String> = p.added.saved.iter().map(Saved::name).collect();
    assert_eq!(names, ["Stream from 192.168.1.20", "camera"]);
    let subs: Vec<String> = offered(&host).sources.into_iter().map(|s| s.sub).collect();
    assert_eq!(subs, ["HTTP \u{b7} 192.168.1.20:8080/video", "HTTP \u{b7} camera.local/mjpeg"], "no password or key shown");
    // The login stays in what is saved, like RTSP's
    let config = p.get_config();
    let mut again = plugin(None);
    again.set_config(&config).unwrap();
    assert_eq!(again.added.saved, p.added.saved);

    for text in ["", "192.168.1.20 8080", "rtsp://camera/x", "http://host:0/x"] {
        p.on_event(&mut host, &entered("http", text));
        match host.events.last() {
            Some(Event::SourceRefused { text, .. }) => assert!(text.contains("http://192.168.1.20:8080/video"), "{text}"),
            other => panic!("{text:?} gave {other:?}"),
        }
    }
    assert_eq!(p.added.saved.len(), 2);
}

#[test]
fn an_http_address_changes_with_its_password_hidden() {
    let (mut p, mut host) = (plugin(None), FakeHost::new());
    p.setup(&mut host);
    p.on_event(&mut host, &entered("http", "http://admin:hunter2@192.0.2.20/video"));
    let id = p.added.saved[0].id.clone();
    p.on_event(&mut host, &Event::SourceAddressRequested { source_id: id.clone() });
    let Some(Event::SourceAddressOffered { choice, address, .. }) = host.events.last().cloned() else { panic!("{:?}", host.events.last()) };
    assert_eq!((choice.as_str(), address.as_str()), ("http", "http://admin:*****@192.0.2.20/video"));
    p.on_event(&mut host, &changed(&id, "http://admin:*****@192.0.2.99/video"));
    assert_eq!(p.added.saved[0].address, "http://admin:hunter2@192.0.2.99/video");
    p.on_event(&mut host, &changed(&id, "admin:*****@192.0.2.98/video"));
    assert_eq!(p.added.saved[0].address, "http://admin:hunter2@192.0.2.98/video");
}

/// Opens the stream that was added last, whose sender says this about itself, and hands the plugin what came of it.
fn connect(p: &mut NetworkStreamPlugin, host: &mut FakeHost, title: &str, encoder: &str, sender: Option<&str>) {
    let source = p.sources[&p.added.saved.last().unwrap().id].clone();
    source.notes.set_title(title.into(), encoder.into());
    if let Some(sender) = sender {
        source.notes.set_sender(sender.parse().unwrap());
    }
    let _ = source.open_feed().unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let posted = loop {
        let posted: Vec<_> = host.take_posted().into_iter().filter(|(token, _)| token == P_NAMED).collect();
        if !posted.is_empty() || std::time::Instant::now() > until {
            break posted;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert_eq!(posted.len(), 1);
    for (token, data) in posted {
        p.on_event(host, &Event::Posted { owner: PLUGIN_NAME.into(), token, data });
    }
}

fn connecting(names: &[(&str, &str)]) -> (NetworkStreamPlugin, FakeHost) {
    let web = telescope_core::testing::FakeWeb::default();
    *web.device_names.lock().unwrap() = names.iter().map(|(ip, name)| (ip.parse().unwrap(), name.to_string())).collect();
    let (mut p, mut host) = (NetworkStreamPlugin::new(tests::Scripted::new((0..9).map(|_| Ok(())).collect()), None).with_web(Arc::new(web)), FakeHost::new());
    p.setup(&mut host);
    (p, host)
}

#[test]
fn an_http_stream_is_named_by_its_first_connection_too() {
    let (port, _) = http_tests::serve(|_| http_tests::multipart(&[http_tests::jpeg(1)]));
    let (mut p, mut host) = connecting(&[]);
    p.on_event(&mut host, &entered("http", &format!("http://127.0.0.1:{port}/video")));
    connect(&mut p, &mut host, "Back garden", "", None);
    assert_eq!(p.added.saved[0].name(), "Back garden");
}

#[test]
fn the_first_connection_gives_a_better_name_once() {
    let (mut p, mut host) = connecting(&[("192.0.2.21", "shed-pi"), ("192.0.2.30", "studio")]);
    p.on_event(&mut host, &entered("rtsp", "rtsp://admin:hunter2@192.0.2.20/live"));
    connect(&mut p, &mut host, "Back garden", "", None);
    p.on_event(&mut host, &entered("rtsp", "rtsp://192.0.2.21/live"));
    connect(&mut p, &mut host, "Media Presentation", "", None);
    p.on_event(&mut host, &entered("rtsp", "rtsp://admin:hunter2@192.0.2.22/live"));
    connect(&mut p, &mut host, "admin hunter2", "", None);
    p.on_event(&mut host, &entered("rtmp", "1935"));
    connect(&mut p, &mut host, "", "obs-output module (libobs version 30.1.2)", Some("192.0.2.30"));
    p.on_event(&mut host, &entered("rtsp", "rtsp://192.0.2.23/side"));
    connect(&mut p, &mut host, "Back garden", "", None);
    let names = |p: &NetworkStreamPlugin| p.added.saved.iter().map(Saved::name).collect::<Vec<_>>();
    let wanted = ["Back garden", "shed-pi", "Stream from 192.0.2.22", "OBS on studio", "Back garden (side)"];
    assert_eq!(names(&p), wanted);
    // What the picker lists is the same source under its new name
    let id = p.added.saved[0].id.clone();
    assert_eq!(host.stream_sources.iter().rfind(|s| s.id() == id).unwrap().name(), "Back garden");

    // Connecting again changes nothing, and neither does a restart
    let source = p.sources[&id].clone();
    source.notes.set_title("Something else".into(), String::new());
    source.open_feed().unwrap();
    p.on_event(&mut host, &Event::Posted { owner: PLUGIN_NAME.into(), token: P_NAMED.into(), data: json!({"id": id, "address": p.added.saved[0].address, "named": {"title": "Something else"}}) });
    assert_eq!(names(&p), wanted);
    let mut again = plugin(None);
    again.set_config(&p.get_config()).unwrap();
    assert_eq!(names(&again), wanted);

    // A camera at another address is another camera; a new password isn't
    p.on_event(&mut host, &changed(&id, "rtsp://admin:fresh@192.0.2.20/live"));
    assert_eq!(names(&p)[0], "Back garden");
    p.on_event(&mut host, &changed(&id, "rtsp://admin:fresh@192.0.2.40/live"));
    assert_eq!(names(&p)[0], "Stream from 192.0.2.40");
}

#[test]
fn streams_from_one_address_are_told_apart_by_path_then_port_then_a_number() {
    let (mut p, mut host) = (plugin(None), FakeHost::new());
    p.setup(&mut host);
    for address in ["rtsp://192.0.2.20/main", "rtsp://192.0.2.20/garage", "rtsp://192.0.2.20:8555/garage", "rtsp://192.0.2.20/x9K2mQ7pLw", "http://192.0.2.20/?token=abcdef"] {
        p.on_event(&mut host, &entered(if address.starts_with("http") { "http" } else { "rtsp" }, address));
    }
    let names: Vec<String> = p.added.saved.iter().map(Saved::name).collect();
    assert_eq!(names, ["Stream from 192.0.2.20", "Stream from 192.0.2.20 (garage)", "Stream from 192.0.2.20 (8555)", "Stream from 192.0.2.20 (2)", "Stream from 192.0.2.20 (3)"]);
}

#[test]
fn streams_saved_by_an_earlier_version_get_names_that_differ() {
    let mut p = plugin(None);
    p.set_config(&json!({"streams": [
        {"id": "network:1", "protocol": "rtsp", "address": "rtsp://192.0.2.20/a/front", "numbered": false},
        {"id": "network:2", "protocol": "rtsp", "address": "rtsp://192.0.2.20/a/back", "numbered": true},
        {"id": "network:3", "protocol": "srt", "address": "9000", "named": {"title": "<b>Bar\u{202e}n\n</b>", "settled": true}},
    ]})).unwrap();
    assert_eq!(p.added.saved.iter().map(Saved::name).collect::<Vec<_>>(), ["Stream from 192.0.2.20", "Stream from 192.0.2.20 (back)", "bBarn /b"]);
}

/// A stream that has sound from its first packet on.
struct Sounding;

impl telescope_core::media::Media for Sounding {
    fn decoder(&self, _: Codec, _: &telescope_core::media::DecodeOptions) -> Result<Box<dyn telescope_core::media::Decoder>, String> {
        Err("no".into())
    }
    fn scaler(&self) -> Box<dyn telescope_core::media::Scaler> {
        unreachable!()
    }
    fn open_network_stream(&self, _: &NetworkStream, _: &OpenStop, _: &NetworkNotes) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
        Ok((Codec::H264, Box::new(SoundingFeed(None))))
    }
}

struct SoundingFeed(Option<Box<dyn SoundSink>>);

impl VideoFeed for SoundingFeed {
    fn read(&mut self) -> Result<telescope_core::media::Packet, telescope_core::media::FeedEnd> {
        let sink = self.0.as_mut().expect("the source gave the sound somewhere to go");
        if sink.wanted() {
            sink.push(&[1, 0].repeat(480));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        Ok(telescope_core::media::Packet { data: Vec::new(), time_ns: 0 })
    }
    fn stopper(&self) -> Box<dyn telescope_core::media::FeedStopper> {
        unreachable!()
    }
    fn send_sound_to(&mut self, sink: Box<dyn SoundSink>) {
        self.0 = Some(sink);
    }
}

#[test]
fn a_stream_has_a_mic_once_its_first_sound_arrived_until_its_address_changes() {
    let mut p = NetworkStreamPlugin::new(Arc::new(Sounding), None);
    let mut host = FakeHost::new();
    p.setup(&mut host);
    p.on_event(&mut host, &entered("srt", "9000"));
    let (id, mics) = (p.added.saved[0].id.clone(), p.mics());
    let (_, mut feed) = host.stream_sources.last().unwrap().open_feed().unwrap();
    assert!(!mics.has(&id) && mics.mic_of(&id).is_none() && mics.open(&id).is_none(), "as before without sound");

    feed.read().unwrap();
    feed.read().unwrap();
    let mut posted = host.take_posted();
    posted.retain(|(token, _)| token == P_SOUND);
    assert_eq!(posted, [(P_SOUND.to_string(), json!(id))], "said once");
    p.on_event(&mut host, &Event::Posted { owner: PLUGIN_NAME.into(), token: P_SOUND.into(), data: json!(id) });
    assert!(matches!(host.events.last(), Some(Event::SourceSoundFound { source_id }) if *source_id == id));
    assert_eq!(mics.mic_of(&id), Some(MicOf::Stream));

    let reading = std::thread::spawn(move || for _ in 0..100 { feed.read().unwrap(); });
    let mut heard = mics.open(&id).unwrap().unwrap();
    assert_eq!(heard.read().unwrap().data[..2], [1, 0]);
    reading.join().unwrap();

    p.on_event(&mut host, &Event::SourceAddressChanged { source_id: id.clone(), address: "9001".into() });
    assert!(!mics.has(&id), "another camera may have no sound");
}
