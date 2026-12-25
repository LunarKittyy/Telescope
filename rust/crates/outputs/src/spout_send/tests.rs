use super::worker::tests::{picture, wait_for, Log, Mock};
use super::*;
use std::sync::atomic::Ordering;
use telescope_core::testing::FakeHost;

struct Ctx(String);

impl FrameContext for Ctx {
    fn source_id(&self) -> &str {
        &self.0
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn plugin() -> (SpoutSendPlugin, FakeHost, Arc<Log>) {
    let log = Arc::new(Log::default());
    let mut p = SpoutSendPlugin::new(Some(Arc::new(Mock(log.clone()))));
    let mut host = FakeHost::new();
    p.setup(&mut host);
    p.on_focus_gained(&mut host, &StreamInfo { source_id: "phone-a".into(), url: "u".into(), session: 1 });
    (p, host, log)
}

fn toggle(p: &mut SpoutSendPlugin, host: &mut FakeHost, on: bool) {
    p.on_ui(host, &UiEvent { ui: "card".into(), callback: "toggled".into(), args: vec![json!(on)] });
}

fn step(p: &mut SpoutSendPlugin) -> Box<dyn CpuStep> {
    match p.frame_step() {
        Some(FrameStep::Cpu(step)) => step,
        _ => panic!("no step"),
    }
}

#[test]
fn a_sender_is_named_after_the_stream_and_made_unique() {
    assert_eq!(sender_name("Pixel 7", &[]), "Telescope - Pixel 7");
    assert_eq!(sender_name("Pixel 7", &["Telescope - Pixel 7"]), "Telescope - Pixel 7 (2)");
    assert_eq!(sender_name("Pixel 7", &["Telescope - Pixel 7", "Telescope - Pixel 7 (2)"]), "Telescope - Pixel 7 (3)");
    assert_eq!(sender_name("  ", &[]), "Telescope");
    assert_eq!(sender_name("Pi\nxel", &[]), "Telescope - Pixel");
}

#[test]
fn a_long_name_is_cut_at_a_character_and_keeps_room_for_the_number() {
    let long = "é".repeat(300);
    let first = sender_name(&long, &[]);
    assert!(first.len() <= NAME_BYTES && first.starts_with("Telescope - é"));
    let second = sender_name(&long, &[first.as_str()]);
    assert!(second.len() <= NAME_BYTES && second.ends_with(" (2)") && second != first);
}

#[test]
fn nothing_is_shared_until_a_stream_is_switched_on_and_the_step_is_not_there_either() {
    let (mut p, mut host, _) = plugin();
    assert!(p.frame_step().is_none());
    assert_eq!(p.get_config(), json!({"streams": {}}));
    toggle(&mut p, &mut host, true);
    assert!(p.frame_step().is_some());
    assert!(p.get_config()["streams"]["phone-a"].is_object());
    toggle(&mut p, &mut host, false);
    assert!(p.frame_step().is_none());
}

#[test]
fn sharing_needs_frames_and_status_polling_until_the_last_stream_is_switched_off() {
    let (mut p, mut host, _) = plugin();
    assert!(!host.frames_wanted.contains(NAME));
    assert!(!host.is_scheduled(T_STATUS));
    toggle(&mut p, &mut host, true);
    assert!(host.frames_wanted.contains(NAME));
    assert!(host.is_scheduled(T_STATUS));
    p.on_focus_gained(&mut host, &StreamInfo { source_id: "phone-b".into(), url: "u".into(), session: 2 });
    toggle(&mut p, &mut host, true);
    toggle(&mut p, &mut host, false);
    assert!(host.frames_wanted.contains(NAME));
    assert!(host.is_scheduled(T_STATUS));
    p.on_focus_gained(&mut host, &StreamInfo { source_id: "phone-a".into(), url: "u".into(), session: 1 });
    toggle(&mut p, &mut host, false);
    assert!(!host.frames_wanted.contains(NAME));
    assert!(!host.is_scheduled(T_STATUS));
    host.calls.clear();
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_STATUS.into() });
    assert!(!host.is_scheduled(T_STATUS));
    assert!(host.calls.is_empty());
}

#[test]
fn loaded_sharing_settings_restore_demand_and_polling_and_shutdown_releases_them() {
    let (mut p, mut host, _) = plugin();
    p.set_config(&json!({"streams": {"phone-a": {"name": "Phone"}}})).unwrap();
    p.on_plugins_ready(&mut host);
    assert!(host.frames_wanted.contains(NAME));
    assert!(host.is_scheduled(T_STATUS));
    assert!(host.calls.iter().any(|c| c == &format!("set_ui_props card {}", p.props())));
    p.apply_preset(&mut host, &json!({})).unwrap();
    assert!(!host.frames_wanted.contains(NAME));
    assert!(!host.is_scheduled(T_STATUS));
    p.set_config(&json!({"streams": {"phone-a": {"name": "Phone"}}})).unwrap();
    p.on_profile_applied(&mut host);
    assert!(host.frames_wanted.contains(NAME));
    assert!(host.is_scheduled(T_STATUS));
    p.shutdown(&mut host);
    assert!(!host.frames_wanted.contains(NAME));
    assert!(!host.is_scheduled(T_STATUS));
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_STATUS.into() });
    assert!(!host.is_scheduled(T_STATUS));
}

#[test]
fn a_status_tick_refreshes_worker_state_and_reschedules_only_while_sharing() {
    let (mut p, mut host, _) = plugin();
    toggle(&mut p, &mut host, true);
    p.shared.states.lock().unwrap().insert("phone-a".into(), State::Sending(640, 480));
    host.cancel_schedule(T_STATUS);
    host.calls.clear();
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_STATUS.into() });
    assert!(host.is_scheduled(T_STATUS));
    assert!(host.calls.iter().any(|c| c == &format!("set_ui_props card {}", p.props())));
    assert_eq!(p.props()["status-kind"], json!("status_ok"));
    p.set_config(&json!({})).unwrap();
    p.on_event(&mut host, &Event::TimerFired { owner: NAME.into(), token: T_STATUS.into() });
    assert!(!host.frames_wanted.contains(NAME));
    assert!(!host.is_scheduled(T_STATUS));
    assert_eq!(p.props()["checked"], json!(false));
}

#[test]
fn the_step_hands_the_pictures_of_a_shared_stream_to_a_sender_and_skips_the_others() {
    let (mut p, mut host, log) = plugin();
    toggle(&mut p, &mut host, true);
    let mut tap = step(&mut p);
    assert!(tap.idle(Some("phone-a"), false), "a shared stream's picture isn't brought into memory on the stream's own thread");
    let frame = picture(2, 2, 5);
    tap.finished(&frame.clone().into(), &Ctx("phone-a".into()));
    tap.finished(&frame.clone().into(), &Ctx("phone-b".into()));
    wait_for("the picture", || !log.sent.lock().unwrap().is_empty());
    assert_eq!(log.opened.lock().unwrap().len(), 1, "only the shared stream has a sender");
    assert_eq!(frame.data[0], 5, "the picture is left as it is");
    assert!(matches!(p.shared.state("phone-a"), State::Sending(2, 2)));
}

#[test]
fn pictures_are_only_packed_and_sent_while_a_reader_is_connected() {
    use telescope_core::frame::PixelFormat;

    let log = Arc::new(Log::default());
    log.no_reader.store(true, Ordering::SeqCst);
    let (tell, states) = std::sync::mpsc::channel();
    let timeout = Duration::from_secs(5);
    let tell = Arc::new(move |state| {
        let _ = tell.send(state);
    });
    let worker = Worker::spawn("Telescope test".to_string(), Arc::new(Mock(log.clone())), tell, Duration::from_secs(60), Duration::from_secs(60), true).unwrap();
    // Packing NV12 would report a format error, so Idle proves packing was skipped.
    let unsupported = Frame::new(2, 2, PixelFormat::Nv12, vec![0; 6]);
    assert!(worker.put(unsupported.clone(), true, Box::new(|| true)));
    assert_eq!(states.recv_timeout(timeout).unwrap(), State::Idle);
    assert!(log.sent.lock().unwrap().is_empty());
    assert_eq!(log.opened.lock().unwrap().len(), 1);
    assert_eq!(log.closed.load(Ordering::SeqCst), 0);

    log.no_reader.store(false, Ordering::SeqCst);
    let frame = Frame::new(2, 2, PixelFormat::Rgba, [10, 20, 30, 0].repeat(4));
    assert!(worker.put(frame.clone(), true, Box::new(|| true)));
    assert_eq!(states.recv_timeout(timeout).unwrap(), State::Solid(2, 2));
    assert_eq!(log.sent.lock().unwrap()[0], [30, 20, 10, 255].repeat(4));

    log.no_reader.store(true, Ordering::SeqCst);
    assert!(worker.put(unsupported.clone(), true, Box::new(|| true)));
    assert_eq!(states.recv_timeout(timeout).unwrap(), State::Idle);
    assert_eq!(log.sent.lock().unwrap().len(), 1);
    assert_eq!(log.closed.load(Ordering::SeqCst), 0);

    log.no_reader.store(false, Ordering::SeqCst);
    assert!(worker.put(frame, true, Box::new(|| true)));
    assert_eq!(states.recv_timeout(timeout).unwrap(), State::Solid(2, 2));
    assert_eq!(log.sent.lock().unwrap().len(), 2);
    assert_eq!(log.opened.lock().unwrap().len(), 1);
    assert!(worker.put(unsupported, true, Box::new(|| true)));
    assert_eq!(states.recv_timeout(timeout).unwrap(), State::Failed(Problem::Format));
}

#[test]
fn switching_a_stream_off_takes_its_sender_down() {
    let (mut p, mut host, log) = plugin();
    toggle(&mut p, &mut host, true);
    let mut tap = step(&mut p);
    tap.finished(&picture(2, 2, 1).into(), &Ctx("phone-a".into()));
    wait_for("the picture", || !log.sent.lock().unwrap().is_empty());
    toggle(&mut p, &mut host, false);
    assert_eq!(log.closed.load(Ordering::SeqCst), 1);
    tap.finished(&picture(2, 2, 1).into(), &Ctx("phone-a".into()));
    assert_eq!(log.opened.lock().unwrap().len(), 1, "a step that was already out there makes no new sender");
}

#[test]
fn a_stream_that_stops_sending_lets_its_sender_go_and_a_new_picture_makes_another() {
    let (mut p, mut host, log) = plugin();
    toggle(&mut p, &mut host, true);
    let mut shared = Shared::new(Some(Arc::new(Mock(log.clone()))));
    Arc::get_mut(&mut shared).unwrap().idle = Duration::from_millis(50);
    p.shared = shared;
    toggle(&mut p, &mut host, true);
    let mut tap = step(&mut p);
    tap.finished(&picture(2, 2, 1).into(), &Ctx("phone-a".into()));
    wait_for("the sender to go", || log.closed.load(Ordering::SeqCst) == 1);
    tap.finished(&picture(2, 2, 2).into(), &Ctx("phone-a".into()));
    wait_for("another sender", || log.opened.lock().unwrap().len() == 2);
}

#[test]
fn the_settings_come_back_and_name_the_streams_again() {
    let (mut p, mut host, _) = plugin();
    toggle(&mut p, &mut host, true);
    let saved = p.get_config();
    let (mut q, _, _) = plugin();
    q.set_config(&saved).unwrap();
    assert_eq!(q.get_config(), saved);
    assert!(q.frame_step().is_some());
    q.set_config(&json!({})).unwrap();
    assert!(q.frame_step().is_none());
}

#[test]
fn the_card_says_what_the_shown_stream_is_doing() {
    let (mut p, mut host, log) = plugin();
    assert_eq!(p.props()["checked"], json!(false));
    toggle(&mut p, &mut host, true);
    assert_eq!(p.props()["checked"], json!(true));
    assert!(p.props()["status-text"].as_str().unwrap().contains("Telescope"), "{}", p.props());
    let mut tap = step(&mut p);
    tap.finished(&picture(4, 2, 1).into(), &Ctx("phone-a".into()));
    wait_for("the picture", || !log.sent.lock().unwrap().is_empty());
    wait_for("the state", || p.props()["status-kind"] == json!("status_ok"));
    assert!(p.props()["status-text"].as_str().unwrap().contains("4 × 2"));
}

#[test]
fn without_a_way_to_share_the_switch_is_off_and_says_so() {
    let mut p = SpoutSendPlugin::new(None);
    let mut host = FakeHost::new();
    p.on_focus_gained(&mut host, &StreamInfo { source_id: "phone-a".into(), url: "u".into(), session: 1 });
    assert_eq!(p.props()["enabled"], json!(false));
    assert_eq!(p.props()["status-kind"], json!("status_warn"));
}

#[test]
fn a_thread_that_ends_after_its_stream_was_switched_off_leaves_no_state_behind() {
    let (mut p, mut host, log) = plugin();
    toggle(&mut p, &mut host, true);
    let mut tap = step(&mut p);
    tap.finished(&picture(2, 2, 1).into(), &Ctx("phone-a".into()));
    wait_for("the picture", || !log.sent.lock().unwrap().is_empty());
    toggle(&mut p, &mut host, false);
    toggle(&mut p, &mut host, true);
    std::thread::sleep(Duration::from_millis(100));
    assert!(p.shared.states.lock().unwrap().is_empty(), "{:?}", p.shared.states.lock().unwrap());
    assert_eq!(p.shared.state("phone-a"), State::Idle);
}

fn cut_out_events(host: &FakeHost) -> Vec<(String, bool)> {
    host.events.iter().filter_map(|e| if let Event::CutOutWantedBy { owner, source_id, on } = e { assert_eq!(owner, NAME); Some((source_id.clone(), *on)) } else { None }).collect()
}

fn toggle_transparent(p: &mut SpoutSendPlugin, host: &mut FakeHost, on: bool) {
    p.on_ui(host, &UiEvent { ui: "card".into(), callback: "transparent-toggled".into(), args: vec![json!(on)] });
}

#[test]
fn a_transparent_stream_asks_for_its_cut_out_and_stops_asking_when_it_goes() {
    let (mut p, mut host, _) = plugin();
    assert_eq!(p.props()["transparent-shown"], json!(false));
    toggle(&mut p, &mut host, true);
    assert_eq!(p.props()["transparent-shown"], json!(true));
    assert!(cut_out_events(&host).is_empty(), "opaque by default");
    toggle_transparent(&mut p, &mut host, true);
    assert_eq!(cut_out_events(&host), [("phone-a".to_string(), true)]);
    assert_eq!(p.props()["transparent"], json!(true));
    // Told again once the steps that cut out are up, and again when a source is shown
    p.on_plugins_ready(&mut host);
    p.on_event(&mut host, &Event::SourceShown { source_id: "phone-a".into() });
    assert_eq!(cut_out_events(&host).len(), 3);
    toggle_transparent(&mut p, &mut host, false);
    assert_eq!(cut_out_events(&host).last(), Some(&("phone-a".to_string(), false)));
    // Switching sharing off while transparent is a change too
    toggle_transparent(&mut p, &mut host, true);
    toggle(&mut p, &mut host, false);
    assert_eq!(cut_out_events(&host).last(), Some(&("phone-a".to_string(), false)));
}

#[test]
fn the_transparent_choice_is_saved_with_the_stream() {
    let (mut p, mut host, _) = plugin();
    toggle(&mut p, &mut host, true);
    toggle_transparent(&mut p, &mut host, true);
    let saved = p.get_config();
    assert_eq!(saved["streams"]["phone-a"]["transparent"], json!(true));
    let (mut q, mut host2, _) = plugin();
    q.set_config(&saved).unwrap();
    assert_eq!(q.get_config(), saved);
    q.on_plugins_ready(&mut host2);
    assert_eq!(cut_out_events(&host2), [("phone-a".to_string(), true)]);
}

#[test]
fn the_cut_out_goes_out_as_alpha_only_for_a_stream_that_asked() {
    use telescope_core::frame::Alpha;
    let (mut p, mut host, log) = plugin();
    toggle(&mut p, &mut host, true);
    let mut tap = step(&mut p);
    let cut = |frame: &mut Frame| assert!(frame.set_alpha(Arc::new(Alpha::new(2, 2, vec![0, 64, 128, 255], false))));
    let mut frame = picture(2, 2, 9);
    cut(&mut frame);
    tap.finished(&frame.clone().into(), &Ctx("phone-a".into()));
    wait_for("the picture", || !log.sent.lock().unwrap().is_empty());
    assert!(log.sent.lock().unwrap()[0].as_chunks::<4>().0.iter().all(|px| px[3] == 255), "solid unless asked");
    toggle_transparent(&mut p, &mut host, true);
    let before = log.sent.lock().unwrap().len();
    cut(&mut frame);
    tap.finished(&frame.clone().into(), &Ctx("phone-a".into()));
    wait_for("the second picture", || log.sent.lock().unwrap().len() > before);
    let sent = log.sent.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent.as_chunks::<4>().0.iter().map(|px| px[3]).collect::<Vec<_>>(), [0, 64, 128, 255]);
    assert_eq!(frame.alpha().map(|a| a.data.clone()), Some(vec![0, 64, 128, 255]), "the frame itself keeps its cut-out for the camera's flatten");
}

#[test]
fn switching_the_plugin_off_stops_asking_for_every_cut_out() {
    let (mut p, mut host, _) = plugin();
    toggle(&mut p, &mut host, true);
    toggle_transparent(&mut p, &mut host, true);
    assert_eq!(cut_out_events(&host), [("phone-a".to_string(), true)]);
    p.shutdown(&mut host);
    assert_eq!(cut_out_events(&host).last(), Some(&("phone-a".to_string(), false)));
    assert!(p.told.is_empty());
}

#[test]
fn a_phone_paired_again_goes_on_being_shared_under_the_same_name() {
    let (mut p, mut host, log) = plugin();
    p.set_config(&json!({"streams": {"phone-a": {"name": "Pixel", "transparent": true}, "phone-b": {"name": "Desk"}}})).unwrap();
    p.on_plugins_ready(&mut host);
    let mut tap = step(&mut p);
    tap.finished(&picture(2, 2, 9).into(), &Ctx("phone-a".into()));
    wait_for("the picture", || !log.sent.lock().unwrap().is_empty());
    host.calls.clear();
    p.on_event(&mut host, &Event::Custom { name: telescope_core::event::SOURCE_MOVED.into(), data: json!({"old": "phone-a", "new": "phone-new"}) });
    assert_eq!(p.get_config(), json!({"streams": {"phone-b": {"name": "Desk"}, "phone-new": {"name": "Pixel", "transparent": true}}}));
    assert_eq!(cut_out_events(&host)[1..], [("phone-new".to_string(), true), ("phone-a".to_string(), false)]);
    assert!(host.calls.iter().any(|c| c == "schedule_save"));
    let before = log.sent.lock().unwrap().len();
    tap.finished(&picture(2, 2, 9).into(), &Ctx("phone-new".into()));
    wait_for("a picture from the new pairing", || log.sent.lock().unwrap().len() > before);
}

fn see_through(p: &mut SpoutSendPlugin, host: &mut FakeHost) {
    toggle(p, host, true);
    p.on_ui(host, &UiEvent { ui: "card".into(), callback: "transparent-toggled".into(), args: vec![json!(true)] });
}

fn look(p: &mut SpoutSendPlugin, host: &mut FakeHost) {
    p.on_event(host, &Event::TimerFired { owner: NAME.into(), token: T_STATUS.into() });
}

fn press_note(p: &mut SpoutSendPlugin, host: &mut FakeHost) {
    p.on_ui(host, &UiEvent { ui: "card".into(), callback: "note-clicked".into(), args: Vec::new() });
}

#[test]
fn see_through_without_background_says_so_and_switches_it_on() {
    let (mut p, mut host, _) = plugin();
    host.plugins.clear();
    toggle(&mut p, &mut host, true);
    assert_eq!(p.props()["cut-note"], json!(""), "nothing to say while the picture is meant to be solid");
    see_through(&mut p, &mut host);
    assert_eq!((&p.props()["cut-short"], &p.props()["cut-action"]), (&json!("Background is off"), &json!("Switch on")));
    press_note(&mut p, &mut host);
    assert!(host.calls.iter().any(|c| c == "switch_on_plugin background"));
    host.share("chroma_key", "keying", Some(json!(true))).unwrap();
    look(&mut p, &mut host);
    assert_eq!(p.props()["cut-note"], json!(""), "Chroma key cuts out without it");
}

#[test]
fn see_through_offers_the_download_background_needs() {
    let (mut p, mut host, _) = plugin();
    host.plugins.push("background".into());
    host.vision = Some(telescope_core::vision::MISSING.into());
    host.pack = telescope_core::vision::VisionPack { available: true, size_mb: 47, ..Default::default() };
    see_through(&mut p, &mut host);
    assert_eq!(p.props()["cut-action"], json!("Download"));
    press_note(&mut p, &mut host);
    assert!(host.calls.iter().any(|c| c == "download_vision"));
    host.vision = Some("ready".into());
    look(&mut p, &mut host);
    assert_eq!(p.props()["cut-note"], json!(""));
}

#[test]
fn a_picture_that_stays_solid_is_told_after_a_few_looks() {
    let (mut p, mut host, _) = plugin();
    host.plugins.push("background".into());
    host.vision = Some("ready".into());
    see_through(&mut p, &mut host);
    p.shared.states.lock().unwrap().insert("phone-a".into(), State::Solid(640, 480));
    look(&mut p, &mut host);
    assert_eq!(p.props()["cut-note"], json!(""), "the first pictures after the switch are solid anyway");
    for _ in 1..SOLID_LOOKS {
        look(&mut p, &mut host);
    }
    assert_eq!((&p.props()["cut-note"], &p.props()["status-kind"]), (&json!("An effect or layout fills the background in"), &json!("status_ok")));
    p.shared.states.lock().unwrap().insert("phone-a".into(), State::Sending(640, 480));
    look(&mut p, &mut host);
    assert_eq!(p.props()["cut-note"], json!(""));
}

#[test]
fn it_says_which_streams_other_programs_can_take_and_once_more_when_every_plugin_is_there() {
    let (mut p, mut host, _log) = plugin();
    let used = |host: &FakeHost| host.events.iter().filter_map(|e| if let Event::PicturesUsed { owner, into, shares } = e { Some((owner == NAME && into.is_empty(), shares.keys().cloned().collect::<Vec<_>>())) } else { None }).collect::<Vec<_>>();
    toggle(&mut p, &mut host, true);
    p.on_plugins_ready(&mut host);
    toggle(&mut p, &mut host, false);
    let on = (true, vec!["phone-a".to_string()]);
    assert_eq!(used(&host), [on.clone(), on, (true, vec![])]);
}

#[test]
fn the_cameras_window_can_switch_any_stream_and_hears_which_are_sent() {
    let (mut p, mut host, _) = plugin();
    assert!(p.stream_sender().is_some());
    assert!(SpoutSendPlugin::new(None).stream_sender().is_none(), "nothing to offer where there is no way to send");
    let send = |p: &mut SpoutSendPlugin, host: &mut FakeHost, id: &str, on: bool| p.on_ui(host, &UiEvent { ui: SENDER.into(), callback: SEND.into(), args: vec![json!(id), json!("Desk"), json!(on)] });
    send(&mut p, &mut host, "phone-e", true);
    toggle(&mut p, &mut host, true);
    assert_eq!(host.sends, ["phone-a", "phone-e"]);
    assert_eq!(p.get_config()["streams"]["phone-e"]["name"], "Desk");
    send(&mut p, &mut host, "phone-e", false);
    assert_eq!(host.sends, ["phone-a"]);
    p.shutdown(&mut host);
    assert!(host.sends.is_empty());
}

fn tick(p: &mut SpoutSendPlugin, host: &mut FakeHost) {
    p.on_event(host, &Event::TimerFired { owner: NAME.into(), token: T_STATUS.into() });
}

fn send(p: &mut SpoutSendPlugin, host: &mut FakeHost, id: &str) {
    let args = vec![json!(id), json!(host.names[id]), json!(true)];
    p.on_ui(host, &UiEvent { ui: SENDER.into(), callback: SEND.into(), args });
}

fn names(p: &SpoutSendPlugin) -> Vec<(String, String)> {
    p.shared.entries.lock().unwrap().values().map(|e| (e.name.clone(), e.key.clone())).collect()
}

#[test]
fn a_camera_switched_on_before_it_streams_is_sent_under_its_own_name() {
    let (mut p, mut host, _) = plugin();
    host.names.insert("phone-a".into(), "Door".into());
    toggle(&mut p, &mut host, true);
    assert_eq!(names(&p), [("Telescope - Door".to_string(), "Telescope - Door".to_string())]);
    // Settings from before this can have no name in them
    p.set_config(&json!({"streams": {"phone-a": {"name": ""}}})).unwrap();
    tick(&mut p, &mut host);
    assert_eq!(names(&p), [("Telescope - Door".to_string(), "Telescope".to_string())]);
}

#[test]
fn a_sender_follows_a_rename_and_the_joined_picture_where_it_is() {
    let (mut p, mut host, log) = plugin();
    log.renames.store(true, Ordering::SeqCst);
    host.names.insert("phone-a".into(), "Door".into());
    toggle(&mut p, &mut host, true);
    let mut tap = step(&mut p);
    let mut next = |p: &mut SpoutSendPlugin, host: &mut FakeHost| {
        tick(p, host);
        let sent = log.sent.lock().unwrap().len();
        tap.finished(&picture(2, 2, 5).into(), &Ctx("phone-a".into()));
        wait_for("the picture", || log.sent.lock().unwrap().len() > sent);
    };
    next(&mut p, &mut host);
    host.names.insert("phone-a".into(), "Gate".into());
    next(&mut p, &mut host);
    host.carrier = Some("phone-a".into());
    next(&mut p, &mut host);
    assert_eq!(p.get_config(), json!({"streams": {"phone-a": {"name": "Gate", "key": "Telescope - Door"}}}), "the camera's own name is kept");
    host.carrier = None;
    next(&mut p, &mut host);
    next(&mut p, &mut host);
    assert_eq!(*log.renamed.lock().unwrap(), ["Telescope - Gate", "Telescope - One picture", "Telescope - Gate"]);
    assert_eq!(*log.opened.lock().unwrap(), [("Telescope - Door".to_string(), 2, 2)], "never opened again");
}

#[test]
fn a_sender_that_is_found_by_its_name_keeps_it_until_the_stream_stops() {
    let (mut p, mut host, log) = plugin();
    Arc::get_mut(&mut p.shared).unwrap().idle = Duration::from_millis(50);
    host.names.insert("phone-a".into(), "Door".into());
    toggle(&mut p, &mut host, true);
    let mut tap = step(&mut p);
    log.hold_open.store(true, Ordering::SeqCst);
    tap.finished(&picture(2, 2, 5).into(), &Ctx("phone-a".into()));
    host.names.insert("phone-a".into(), "Gate".into());
    host.carrier = Some("phone-a".into());
    tick(&mut p, &mut host);
    assert_eq!(names(&p)[0].0, "Telescope - Door");
    log.hold_open.store(false, Ordering::SeqCst);
    wait_for("the sender to go", || log.closed.load(Ordering::SeqCst) == 1 && !p.shared.entries.lock().unwrap()["phone-a"].worker.as_ref().unwrap().alive());
    tick(&mut p, &mut host);
    assert_eq!(names(&p)[0].0, "Telescope - Gate", "the joined picture stays under the camera's name");
}

#[test]
fn two_cameras_of_one_name_keep_their_numbers_after_a_restart() {
    let (mut p, mut host, log) = plugin();
    host.names.extend([("b".to_string(), "Door".to_string()), ("a".to_string(), "Door".to_string())]);
    send(&mut p, &mut host, "b");
    send(&mut p, &mut host, "a");
    let before = names(&p);
    assert_eq!(before.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Telescope - Door (2)", "Telescope - Door"]);
    let mut again = SpoutSendPlugin::new(Some(Arc::new(Mock(log))));
    again.set_config(&p.get_config()).unwrap();
    tick(&mut again, &mut host);
    assert_eq!(names(&again), before);
}
