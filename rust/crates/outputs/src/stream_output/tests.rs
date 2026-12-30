use super::*;
use telescope_core::host::HostShell;
use telescope_core::testing::FakeHost;

fn plugin() -> StreamOutputPlugin {
    StreamOutputPlugin::new(true)
}

fn state(sizes: &[(u32, u32)], live: Option<(u32, u32)>) -> Value {
    let list: Vec<Value> = sizes.iter().map(|(w, h)| json!({"width": w, "height": h})).collect();
    let mut s = json!({"codecs": ["h264", "mjpeg"], "codec": "h264",
                       "cameras": [{"id": "0", "current": true, "maxFps": 60, "supportedSizes": list, "h264Sizes": list}]});
    if let Some((w, h)) = live {
        s["stream_width"] = json!(w);
        s["stream_height"] = json!(h);
    }
    s
}

fn started(p: &mut StreamOutputPlugin, host: &mut FakeHost) {
    p.on_stream_start(host, &StreamInfo { source_id: "phone1".into(), url: "https://192.168.1.5:8443/v1/video.h264".into(), session: 0 });
}

#[test]
fn sizes_group_by_shape_and_snap_near_ratios() {
    assert_eq!(aspect_ratio(854, 480), (16, 9));
    assert_eq!(aspect_ratio(1440, 1080), (4, 3));
    assert_eq!(aspect_ratio(1080, 1080), (1, 1));
    assert_eq!(closest_size((1280, 720), [(1920, 1080), (640, 480), (1280, 960)]), Some((1920, 1080)));
    assert_eq!(parse_size_label("1280 x 720"), Some((1280, 720)));
    assert_eq!(parse_size_label("1280 × 720"), Some((1280, 720)));
    assert_eq!(parse_size_label("0 x 720"), None);
    assert_eq!(parse_size_label("big"), None);
    assert_eq!(parse_size_label("4294967297 × 1080"), None);
    assert_eq!(parse_size_label("1920 × 4294967296"), None);
    assert_eq!(parse_size_label("4294967295 × 1"), Some((u32::MAX, 1)));
}

#[test]
fn a_new_phone_with_nothing_saved_gets_1080p_and_tells_the_phone() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    started(&mut p, &mut host);
    p.on_phone_state(&mut host, &state(&[(3840, 2160), (1920, 1080), (1280, 720), (640, 480)], Some((640, 480))));
    assert_eq!(p.sizes.current(), Some((1920, 1080)));
    assert!(host.calls.iter().any(|c| c.contains(r#""action":"resolution","width":1920,"height":1080"#)), "{:?}", host.calls);
    assert!(host.events.contains(&Event::ResolutionChangeRequested { width: 1920, height: 1080 }));
    assert_eq!(p.get_config()["resolution"], "1920 x 1080");
}

#[test]
fn a_saved_size_is_picked_when_the_phone_reports_its_sizes() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    p.set_config(&json!({"resolution": "1280 x 720", "fps": 24, "format": "mjpeg"})).unwrap();
    assert_eq!(p.opening(), json!({"fps": 24, "width": 1280, "height": 720}));
    started(&mut p, &mut host);
    p.on_phone_state(&mut host, &state(&[(1920, 1080), (1280, 720)], Some((1280, 720))));
    assert_eq!(p.sizes.current(), Some((1280, 720)));
    assert_eq!(p.stream_format(), FORMAT_MJPEG);
    assert!(!host.calls.iter().any(|c| c.contains("resolution")), "the phone already runs at it");
}

#[test]
fn the_settings_round_trip_the_way_older_versions_read_them() {
    let mut p = plugin();
    p.set_config(&json!({"resolution": "1920 × 1080", "fps": 27, "jpeg_quality": 70, "format": "h264", "bitrate_mbps": -1})).unwrap();
    assert_eq!(p.get_config(), json!({"fps": 25, "jpeg_quality": 70, "format": "h264", "bitrate_mbps": -1, "resolution": "1920 x 1080"}));
    p.set_config(&json!({"bitrate_mbps": 500})).unwrap();
    assert_eq!(p.get_config()["bitrate_mbps"], 100);
    assert!(p.get_config().get("resolution").is_none());
}

#[test]
fn a_phone_without_an_encoder_goes_heavy_and_reconnects() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    let mut s = state(&[(1280, 720)], None);
    s["codecs"] = json!(["mjpeg"]);
    p.on_phone_state(&mut host, &s);
    assert_eq!(p.stream_format(), FORMAT_MJPEG);
    assert!(host.calls.contains(&"reconnect_stream".to_string()));
    assert_eq!(p.props()["h264-enabled"], false);
    assert_eq!(p.props()["light-tip"], "This phone has no H.264 encoder.");
}

#[test]
fn too_much_for_the_encoder_stops_and_offers_the_last_size_that_worked() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    host.focused = Some("phone1".into());
    started(&mut p, &mut host);
    p.on_phone_state(&mut host, &state(&[(3840, 2160), (1920, 1080)], Some((1920, 1080))));
    let mut s = state(&[(3840, 2160), (1920, 1080)], Some((3840, 2160)));
    s["codec_unsupported"] = json!(true);
    s["codec_error_code"] = json!("h264_unavailable");
    s["codec_error_width"] = json!(3840);
    s["codec_error_height"] = json!(2160);
    p.on_phone_state(&mut host, &s);
    assert!(host.calls.iter().any(|c| c == "show_issue encoder Too much for the phone's H.264 encoder"));
    assert!(host.is_scheduled(T_STOP));
    assert_eq!(p.saved_resolution_text.as_deref(), Some("1920 × 1080"));
    assert_eq!(codec_error_text(&s), "H.264 isn't available at 3840x2160 on this phone");
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_STOP.into() });
    assert!(host.calls.iter().any(|c| c.starts_with("stop_stream")), "{:?}", host.calls);
}

#[test]
fn the_phone_going_back_to_mjpeg_switches_to_heavy_with_a_banner() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    let mut s = state(&[(1280, 720)], None);
    s["codec_error_code"] = json!("encoder_stopped");
    p.on_phone_state(&mut host, &s);
    assert!(host.calls.iter().any(|c| c == "show_issue h264 Switched to Heavy"));
    assert_eq!(p.stream_format(), FORMAT_MJPEG);
}

#[test]
fn falling_behind_suggests_what_helps_with_the_wifi_hint_first() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    host.focused = Some("phone1".into());
    let mut s = state(&[(1280, 720)], None);
    s["wifi_band"] = json!("2.4");
    p.on_phone_state(&mut host, &s);
    p.on_event(&mut host, &Event::StreamBehind { source_id: "phone1".into(), behind: true });
    assert!(host.calls.iter().any(|c| c == "show_issue behind Can't keep up"));
    p.on_issue_action(&mut host, "behind", A_DYNAMIC);
    assert!(p.dynamic());
    p.on_event(&mut host, &Event::StreamBehind { source_id: "phone1".into(), behind: false });
    assert!(host.calls.iter().any(|c| c == "clear_issue Some(\"behind\")"));
}

#[test]
fn a_lens_slower_than_the_picked_rate_runs_its_fastest_and_keeps_the_pick() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    p.set_config(&json!({"fps": 60})).unwrap();
    started(&mut p, &mut host);
    let mut s = state(&[(1280, 720)], Some((1280, 720)));
    s["cameras"][0]["maxFps"] = json!(30);
    p.on_phone_state(&mut host, &s);
    assert_eq!(p.fps(), 30);
    assert_eq!(p.get_config()["fps"], 60);
    assert!(host.calls.iter().any(|c| c.contains(r#""action":"fps_target","value":30"#)));
}

#[test]
fn settings_go_to_the_phone_once_the_stream_has_started() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    started(&mut p, &mut host);
    assert!(host.is_scheduled(T_INITIAL));
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_INITIAL.into() });
    let sent: Vec<&String> = host.calls.iter().filter(|c| c.starts_with("phone_control")).collect();
    assert_eq!(sent.len(), 3);
    assert!(sent[0].contains("jpeg_quality") && sent[1].contains("bitrate") && sent[2].contains("fps_target"));
}

#[test]
fn over_usb_the_wifi_hint_says_nothing() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    p.on_stream_start(&mut host, &StreamInfo { source_id: "p".into(), url: "https://127.0.0.1:40001/v1/video.h264".into(), session: 0 });
    p.wifi = (Some("2.4".into()), Some(-80), None);
    assert_eq!(p.wifi_hint(), "");
}

#[test]
fn the_format_key_and_bitrate_key_work_like_the_controls() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    assert_eq!(p.run_action(&mut host, "stream.format", &json!({"op": "next"})).as_deref(), Some("Format: Heavy"));
    assert_eq!(p.stream_format(), FORMAT_MJPEG);
    assert_eq!(p.run_action(&mut host, "stream.quality", &json!({"op": "set", "value": 60})).as_deref(), Some("JPEG quality: 60%"));
    assert_eq!(p.run_action(&mut host, "stream.bitrate", &json!({"op": "up", "amount": 5})), None, "hidden while Heavy streams");
    p.run_action(&mut host, "stream.format", &json!({"op": "set", "option": "Light"}));
    assert_eq!(p.run_action(&mut host, "stream.bitrate", &json!({"op": "set", "value": 101})).as_deref(), Some("Bitrate: Dynamic"));
    assert_eq!(p.actions().len(), 6);
}

#[test]
fn diagnostics_say_what_was_chosen_and_what_runs() {
    let mut p = StreamOutputPlugin::new(false);
    p.set_config(&json!({"format": "h264"})).unwrap();
    let d: HashMap<String, String> = p.diagnostics().into_iter().collect();
    assert_eq!(d["Format"], "mjpeg (H.264 chosen)");
    assert_eq!(d["Phone codecs"], "unknown");
    assert_eq!(d["Bitrate"], "Auto");
}


#[test]
fn the_card_compiles_with_the_kit() {
    crate::ui_check::compiles(UI, "stream_output.slint", "StreamOutputCard");
}

// The stream_output fixture's tests, as the card and the phone see them

fn cam(id: &str, sizes: &[(u32, u32)]) -> Value {
    let list: Vec<Value> = sizes.iter().map(|(w, h)| json!({"width": w, "height": h})).collect();
    json!({"id": id, "current": true, "supportedSizes": list})
}

/// The state of a phone at (w, h) with one lens and nothing else to say.
fn on_lens(sizes: &[(u32, u32)], w: u32, h: u32) -> Value {
    json!({"cameras": [cam("0", sizes)], "stream_width": w, "stream_height": h})
}

fn pick(p: &mut StreamOutputPlugin, host: &mut FakeHost, callback: &str, arg: Value) {
    p.on_ui(host, &UiEvent { ui: "card".into(), callback: callback.into(), args: vec![arg] });
}

fn pick_size(p: &mut StreamOutputPlugin, host: &mut FakeHost, wh: (u32, u32)) {
    let i = p.sizes.res.iter().position(|s| *s == wh).unwrap();
    pick(p, host, "res-picked", json!(i));
}

fn pick_ratio_of(p: &mut StreamOutputPlugin, host: &mut FakeHost, ratio: (u32, u32)) {
    let i = p.sizes.ratios.iter().position(|r| *r == ratio).unwrap();
    pick(p, host, "ar-picked", json!(i));
}

fn pick_fps(p: &mut StreamOutputPlugin, host: &mut FakeHost, fps: u32) {
    let i = FPS_CHOICES.iter().position(|f| *f == fps).unwrap();
    pick(p, host, "fps-picked", json!(i));
}

fn sent(host: &FakeHost) -> Vec<Value> {
    host.calls.iter().filter_map(|c| c.strip_prefix("phone_control ")).map(|c| serde_json::from_str(c.split_once(' ').unwrap().1).unwrap()).collect()
}

fn reconnects(host: &FakeHost) -> usize {
    host.calls.iter().filter(|c| *c == "reconnect_stream").count()
}

fn saves(host: &FakeHost) -> usize {
    host.calls.iter().filter(|c| *c == "schedule_save").count()
}

fn issue<'a>(host: &'a FakeHost, key: &str) -> Option<&'a Issue> {
    host.issues.iter().find(|(k, _)| k == key).map(|(_, i)| i)
}

fn labels(i: &Issue) -> Vec<&str> {
    i.actions.iter().map(|a| a.label.as_str()).collect()
}

fn phone_a() -> (StreamOutputPlugin, FakeHost) {
    let mut host = FakeHost::new();
    host.focused = Some("phone-a".into());
    (plugin(), host)
}

fn behind(p: &mut StreamOutputPlugin, host: &mut FakeHost, sid: &str, b: bool) {
    p.on_event(host, &Event::StreamBehind { source_id: sid.into(), behind: b });
}

fn start(p: &mut StreamOutputPlugin, host: &mut FakeHost, url: &str) {
    p.on_stream_start(host, &StreamInfo { source_id: "phone-a".into(), url: url.into(), session: 1 });
}

fn diag(p: &StreamOutputPlugin) -> HashMap<String, String> {
    p.diagnostics().into_iter().collect()
}

const TWO_SIZES: [(u32, u32); 3] = [(4096, 3072), (1920, 1080), (1280, 720)];

fn aspects() -> Value {
    json!({"cameras": [{"id": "0", "current": true,
        "supportedSizes": [{"width": 1920, "height": 1440}, {"width": 1440, "height": 1080}, {"width": 640, "height": 480},
                           {"width": 1920, "height": 1080}, {"width": 1280, "height": 720}],
        "h264Sizes": [{"width": 1440, "height": 1080}, {"width": 640, "height": 480},
                      {"width": 1920, "height": 1080}, {"width": 1280, "height": 720}]}],
        "codecs": ["mjpeg", "h264"], "codec": "h264", "stream_width": 1920, "stream_height": 1080})
}

fn fps_state(max_fps: Value) -> Value {
    json!({"cameras": [{"id": "0", "current": true, "maxFps": max_fps, "supportedSizes": [{"width": 1920, "height": 1080}]}]})
}

fn stopped_after(p: &mut StreamOutputPlugin, host: &mut FakeHost, state: &Value) {
    start(p, host, "url");
    p.on_phone_state(host, state);
    p.on_stream_stop(host);
}

#[test]
fn stream_output_defaults_and_resolution_placeholder() {
    let p = plugin();
    assert_eq!(p.stream_params(), (None, None, 30));
    assert_eq!(p.props()["res-items"], json!(["-"]));
    assert_eq!(p.props()["res-enabled"], false);
}

#[test]
fn stream_output_resolution_populates_from_phone_state() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (1280, 720), (854, 480)], 1280, 720));
    assert_eq!(p.props()["res-enabled"], true);
    assert_eq!(p.sizes.current_text(), "1920 × 1080");
    assert_eq!(p.props()["res-items"], json!(["1920 × 1080", "1280 × 720", "854 × 480"]));
    assert_eq!(p.stream_params(), (None, None, 30));
}

#[test]
fn resolution_shortcuts_accept_old_and_current_labels() {
    for option in ["1280 x 720", "1280 × 720"] {
        let (mut p, mut host) = phone_a();
        start(&mut p, &mut host, "https://phone/v1/video.h264");
        p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (1280, 720)], 1920, 1080));
        assert_eq!(p.run_action(&mut host, "stream.resolution", &json!({"op": "set", "option": option})).as_deref(), Some("Resolution: 1280 × 720"));
        assert_eq!(p.sizes.current(), Some((1280, 720)));
        assert_eq!(sent(&host).last().unwrap(), &json!({"action": "resolution", "width": 1280, "height": 720}));
        let resolution = p.actions().into_iter().find(|a| a.id == "stream.resolution").unwrap();
        assert!(resolution.params[1]["choices"].as_array().unwrap().contains(&json!(["1280 x 720", "1280 × 720"])));
        p.on_stream_stop(&mut host);
    }
}

#[test]
fn stream_output_diagnostics_say_which_h264_profile_the_phone_runs() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &json!({"cameras": [], "codec": "h264", "h264_profile": "high"}));
    assert_eq!(diag(&p)["H.264 profile"], "high");
    assert_eq!(diag(&p)["H.264 refresh"], "keyframes");
    p.on_phone_state(&mut host, &json!({"cameras": [], "codec": "h264", "h264_profile": "high", "intra_refresh": true}));
    assert_eq!(diag(&p)["H.264 refresh"], "intra refresh");
    p.on_phone_state(&mut host, &json!({"cameras": []}));
    assert!(!diag(&p).contains_key("H.264 profile"));
}

#[test]
fn stream_output_saved_resolution_wins_over_default_and_live() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "1280 × 720"})).unwrap();
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (1280, 720)], 1920, 1080));
    assert_eq!(p.sizes.current_text(), "1280 × 720");
}

#[test]
fn stream_output_resolution_selection_sends_control() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (1280, 720)], 1920, 1080));
    pick_size(&mut p, &mut host, (1280, 720));
    assert!(sent(&host).contains(&json!({"action": "resolution", "width": 1280, "height": 720})));
    assert_eq!(p.stream_params(), (None, None, 30));
}

#[test]
fn stream_output_camera_switch_carries_over_the_current_resolution() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &on_lens(&[(4032, 3024), (1920, 1080)], 1920, 1080));
    pick_ratio_of(&mut p, &mut host, (16, 9));
    pick_size(&mut p, &mut host, (1920, 1080));
    p.on_event(&mut host, &Event::CameraSwitched { camera: cam("1", &[(4032, 3024), (1920, 1080)]) });
    assert_eq!(p.sizes.current_text(), "1920 × 1080");
}

#[test]
fn stream_output_camera_switch_falls_back_when_new_lens_lacks_the_size() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &on_lens(&[(4032, 3024), (640, 480)], 640, 480));
    pick_size(&mut p, &mut host, (640, 480));
    p.on_event(&mut host, &Event::CameraSwitched { camera: cam("1", &[(4032, 3024), (1920, 1080)]) });
    assert_eq!(p.sizes.current_text(), "4032 × 3024");
}

#[test]
fn a_picked_size_comes_back_after_a_lens_without_it() {
    let (big, small) = (cam("0", &[(4096, 3072), (1920, 1080)]), cam("1", &[(1280, 720)]));
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&[(4096, 3072), (1920, 1080)], 4096, 3072));
    pick_ratio_of(&mut p, &mut host, (16, 9));
    pick_size(&mut p, &mut host, (1920, 1080));
    p.on_event(&mut host, &Event::CameraSwitched { camera: small.clone() });
    assert_eq!((p.sizes.current(), &p.get_config()["resolution"]), (Some((1280, 720)), &json!("1920 x 1080")));
    host.calls.clear();
    p.on_event(&mut host, &Event::CameraSwitched { camera: big.clone() });
    assert_eq!(p.sizes.current(), Some((1920, 1080)));
    assert!(sent(&host).contains(&json!({"action": "resolution", "width": 1920, "height": 1080})));

    // Also when it stopped and started again on that lens
    p.on_event(&mut host, &Event::CameraSwitched { camera: small.clone() });
    p.on_stream_stop(&mut host);
    assert_eq!(p.opening()["width"], 1920);
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &json!({"cameras": [small.clone()], "stream_width": 1280, "stream_height": 720}));
    p.on_event(&mut host, &Event::CameraSwitched { camera: big.clone() });
    assert_eq!(p.sizes.current(), Some((1920, 1080)));

    // What is picked on the smaller lens is the new pick
    p.on_event(&mut host, &Event::CameraSwitched { camera: cam("1", &[(1280, 720), (640, 360)]) });
    pick_size(&mut p, &mut host, (640, 360));
    p.on_event(&mut host, &Event::CameraSwitched { camera: cam("0", &[(1920, 1080), (640, 360)]) });
    assert_eq!(p.sizes.current(), Some((640, 360)));
}

#[test]
fn a_lens_without_the_live_size_sends_the_size_it_falls_back_to() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080)], 1920, 1080));
    host.calls.clear();
    p.on_event(&mut host, &Event::CameraSwitched { camera: cam("1", &[(1280, 720), (1024, 768)]) });
    let (w, h) = p.sizes.current().unwrap();
    assert!(sent(&host).contains(&json!({"action": "resolution", "width": w, "height": h})));
}

#[test]
fn a_size_can_be_picked_while_stopped_and_the_next_start_opens_at_it() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "4096 × 3072", "fps": 60})).unwrap();
    stopped_after(&mut p, &mut host, &on_lens(&TWO_SIZES, 4096, 3072));
    assert_eq!(p.props()["res-enabled"], true);
    assert_eq!(p.sizes.current_text(), "4096 × 3072");
    assert_eq!(p.opening(), json!({"width": 4096, "height": 3072, "fps": 60}));

    host.calls.clear();
    pick_ratio_of(&mut p, &mut host, (16, 9));
    pick_size(&mut p, &mut host, (1280, 720));
    assert!(sent(&host).is_empty(), "nothing to send it to");
    assert_eq!(p.opening(), json!({"width": 1280, "height": 720, "fps": 60}));
    assert_eq!(p.get_config()["resolution"], "1280 x 720");
    assert!(saves(&host) >= 1);

    host.calls.clear();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&TWO_SIZES, 1280, 720));
    assert_eq!(p.sizes.current_text(), "1280 × 720");
    assert!(!sent(&host).iter().any(|m| m["action"] == "resolution"));
}

#[test]
fn a_new_aspect_ratio_keeps_the_height_rather_than_jumping_to_the_largest() {
    let mut p = StreamOutputPlugin::new(false); // Heavy: every size listed
    let mut host = FakeHost::new();
    p.set_config(&json!({"resolution": "1920 × 1080"})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &aspects());
    assert_eq!(p.sizes.current_text(), "1920 × 1080");
    pick_ratio_of(&mut p, &mut host, (4, 3));
    assert_eq!(p.sizes.current_text(), "1440 × 1080");
    assert_eq!(sent(&host).last().unwrap(), &json!({"action": "resolution", "width": 1440, "height": 1080}));
}

#[test]
fn light_lists_only_the_sizes_the_phone_s_encoder_takes() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "1920 × 1440"})).unwrap();
    assert_eq!(p.opening()["width"], 1920);
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &aspects());
    pick_ratio_of(&mut p, &mut host, (4, 3));
    assert_eq!(p.props()["res-items"], json!(["1440 × 1080", "640 × 480"]));
    p.on_stream_stop(&mut host);
    p.set_config(&json!({"resolution": "1920 × 1440"})).unwrap();
    assert_eq!(p.opening(), json!({"fps": 30, "width": 1440, "height": 1080}));
}

#[test]
fn a_size_too_much_for_the_encoder_goes_back_to_the_last_that_worked() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "1920 × 1080"})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &aspects());
    pick_size(&mut p, &mut host, (1280, 720));
    let mut failed = aspects();
    failed["codec"] = json!("mjpeg");
    failed["stream_width"] = json!(1280);
    failed["stream_height"] = json!(720);
    failed["codec_error_code"] = json!("camera_cant_feed");
    failed["codec_unsupported"] = json!(true);
    p.on_phone_state(&mut host, &failed);
    let i = issue(&host, "encoder").unwrap();
    assert!(i.text.contains("set back to 1920 × 1080"), "{}", i.text);
    assert_eq!(labels(i), ["Start at 1920 × 1080", "Switch to Heavy"]);
    p.on_stream_stop(&mut host);
    assert_eq!(p.get_config()["resolution"], "1920 x 1080");
    assert_eq!(p.opening()["width"], 1920);
}

#[test]
fn without_a_known_size_the_start_leaves_it_to_the_phone() {
    let mut p = plugin();
    p.set_config(&json!({"fps": 30})).unwrap();
    assert_eq!(p.opening(), json!({"fps": 30}));
    p.set_config(&json!({"resolution": "1920 × 1080", "fps": 30})).unwrap();
    assert_eq!(p.opening(), json!({"width": 1920, "height": 1080, "fps": 30}));
}

#[test]
fn another_phone_does_not_keep_this_one_s_sizes() {
    let (mut p, mut host) = phone_a();
    stopped_after(&mut p, &mut host, &on_lens(&TWO_SIZES, 4096, 3072));
    p.on_event(&mut host, &Event::DeviceChanged { source_id: "other phone".into() });
    assert_eq!(p.sizes.current_text(), "-");
    assert_eq!(p.props()["res-enabled"], false);
}

#[test]
fn another_idle_phone_on_the_same_lens_id_gets_its_sizes() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &on_lens(&TWO_SIZES, 4096, 3072));
    p.on_event(&mut host, &Event::DeviceChanged { source_id: "other phone".into() });
    assert_eq!(p.sizes.current_text(), "-");
    p.on_phone_state(&mut host, &on_lens(&TWO_SIZES, 4096, 3072));
    assert_ne!(p.sizes.current_text(), "-");
    assert_eq!(p.props()["res-enabled"], true);
}

#[test]
fn a_preset_applied_while_stopped_is_what_the_next_start_opens_at() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "4096 × 3072"})).unwrap();
    stopped_after(&mut p, &mut host, &on_lens(&TWO_SIZES, 4096, 3072));
    p.apply_preset(&mut host, &json!({"resolution": "1920 × 1080", "fps": 30})).unwrap();
    assert_eq!(p.sizes.current_text(), "1920 × 1080");
    assert_eq!(p.opening(), json!({"width": 1920, "height": 1080, "fps": 30}));
    assert_eq!(p.get_config()["resolution"], "1920 x 1080");
}

#[test]
fn stream_output_fps_hot_updates_worker_and_phone_together() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    pick_fps(&mut p, &mut host, 48);
    assert!(host.calls.iter().any(|c| c.starts_with("update_stream_output") && c.contains("fps: Some(Some(48))")), "{:?}", host.calls);
    assert!(sent(&host).contains(&json!({"action": "fps_target", "value": 48})));
    assert!(saves(&host) >= 1);
}

#[test]
fn rates_past_the_lens_are_grayed_and_the_pick_comes_back_on_a_lens_that_can() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    pick_fps(&mut p, &mut host, 60);
    host.calls.clear();
    p.on_phone_state(&mut host, &fps_state(json!(30)));
    assert_eq!(p.props()["fps-gone"], json!([false, false, false, false, true, true]));
    assert_eq!(p.fps(), 30);
    assert!(sent(&host).contains(&json!({"action": "fps_target", "value": 30})));
    assert!(host.calls.iter().rev().any(|c| c.contains("fps: Some(Some(30))")));
    assert_eq!(p.get_config()["fps"], 60);
    pick_fps(&mut p, &mut host, 48); // greyed out: it can't be picked
    assert_eq!(p.fps(), 30);
    assert_eq!(p.get_config()["fps"], 60);
    p.on_phone_state(&mut host, &fps_state(json!(60)));
    assert_eq!(p.fps(), 60);
}

#[test]
fn a_phone_that_doesnt_say_leaves_every_rate_open() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &fps_state(Value::Null));
    assert_eq!(p.props()["fps-gone"], json!([false, false, false, false, false, false]));
}

#[test]
fn a_saved_rate_from_before_the_list_lands_on_the_nearest_choice() {
    for (saved, shown) in [(json!(45), 48), (json!(5), 15), (json!(27), 25), (json!(60), 60), (json!("junk"), 30)] {
        let mut p = plugin();
        p.set_config(&json!({"fps": saved})).unwrap();
        assert_eq!(p.fps(), shown, "{saved}");
    }
}

#[test]
fn stream_output_phone_settings_lifecycle() {
    let (mut p, mut host) = phone_a();
    pick(&mut p, &mut host, "quality-moved", json!(92));
    pick_fps(&mut p, &mut host, 25);
    start(&mut p, &mut host, "url");
    p.push_initial_settings(&mut host);
    pick(&mut p, &mut host, "quality-moved", json!(91));
    let got = sent(&host);
    assert!(got.contains(&json!({"action": "jpeg_quality", "value": 92})));
    assert!(got.contains(&json!({"action": "fps_target", "value": 25})));
    assert!(got.contains(&json!({"action": "jpeg_quality", "value": 91})));
    assert_eq!(p.props()["quality-readout"], "91%");
    assert!(p.props()["quality-tip"].as_str().unwrap().contains("recommended"));

    p.on_stream_stop(&mut host);
    let before = sent(&host).len();
    p.push_initial_settings(&mut host);
    assert_eq!(sent(&host).len(), before);
}

#[test]
fn stream_output_config_round_trip_and_invalid_resolution() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "854 x 480", "fps": 48, "jpeg_quality": 77})).unwrap();
    assert_eq!(p.get_config(), json!({"fps": 48, "jpeg_quality": 77, "format": "h264", "bitrate_mbps": 0, "resolution": "854 x 480"}));
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (854, 480)], 1920, 1080));
    assert_eq!(p.sizes.current_text(), "854 × 480");
    assert_eq!(p.get_config()["resolution"], "854 x 480");
}

#[test]
fn stream_output_invalid_persisted_resolution_falls_back_to_first() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "not a real size"})).unwrap();
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (854, 480)], 999, 999));
    assert_eq!(p.sizes.current_text(), "1920 × 1080");
}

#[test]
fn stream_output_keeps_the_saved_resolution_through_an_idle_save() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (1280, 720)], 1920, 1080));
    pick_size(&mut p, &mut host, (1280, 720));
    p.on_stream_stop(&mut host);
    assert_eq!(p.get_config()["resolution"], "1280 x 720");
}

#[test]
fn stream_output_saved_resolution_does_not_leak_into_the_next_device() {
    let mut p = plugin();
    p.set_config(&json!({"resolution": "1280 × 720"})).unwrap();
    p.set_config(&json!({"fps": 30, "jpeg_quality": 85})).unwrap();
    assert!(p.get_config().get("resolution").is_none());
    assert_eq!(p.pending_resolution_text, None);
}

// Runs this for Monitoring too; its half is in setup's monitoring_tests.rs
#[test]
fn the_card_is_greyed_out_until_a_phone_is_paired() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    assert_eq!(p.card().unwrap().ui.props["active"], json!(false));
    p.on_event(&mut host, &Event::PhonesChanged { count: 1 });
    assert_eq!(p.card().unwrap().ui.props["active"], json!(true));
    p.on_event(&mut host, &Event::PhonesChanged { count: 0 });
    assert_eq!(p.card().unwrap().ui.props["active"], json!(false));
    // A source that isn't a phone counts as paired, and takes the card away
    p.on_event(&mut host, &Event::SourceSelected { source_id: "browser:1".into() });
    assert_eq!(p.card().unwrap().ui.props["active"], json!(true));
    assert_eq!(p.card().unwrap().ui.props["phone-only-hidden"], json!(true));
}

#[test]
fn light_is_the_default_and_switching_reconnects() {
    let (mut p, mut host) = phone_a();
    assert_eq!(p.stream_format(), "h264");
    assert_eq!(p.props()["h264"], true);
    assert_eq!(p.props()["h264-enabled"], true);
    assert!(p.props()["light-tip"].as_str().unwrap().contains("H.264"));
    assert!(p.props()["heavy-tip"].as_str().unwrap().contains("MJPEG"));

    p.on_phone_state(&mut host, &json!({"cameras": [], "codecs": ["mjpeg", "h264"]}));
    assert_eq!(p.stream_format(), "h264");
    assert_eq!(reconnects(&host), 0);

    pick(&mut p, &mut host, "format-picked", json!(false));
    assert_eq!(p.stream_format(), "mjpeg");
    assert_eq!(reconnects(&host), 1);
    assert_eq!(p.get_config()["format"], "mjpeg");
    assert_eq!(p.props()["h264"], false);

    pick(&mut p, &mut host, "format-picked", json!(true));
    assert_eq!(p.stream_format(), "h264");
    assert_eq!(reconnects(&host), 2);
}

#[test]
fn a_phone_without_an_encoder_quietly_gets_heavy() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &json!({}));
    assert_eq!(p.stream_format(), "h264");
    assert_eq!(reconnects(&host), 0);
    p.on_phone_state(&mut host, &json!({"cameras": []}));
    assert_eq!(p.stream_format(), "mjpeg");
    assert_eq!(reconnects(&host), 1);
    assert_eq!(p.get_config()["format"], "mjpeg");
    assert_eq!(p.props()["h264-enabled"], false);
    assert_eq!(p.props()["h264"], false);
    assert!(p.props()["light-tip"].as_str().unwrap().contains("no H.264 encoder"));
    assert!(host.issues.is_empty());
}

#[test]
fn switching_away_from_a_phone_without_an_encoder_keeps_the_next_ones_light() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &json!({"cameras": []}));
    assert_eq!(p.stream_format(), "mjpeg");
    p.set_config(&json!({"format": "h264"})).unwrap();
    p.on_event(&mut host, &Event::DeviceChanged { source_id: "second".into() });
    assert_eq!(p.stream_format(), "h264");
    assert_eq!(p.get_config()["format"], "h264");
}

#[test]
fn h264_needs_a_decoder_here() {
    let mut p = StreamOutputPlugin::new(false);
    let mut host = FakeHost::new();
    p.on_phone_state(&mut host, &json!({"cameras": [], "codecs": ["mjpeg", "h264"]}));
    assert_eq!(p.props()["h264-enabled"], false);
    assert!(p.props()["light-tip"].as_str().unwrap().contains("FFmpeg"));
    assert_eq!(p.stream_format(), "mjpeg");
    assert_eq!(p.props()["h264"], false);
}

#[test]
fn an_encoder_failure_goes_back_to_mjpeg_with_a_banner() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"format": "h264"})).unwrap();
    p.on_phone_state(&mut host, &json!({"codecs": ["mjpeg", "h264"], "codec": "mjpeg", "codec_error_code": "encoder_stopped"}));
    assert_eq!(p.stream_format(), "mjpeg");
    assert_eq!(reconnects(&host), 1);
    assert!(issue(&host, "h264").unwrap().text.contains("encoder stopped"));
}

#[test]
fn falling_behind_on_heavy_suggests_light_with_a_button() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"format": "mjpeg"})).unwrap();
    host.show_issue("h264", Issue { title: "Switched to Heavy".into(), text: String::new(), actions: Vec::new(), kind: "warn".into(), details: String::new(), tell_dismiss: false }, Until::Cleared);
    behind(&mut p, &mut host, "phone-a", true);
    let i = issue(&host, "behind").unwrap();
    assert_eq!((i.title.as_str(), i.text.as_str(), i.kind.as_str()), ("Can't keep up", "Try Light or lower quality.", "warn"));
    assert_eq!(labels(i), ["Switch to Light"]);
    let IssueDoes::Plugin { id } = &i.actions[0].does else { panic!("the plugin's own button") };
    let id = id.clone();

    p.on_issue_action(&mut host, "behind", &id);
    assert_eq!(p.stream_format(), "h264");
    assert_eq!(p.get_config()["format"], "h264");
    assert_eq!(p.props()["h264"], true);
    assert_eq!(reconnects(&host), 1);
    assert!(issue(&host, "h264").is_none());

    behind(&mut p, &mut host, "phone-a", false);
    assert!(issue(&host, "behind").is_none());
}

#[test]
fn falling_behind_without_light_to_offer_has_no_button() {
    for (fmt, decodable, codecs) in [("mjpeg", false, json!(["mjpeg", "h264"])), ("mjpeg", true, json!(["mjpeg"]))] {
        let mut p = StreamOutputPlugin::new(decodable);
        let mut host = FakeHost::new();
        host.focused = Some("phone-a".into());
        p.set_config(&json!({"format": fmt})).unwrap();
        p.on_phone_state(&mut host, &json!({"cameras": [], "codecs": codecs}));
        let before = reconnects(&host);
        behind(&mut p, &mut host, "phone-a", true);
        let i = issue(&host, "behind").unwrap();
        assert_eq!(i.text, "Try lower quality.");
        assert!(i.actions.is_empty());
        assert_eq!(reconnects(&host), before);
    }
}

#[test]
fn falling_behind_on_light_offers_dynamic() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "https://127.0.0.1:41000/v1/video.h264");
    p.on_phone_state(&mut host, &json!({"cameras": [], "codecs": ["mjpeg", "h264"]}));
    behind(&mut p, &mut host, "phone-a", true);
    let i = issue(&host, "behind").unwrap();
    assert_eq!(i.text, "Try Dynamic or lower quality.");
    assert_eq!(labels(i), ["Switch to Dynamic"]);

    let IssueDoes::Plugin { id } = &i.actions[0].does else { panic!("the plugin's own button") };
    let id = id.clone();
    p.on_issue_action(&mut host, "behind", &id);
    assert_eq!(sent(&host).last().unwrap(), &json!({"action": "bitrate", "value": -1}));
    assert_eq!(p.props()["bitrate-readout"], "Dynamic");
    assert_eq!(p.get_config()["bitrate_mbps"], -1);
    assert_eq!(reconnects(&host), 0);

    behind(&mut p, &mut host, "phone-a", false);
    behind(&mut p, &mut host, "phone-a", true);
    let i = issue(&host, "behind").unwrap();
    assert_eq!(i.text, "Try a lower resolution or FPS.");
    assert!(i.actions.is_empty());
}

/// A phone whose JPEG list stops at big sizes and whose video list doesn't.
fn video_only_small() -> Value {
    json!({"cameras": [{"id": "0", "current": true, "maxFps": 60,
        "supportedSizes": [{"width": 4096, "height": 3072}, {"width": 1920, "height": 1080}],
        "h264Sizes": [{"width": 1920, "height": 1080}, {"width": 1280, "height": 720}, {"width": 960, "height": 540}]}],
        "codecs": ["mjpeg", "h264"], "codec": "h264", "stream_width": 1920, "stream_height": 1080})
}

#[test]
fn light_lists_the_small_sizes_only_video_has_and_heavy_doesnt() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &video_only_small());
    assert_eq!(p.props()["res-items"], json!(["1920 × 1080", "1280 × 720", "960 × 540"]));

    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"format": "mjpeg"})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &video_only_small());
    assert_eq!(p.sizes.listed(), [(4096, 3072), (1920, 1080)]);
}

#[test]
fn a_size_only_light_has_comes_back_after_heavy() {
    let (mut p, mut host) = phone_a();
    let reported = |codec: &str, live: (u32, u32)| {
        let mut state = video_only_small();
        (state["codec"], state["stream_width"], state["stream_height"]) = (json!(codec), json!(live.0), json!(live.1));
        state
    };
    p.set_config(&json!({"resolution": "960 x 540"})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &reported("h264", (960, 540)));

    let switch = |p: &mut StreamOutputPlugin, host: &mut FakeHost, to| {
        p.set_format(host, to);
        p.on_stream_stop(host);
        let opening = p.opening();
        start(p, host, "url");
        opening
    };
    let opening = switch(&mut p, &mut host, FORMAT_MJPEG);
    assert_eq!((&opening["width"], &opening["height"]), (&json!(960), &json!(540)), "the phone finds the nearest itself and keeps the pick");
    // The phone may still report the size from before the switch
    p.on_phone_state(&mut host, &reported("h264", (960, 540)));
    p.on_phone_state(&mut host, &reported("mjpeg", (1920, 1080)));
    assert_eq!(p.sizes.current(), Some((1920, 1080)));
    assert_eq!(p.get_config()["resolution"], "960 x 540", "the pick is what's saved");

    let opening = switch(&mut p, &mut host, FORMAT_H264);
    assert_eq!((&opening["width"], &opening["height"]), (&json!(960), &json!(540)));
    p.on_phone_state(&mut host, &reported("h264", (960, 540)));
    assert_eq!(p.sizes.current(), Some((960, 540)));

    // A size picked in Heavy is the new pick, for Light too
    switch(&mut p, &mut host, FORMAT_MJPEG);
    p.on_phone_state(&mut host, &reported("mjpeg", (1920, 1080)));
    p.on_resolution(&mut host);
    assert_eq!(switch(&mut p, &mut host, FORMAT_H264)["width"], 1920);
}

#[test]
fn the_banner_only_names_what_can_still_go_lower() {
    let advice = |sizes: &[(u32, u32)], live: (u32, u32), fps: u32| {
        let (mut p, mut host) = phone_a();
        p.set_config(&json!({"bitrate_mbps": -1, "fps": fps, "resolution": format!("{} x {}", live.0, live.1)})).unwrap();
        start(&mut p, &mut host, "url");
        p.on_phone_state(&mut host, &state(sizes, Some(live)));
        behind(&mut p, &mut host, "phone-a", true);
        issue(&host, "behind").unwrap().text.clone()
    };
    let two = [(1920, 1080), (1280, 720)];
    assert_eq!(advice(&two, (1920, 1080), 30), "Try a lower resolution or FPS.");
    assert_eq!(advice(&two, (1920, 1080), 15), "Try a lower resolution.");
    assert_eq!(advice(&two, (1280, 720), 30), "Try a lower FPS.");
    assert_eq!(advice(&two, (1280, 720), 15), "The resolution and FPS are already at their lowest.");
    assert_eq!(advice(&[(1080, 1920), (1280, 720)], (1080, 1920), 15), "Try an aspect ratio with lower resolutions.");
}

#[test]
fn falling_behind_on_auto_over_wifi_offers_no_switch_since_the_phone_follows_the_link_itself() {
    for (url, offers) in [
        ("https://10.0.0.5:8080/v1/video.h264", false),
        ("https://127.0.0.1:41000/v1/video.h264", true),  // over USB Auto stays put
    ] {
        let (mut p, mut host) = phone_a();
        start(&mut p, &mut host, url);
        p.on_phone_state(&mut host, &json!({"cameras": [], "codecs": ["mjpeg", "h264"]}));
        behind(&mut p, &mut host, "phone-a", true);
        let i = issue(&host, "behind").unwrap();
        let text = if offers { "Try Dynamic or lower quality." } else { "Try a lower resolution or FPS." };
        assert_eq!((i.text.as_str(), i.actions.is_empty()), (text, !offers), "{url}");
    }
}

#[test]
fn dynamic_is_the_bitrate_slider_all_the_way_right() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    pick(&mut p, &mut host, "bitrate-moved", json!(101));
    assert_eq!(sent(&host).last().unwrap(), &json!({"action": "bitrate", "value": -1}));
    assert_eq!(p.props()["bitrate-readout"], "Dynamic");
    pick(&mut p, &mut host, "bitrate-moved", json!(30));
    assert_eq!(sent(&host).last().unwrap(), &json!({"action": "bitrate", "value": 30_000_000}));
    assert_eq!(p.props()["bitrate-readout"], "30 Mbps");
    pick(&mut p, &mut host, "bitrate-moved", json!(101));
    assert_eq!(p.get_config()["bitrate_mbps"], -1);
    p.set_config(&json!({"bitrate_mbps": 0})).unwrap();
    assert_eq!(p.props()["bitrate-readout"], "Auto");
    p.set_config(&json!({"bitrate_mbps": -1})).unwrap();
    assert_eq!(p.props()["bitrate-readout"], "Dynamic");
    assert_eq!(p.bitrate_bps(), -1);
    p.set_config(&json!({"bitrate_mbps": 999})).unwrap();
    assert_eq!(p.props()["bitrate-readout"], "100 Mbps");
    p.push_initial_settings(&mut host);
    assert!(sent(&host).contains(&json!({"action": "bitrate", "value": 100_000_000})));
}

#[test]
fn dynamic_is_no_wider_than_the_readouts_already_there() {
    use telescope_core::text::{app_font, Face, Weight};
    let face = Face::em(app_font(Weight::SemiBold).expect("a font"), 13.0);
    assert!(face.advance("Dynamic") <= face.advance("100 Mbps"));
    assert!(face.advance("100 Mbps") + 2.0 <= 64.0, "the card's readout column is 64px");
}

#[test]
fn h264_too_much_for_the_encoder_stops_and_offers_heavy() {
    let (mut p, mut host) = phone_a();
    host.focused = Some("phone-b".into());
    p.on_phone_state(&mut host, &json!({"cameras": [], "codecs": ["mjpeg", "h264"], "codec": "mjpeg",
        "codec_error_code": "h264_unavailable", "codec_error_width": 4096, "codec_error_height": 3072, "codec_unsupported": true}));
    assert!(host.is_scheduled(T_STOP));
    assert_eq!(host.calls.iter().filter(|c| c.starts_with("stop_stream")).count(), 0, "after the other plugins have this state");
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_STOP.into() });
    assert_eq!(host.calls.iter().filter(|c| c.starts_with("stop_stream")).count(), 1);
    assert!(host.calls.contains(&r#"stop_stream Some("phone-b")"#.to_string()));
    assert_eq!(reconnects(&host), 0);
    assert_eq!(p.stream_format(), "h264", "switching is the user's call");
    let i = issue(&host, "encoder").unwrap();
    assert_eq!(i.title, "Too much for the phone's H.264 encoder");
    assert!(i.text.starts_with("H.264 isn't available at 4096x3072") && i.text.contains("lower resolution or FPS"), "{}", i.text);
    assert_eq!(labels(i), ["Switch to Heavy"]);
    let IssueDoes::StartAgain { source_id, before } = &i.actions[0].does else { panic!("starts again") };
    assert_eq!(source_id.as_deref(), Some("phone-b"), "the phone it was about, even with focus moved on");
    let before = before.clone().unwrap();
    p.on_issue_action(&mut host, "encoder", &before);
    assert_eq!(p.stream_format(), "mjpeg");
    assert_eq!(p.get_config()["format"], "mjpeg");
}

#[test]
fn bitrate_goes_up_to_100_mbps() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    pick(&mut p, &mut host, "bitrate-moved", json!(100));
    assert_eq!(sent(&host).last().unwrap(), &json!({"action": "bitrate", "value": 100_000_000}));
    assert_eq!(p.props()["bitrate-readout"], "100 Mbps");
    assert_eq!(DYNAMIC_POS, 101);
    p.set_config(&json!({"bitrate_mbps": 80})).unwrap();
    assert_eq!(p.props()["bitrate-readout"], "80 Mbps");
}

#[test]
fn bitrate_is_sent_in_bits_per_second() {
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    pick(&mut p, &mut host, "bitrate-moved", json!(12));
    assert_eq!(sent(&host).last().unwrap(), &json!({"action": "bitrate", "value": 12_000_000}));
    assert_eq!(p.props()["bitrate-readout"], "12 Mbps");
    pick(&mut p, &mut host, "bitrate-moved", json!(0));
    assert_eq!(p.props()["bitrate-readout"], "Auto");
}

#[test]
fn jpeg_quality_stops_at_95_and_marks_the_recommended_spot() {
    let mut p = plugin();
    assert_eq!(MAX_QUALITY, 95);
    assert!(p.props()["quality-tip"].as_str().unwrap().contains("recommended"));
    p.set_config(&json!({"jpeg_quality": 100})).unwrap();
    assert_eq!(p.get_config()["jpeg_quality"], 95);
}

#[test]
fn a_slow_decoder_takes_the_network_advice_down() {
    use telescope_core::stats::{bind, note_decoder_busy, Hub};
    let (mut p, mut host) = phone_a();
    start(&mut p, &mut host, "url");
    // Both bring 11 of 30 pictures a second; only one keeps the decoder at work
    let after = |busy_ms: u64| {
        let hub = Hub::new();
        let stats = hub.register("phone-a", 0);
        stats.set_target_fps(30);
        let _counting = bind(&stats);
        let began = telescope_core::time::monotonic_ns();
        let mut last = Default::default();
        for second in 1..=4 {
            stats.received(11, 100_000);
            stats.decoded(11);
            note_decoder_busy(busy_ms * 1_000_000);
            last = hub.snapshot_at(began + second * 1_000_000_000, None, None);
        }
        Event::StatsUpdated { snapshot: last }
    };
    behind(&mut p, &mut host, "phone-a", true);
    p.on_event(&mut host, &after(60));
    assert!(issue(&host, "behind").is_some(), "a slow network keeps its advice");
    p.on_event(&mut host, &after(990));
    assert!(issue(&host, "behind").is_none());
}

#[test]
fn falling_behind_leaves_another_source_to_say_what_helps() {
    let (mut p, mut host) = phone_a();
    p.on_event(&mut host, &Event::SourceSelected { source_id: "browser".into() });
    behind(&mut p, &mut host, "phone-a", true);
    assert!(issue(&host, "behind").is_none());
    p.on_event(&mut host, &Event::SourceSelected { source_id: String::new() });
    behind(&mut p, &mut host, "phone-a", true);
    assert!(issue(&host, "behind").is_some());
}

#[test]
fn another_stream_falling_behind_says_nothing_but_catching_up_clears_the_note() {
    let (mut p, mut host) = phone_a();
    behind(&mut p, &mut host, "phone-b", true);
    assert!(issue(&host, "behind").is_none());
    behind(&mut p, &mut host, "phone-a", true);
    behind(&mut p, &mut host, "phone-b", false);
    assert!(issue(&host, "behind").is_none());
}

#[test]
fn falling_behind_says_when_the_phones_wifi_is_why() {
    let wifi = "https://10.0.0.5:8080/v1/video.h264";
    for (extra, url, starts) in [
        (json!({"wifi_band": "5", "wifi_rssi": -78}), wifi, "The phone's Wi-Fi signal is weak"),
        (json!({"wifi_band": "2.4", "wifi_rssi": -50}), wifi, "The phone is on 2.4 GHz Wi-Fi"),
        (json!({"wifi_band": "5", "wifi_rssi": -50}), wifi, "Try "),
        (json!({"wifi_band": "2.4", "wifi_rssi": -80}), "https://127.0.0.1:41000/v1/video.h264", "Try "),
        (json!({}), wifi, "Try "),
    ] {
        let (mut p, mut host) = phone_a();
        start(&mut p, &mut host, url);
        let mut s = json!({"cameras": [], "codecs": ["mjpeg", "h264"]});
        s.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        p.on_phone_state(&mut host, &s);
        behind(&mut p, &mut host, "phone-a", true);
        let text = &issue(&host, "behind").unwrap().text;
        let advice = if url == wifi { "Try a lower resolution or FPS." } else { "Try Dynamic or lower quality." };
        assert!(text.starts_with(starts) && text.ends_with(advice), "{text}");
    }
}

#[test]
fn diagnostics_show_the_phones_wifi() {
    let (mut p, mut host) = phone_a();
    p.on_phone_state(&mut host, &json!({"cameras": [], "wifi_band": "5", "wifi_rssi": -58, "wifi_mbps": 866}));
    assert_eq!(diag(&p)["Phone Wi-Fi"], "5 GHz, -58 dBm, 866 Mbps link");
    p.on_phone_state(&mut host, &json!({"cameras": []}));
    assert!(!diag(&p).contains_key("Phone Wi-Fi"));
}

#[test]
fn size_shortcuts_are_listed_again_once_the_phone_reports_its_sizes() {
    let (mut p, mut host) = phone_a();
    let asked = |h: &FakeHost| h.calls.iter().filter(|c| *c == "refresh_actions").count();
    start(&mut p, &mut host, "https://phone/v1/video.h264");
    assert_eq!(asked(&host), 0);
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (1280, 720)], 1920, 1080));
    assert_eq!(asked(&host), 1, "the shell keeps the choices it was given, so it has to ask again");
    p.on_phone_state(&mut host, &on_lens(&[(1920, 1080), (1280, 720)], 1920, 1080));
    assert_eq!(asked(&host), 1, "nothing moved");
    p.on_event(&mut host, &Event::DeviceChanged { source_id: String::new() });
    assert_eq!(asked(&host), 2, "the sizes of the old phone are gone");
}

#[test]
fn size_shortcuts_are_listed_again_when_a_ratio_pick_or_a_ratio_shortcut_changes_the_sizes() {
    let (mut p, mut host) = phone_a();
    let asked = |h: &FakeHost| h.calls.iter().filter(|c| *c == "refresh_actions").count();
    start(&mut p, &mut host, "https://phone/v1/video.h264");
    p.on_phone_state(&mut host, &aspects());
    let after_report = asked(&host);
    let before = p.sizes.res.clone();
    pick_ratio_of(&mut p, &mut host, (4, 3));
    assert_ne!(p.sizes.res, before, "the other ratio has other sizes");
    assert_eq!(asked(&host), after_report + 1, "picked on the card");
    let second = p.sizes.res[1];
    pick_size(&mut p, &mut host, second);
    assert_eq!(asked(&host), after_report + 1, "a size inside the ratio moves no list");
    p.run_action(&mut host, "stream.aspect_ratio", &json!({"op": "set", "option": "16:9"}));
    assert_eq!(asked(&host), after_report + 2, "picked by a shortcut");
}

#[test]
fn reset_puts_fps_quality_and_bitrate_back_and_keeps_the_size() {
    let mut p = plugin();
    let mut host = FakeHost::new();
    started(&mut p, &mut host);
    pick_fps(&mut p, &mut host, 60);
    pick(&mut p, &mut host, "bitrate-moved", json!(8));
    let size = p.get_config().get("resolution").cloned();
    assert!(p.reset_shown());
    pick(&mut p, &mut host, "reset-clicked", json!(null));
    let mut want = plugin().get_config();
    if let Some(r) = size.clone() {
        want["resolution"] = r;
    }
    assert_eq!(p.get_config(), want);
    assert!(!p.reset_shown());
    assert!(host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"reset-shown\":false")));
    assert!(saves(&host) >= 1);
}

#[test]
fn the_declared_settings_round_trip() {
    telescope_core::testing::settings_round_trip(&mut plugin(), &mut FakeHost::new());
}

#[test]
fn a_fixed_bitrate_request_reaches_every_phone_not_only_the_shown_one() {
    let (mut p, mut host) = phone_a();
    host.background = vec![telescope_core::host::BackgroundStream { source_id: "phone-b".into(), name: "B".into(), session: 1 }];
    host.device_configs.insert(("phone-b".into(), NAME.into()), json!({"bitrate_mbps": -1}));
    start(&mut p, &mut host, "https://192.168.1.5:8443/v1/video.h264");
    p.bitrate = DYNAMIC_POS;
    host.calls.clear();
    p.on_event(&mut host, &Event::FixedBitrateRequested { on: true });
    let calls: Vec<&String> = host.calls.iter().filter(|c| c.starts_with("phone_control")).collect();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls.iter().any(|c| c.contains("phone-a")) && calls.iter().any(|c| c.contains("phone-b")));
    assert!(calls.iter().all(|c| c.contains("\"value\":-2")), "Auto's bitrate, held there: {calls:?}");
    host.calls.clear();
    p.on_event(&mut host, &Event::FixedBitrateRequested { on: false });
    let calls: Vec<&String> = host.calls.iter().filter(|c| c.starts_with("phone_control")).collect();
    assert!(calls.len() == 2 && calls.iter().all(|c| c.contains("\"value\":-1")), "{calls:?}");
}

#[test]
fn a_fixed_bitrate_request_leaves_a_phone_on_its_own_bitrate_alone() {
    let (mut p, mut host) = phone_a();
    host.background = vec![
        telescope_core::host::BackgroundStream { source_id: "phone-b".into(), name: "B".into(), session: 1 },
        telescope_core::host::BackgroundStream { source_id: "phone-c".into(), name: "C".into(), session: 1 },
    ];
    host.device_configs.insert(("phone-b".into(), NAME.into()), json!({"bitrate_mbps": 8}));
    host.device_configs.insert(("phone-c".into(), NAME.into()), json!({"bitrate_mbps": 0}));
    start(&mut p, &mut host, "https://192.168.1.5:8443/v1/video.h264");
    p.bitrate = DYNAMIC_POS;
    for on in [true, false] {
        host.calls.clear();
        p.on_event(&mut host, &Event::FixedBitrateRequested { on });
        let calls: Vec<&String> = host.calls.iter().filter(|c| c.starts_with("phone_control")).collect();
        assert!(calls.iter().all(|c| !c.contains("phone-b")), "{calls:?}");
        let auto = if on { STEADY } else { 0 };
        assert!(calls.iter().any(|c| c.contains("phone-c") && c.contains(&format!("\"value\":{auto}}}"))), "one on Auto stops following its Wi-Fi: {calls:?}");
    }
}

#[test]
fn a_pick_held_for_one_camera_is_about_that_one_shown_or_not() {
    let (mut p, mut host) = phone_a();
    host.background = vec![telescope_core::host::BackgroundStream { source_id: "phone-b".into(), name: "B".into(), session: 1 }];
    host.device_configs.insert(("phone-b".into(), NAME.into()), json!({"bitrate_mbps": -1}));
    start(&mut p, &mut host, "https://192.168.1.5:8443/v1/video.h264");
    p.bitrate = DYNAMIC_POS;
    let mut sent = |p: &mut StreamOutputPlugin, event: Event| {
        host.calls.clear();
        p.on_event(&mut host, &event);
        host.calls.iter().filter(|c| c.starts_with("phone_control")).cloned().collect::<Vec<_>>()
    };
    let hold = |id: &str, on: bool| Event::CameraPickHeld { source_id: id.into(), pick: PICK_BITRATE.into(), on };
    let behind = sent(&mut p, hold("phone-b", true));
    assert!(behind.len() == 1 && behind[0].contains("phone-b") && behind[0].contains("\"value\":-2"), "{behind:?}");
    assert_eq!(p.bitrate_bps(), DYNAMIC, "the shown one still follows the connection");
    assert!(sent(&mut p, hold("phone-b", true)).is_empty(), "asked again it says nothing");
    // The switch in Settings going off and on again leaves the held one where it was
    sent(&mut p, Event::FixedBitrateRequested { on: true });
    let back = sent(&mut p, Event::FixedBitrateRequested { on: false });
    assert!(back.iter().any(|c| c.contains("phone-a") && c.contains("\"value\":-1")) && back.iter().any(|c| c.contains("phone-b") && c.contains("\"value\":-2")), "{back:?}");
    let shown = sent(&mut p, hold("phone-a", true));
    assert!(shown.len() == 1 && shown[0].contains("phone-a"), "{shown:?}");
    assert_eq!(p.bitrate_bps(), STEADY);
    sent(&mut p, hold("phone-a", false));
    assert_eq!(p.bitrate_bps(), DYNAMIC);
}

#[test]
fn a_held_bitrate_stops_auto_from_following_the_connection_too_and_leaves_a_picked_one_alone() {
    for (picked, fixed, free) in [(0, "-2", "0"), (8, "", "")] {
        let (mut p, mut host) = phone_a();
        host.background = vec![telescope_core::host::BackgroundStream { source_id: "phone-b".into(), name: "B".into(), session: 1 }];
        host.device_configs.insert(("phone-b".into(), NAME.into()), json!({"bitrate_mbps": picked}));
        for (on, value) in [(true, fixed), (false, free)] {
            host.calls.clear();
            p.on_event(&mut host, &Event::CameraPickHeld { source_id: "phone-b".into(), pick: PICK_BITRATE.into(), on });
            let told: Vec<&String> = host.calls.iter().filter(|c| c.starts_with("phone_control")).collect();
            assert!(if value.is_empty() { told.is_empty() } else { told.len() == 1 && told[0].contains(&format!("\"value\":{value}}}")) }, "{picked}, held {on}: {told:?}");
        }
    }
    let (mut p, _) = phone_a();
    p.fixed_bitrate = true;
    p.bitrate = 0;
    assert_eq!(p.bitrate_bps(), STEADY);
    p.bitrate = 8;
    assert_eq!(p.bitrate_bps(), 8_000_000);
}

#[test]
fn a_size_held_for_one_camera_leaves_the_others_adjusted() {
    let hold = |id: &str| Event::CameraPickHeld { source_id: id.into(), pick: PICK_SIZE.into(), on: true };
    let (mut p, mut host) = at_4k(true, (1920, 1080));
    let told = |host: &FakeHost, slot: bool| host.events.iter().rev().find_map(|e| match e { Event::CameraSizeTrimmed { source_id, trimmed, .. } => Some((source_id.clone(), *trimmed)), _ => None }) == Some(("phone-a".into(), slot));
    assert!(told(&host, true), "the event names the camera: {:?}", host.events);
    p.on_event(&mut host, &hold("phone-b"));
    assert_eq!(resolutions(&host).len(), 1, "another camera's pick");
    p.on_event(&mut host, &hold("phone-a"));
    assert_eq!(resolutions(&host).last(), Some(&json!({"action": "resolution", "width": 3840, "height": 2160})));
    assert!(told(&host, false));
}

#[test]
fn a_stop_says_the_camera_is_no_longer_sent_smaller() {
    let (mut p, mut host) = at_4k(true, (1920, 1080));
    p.on_stream_stop(&mut host);
    assert!(matches!(host.events.last(), Some(Event::CameraSizeTrimmed { source_id, trimmed: false, .. }) if source_id == "phone-a"), "{:?}", host.events);
}

// ── Sending less than was picked ──────────────────────────────────────────

const FOUR_SIZES: [(u32, u32); 3] = [(3840, 2160), (1920, 1080), (1280, 720)];

/// A phone at 4K on a 16:9 lens whose virtual camera fits frames to `fit`, with the computer shedding frames or not.
fn at_4k(slow: bool, fit: (u32, u32)) -> (StreamOutputPlugin, FakeHost) {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "3840 x 2160"})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 3840, 2160));
    p.on_event(&mut host, &Event::CameraFit { source_id: "phone-a".into(), width: fit.0, height: fit.1 });
    p.computer_slow = slow;
    p.reconsider_size(&mut host);
    (p, host)
}

fn resolutions(host: &FakeHost) -> Vec<Value> {
    sent(host).into_iter().filter(|b| b["action"] == "resolution").collect()
}

#[test]
fn late_frames_and_a_smaller_camera_send_the_smaller_size_and_keep_the_pick() {
    let (mut p, host) = at_4k(true, (1920, 1080));
    assert_eq!(resolutions(&host), [json!({"action": "resolution", "width": 1920, "height": 1080})]);
    assert!(host.events.contains(&Event::StreamSizeTrimmed { trimmed: true, width: 1920, height: 1080, picked_width: 3840, picked_height: 2160, fps: 30, picked_fps: 30, slow: false }));
    assert_eq!(p.sizes.current(), Some((1920, 1080)), "the card shows what is sent");
    assert_eq!(p.get_config()["resolution"], "3840 x 2160", "the pick is what is saved");
    let mut host = host;
    p.on_stream_stop(&mut host);
    assert_eq!(p.get_config()["resolution"], "3840 x 2160");
    assert_eq!(p.opening()["width"], 3840, "the next start opens at the pick");
    assert!(host.events.contains(&Event::StreamSizeTrimmed { trimmed: false, width: 3840, height: 2160, picked_width: 3840, picked_height: 2160, fps: 30, picked_fps: 30, slow: false }));
}

#[test]
fn nothing_changes_while_frames_keep_up_or_the_camera_is_as_big() {
    assert!(resolutions(&at_4k(false, (1920, 1080)).1).is_empty());
    assert!(resolutions(&at_4k(true, (3840, 2160)).1).is_empty());
    assert!(resolutions(&at_4k(true, (7680, 4320)).1).is_empty());
}

#[test]
fn a_crop_a_photo_or_a_hold_keep_the_whole_picture() {
    let zoom = |z: f64| Event::ViewStatus { status: json!({"desktop_zoom": z}) };
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "3840 x 2160"})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 3840, 2160));
    p.on_event(&mut host, &zoom(1.5));
    p.on_event(&mut host, &Event::CameraFit { source_id: "phone-a".into(), width: 1920, height: 1080 });
    p.computer_slow = true;
    p.reconsider_size(&mut host);
    assert!(resolutions(&host).is_empty(), "a crop wants the detail");
    p.on_event(&mut host, &Event::ViewTaken { owner: "framing".into() });
    p.on_event(&mut host, &zoom(1.0));
    assert!(resolutions(&host).is_empty(), "Auto framing moves the crop");
    p.on_event(&mut host, &Event::StillBusyChanged { source_id: "phone-a".into(), busy: true });
    p.on_event(&mut host, &Event::ViewTaken { owner: String::new() });
    assert!(resolutions(&host).is_empty(), "a photo or a stack belongs to one size");
    let other = |busy| Event::StillBusyChanged { source_id: "phone-b".into(), busy };
    p.on_event(&mut host, &other(true));
    p.on_event(&mut host, &other(false));
    assert!(resolutions(&host).is_empty(), "another camera's photo ending isn't this one's");
    p.on_event(&mut host, &Event::StreamSizeHeld { on: true });
    p.on_event(&mut host, &Event::StillBusyChanged { source_id: "phone-a".into(), busy: false });
    assert!(resolutions(&host).is_empty(), "held by the person");
    p.on_event(&mut host, &Event::StreamSizeHeld { on: false });
    assert_eq!(resolutions(&host).len(), 1);
}

#[test]
fn zooming_in_after_a_trim_goes_back_to_the_pick() {
    let (mut p, mut host) = at_4k(true, (1920, 1080));
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 1920, 1080));
    p.trim_at = None; // the phone has settled
    p.on_event(&mut host, &Event::ViewStatus { status: json!({"desktop_zoom": 1.5}) });
    assert_eq!(resolutions(&host).last(), Some(&json!({"action": "resolution", "width": 3840, "height": 2160})));
    assert!(host.events.contains(&Event::StreamSizeTrimmed { trimmed: false, width: 3840, height: 2160, picked_width: 3840, picked_height: 2160, fps: 30, picked_fps: 30, slow: false }));
    assert_eq!(p.trim, None);
}

#[test]
fn nothing_goes_down_right_after_a_change_and_a_new_pick_ends_the_trim() {
    let (mut p, mut host) = at_4k(true, (1920, 1080));
    p.on_event(&mut host, &Event::CameraFit { source_id: "phone-a".into(), width: 1280, height: 720 });
    assert_eq!(resolutions(&host).len(), 1, "the phone is still reopening its camera");
    pick_size(&mut p, &mut host, (1280, 720));
    assert_eq!(p.trim, None);
    assert!(host.events.contains(&Event::StreamSizeTrimmed { trimmed: false, width: 3840, height: 2160, picked_width: 3840, picked_height: 2160, fps: 30, picked_fps: 30, slow: false }));
    assert_eq!(p.get_config()["resolution"], "1280 x 720");
}

#[test]
fn a_camera_that_grows_takes_a_bigger_size_back_without_the_whole_pick() {
    let (mut p, mut host) = at_4k(true, (1280, 720));
    assert_eq!(resolutions(&host), [json!({"action": "resolution", "width": 1280, "height": 720})]);
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 1280, 720));
    p.trim_at = None;
    p.on_event(&mut host, &Event::CameraFit { source_id: "phone-a".into(), width: 1920, height: 1080 });
    assert_eq!(resolutions(&host).last(), Some(&json!({"action": "resolution", "width": 1920, "height": 1080})));
    assert!(p.trim.is_some());
}

/// A 4K phone already trimmed to 1080p, the phone settled on it and the cooldown over.
fn trimmed_and_settled() -> (StreamOutputPlugin, FakeHost) {
    let (mut p, mut host) = at_4k(true, (1920, 1080));
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 1920, 1080));
    p.trim_at = None;
    (p, host)
}

fn four_k() -> Value {
    json!({"action": "resolution", "width": 3840, "height": 2160})
}

#[test]
fn a_photo_under_way_is_never_interrupted_by_a_size_change() {
    let (mut p, mut host) = trimmed_and_settled();
    p.on_event(&mut host, &Event::StillBusyChanged { source_id: "phone-a".into(), busy: true });
    assert_eq!(resolutions(&host).len(), 1, "reopening the camera would end the photo");
    p.on_event(&mut host, &Event::ViewStatus { status: json!({"desktop_zoom": 1.5}) });
    assert_eq!(resolutions(&host).len(), 1, "a crop waits for the photo too");
    p.on_event(&mut host, &Event::StillBusyChanged { source_id: "phone-a".into(), busy: false });
    assert_eq!(resolutions(&host).last(), Some(&four_k()));
}

#[test]
fn a_restore_that_never_arrived_is_not_forgotten_when_the_stream_comes_back() {
    let (mut p, mut host) = trimmed_and_settled();
    p.on_event(&mut host, &Event::StreamSizeHeld { on: true });
    assert_eq!(resolutions(&host).last(), Some(&four_k()));
    // The link was down, so the phone still reports 1080p
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 1920, 1080));
    assert_eq!(p.get_config()["resolution"], "3840 x 2160", "that isn't a new pick");
    start(&mut p, &mut host, "url");
    host.calls.clear();
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_INITIAL.into() });
    assert_eq!(resolutions(&host), [four_k()]);
    // Once the phone shows the pick there is nothing to send again
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 3840, 2160));
    host.calls.clear();
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_INITIAL.into() });
    assert!(resolutions(&host).is_empty());
}

#[test]
fn a_bigger_reader_or_the_switch_going_off_do_not_wait_for_the_cooldown() {
    let (mut p, mut host) = at_4k(true, (1920, 1080));
    p.on_event(&mut host, &Event::StreamSizeHeld { on: true });
    assert_eq!(resolutions(&host).last(), Some(&four_k()), "the person's switch is at once");
    let (mut p, mut host) = at_4k(true, (1920, 1080));
    p.on_event(&mut host, &Event::CameraFit { source_id: "phone-a".into(), width: 3840, height: 2160 });
    assert_eq!(resolutions(&host).last(), Some(&four_k()), "a reader that takes more gets it at once");
}

#[test]
fn a_turned_picture_is_trimmed_by_the_sizes_the_camera_sees() {
    let (mut p, mut host) = phone_a();
    host.view.rotation = Some(90);
    p.set_config(&json!({"resolution": "3840 x 2160"})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 3840, 2160));
    p.on_event(&mut host, &Event::CameraFit { source_id: "phone-a".into(), width: 1080, height: 1920 });
    p.computer_slow = true;
    p.reconsider_size(&mut host);
    assert_eq!(resolutions(&host), [json!({"action": "resolution", "width": 1920, "height": 1080})], "1280 x 720 turned would be upscaled");
}

/// A quiet second of the only stream, `source`, at `fps`.
fn quiet_second(p: &mut StreamOutputPlugin, host: &mut FakeHost, source: &str, fps: u32) {
    let source = telescope_core::stats::SourceSnapshot { source_id: source.into(), target_fps: fps, ..Default::default() };
    p.on_event(host, &Event::StatsUpdated { snapshot: telescope_core::stats::Snapshot { sources: vec![source], ..Default::default() } });
}

#[test]
fn moving_to_another_phone_gives_the_trimmed_one_its_pick_back() {
    let (mut p, mut host) = trimmed_and_settled();
    host.phone_state = Some(on_lens(&FOUR_SIZES, 1920, 1080));
    let left = p.stream.clone().unwrap();
    p.on_focus_lost(&mut host);
    quiet_second(&mut p, &mut host, &left, 30);
    assert_eq!(resolutions(&host).last(), Some(&four_k()));
    assert_eq!(p.trim, None);
    assert!(host.events.contains(&Event::StreamSizeTrimmed { trimmed: false, width: 3840, height: 2160, picked_width: 3840, picked_height: 2160, fps: 30, picked_fps: 30, slow: false }));
    assert_eq!(p.get_config()["resolution"], "3840 x 2160");
}

#[test]
fn zooming_in_and_out_does_not_make_the_phone_go_down_and_up_again() {
    let (mut p, mut host) = trimmed_and_settled();
    let zoom = |z: f64| Event::ViewStatus { status: json!({"desktop_zoom": z}) };
    p.on_event(&mut host, &zoom(1.5));
    assert_eq!(resolutions(&host).len(), 2);
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 3840, 2160));
    p.trim_at = None;
    p.on_event(&mut host, &zoom(1.0));
    assert_eq!(resolutions(&host).len(), 2, "the same pick and camera stay at the pick");
    p.on_event(&mut host, &Event::CameraFit { source_id: "phone-a".into(), width: 1280, height: 720 });
    assert_eq!(resolutions(&host).len(), 3, "another camera size is another question");
}

#[test]
fn a_preset_with_the_size_that_is_being_sent_makes_it_the_pick() {
    let (mut p, mut host) = trimmed_and_settled();
    p.apply_preset(&mut host, &json!({"resolution": "1920 x 1080"})).unwrap();
    assert_eq!(p.trim, None);
    assert_eq!(p.get_config()["resolution"], "1920 x 1080");
    assert!(host.events.iter().any(|e| matches!(e, Event::StreamSizeTrimmed { trimmed: false, .. })), "Adjustments stops listing it");
    p.on_event(&mut host, &Event::StreamSizeHeld { on: true });
    assert_eq!(resolutions(&host).len(), 1, "nothing goes back up to 4K");
}

/// A second of a stream sent at `fps` of which `delivered` got through, with the decoder at work for `busy` of it.
fn second(p: &mut StreamOutputPlugin, host: &mut FakeHost, fps: u32, delivered: f32, busy: f32) {
    let series = telescope_core::stats::SourceSeries { delivered_fps: vec![delivered; 5], decoded_fps: vec![delivered; 5], decoder_busy: vec![busy; 5], ..Default::default() };
    let source = telescope_core::stats::SourceSnapshot { source_id: "phone-a".into(), target_fps: fps, series, ..Default::default() };
    p.on_event(host, &Event::StatsUpdated { snapshot: telescope_core::stats::Snapshot { sources: vec![source], ..Default::default() } });
}

/// The stream has run for a while, so readings count.
fn long_running(p: &mut StreamOutputPlugin) {
    p.pace.skip_the_start();
}

/// What the phone was last asked for: (size, rate).
fn asked(host: &FakeHost) -> (Option<Value>, Option<Value>) {
    let last = |action: &str| sent(host).into_iter().rev().find(|b| b["action"] == action);
    (last("resolution").map(|b| json!([b["width"], b["height"]])), last("fps_target").map(|b| b["value"].clone()))
}

fn too_much() -> (StreamOutputPlugin, FakeHost) {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "1920 x 1080", "fps": 60})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 1920, 1080));
    long_running(&mut p);
    for _ in 0..8 {
        second(&mut p, &mut host, 60, 18.0, 1.0);
    }
    (p, host)
}

#[test]
fn a_computer_that_cant_hold_the_pick_gets_what_it_can_and_the_pick_stays_saved() {
    let (mut p, mut host) = too_much();
    // A third of 1080p60 gets through, which is room for 720p30
    assert_eq!(asked(&host), (Some(json!([1280, 720])), Some(json!(30))));
    assert!(host.events.contains(&Event::StreamSizeTrimmed { trimmed: true, width: 1280, height: 720, picked_width: 1920, picked_height: 1080, fps: 30, picked_fps: 60, slow: true }), "{:?}", host.events);
    assert_eq!((p.get_config()["resolution"].clone(), p.get_config()["fps"].clone()), (json!("1920 x 1080"), json!(60)));
    let rates = |host: &FakeHost| host.calls.iter().filter(|c| c.starts_with("update_stream_output") && c.contains("fps: Some(Some(")).cloned().collect::<Vec<_>>();
    assert!(rates(&host).last().is_some_and(|c| c.contains("Some(30)") && c.contains("keep_camera: true")), "a recording of the camera goes on: {:?}", rates(&host));
    p.on_stream_stop(&mut host);
    assert_eq!((p.opening()["width"].clone(), p.opening()["fps"].clone()), (json!(1920), json!(60)), "the next start opens at the pick");
}

#[test]
fn a_camera_the_panels_leave_gets_its_own_rate_back_and_not_the_next_one() {
    let (mut p, mut host) = too_much();
    let own = p.stream.clone().unwrap();
    host.phone_state = Some(on_lens(&FOUR_SIZES, 1920, 1080));
    host.calls.clear();
    p.on_focus_lost(&mut host);
    quiet_second(&mut p, &mut host, &own, 30);
    let rates: Vec<_> = host.calls.iter().filter(|c| c.starts_with("update_stream_output")).collect();
    assert!(!rates.is_empty() && rates.iter().all(|c| c.contains("Some(60)") && c.ends_with(&format!("for {own}"))), "{rates:?}");
}

#[test]
fn a_pick_a_hold_or_a_preset_ends_what_the_computer_was_sent() {
    let over = |p: &StreamOutputPlugin, host: &FakeHost| (p.trim.is_none() && p.paced.is_none(), asked(host));
    let (mut p, mut host) = too_much();
    p.on_event(&mut host, &Event::StreamSizeHeld { on: true });
    assert_eq!(over(&p, &host), (true, (Some(json!([1920, 1080])), Some(json!(60)))));
    second(&mut p, &mut host, 60, 18.0, 1.0);
    assert_eq!(asked(&host).1, Some(json!(60)), "held");
    let (mut p, mut host) = too_much();
    p.pick_fps(&mut host, 48);
    assert_eq!(over(&p, &host), (true, (Some(json!([1920, 1080])), Some(json!(48)))));
    let (mut p, mut host) = too_much();
    pick_size(&mut p, &mut host, (1920, 1080));
    assert_eq!(over(&p, &host), (true, (Some(json!([1920, 1080])), Some(json!(60)))));
    let (mut p, mut host) = too_much();
    p.apply_preset(&mut host, &json!({"resolution": "1920 x 1080", "fps": 30})).unwrap();
    assert_eq!(over(&p, &host), (true, (Some(json!([1920, 1080])), Some(json!(30)))));
    assert!(matches!(host.events.iter().rev().find(|e| matches!(e, Event::StreamSizeTrimmed { .. })), Some(Event::StreamSizeTrimmed { trimmed: false, .. })));
}

#[test]
fn only_a_lower_rate_is_told_too_and_a_photo_or_a_stack_is_left_alone() {
    let (mut p, mut host) = phone_a();
    p.set_config(&json!({"resolution": "1920 x 1080", "fps": 60})).unwrap();
    start(&mut p, &mut host, "url");
    p.on_phone_state(&mut host, &on_lens(&FOUR_SIZES, 1920, 1080));
    long_running(&mut p);
    let photo = |busy| Event::StillBusyChanged { source_id: "phone-a".into(), busy };
    for (starts, ends) in [(photo(true), photo(false)), (Event::OneSizeWanted { on: true }, Event::OneSizeWanted { on: false })] {
        p.on_event(&mut host, &starts);
        for _ in 0..8 {
            second(&mut p, &mut host, 60, 40.0, 1.0);
        }
        assert_eq!(asked(&host).1, None);
        p.on_event(&mut host, &ends);
    }
    for _ in 0..8 {
        second(&mut p, &mut host, 60, 40.0, 1.0);
    }
    assert_eq!(asked(&host), (None, Some(json!(30))));
    assert!(host.events.contains(&Event::StreamSizeTrimmed { trimmed: true, width: 1920, height: 1080, picked_width: 1920, picked_height: 1080, fps: 30, picked_fps: 60, slow: true }));
}

/// The state of a source that runs its own format (LensLink), at (w, h) and `fps`.
fn own_state(w: u32, h: u32, fps: u32) -> Value {
    let list: Vec<Value> = [(1280, 720), (1920, 1080), (3840, 2160)].iter().map(|(w, h)| json!({"width": w, "height": h})).collect();
    json!({"codecs": ["h264"], "codec": "h264", "own_format": true, "frame_rates": [30, 60], "stream_width": w, "stream_height": h, "stream_fps": fps,
           "phone_quality": "maximum", "cameras": [{"id": "Main", "current": true, "supportedSizes": list}]})
}

fn own_phone(cfg: Value) -> (StreamOutputPlugin, FakeHost) {
    let mut host = FakeHost::new();
    host.focused = Some("lenslink:1".into());
    let mut p = plugin();
    p.set_config(&cfg).unwrap();
    p.on_event(&mut host, &Event::SourceSelected { source_id: "lenslink:1".into() });
    p.on_stream_start(&mut host, &StreamInfo { source_id: "lenslink:1".into(), url: "lenslink://192.168.1.20:9979".into(), session: 1 });
    (p, host)
}

fn controls(host: &FakeHost) -> Vec<&String> {
    host.calls.iter().filter(|c| c.starts_with("phone_control")).collect()
}

#[test]
fn a_source_with_its_own_format_is_sent_nothing_nobody_picked() {
    let (mut p, mut host) = own_phone(json!({"fps": 30, "resolution": "1280 x 720"}));
    // Before the source has said anything, what goes out isn't marked as picked, which the source goes by
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_INITIAL.into() });
    assert!(!controls(&host).iter().any(|c| c.contains("picked")));
    host.calls.clear();
    p.on_phone_state(&mut host, &own_state(1920, 1080, 60));
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_INITIAL.into() });
    assert!(controls(&host).is_empty(), "{:?}", controls(&host));
    assert!(telescope_core::testing::is_phone_action(NAME, &p.actions(), "stream.phone_quality"));
    let props = p.props();
    assert_eq!((&props["phone-only-hidden"], &props["own-format"], &props["phone-quality"]), (&json!(false), &json!(true), &json!(1)));
    assert_eq!((&props["fps-items"], &props["fps-current"]), (&json!(["30 fps", "60 fps"]), &json!(1)));
    assert_eq!(p.sizes.current(), Some((1920, 1080)));
}

#[test]
fn what_is_picked_for_it_is_sent_saved_and_sent_again_only_where_it_differs() {
    let (mut p, mut host) = own_phone(json!({}));
    p.on_phone_state(&mut host, &own_state(1920, 1080, 30));
    p.on_ui(&mut host, &UiEvent { ui: "card".into(), callback: "fps-picked".into(), args: vec![json!(1)] });
    p.on_ui(&mut host, &UiEvent { ui: "card".into(), callback: "phone-quality-picked".into(), args: vec![json!(0)] });
    assert!(p.run_action(&mut host, "stream.resolution", &json!({"op": "set", "option": "1280 x 720"})).is_some());
    let sent = controls(&host);
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(sent.iter().all(|c| c.contains("\"picked\":true")), "{sent:?}");
    let saved = p.get_config();
    assert_eq!((&saved["own_fps"], &saved["phone_quality"], &saved["own_resolution"]), (&json!(60), &json!("balanced"), &json!("1280 x 720")));
    // The next stream of that phone: only what it isn't at already
    let (mut p, mut host) = own_phone(saved);
    p.on_phone_state(&mut host, &own_state(1280, 720, 30));
    let sent = controls(&host);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(!sent.iter().any(|c| c.contains("resolution")), "{sent:?}");
    // A format changed on the phone is shown and left there. It comes as a poll, as every change after the first state does
    host.calls.clear();
    p.on_event(&mut host, &Event::PhonePolled { source_id: "lenslink:1".into(), session: 1, shown: true, state: own_state(3840, 2160, 30) });
    assert!(controls(&host).is_empty() && p.sizes.current() == Some((3840, 2160)));
    // Another source forgets all of it
    p.on_event(&mut host, &Event::DeviceChanged { source_id: "phone-a".into() });
    assert_eq!(p.props()["own-format"], false);
}

/// A lens that stops at 30 fps and has Overdrive at 720p, as a real phone's back camera reports it.
fn fast_lens(w: u32, h: u32) -> Value {
    let mut s = state(&[(3840, 2160), (1920, 1080), (1280, 720)], Some((w, h)));
    s["cameras"][0]["maxFps"] = json!(30);
    s["cameras"][0]["overdrive"] = json!([{"width": 1280, "height": 720, "rates": [60, 120]}, {"width": 960, "height": 540, "rates": [60]}]);
    s["overdrive"] = json!(false);
    s
}

/// Overdrive's switch in Settings.
fn allow(p: &mut StreamOutputPlugin, host: &mut FakeHost, on: bool) {
    host.share("setup", "overdrive", on.then(|| json!(true))).unwrap();
    p.on_event(host, &Event::SharedChanged { key: OVERDRIVE.into() });
}

/// On that lens at 1080p and 24 fps, with the switch on.
fn on_fast_lens() -> (StreamOutputPlugin, FakeHost) {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    p.set_config(&json!({"resolution": "1920 x 1080", "fps": 24})).unwrap();
    started(&mut p, &mut host);
    p.on_phone_state(&mut host, &fast_lens(1920, 1080));
    allow(&mut p, &mut host, true);
    host.calls.clear();
    host.events.clear();
    (p, host)
}

fn overdrives(host: &FakeHost) -> Vec<Value> {
    sent(host).into_iter().filter(|b| b["action"] == "overdrive").collect()
}

#[test]
fn overdrives_switch_only_adds_rates_to_the_list() {
    let (mut p, mut host) = on_fast_lens();
    allow(&mut p, &mut host, false);
    let usual = p.props();
    assert_eq!((&usual["fps-items"], &usual["fps-gone"]), (&json!(["15 fps", "24 fps", "25 fps", "30 fps", "48 fps", "60 fps"]), &json!([false, false, false, false, true, true])));
    host.calls.clear();
    host.events.clear();
    allow(&mut p, &mut host, true);
    let shown = p.props();
    assert_eq!(shown["fps-items"], json!(["15 fps", "24 fps", "25 fps", "30 fps", "48 fps", "60 fps (Overdrive)", "120 fps (Overdrive)"]));
    assert_eq!(shown["fps-gone"], json!([false, false, false, false, true, false, false]), "48 isn't one of the mode's");
    assert!(shown["fps-tip"].as_str().unwrap().contains("slow motion") && !usual["fps-tip"].as_str().unwrap().contains("slow motion"));
    assert_eq!((&shown["res-items"], &shown["heavy-locked"]), (&usual["res-items"], &json!(false)));
    assert!(overdrives(&host).is_empty() && host.events.iter().all(|e| !matches!(e, Event::ResolutionChangeRequested { .. })), "{:?}", host.calls);
    // Heavy has none of it
    pick(&mut p, &mut host, "format-picked", json!(false));
    assert_eq!(p.props()["fps-items"], usual["fps-items"]);
}

#[test]
fn a_lens_or_source_without_slow_motion_offers_no_overdrive_rates() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    started(&mut p, &mut host);
    allow(&mut p, &mut host, true);
    assert_eq!(p.props()["fps-items"].as_array().unwrap().len(), 6, "no phone yet");
    p.on_phone_state(&mut host, &state(&[(1920, 1080)], Some((1920, 1080))));
    assert_eq!(p.props()["fps-items"].as_array().unwrap().len(), 6);
    // This one does 60 in its usual mode
    pick_fps(&mut p, &mut host, 60);
    assert_eq!((p.fps(), overdrives(&host).len()), (60, 0));
    // Nor does the pick start slow motion on the next lens
    p.on_event(&mut host, &Event::CameraSwitched { camera: fast_lens(1920, 1080)["cameras"][0].clone() });
    assert_eq!((p.fps(), overdrives(&host).len(), p.props()["heavy-locked"].clone()), (30, 0, json!(false)));
}

#[test]
fn an_overdrive_rate_opens_the_camera_once_with_its_size_and_30_gives_the_old_size_back() {
    let (mut p, mut host) = on_fast_lens();
    pick_fps(&mut p, &mut host, 120);
    assert_eq!(sent(&host), [json!({"action": "overdrive", "value": 1, "fps": 120, "width": 1280, "height": 720}), json!({"action": "fps_target", "value": 120})]);
    assert!(host.events.contains(&Event::ResolutionChangeRequested { width: 1280, height: 720 }));
    assert_eq!((&p.props()["res-items"], &p.props()["heavy-locked"]), (&json!(["1280 × 720"]), &json!(true)));
    // A state read before the phone changed over doesn't undo it
    p.on_phone_state(&mut host, &fast_lens(1920, 1080));
    assert_eq!((p.sizes.current(), p.fps()), (Some((1280, 720)), 120));
    let cfg = p.get_config();
    assert_eq!((&cfg["overdrive"], &cfg["fps"], &cfg["resolution"]), (&json!(true), &json!(120), &json!("1920 x 1080")));
    pick_fps(&mut p, &mut host, 60);
    assert_eq!(p.props()["res-items"], json!(["1280 × 720", "960 × 540"]), "60 has one more");
    host.calls.clear();
    pick_fps(&mut p, &mut host, 30);
    assert_eq!(sent(&host)[0], json!({"action": "overdrive", "value": 0, "fps": 30, "width": 1920, "height": 1080}));
    assert_eq!((p.sizes.current(), p.props()["heavy-locked"].clone(), p.get_config().get("overdrive")), (Some((1920, 1080)), json!(false), None));
}

#[test]
fn switching_overdrive_off_goes_back_to_the_usual_rate_for_good() {
    let (mut p, mut host) = on_fast_lens();
    pick_fps(&mut p, &mut host, 120);
    host.calls.clear();
    allow(&mut p, &mut host, false);
    assert_eq!(overdrives(&host), [json!({"action": "overdrive", "value": 0, "fps": 30, "width": 1920, "height": 1080})]);
    host.calls.clear();
    allow(&mut p, &mut host, true);
    assert_eq!((p.fps(), overdrives(&host).len()), (30, 0));
    // Nor does one saved for this phone while the switch was off
    allow(&mut p, &mut host, false);
    p.apply_preset(&mut host, &json!({"fps": 60, "overdrive": true, "format": "h264"})).unwrap();
    allow(&mut p, &mut host, true);
    assert_eq!((p.fps(), overdrives(&host).len()), (30, 0));
}

#[test]
fn a_start_with_an_overdrive_rate_saved_asks_for_it_right_away() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    p.set_config(&json!({"resolution": "1280 x 720", "fps": 60, "overdrive": true})).unwrap();
    assert_eq!(p.opening()["overdrive"], Value::Null, "not without the switch");
    allow(&mut p, &mut host, true);
    assert_eq!(p.opening(), json!({"fps": 60, "width": 1280, "height": 720, "overdrive": true}));
    started(&mut p, &mut host);
    let mut s = fast_lens(1280, 720);
    s["overdrive"] = json!(true);
    p.on_phone_state(&mut host, &s);
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_INITIAL.into() });
    assert!(!sent(&host).iter().any(|b| b["action"] == "overdrive" || b["action"] == "resolution"), "the phone already runs that way: {:?}", sent(&host));
    // The next lens hasn't got it: the usual rate, and nothing is locked
    p.on_phone_state(&mut host, &{ let mut s = state(&[(1920, 1080), (1280, 720)], Some((1280, 720))); s["cameras"][0]["id"] = json!("2"); s["cameras"][0]["maxFps"] = json!(30); s });
    assert_eq!((p.fps(), p.props()["heavy-locked"].clone()), (30, json!(false)));
    // Its phone never hears of it there
    assert!(p.get_config()["overdrive"] == true && !overdrives(&host).iter().any(|b| b["value"] == 1));
}

#[test]
fn a_phone_that_cant_do_it_goes_back_to_30_and_says_why_once() {
    for (code, says) in [("refused", "wouldn't start"), ("stopped", "The picture stopped"), ("slow", "no faster"), ("preview", "Close Preview"), ("new one", "The picture stopped")] {
        let (mut p, mut host) = on_fast_lens();
        pick_fps(&mut p, &mut host, 60);
        host.calls.clear();
        let mut s = fast_lens(1280, 720);
        s["overdrive"] = json!(true);
        s["overdrive_error_code"] = json!(code);
        let polled = Event::PhonePolled { source_id: "phone1".into(), session: 1, shown: true, state: s };
        p.on_event(&mut host, &polled);
        p.on_event(&mut host, &polled);
        let shown = issue(&host, "overdrive").unwrap();
        assert!(shown.title == "Back to 30 fps" && shown.text.contains(says), "{} {}", shown.title, shown.text);
        assert_eq!(host.calls.iter().filter(|c| c.starts_with("show_issue overdrive")).count(), 1);
        assert_eq!(host.untils["overdrive"], Until::Cleared, "the stream connects again right after, at the usual rate");
        assert_eq!(p.get_config().get("overdrive"), None, "the next start doesn't try again");
        assert_eq!((p.sizes.current(), p.fps()), (Some((1920, 1080)), 30));
        assert_eq!(overdrives(&host).len(), 1);
        // The switch is Settings' own, so the rates are still there to try again
        assert_eq!(p.props()["fps-items"][6], "120 fps (Overdrive)");
        pick_fps(&mut p, &mut host, 120);
        assert!(p.fps() == 120 && issue(&host, "overdrive").is_none());
    }
}

#[test]
fn heavy_waits_for_a_usual_rate() {
    let (mut p, mut host) = on_fast_lens();
    pick_fps(&mut p, &mut host, 60);
    pick(&mut p, &mut host, "format-picked", json!(false));
    p.run_action(&mut host, "stream.format", &json!({"op": "set", "option": "Heavy"}));
    assert_eq!((p.stream_format(), reconnects(&host)), (FORMAT_H264, 0));
    assert_eq!(p.why_not(&mut host, "stream.format", &json!({"op": "set", "option": "Heavy"})).as_deref(), Some(HEAVY_LOCKED_TIP));
    // A preset with Heavy brings its own rate
    p.apply_preset(&mut host, &json!({"fps": 30, "format": "mjpeg", "resolution": "1920 x 1080"})).unwrap();
    assert_eq!((p.stream_format(), p.fps(), p.props()["heavy-locked"].clone()), (FORMAT_MJPEG, 30, json!(false)));
}

#[test]
fn a_preset_can_bring_an_overdrive_rate_and_its_size_in_one_step() {
    let preset = json!({"fps": 120, "format": "h264", "resolution": "1920 x 1080", "overdrive": true});
    let (mut p, mut host) = on_fast_lens();
    p.apply_preset(&mut host, &preset).unwrap();
    assert_eq!(overdrives(&host), [json!({"action": "overdrive", "value": 1, "fps": 120, "width": 1280, "height": 720})]);
    assert_eq!(p.get_config()["resolution"], "1920 x 1080", "the size it's picked for comes back with a usual rate");
    // With the switch off it gives the nearest usual rate
    let (mut p, mut host) = on_fast_lens();
    allow(&mut p, &mut host, false);
    host.calls.clear();
    p.apply_preset(&mut host, &preset).unwrap();
    let shown = p.props();
    assert_eq!((p.fps(), p.sizes.current(), overdrives(&host).len()), (30, Some((1920, 1080)), 0));
    assert_eq!((shown["fps-items"].as_array().unwrap().len(), &shown["fps-current"]), (6, &json!(3)), "30 is what's picked in the list");
}

#[test]
fn a_remote_pick_of_an_overdrive_rate_gives_30_while_the_switch_is_off() {
    let (mut p, mut host) = on_fast_lens();
    let set = |p: &mut StreamOutputPlugin, host: &mut FakeHost, rate: &str| p.run_action(host, "stream.fps", &json!({"op": "set", "option": rate}));
    set(&mut p, &mut host, "120 fps");
    assert_eq!(p.fps(), 120);
    assert_eq!(p.why_not(&mut host, "stream.fps", &json!({"op": "set", "option": "48 fps"})).as_deref(), Some("This lens goes up to 30 fps"));
    allow(&mut p, &mut host, false);
    for rate in ["60 fps", "120 fps"] {
        pick_fps(&mut p, &mut host, 24);
        set(&mut p, &mut host, rate);
        assert_eq!((p.fps(), p.wanted_fps), (30, 30), "{rate}");
    }
}

#[test]
fn a_slow_computer_keeps_overdrives_60_and_the_pick_stays_120() {
    let (mut p, mut host) = on_fast_lens();
    pick_fps(&mut p, &mut host, 120);
    assert_eq!((p.usable_fps(None), p.usable_fps(Some(60)), p.usable_fps(Some(30))), (120, 60, 30));
    let rates: Vec<u32> = pace::levels(&p.sizes.res, pace::Level { size: (1280, 720), fps: p.usable_fps(None) }).iter().map(|l| l.fps).collect();
    assert_eq!(rates[..3], [120, 60, 30]);
    assert_eq!(p.get_config()["fps"], json!(120));
}

#[test]
fn a_switch_to_the_lens_that_has_the_picked_rate_turns_slow_motion_on_there() {
    let (mut p, mut host) = (plugin(), FakeHost::new());
    p.set_config(&json!({"resolution": "1920 x 1080", "fps": 60, "overdrive": true})).unwrap();
    allow(&mut p, &mut host, true);
    started(&mut p, &mut host);
    let mut plain = state(&[(1920, 1080), (1280, 720)], Some((1920, 1080)));
    (plain["cameras"][0]["id"], plain["cameras"][0]["maxFps"], plain["overdrive"]) = (json!("wide"), json!(30), json!(false));
    p.on_phone_state(&mut host, &plain);
    host.calls.clear();
    p.on_event(&mut host, &Event::CameraSwitched { camera: fast_lens(1920, 1080)["cameras"][0].clone() });
    let ours = overdrives(&host);
    assert_eq!((ours.len(), &ours[0]["value"], &ours[0]["fps"]), (1, &json!(1), &json!(60)), "{:?}", sent(&host));
    assert_eq!((p.fps(), p.sizes.current()), (60, Some((1280, 720))));
    // And back: the usual rate at the size from before
    host.calls.clear();
    p.on_event(&mut host, &Event::CameraSwitched { camera: plain["cameras"][0].clone() });
    assert!(p.fps() == 30 && p.sizes.current() == Some((1920, 1080)) && !overdrives(&host).iter().any(|b| b["value"] == 1), "{:?}", sent(&host));
}

/// phone_a's stream, the fifth or later one, which its sizes are known of already.
fn fifth(saved: Value) -> (StreamOutputPlugin, FakeHost) {
    let (mut p, mut host) = phone_a();
    host.small.insert("phone1".into());
    p.set_config(&saved).unwrap();
    started(&mut p, &mut host);
    (p, host)
}

const TWO: [(u32, u32); 2] = [(1920, 1080), (1280, 720)];

#[test]
fn a_camera_from_the_fifth_on_streams_720p_and_its_own_size_stays_saved() {
    for saved in [json!({}), json!({"resolution": "1920 x 1080"})] {
        let (mut p, mut host) = fifth(saved.clone());
        assert_eq!((p.opening()["width"].clone(), p.opening()["height"].clone()), (json!(1280), json!(720)), "it opens at that, so the camera isn't opened twice");
        p.on_phone_state(&mut host, &state(&TWO, Some((1280, 720))));
        assert!(!sent(&host).iter().any(|b| b["action"] == "resolution"), "{:?}", sent(&host));
        assert_eq!(p.sizes.current_text(), "1280 × 720", "the card shows it");
        assert_eq!(p.get_config().get("resolution"), saved.get("resolution"));
        p.on_stream_stop(&mut host);
        assert_eq!(p.get_config().get("resolution"), saved.get("resolution"), "or it would stream small as the only camera too");
        host.small.clear();
        started(&mut p, &mut host);
        assert_ne!(p.opening().get("width"), Some(&json!(1280)));
    }
}

#[test]
fn a_size_picked_by_hand_wins_for_a_camera_from_the_fifth_on_and_is_remembered() {
    let (mut p, mut host) = fifth(json!({"resolution": "1920 x 1080"}));
    p.on_phone_state(&mut host, &state(&TWO, Some((1280, 720))));
    pick_size(&mut p, &mut host, (1920, 1080));
    assert!(sent(&host).contains(&json!({"action": "resolution", "width": 1920, "height": 1080})));
    let kept = p.get_config();
    assert_eq!((&kept["resolution"], &kept["size_by_hand"]), (&json!("1920 x 1080"), &json!(true)));
    let (p, _) = fifth(kept);
    assert_eq!(p.opening()["width"], 1920);
    let (p, _) = fifth(json!({"resolution": "3840 x 2160"}));
    assert_eq!(p.opening()["width"], 3840, "a size from before that can only be a pick");
    let (mut p, mut host) = fifth(json!({}));
    p.apply_preset(&mut host, &json!({"resolution": "1920 x 1080"})).unwrap();
    assert_eq!(p.get_config()["size_by_hand"], true, "a preset's size is a pick");
}

#[test]
fn a_size_nobody_picked_is_saved_as_it_always_was() {
    let (mut p, mut host) = phone_a();
    started(&mut p, &mut host);
    p.on_phone_state(&mut host, &state(&TWO, Some((1920, 1080))));
    assert_eq!((p.get_config()["resolution"].clone(), p.get_config().get("size_by_hand")), (json!("1920 x 1080"), None));
}
