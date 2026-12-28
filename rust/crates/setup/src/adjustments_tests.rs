use super::*;
use telescope_core::effort::MOST;
use telescope_core::frame::Frame;
use telescope_core::media::{Codec, DecodeOptions, Decoder, Scaler};
use telescope_core::monitor::ProcessUse;
use telescope_core::stats::{DropReason, Hub};
use telescope_core::testing::FakeHost;

const SECOND: u64 = 1_000_000_000;

/// What one camera and its computer show, for the rows they make together.
#[derive(Clone, Debug, Default)]
struct Seen {
    effort: EffortSnapshot,
    balance: BalanceSnapshot,
    busiest_gpu: Option<String>,
    phone: Phone,
    dynamic_in_use: bool,
    decoding_slow: bool,
    trimmed: Option<Sent>,
}

fn computer(seen: &Seen) -> Computer {
    Computer { effort: seen.effort.clone(), balance: seen.balance.clone(), busiest_gpu: seen.busiest_gpu.clone(), decoding_slow: seen.decoding_slow }
}

fn items(seen: &Seen) -> Vec<Item> {
    super::items(&computer(seen), &[("phone".into(), Camera { phone: seen.phone, dynamic_in_use: seen.dynamic_in_use, trimmed: seen.trimmed, h265_rests: None })], true)
}

/// The plugin as it is after readings like these from the one camera.
fn put(p: &mut AdjustmentsPlugin, host: &mut FakeHost, seen: &Seen) {
    p.sync_cameras(host);
    p.computer = computer(seen);
    let camera = p.cameras.get_mut("phone").unwrap();
    (camera.phone, camera.trimmed, camera.measured) = (seen.phone, seen.trimmed, true);
    host.plugin_configs.insert("stream_output".into(), json!({"bitrate_mbps": if seen.dynamic_in_use { -1 } else { 0 }}));
    p.refresh(host);
}

/// A click on a row's button, by the row's place in the list.
fn click(p: &mut AdjustmentsPlugin, host: &mut FakeHost, row: usize, which: u64) {
    let key = p.rows[row].key();
    p.on_ui(host, &UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(key), json!(which)] });
}

/// The same with the effects on the graphics card, as they come.
fn on_card(mut snap: Snapshot) -> Snapshot {
    snap.app.balance.on_card = true;
    snap
}

fn held(source_id: &str, pick: &str, on: bool) -> Event {
    Event::CameraPickHeld { source_id: source_id.into(), pick: pick.into(), on }
}

fn trimmed(source_id: &str, to: (u32, u32, u32), picked: (u32, u32, u32), slow: bool) -> Event {
    Event::CameraSizeTrimmed { source_id: source_id.into(), trimmed: to != picked, width: to.0, height: to.1, fps: to.2, picked_width: picked.0, picked_height: picked.1, picked_fps: picked.2, slow, for_main: false }
}

fn quiet() -> Seen {
    Seen { balance: BalanceSnapshot { on_card: true, ..Default::default() }, ..Default::default() }
}

fn lighter() -> EffortSnapshot {
    EffortSnapshot { level: 2, auto_level: 2, auto: true, ..Default::default() }
}

fn kinds(seen: &Seen) -> Vec<Kind> {
    items(seen).iter().map(|i| i.kind).collect()
}

/// A stream that has run for a while, `shed` of its 30 frames a second thinned out and the steps taking `step_ms`.
fn stream(shed: u64) -> Snapshot {
    seconds_of(&[shed; 12]).pop().unwrap()
}

/// A stream from its first second on, with a reading each second and so many of its 30 frames thinned out in each.
fn seconds_of(shed: &[u64]) -> Vec<Snapshot> {
    let hub = Hub::new();
    let stats = hub.register("phone", 0);
    stats.set_target_fps(30);
    let began = telescope_core::time::monotonic_ns();
    hub.snapshot_at(began, None, None);
    (1..).zip(shed).map(|(second, shed)| {
        stats.received(30, 250_000);
        stats.decoded(30);
        stats.dropped(DropReason::Paced, *shed);
        hub.snapshot_at(began + second * SECOND, None, None)
    }).collect()
}

/// The second of `shed` in which the banner first shows. `sizes`: the seconds in which the picture changes its size.
fn first_banner(shed: &[u64], sizes: &[u64]) -> Option<u64> {
    let (mut p, mut host) = plugin();
    (1..).zip(seconds_of(shed)).find_map(|(second, mut snap)| {
        snap.app.effort = lightest();
        if sizes.contains(&second) {
            p.picture_changed(second * SECOND);
        }
        p.on_stats_at(&mut host, &snap, second * SECOND);
        host.issues.iter().any(|(key, _)| key == BANNER).then_some(second)
    })
}

#[test]
fn a_slow_start_or_change_of_size_isnt_falling_behind_but_what_goes_on_is() {
    let shed = |spells: &[(u64, u64)]| (1..60).map(|s| if spells.iter().any(|&(from, to)| (from..to).contains(&s)) { 10 } else { 0 }).collect::<Vec<u64>>();
    assert_eq!(first_banner(&shed(&[(1, 6)]), &[1]), None, "a slow start");
    // A few frames are still late after it, too few for a banner of their own
    let nearly: Vec<u64> = (1..60).map(|s| if s < 6 { 10 } else { 1 }).collect();
    assert_eq!(first_banner(&nearly, &[1]), None);
    assert_eq!(first_banner(&shed(&[(30, 35)]), &[30]), None, "a change of size");
    assert_eq!(first_banner(&shed(&[(20, 24), (26, 31)]), &[20, 26]), None, "two of them");
    assert!(first_banner(&shed(&[(1, 60)]), &[1]).is_some_and(|s| (10..=12).contains(&s)), "never keeps up");
    assert!(first_banner(&shed(&[(30, 60)]), &[30]).is_some_and(|s| (40..=42).contains(&s)));
    assert!(first_banner(&shed(&[(30, 60)]), &[]).is_some_and(|s| s <= 34), "nothing changed, so it's said as soon as ever");
    let often: Vec<u64> = (30..60).step_by(3).collect();
    assert!(first_banner(&shed(&[(30, 60)]), &often).is_some_and(|s| (49..=52).contains(&s)), "sizes that keep changing don't hide it for good");
}

#[test]
fn the_pictures_size_and_a_stream_that_comes_back_start_the_wait() {
    for event in [Event::FrameSizeChanged { source_id: "phone".into(), width: 1280, height: 720 }, Event::StreamConnected { source_id: "phone".into() }] {
        let (mut p, mut host) = plugin();
        let now = telescope_core::time::monotonic_ns();
        p.on_event(&mut host, &event);
        behind_with(&mut p, &mut host, 6, None, now + SECOND);
        assert!(host.issues.is_empty(), "{event:?}");
        behind_with(&mut p, &mut host, 6, None, now + STARTS_NS + SECOND);
        assert_eq!(host.issues.len(), 1, "{event:?}");
    }
}

struct NoScaler;

impl Scaler for NoScaler {
    fn rgb(&mut self, _frame: &Frame, _w: u32, _h: u32) -> Vec<u8> {
        Vec::new()
    }
}

/// A computer whose graphics card could decode, with the processor doing it.
struct CardMedia(DecodingStatus);

impl Media for CardMedia {
    fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
        Err("no".into())
    }
    fn scaler(&self) -> Box<dyn Scaler> {
        Box::new(NoScaler)
    }
    fn decoding_status(&self) -> DecodingStatus {
        self.0.clone()
    }
}

struct NoMedia;

impl Media for NoMedia {
    fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
        Err("no".into())
    }
    fn scaler(&self) -> Box<dyn Scaler> {
        Box::new(NoScaler)
    }
}

fn plugin() -> (AdjustmentsPlugin, FakeHost) {
    let mut host = FakeHost::new();
    host.focused = Some("phone".into());
    (AdjustmentsPlugin::new(Arc::new(NoMedia)), host)
}

#[test]
fn nothing_adjusted_is_an_empty_list() {
    assert!(items(&quiet()).is_empty());
}

#[test]
fn stepped_down_effects_are_one_item_with_two_overrides() {
    let seen = Seen { effort: lighter(), ..quiet() };
    let list = items(&seen);
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].kind, &list[0].reason), (Kind::Effects, &Reason::FramesLate));
    assert_eq!(list[0].overrides, [Override::KeepFull, Override::TurnOff]);
}

#[test]
fn power_saving_is_the_reason_not_an_item_of_its_own() {
    // Nothing stepped down: the floor alone holds the effects at level 1
    let floor_only = Seen { effort: EffortSnapshot { level: 1, floor: 1, auto: true, ..Default::default() }, ..quiet() };
    let list = items(&floor_only);
    assert_eq!((list.len(), &list[0].reason), (1, &Reason::PowerSaving));
    assert!(list[0].overrides.is_empty(), "the switch for it is on the effects' own card");
    // Stepped down further than the floor: frames running late is why
    let both = Seen { effort: EffortSnapshot { level: 2, auto_level: 2, floor: 1, auto: true, ..Default::default() }, ..quiet() };
    assert_eq!(items(&both)[0].reason, Reason::FramesLate);
    // Full quality kept: only the floor is left
    let held = Seen { effort: EffortSnapshot { level: 1, auto_level: 3, floor: 1, auto: true, held: true, ..Default::default() }, ..quiet() };
    assert_eq!(items(&held)[0].reason, Reason::PowerSaving);
}

#[test]
fn the_computers_power_saving_is_the_reason_with_full_quality_and_its_own_switch_to_undo_it() {
    let saving = |floor: u8, auto_level: u8, held: bool| {
        let level = if held { floor } else { auto_level.max(floor).max(1) };
        Seen { effort: EffortSnapshot { level, auto_level, floor, machine_floor: u8::from(!held), auto: true, held, ..Default::default() }, ..quiet() }
    };
    let list = items(&saving(0, 0, false));
    assert_eq!((list.len(), &list[0].kind, &list[0].reason), (1, &Kind::Effects, &Reason::ComputerSavesPower));
    assert_eq!(list[0].overrides, [Override::KeepFull, Override::TurnOffPower]);
    // Power-saving effects asks for as much itself: that is the reason, and its own card has the switch
    let both = items(&saving(1, 0, false));
    assert_eq!((&both[0].reason, both[0].overrides.len()), (&Reason::PowerSaving, 0));
    // Frames running late have taken it further than either floor
    assert_eq!(items(&saving(0, 2, false))[0].reason, Reason::FramesLate);
    // Full quality kept: the computer's ask is let go, so nothing is adjusted
    assert!(items(&saving(0, 0, true)).is_empty());
}

#[test]
fn the_computers_power_saving_has_a_saved_switch_that_the_list_and_settings_both_move() {
    let (mut p, mut host) = plugin();
    p.on_plugins_ready(&mut host);
    assert!(host.calls.contains(&"set_effects_follow_power true".to_string()), "on as it comes");
    let mut snap = stream(0);
    snap.app.effort = EffortSnapshot { level: 1, floor: 0, machine_floor: 1, auto: true, ..Default::default() };
    p.on_event(&mut host, &Event::StatsUpdated { snapshot: snap });
    assert_eq!((p.rows.len(), &p.rows[0].reason), (1, &Reason::ComputerSavesPower));
    // Full quality for this run: the host is told to hold it
    host.calls.clear();
    click(&mut p, &mut host, 0, 0);
    assert!(host.calls.contains(&"hold_effects_full true".to_string()));
    assert_eq!(p.get_config()["power"], true, "that one isn't saved");
    // Turn off is the saved switch, and leaves the lighter-effects-while-late switch alone
    click(&mut p, &mut host, 0, 1);
    assert_eq!((p.get_config()["power"].clone(), p.get_config()["effects"].clone()), (json!(false), json!(true)));
    assert!(host.calls.contains(&"set_effects_follow_power false".to_string()) && host.calls.contains(&"schedule_save".to_string()));
    // Settings moves it back
    p.on_ui(&mut host, &UiEvent { ui: NAME.into(), callback: "control".into(), args: vec![json!("power"), json!(1)] });
    assert_eq!(p.get_config()["power"], true);
    assert!(host.calls.iter().rev().find(|c| c.starts_with("set_ui_props adjustments")).is_some_and(|c| c.contains("\"value-power\":true")));
}

#[test]
fn switching_the_plugin_off_lets_go_of_following_power() {
    let (mut p, mut host) = plugin();
    p.shutdown(&mut host);
    assert!(host.calls.contains(&"set_effects_follow_power false".to_string()));
}

#[test]
fn the_balancer_only_counts_when_it_moved_frames_and_nothing_pins_them() {
    let moved = Seen { balance: BalanceSnapshot { on_card: false, ..Default::default() }, busiest_gpu: Some("Game".into()), ..quiet() };
    let list = items(&moved);
    assert_eq!((list[0].kind, &list[0].reason), (Kind::Balance, &Reason::CardBusy(Some("Game".into()))));
    assert_eq!(list[0].overrides, [Override::KeepOnCard, Override::TurnOff]);
    let pinned = Seen { balance: BalanceSnapshot { on_card: false, pinned: true, ..Default::default() }, ..quiet() };
    assert!(items(&pinned).is_empty());
}

#[test]
fn auto_that_follows_the_connection_is_listed_once_it_sends_less_and_not_when_only_the_size_shrank() {
    let mut host = FakeHost::new();
    host.running = vec![camera("a", "Desk")];
    host.focused = Some("a".into());
    host.plugin_configs.insert("stream_output".into(), json!({"bitrate_mbps": 0}));
    let mut p = AdjustmentsPlugin::new(Arc::new(NoMedia));
    p.on_stats_at(&mut host, &streams(&[("a", 0)]), 0);
    let mut listed = |state: Value| {
        says(&mut p, &mut host, "a", state);
        p.on_stats_at(&mut host, &streams(&[("a", 0)]), 0);
        p.rows.iter().map(|r| r.kind).collect::<Vec<_>>()
    };
    // Over USB it keeps to its bitrate, which goes with the size
    assert_eq!(listed(json!({"bitrate": 8e6})), []);
    assert_eq!(listed(json!({"bitrate": 2e6})), []);
    assert_eq!(listed(json!({"bitrate": 8e6, "auto_bitrate": 8e6})), []);
    assert_eq!(listed(json!({"bitrate": 3.6e6, "auto_bitrate": 3.6e6})), [], "a smaller size");
    assert_eq!(listed(json!({"bitrate": 1e6, "auto_bitrate": 3.6e6, "dynamic_fps": 15})), [Kind::Bitrate, Kind::FrameRate]);
}

#[test]
fn dynamic_shows_a_lowered_bitrate_and_frame_rate_the_phones_heat_has_no_override() {
    let phone = |bitrate: f64, dynamic: Option<i64>, heat: Option<i64>| Phone { bitrate_bps: Some(bitrate), peak_bps: 8e6, dynamic_fps: dynamic, heat_fps: heat, h265_helps: false, auto_follows: false };
    let steady = Seen { dynamic_in_use: true, phone: phone(7.5e6, None, None), ..quiet() };
    assert!(items(&steady).is_empty(), "a little under the peak isn't lowered");
    let lowered = Seen { dynamic_in_use: true, phone: phone(3e6, Some(24), None), ..quiet() };
    assert_eq!(kinds(&lowered), [Kind::Bitrate, Kind::FrameRate]);
    assert_eq!(items(&lowered)[0].overrides, [Override::FixedBitrate, Override::TurnOff]);
    let hot = Seen { dynamic_in_use: true, phone: phone(3e6, Some(24), Some(15)), ..quiet() };
    assert_eq!(kinds(&hot), [Kind::Bitrate, Kind::Heat], "the cap the phone reports is the lower one");
    assert!(items(&hot)[1].overrides.is_empty());
    let fixed = Seen { dynamic_in_use: false, phone: phone(3e6, Some(24), None), ..quiet() };
    assert!(items(&fixed).is_empty(), "with a fixed bitrate Dynamic isn't what lowers anything");
}

#[test]
fn decoding_on_the_processor_offers_the_video_settings() {
    let seen = Seen { decoding_slow: true, ..quiet() };
    assert_eq!(items(&seen)[0].overrides, [Override::OpenVideoSettings]);
}

#[test]
fn a_trimmed_stream_size_offers_the_pick_back_or_switching_it_off() {
    let seen = Seen { trimmed: Some(Sent { size: (1920, 1080), fps: 30, picked: (3840, 2160), picked_fps: 30, slow: false, for_main: false }), ..quiet() };
    let all = items(&seen);
    assert_eq!(kinds(&seen), [Kind::StreamSize]);
    assert_eq!(all[0].overrides, [Override::KeepPickedSize, Override::TurnOff]);
    let row = row_json(&all[0], None);
    assert_eq!(row["why"], "Frames ran late: 1920 × 1080", "short enough for its row");
    let tip = row["tip"].as_str().unwrap();
    assert!(tip.contains("can't use more than 1920 × 1080, picked 3840 × 2160") && tip.contains(&row_tip_of(Kind::StreamSize)), "the tooltip has all of it: {tip}");
}

#[test]
fn every_item_has_a_name_a_reason_and_a_tooltip_for_each_button() {
    let seen = Seen {
        effort: EffortSnapshot { heads: true, ..lighter() },
        balance: BalanceSnapshot { on_card: false, ..Default::default() },
        dynamic_in_use: true,
        phone: Phone { bitrate_bps: Some(2e6), peak_bps: 8e6, dynamic_fps: Some(20), heat_fps: None, h265_helps: false, auto_follows: false },
        decoding_slow: true,
        trimmed: Some(Sent { size: (1920, 1080), fps: 30, picked: (3840, 2160), picked_fps: 30, slow: false, for_main: false }),
        ..Default::default()
    };
    for item in items(&seen) {
        let row = row_json(&item, None);
        for key in ["name", "why", "tip"] {
            assert!(!row[key].as_str().unwrap().is_empty(), "{:?} {key}", item.kind);
        }
        for (side, at) in [("a", 0), ("b", 1)] {
            let has = item.overrides.get(at).is_some();
            for part in ["icon", "label", "tip"] {
                assert_eq!(row[format!("{side}-{part}")].as_str().is_some_and(|t| !t.is_empty()), has, "{:?} {side}-{part}", item.kind);
            }
        }
    }
}

#[test]
fn the_banner_waits_for_the_effects_to_be_as_light_as_they_go() {
    let shedding = stream(6);
    let source = &shedding.sources[0];
    assert!(source.computer_is_slow());
    assert!(!falling_behind(false, Some(source), &lighter()), "the effects can still step down");
    let lightest = EffortSnapshot { level: MOST, auto_level: MOST, auto: true, ..Default::default() };
    assert!(falling_behind(false, Some(source), &lightest));
    let off = EffortSnapshot { auto: false, ..Default::default() };
    assert!(falling_behind(false, Some(source), &off), "stepping down is off");
    let held = EffortSnapshot { auto: true, held: true, ..Default::default() };
    assert!(falling_behind(false, Some(source), &held), "full quality is kept");
    assert!(!falling_behind(false, None, &lightest), "no stream");
}

#[test]
fn the_banner_stays_off_for_a_stream_that_keeps_up_and_clears_when_frames_do() {
    let lightest = EffortSnapshot { level: MOST, auto_level: MOST, auto: true, ..Default::default() };
    let steady = stream(0);
    assert!(!falling_behind(false, Some(&steady.sources[0]), &lightest));
    assert!(!falling_behind(true, Some(&steady.sources[0]), &lightest), "it clears once frames keep up");
    let under_a_tenth = stream(2);
    assert!(!falling_behind(false, Some(&under_a_tenth.sources[0]), &lightest));
    assert!(falling_behind(true, Some(&under_a_tenth.sources[0]), &lightest), "it stays while some are still shed");
}

#[test]
fn the_banner_names_the_cause_and_what_helps() {
    let say = |cause: Option<Cause>, effect: Option<&str>| behind_issue(SlowPart::Effects, cause.as_ref(), effect, &[]);
    let busy = say(Some(Cause::OtherApp { name: "Renderer".into(), cpu_percent: 80.0 }), None);
    assert_eq!((busy.title.as_str(), busy.kind.as_str()), ("Telescope is falling behind", "warn"));
    assert_eq!(busy.text, "Renderer is using most of the processor. Closing it will help the most.");
    assert!(say(Some(Cause::GpuBusy { name: Some("Game".into()) }), None).text.starts_with("Game is keeping the graphics card busy."));
    assert!(say(Some(Cause::GpuBusy { name: None }), None).text.starts_with("Another program is keeping the graphics card busy."));
    assert!(say(Some(Cause::BatterySaver), None).text.contains("Turning it off"));
    assert!(say(Some(Cause::OnBattery), None).text.contains("Plugging it in"));
    assert!(say(Some(Cause::LowMemory), None).text.contains("low on memory"));
    let own = say(Some(Cause::TelescopeItself), Some("People tracking"));
    assert_eq!(own.text, "Telescope's own effects are using most of the computer. Turning off People tracking will help the most.");
    assert!(say(None, None).text.starts_with("The computer is too slow"));
}

#[test]
fn costs_name_each_running_effect_dearest_first_and_skip_the_nearly_free() {
    let mut snap = stream(0);
    let timing = |name: &str, ms: f32| NamedTiming { name: name.into(), timing: telescope_core::stats::Timing { mean_ms: ms, max_ms: ms, count: 30 } };
    snap.sources[0].plugins = vec![timing("background", 6.0), timing("filters", 0.1), timing("framing", 2.5)];
    let looks = vec![PluginLook { name: "background".into(), title: "Background".into(), ..Default::default() }];
    let list = costs(&[&snap.sources[0]], &[timing("people", 9.0)], &looks);
    let got: Vec<(&str, f32)> = list.iter().map(|c| (c.name.as_str(), c.ms)).collect();
    assert_eq!(got, [("People tracking", 9.0), ("Background", 6.0), ("Framing", 2.5)]);
}

#[test]
fn the_status_says_whether_it_keeps_up_at_what_rate() {
    let steady = stream(0);
    assert_eq!(status_line(&steady.sources[0]), ("Smooth at 30 fps".to_string(), "ok"));
    let behind = stream(6);
    let (text, kind) = status_line(&behind.sources[0]);
    assert_eq!((text.starts_with("Behind at "), kind), (true, "warn"));
}

#[test]
fn the_chip_is_there_only_while_something_is_adjusted_and_counts_them() {
    let (mut p, mut host) = plugin();
    let none = p.header_props();
    assert_eq!((none["shown"].as_bool(), none["rows"].as_array().map(Vec::len)), (Some(false), Some(0)));
    let mut snap = stream(0);
    snap.app.effort = lighter();
    snap.app.balance.on_card = false;
    p.on_stats_at(&mut host, &snap, 0);
    let two = p.header_props();
    assert_eq!((two["shown"].as_bool(), two["text"].as_str(), two["short-text"].as_str(), two["status"].as_str()), (Some(true), Some("Adjusting · 2"), Some("2"), Some("Smooth at 30 fps")));
    assert!(two["rows"].as_array().unwrap().iter().all(|line| line["heading"].is_null()), "one camera has no headings");
}

#[test]
fn the_overrides_reach_the_host_through_its_methods_and_an_event() {
    let (mut p, mut host) = plugin();
    put(&mut p, &mut host, &Seen { effort: lighter(), balance: BalanceSnapshot { on_card: false, ..Default::default() }, dynamic_in_use: true, phone: Phone { bitrate_bps: Some(2e6), peak_bps: 8e6, ..Default::default() }, ..Default::default() });
    click(&mut p, &mut host, 0, 0);
    assert!(host.calls.contains(&"hold_effects_full true".to_string()));
    click(&mut p, &mut host, 1, 0);
    assert!(host.calls.contains(&"keep_steps_on_card true".to_string()));
    click(&mut p, &mut host, 2, 0);
    assert_eq!(host.events, [held("phone", PICK_BITRATE, true)]);
    assert_eq!(p.rows.len(), 2, "its row goes at once");
    // Turn off is the saved switch
    host.calls.clear();
    click(&mut p, &mut host, 0, 1);
    assert_eq!(p.get_config()["effects"], false);
    assert!(host.calls.contains(&"set_effects_step_down false".to_string()) && host.calls.contains(&"schedule_save".to_string()));
}

#[test]
fn keeping_the_picked_size_asks_stream_output_and_turn_off_is_the_saved_switch() {
    let (mut p, mut host) = plugin();
    p.on_event(&mut host, &trimmed("phone", (1920, 1080, 30), (3840, 2160, 30), false));
    p.on_stats_at(&mut host, &on_card(stream(0)), 0);
    assert_eq!(p.rows.iter().map(|row| row.kind).collect::<Vec<_>>(), [Kind::StreamSize]);
    click(&mut p, &mut host, 0, 0);
    click(&mut p, &mut host, 0, 0);
    assert_eq!(host.events, [held("phone", PICK_SIZE, true)], "asked once");
    click(&mut p, &mut host, 0, 1);
    assert_eq!(p.get_config()["stream_size"], false);
    p.on_event(&mut host, &Event::StreamStopped);
    p.on_stats_at(&mut host, &on_card(stream(0)), SECOND);
    assert!(p.rows.is_empty(), "a new stream starts untrimmed");
}

#[test]
fn a_phone_kept_off_h265_is_listed_only_where_it_would_help_and_can_try_again() {
    let (mut p, mut host) = plugin();
    let polled = |helps: bool| Event::PhonePolled { source_id: "phone".into(), session: 1, shown: true, state: json!({"h265_helps": helps}) };
    p.on_event(&mut host, &Event::H265Rests { source_id: "phone".into(), why: "late".into() });
    p.on_event(&mut host, &polled(false));
    p.on_stats(&mut host, &stream(0));
    assert!(p.rows.iter().all(|r| r.kind != Kind::Format), "with plenty of bits nothing is missed");
    p.on_event(&mut host, &polled(true));
    p.on_stats(&mut host, &stream(0));
    let row = p.rows.iter().find(|r| r.kind == Kind::Format).expect("listed");
    assert_eq!(why_of(&row.reason), "The phone's H.265 encoder was too slow");
    let key = row.key();
    p.on_ui(&mut host, &UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(key), json!(0)] });
    assert_eq!(host.events, [Event::H265Again { source_id: "phone".into() }]);
    // Another phone's trouble isn't this one's, and Always H.264 misses nothing
    p.on_event(&mut host, &Event::H265Rests { source_id: "phone".into(), why: String::new() });
    p.on_event(&mut host, &Event::H265Rests { source_id: "tablet".into(), why: "card".into() });
    p.on_stats(&mut host, &stream(0));
    assert!(p.rows.iter().all(|r| r.kind != Kind::Format));
    p.on_event(&mut host, &Event::H265Rests { source_id: "phone".into(), why: "card".into() });
    host.plugin_configs.insert("setup".into(), json!({"h265": "never"}));
    p.on_stats(&mut host, &stream(0));
    assert!(p.rows.iter().all(|r| r.kind != Kind::Format));
}

#[test]
fn auto_on_slow_wifi_lists_its_lower_bitrate_in_both_formats_beside_a_failed_h265() {
    let mut host = FakeHost::new();
    host.running = vec![camera("a", "Desk")];
    host.focused = Some("a".into());
    host.plugin_configs.insert("stream_output".into(), json!({"bitrate_mbps": 0}));
    let mut p = AdjustmentsPlugin::new(Arc::new(NoMedia));
    p.on_stats_at(&mut host, &streams(&[("a", 0)]), 0);
    // Light is "h264" whichever of its formats runs
    let mut listed = |h265: bool| {
        says(&mut p, &mut host, "a", json!({"codec": "h264", "h265": h265, "h265_helps": true, "bitrate": 2e6, "auto_bitrate": 8e6}));
        p.on_event(&mut host, &Event::H265Rests { source_id: "a".into(), why: if h265 { String::new() } else { "late".into() } });
        p.on_stats_at(&mut host, &streams(&[("a", 0)]), 0);
        p.rows.iter().map(|r| r.kind).collect::<Vec<_>>()
    };
    assert_eq!(listed(true), [Kind::Bitrate]);
    assert_eq!(listed(false), [Kind::Bitrate, Kind::Format]);
}

#[test]
fn each_phone_kept_off_h265_tries_again_from_its_own_row() {
    let (mut p, mut host) = three();
    p.on_stats_at(&mut host, &calm(), 0);
    for id in ["b", "c"] {
        p.on_event(&mut host, &Event::H265Rests { source_id: id.into(), why: "late".into() });
        says(&mut p, &mut host, id, json!({"h265_helps": id == "b"}));
    }
    p.on_stats_at(&mut host, &calm(), SECOND);
    let rows: Vec<_> = p.rows.iter().filter(|r| r.kind == Kind::Format).map(|r| r.camera.clone()).collect();
    assert_eq!(rows, [Some("b".to_string())], "not the shown one, and not the one with plenty of bits");
    let key = p.rows.iter().find(|r| r.kind == Kind::Format).unwrap().key();
    host.events.clear();
    p.on_ui(&mut host, &UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(key), json!(0)] });
    assert_eq!(host.events, [Event::H265Again { source_id: "b".into() }]);
}

#[test]
fn a_lighter_stream_is_told_once_and_the_button_goes_back_to_the_pick() {
    let (mut p, mut host) = plugin();
    let lighter = |height: u32, slow: bool| trimmed("phone", (height * 16 / 9, height, if slow { 30 } else { 60 }), (1920, 1080, 60), slow);
    behind_with(&mut p, &mut host, 6, None, telescope_core::time::monotonic_ns());
    assert_eq!(host.issues[0].0, BANNER);
    p.on_event(&mut host, &lighter(720, true));
    assert_eq!(host.issues.len(), 1, "one banner for it, not two");
    behind_with(&mut p, &mut host, 6, None, telescope_core::time::monotonic_ns());
    assert_eq!(host.issues.len(), 1, "the lighter stream gets time to help");
    behind_with(&mut p, &mut host, 6, None, telescope_core::time::monotonic_ns() + SETTLES_NS);
    assert_eq!(host.issues.len(), 2, "still behind after that");
    dismiss(&mut p, &mut host);
    let issue = host.issues.iter().find(|(key, _)| key == LIGHTER).map(|(_, issue)| issue.clone()).expect("said");
    assert_eq!(issue.title, "Smaller picture for now: 1280 × 720 at 30 fps");
    assert!(issue.text.contains("1920 × 1080 at 60 fps"), "{}", issue.text);
    p.on_issue_action(&mut host, LIGHTER, "dismiss");
    assert!(host.issues.iter().all(|(key, _)| key != LIGHTER));
    p.on_issue_action(&mut host, LIGHTER, A_PICKED);
    assert!(host.events.is_empty(), "a button of a banner that is gone does nothing");
    p.on_event(&mut host, &lighter(540, true));
    p.on_event(&mut host, &lighter(1080, false));
    p.on_event(&mut host, &lighter(720, true));
    assert!(host.issues.iter().all(|(key, _)| key != LIGHTER), "once a stream");
    // The next stream says it again
    p.on_event(&mut host, &Event::StreamStopped);
    p.on_event(&mut host, &lighter(720, true));
    p.on_issue_action(&mut host, LIGHTER, A_PICKED);
    assert_eq!(host.events, [held("phone", PICK_SIZE, true)]);
}

#[test]
fn the_switches_are_applied_at_the_start_and_reset_puts_them_back_on() {
    let (mut p, mut host) = plugin();
    p.set_config(&json!({"effects": false, "heads": false, "balance": false, "dynamic": false, "power": false, "stream_size": false})).unwrap();
    p.on_plugins_ready(&mut host);
    for call in ["set_effects_step_down false", "set_effects_follow_power false", "hold_effects_full false", "allow_heads false", "keep_steps_on_card true"] {
        assert!(host.calls.contains(&call.to_string()), "{call}: {:?}", host.calls);
    }
    assert_eq!(host.events, [Event::FixedBitrateRequested { on: true }, Event::StreamSizeHeld { on: true }]);
    p.on_ui(&mut host, &UiEvent { ui: NAME.into(), callback: "reset-clicked".into(), args: vec![] });
    assert_eq!(p.get_config(), json!({"effects": true, "heads": true, "balance": true, "dynamic": true, "power": true, "stream_size": true}));
    assert!(host.calls.contains(&"set_effects_follow_power true".to_string()));
    assert_eq!(host.calls.iter().rev().find(|c| c.starts_with("allow_heads")).map(String::as_str), Some("allow_heads true"));
    assert_eq!(host.events[2..], [Event::FixedBitrateRequested { on: false }, Event::StreamSizeHeld { on: false }]);
    assert!(host.calls.contains(&"keep_steps_on_card false".to_string()));
}

#[test]
fn the_computer_is_only_read_while_the_banner_shows_or_the_list_is_open() {
    let (mut p, mut host) = plugin();
    host.streaming = true;
    let wants = |host: &FakeHost, on: bool| host.calls.iter().filter(|c| **c == format!("want_system adjustments {on}")).count();
    let mut snap = stream(6);
    snap.app.effort = EffortSnapshot { level: MOST, auto_level: MOST, auto: true, ..Default::default() };
    p.on_event(&mut host, &Event::StatsUpdated { snapshot: snap.clone() });
    assert_eq!(wants(&host, true), 1, "asked while the banner shows");
    assert_eq!(host.issues.len(), 1);
    // The reading arrives and the banner says who
    snap.app.system = Some(SystemReading { cpu_percent: Some(95.0), cores: 4, own_cpu_percent: Some(20.0), busiest: vec![ProcessUse { name: "Renderer".into(), percent: 70.0 }], ..Default::default() });
    p.on_event(&mut host, &Event::StatsUpdated { snapshot: snap });
    assert!(host.issues[0].1.text.starts_with("Renderer is using most of the processor."));
    assert_eq!(wants(&host, true), 1, "asked once");
    // Frames keep up again
    let mut calm = stream(0);
    calm.app.effort = EffortSnapshot { level: MOST, auto_level: MOST, auto: true, ..Default::default() };
    p.on_event(&mut host, &Event::StatsUpdated { snapshot: calm });
    assert!(host.issues.is_empty());
    assert_eq!(wants(&host, false), 1, "let go once it clears");
    // The list asks too
    p.on_ui(&mut host, &UiEvent { ui: "header".into(), callback: "opened".into(), args: vec![] });
    assert_eq!(wants(&host, true), 2);
    p.on_ui(&mut host, &UiEvent { ui: "header".into(), callback: "closed".into(), args: vec![] });
    assert_eq!(wants(&host, false), 2);
}

#[test]
fn the_computer_is_never_named_in_what_is_saved_or_copied() {
    let (mut p, mut host) = plugin();
    let mut snap = stream(6);
    snap.app.effort = EffortSnapshot { level: MOST, auto_level: MOST, auto: true, ..Default::default() };
    snap.app.system = Some(SystemReading { busiest: vec![ProcessUse { name: "Secret program".into(), percent: 70.0 }], cpu_percent: Some(95.0), own_cpu_percent: Some(5.0), ..Default::default() });
    p.on_event(&mut host, &Event::StatsUpdated { snapshot: snap });
    assert!(!p.get_config().to_string().contains("Secret"));
    assert!(p.diagnostics().is_empty(), "nothing of the reading goes into Copy diagnostics");
}

#[test]
fn a_stopped_stream_empties_the_list_and_takes_the_banner_down() {
    let (mut p, mut host) = plugin();
    let mut snap = stream(6);
    snap.app.effort = EffortSnapshot { level: MOST, auto_level: MOST, auto: true, ..Default::default() };
    p.on_event(&mut host, &Event::StatsUpdated { snapshot: snap });
    assert!(!host.issues.is_empty() && !p.rows.is_empty());
    p.on_event(&mut host, &Event::StreamStopped);
    assert!(host.issues.is_empty() && p.rows.is_empty());
    assert!(host.calls.contains(&"want_system adjustments false".to_string()));
}

fn lightest() -> EffortSnapshot {
    EffortSnapshot { level: MOST, auto_level: MOST, auto: true, ..Default::default() }
}

fn behind_with(p: &mut AdjustmentsPlugin, host: &mut FakeHost, shed: u64, app: Option<&str>, now: u64) {
    let mut snap = stream(shed);
    snap.app.effort = lightest();
    if let Some(name) = app {
        snap.app.system = Some(SystemReading { cpu_percent: Some(95.0), cores: 4, own_cpu_percent: Some(5.0), busiest: vec![ProcessUse { name: name.into(), percent: 70.0 }], ..Default::default() });
    }
    p.on_stats_at(host, &snap, now);
}

fn dismiss(p: &mut AdjustmentsPlugin, host: &mut FakeHost) {
    telescope_core::host::HostShell::clear_issue(host, Some(BANNER), None);
    p.on_issue_action(host, BANNER, "dismiss");
}

#[test]
fn a_closed_banner_stays_closed_while_the_cause_stays_the_same() {
    let (mut p, mut host) = plugin();
    behind_with(&mut p, &mut host, 6, Some("Renderer"), 0);
    assert_eq!(host.issues.len(), 1);
    dismiss(&mut p, &mut host);
    for second in 1..30 {
        behind_with(&mut p, &mut host, 6, Some("Renderer"), second * SECOND);
        assert!(host.issues.is_empty(), "still closed at {second} s");
    }
    assert!(p.asking, "the computer is still read to tell whether it gets worse");
}

#[test]
fn a_closed_banner_comes_back_for_a_different_cause_or_clearly_worse_frames() {
    let (mut p, mut host) = plugin();
    behind_with(&mut p, &mut host, 6, Some("Renderer"), 0);
    dismiss(&mut p, &mut host);
    behind_with(&mut p, &mut host, 6, Some("Other thing"), SECOND);
    assert_eq!(host.issues.len(), 1, "another program is a new cause");
    dismiss(&mut p, &mut host);
    behind_with(&mut p, &mut host, 6, Some("Other thing"), 2 * SECOND);
    assert!(host.issues.is_empty());
    behind_with(&mut p, &mut host, 20, Some("Other thing"), 3 * SECOND);
    assert_eq!(host.issues.len(), 1, "far more frames shed is clearly worse");
}

#[test]
fn a_closed_banner_is_forgotten_after_a_long_quiet_spell() {
    let (mut p, mut host) = plugin();
    behind_with(&mut p, &mut host, 6, Some("Renderer"), 0);
    dismiss(&mut p, &mut host);
    let mut calm = stream(0);
    calm.app.effort = lightest();
    p.on_stats_at(&mut host, &calm, SECOND);
    behind_with(&mut p, &mut host, 6, Some("Renderer"), 10 * SECOND);
    assert!(host.issues.is_empty(), "a short break is the same episode");
    p.on_stats_at(&mut host, &calm, 11 * SECOND);
    p.on_stats_at(&mut host, &calm, 11 * SECOND + QUIET_NS);
    behind_with(&mut p, &mut host, 6, Some("Renderer"), 12 * SECOND + QUIET_NS);
    assert_eq!(host.issues.len(), 1, "a new episode shows it again");
}

#[test]
fn the_banner_asks_to_hear_about_its_dismissal() {
    assert!(behind_issue(SlowPart::Effects, None, None, &[]).tell_dismiss && behind_issue(SlowPart::Decoder { card_off: true, h265: false }, None, None, &[]).tell_dismiss);
}

#[test]
fn following_faces_is_its_own_item_for_the_same_reason_as_the_lighter_effects() {
    let saving = Seen { effort: EffortSnapshot { level: 1, floor: 1, auto: true, heads: true, ..Default::default() }, ..quiet() };
    let list = items(&saving);
    assert_eq!(kinds(&saving), [Kind::Effects, Kind::Heads]);
    assert_eq!(list[1].reason, Reason::PowerSaving);
    assert_eq!(list[1].overrides, [Override::KeepBodies, Override::TurnOff]);
    let late = Seen { effort: EffortSnapshot { heads: true, ..lighter() }, ..quiet() };
    assert_eq!(items(&late)[1].reason, Reason::FramesLate);
    // Lighter effects with whole bodies followed (Waist, another owner, no face finder) isn't listed
    assert_eq!(kinds(&Seen { effort: lighter(), ..quiet() }), [Kind::Effects]);
}

#[test]
fn following_faces_can_be_kept_off_for_this_run_or_switched_off() {
    let (mut p, mut host) = plugin();
    p.on_plugins_ready(&mut host);
    assert!(host.calls.contains(&"allow_heads true".to_string()));
    put(&mut p, &mut host, &Seen { effort: EffortSnapshot { level: 1, floor: 1, auto: true, heads: true, ..Default::default() }, ..quiet() });
    host.calls.clear();
    click(&mut p, &mut host, 1, 0);
    assert_eq!(host.calls.iter().filter(|c| !c.starts_with("set_ui_props")).collect::<Vec<_>>(), ["allow_heads false"]);
    assert_eq!(p.get_config()["heads"], true, "only for this run");
    click(&mut p, &mut host, 1, 1);
    assert_eq!(p.get_config()["heads"], false);
    assert!(host.calls.contains(&"schedule_save".to_string()));
    // Without the plugin nothing keeps it off
    host.calls.clear();
    p.shutdown(&mut host);
    assert!(host.calls.contains(&"allow_heads true".to_string()));
    // The switch in Settings
    let (mut p, mut host) = plugin();
    p.on_ui(&mut host, &UiEvent { ui: NAME.into(), callback: "control".into(), args: vec![json!("heads"), json!(0)] });
    assert_eq!(p.get_config()["heads"], false);
    assert_eq!(host.calls.iter().rev().find(|c| c.starts_with("allow_heads")).map(String::as_str), Some("allow_heads false"));
}

#[test]
fn a_closed_banner_stays_closed_when_the_cause_isnt_read_yet_on_the_first_tick_back() {
    let (mut p, mut host) = plugin();
    behind_with(&mut p, &mut host, 6, Some("Renderer"), 0);
    dismiss(&mut p, &mut host);
    let mut calm = stream(0);
    calm.app.effort = lightest();
    p.on_stats_at(&mut host, &calm, SECOND);
    behind_with(&mut p, &mut host, 6, None, 2 * SECOND);
    assert!(host.issues.is_empty(), "the computer isn't read on the first tick, which says nothing about the cause");
    behind_with(&mut p, &mut host, 6, Some("Renderer"), 3 * SECOND);
    assert!(host.issues.is_empty());
    behind_with(&mut p, &mut host, 20, None, 4 * SECOND);
    assert_eq!(host.issues.len(), 1, "far more frames shed still brings it back");
}

#[test]
fn polls_during_a_stream_update_the_phones_readings() {
    let (mut p, mut host) = plugin();
    p.on_event(&mut host, &Event::PhonePolled { source_id: "phone".into(), session: 1, shown: true, state: json!({"bitrate": 8e6}) });
    p.on_event(&mut host, &Event::PhonePolled { source_id: "phone".into(), session: 1, shown: true, state: json!({"bitrate": 3e6, "dynamic_fps": 24}) });
    let phone = p.cameras["phone"].phone;
    assert_eq!((phone.bitrate_bps, phone.peak_bps, phone.dynamic_fps), (Some(3e6), 8e6, Some(24)));
    p.on_event(&mut host, &Event::PhonePolled { source_id: "other".into(), session: 1, shown: false, state: json!({"bitrate": 1e6}) });
    assert_eq!(p.cameras["phone"].phone, phone, "another phone's readings aren't this one's");
    assert!(!p.cameras.contains_key("other"), "one that doesn't stream has none");
    // A stream that began again has its own highest bitrate
    p.on_event(&mut host, &Event::PhonePolled { source_id: "phone".into(), session: 2, shown: true, state: json!({"bitrate": 3e6}) });
    assert_eq!(p.cameras["phone"].phone.peak_bps, 3e6);
}

#[test]
fn faces_are_not_listed_once_the_effects_are_back_at_full() {
    let tail = Seen { effort: EffortSnapshot { level: 0, heads: true, ..Default::default() }, ..quiet() };
    assert!(items(&tail).is_empty());
}

/// A phone's stream whose decoder is at work all the time and gets 11 of 30 pictures done.
fn slow_decoder() -> Snapshot {
    let hub = Hub::new();
    let stats = hub.register("phone", 0);
    stats.set_target_fps(30);
    stats.set_link("https://192.168.1.20:8080/v1/video.h264", false);
    let _counting = telescope_core::stats::bind(&stats);
    let began = telescope_core::time::monotonic_ns();
    let mut last = Snapshot::default();
    for second in 1..=12 {
        stats.received(11, 100_000);
        stats.decoded(11);
        telescope_core::stats::note_decoder_busy(990_000_000);
        last = hub.snapshot_at(began + second * SECOND, None, None);
    }
    last
}

/// The banner over a slow decoder on a computer with this decoding status and Setup's settings.
fn slow_decoder_on(status: DecodingStatus, setup: Value) -> (AdjustmentsPlugin, FakeHost) {
    let mut host = FakeHost::new();
    host.focused = Some("phone".into());
    host.plugins.push("setup".into());
    host.plugin_configs.insert("setup".into(), setup);
    let mut p = AdjustmentsPlugin::new(Arc::new(CardMedia(status)));
    p.on_stats_at(&mut host, &slow_decoder(), 0);
    (p, host)
}

/// The same with this camera's video in H.265, which the processor decodes.
fn slow_h265_on(setup: Value) -> FakeHost {
    let (mut p, mut host) = slow_decoder_on(on_processor(), setup);
    let mut snap = slow_decoder();
    snap.sources[0].h265_on_processor = true;
    p.on_stats_at(&mut host, &snap, SECOND);
    host
}

fn on_processor() -> DecodingStatus {
    DecodingStatus { hardware_device: Some("d3d11va".into()), backends: vec!["processor".into()], ..Default::default() }
}

#[test]
fn a_slow_decoder_offers_hardware_acceleration_and_the_button_switches_it_on() {
    let (mut p, mut host) = slow_decoder_on(on_processor(), json!({"max_zoom": 8, "hw_decode": false}));
    let issue = host.issues.last().expect("shown at once, with the effects at full").1.clone();
    assert!(issue.text.contains("Hardware acceleration"), "{}", issue.text);
    let IssueDoes::Plugin { id } = &issue.actions[0].does else { panic!("the plugin's own button") };
    p.on_issue_action(&mut host, BANNER, id);
    assert_eq!(hardware_decode_choice(host.plugin_configs.get("setup")), Some(true));
    assert_eq!(host.plugin_configs["setup"]["max_zoom"], 8, "the other settings stay");
    assert!(host.calls.iter().any(|c| c == "schedule_save") && host.calls.iter().any(|c| c.starts_with("reconnect_source phone")), "{:?}", host.calls);
}

#[test]
fn the_banner_over_a_decoder_that_only_just_cant_keep_up_holds_still_until_there_is_clear_room() {
    let hub = Hub::new();
    let stats = hub.register("phone", 0);
    stats.set_target_fps(30);
    let _counting = telescope_core::stats::bind(&stats);
    let began = telescope_core::time::monotonic_ns();
    let mut host = FakeHost::new();
    host.focused = Some("phone".into());
    let mut p = AdjustmentsPlugin::new(Arc::new(CardMedia(on_processor())));
    let mut second = 0;
    let mut shown_after = |pictures: u64, busy_ms: u64| {
        second += 1;
        stats.received(pictures, 100_000);
        stats.decoded(pictures);
        telescope_core::stats::note_decoder_busy(busy_ms * 1_000_000);
        p.on_stats_at(&mut host, &hub.snapshot_at(began + second * SECOND, None, None), second * SECOND);
        !host.issues.is_empty()
    };
    let tight: Vec<bool> = (0..20).map(|i| shown_after(25 + i % 2, 990)).collect();
    let came = tight.iter().position(|shown| *shown).expect("it shows");
    assert!(tight[came..].iter().all(|shown| *shown), "{tight:?}");
    let better: Vec<bool> = (0..4).map(|_| shown_after(28, 930)).collect();
    assert_eq!(better, [true; 4], "a little better isn't room yet");
    let room: Vec<bool> = (0..3).map(|_| shown_after(30, 600)).collect();
    assert_eq!(room, [true, true, false], "it goes after a few seconds of room");
}

#[test]
fn a_slow_decoder_without_a_card_to_switch_to_suggests_a_smaller_picture() {
    let off = || json!({"hw_decode": false});
    for (status, setup, why) in [
        (DecodingStatus { hardware_device: None, ..on_processor() }, off(), "no card decoder"),
        (DecodingStatus { hardware_failed: true, ..on_processor() }, off(), "the card failed this run"),
        (DecodingStatus { backends: vec!["d3d11va".into()], ..on_processor() }, off(), "the card decodes already"),
        (on_processor(), json!({"hw_decode": true}), "it is on already"),
    ] {
        let (_, host) = slow_decoder_on(status, setup);
        let issue = &host.issues.last().unwrap().1;
        assert_eq!((issue.text.as_str(), issue.actions.len()), ("Try a lower resolution or FPS.", 0), "{why}");
    }
}

#[test]
fn a_processor_too_slow_for_h265_suggests_h264_once_the_card_cant_help() {
    let host = slow_h265_on(json!({"hw_decode": true}));
    let issue = &host.issues.last().unwrap().1;
    assert!(issue.text.contains("H.264") && issue.actions.is_empty(), "{}", issue.text);
    let host = slow_h265_on(json!({"hw_decode": false}));
    assert_eq!(host.issues.last().unwrap().1.actions.len(), 1, "the card first");
}

#[test]
fn a_card_another_program_keeps_busy_is_not_offered() {
    let game = Cause::GpuBusy { name: Some("Game".into()) };
    let issue = behind_issue(SlowPart::Decoder { card_off: true, h265: false }, Some(&game), None, &[]);
    assert!(issue.actions.is_empty() && issue.text.starts_with("Game is keeping the graphics card busy."), "{}", issue.text);
}

// ── Several cameras ─────────────────────────────────────────────────────────

fn camera(id: &str, name: &str) -> RunningCamera {
    RunningCamera { source_id: id.into(), name: name.into(), icon: "phone".into(), system: "android".into(), colour: String::new() }
}

/// Three cameras with Dynamic on, the first one shown.
fn three() -> (AdjustmentsPlugin, FakeHost) {
    let mut host = FakeHost::new();
    host.running = vec![camera("a", "Desk"), camera("b", "Tripod"), camera("c", "Door")];
    host.focused = Some("a".into());
    host.plugin_configs.insert("stream_output".into(), json!({"bitrate_mbps": -1}));
    for id in ["a", "b", "c"] {
        host.device_configs.insert((id.into(), "stream_output".into()), json!({"bitrate_mbps": -1}));
    }
    (AdjustmentsPlugin::new(Arc::new(NoMedia)), host)
}

/// One snapshot with each of these cameras shedding so many of its 30 frames.
fn streams(shed: &[(&str, u64)]) -> Snapshot {
    let mut all = on_card(stream(0));
    all.sources = shed.iter().map(|(id, shed)| SourceSnapshot { source_id: (*id).into(), ..stream(*shed).sources.remove(0) }).collect();
    all
}

fn calm() -> Snapshot {
    streams(&[("a", 0), ("b", 0), ("c", 0)])
}

fn says(p: &mut AdjustmentsPlugin, host: &mut FakeHost, id: &str, state: Value) {
    let shown = host.focused.as_deref() == Some(id);
    p.on_event(host, &Event::PhonePolled { source_id: id.into(), session: 1, shown, state });
}

/// The list as it reads: a heading as "# Name", a row as its name, and one folding away in brackets.
fn listed(p: &AdjustmentsPlugin) -> Vec<String> {
    p.lines.iter().map(|(line, _)| {
        let name = format!("{}{}", if line["heading"] == true { "# " } else { "" }, line["name"].as_str().unwrap());
        if line["here"] == true { name } else { format!("({name})") }
    }).collect()
}

/// Tripod is hot and Door is on a slow link, which only their own phones say.
fn busy() -> (AdjustmentsPlugin, FakeHost) {
    let (mut p, mut host) = three();
    p.on_stats_at(&mut host, &calm(), 0);
    says(&mut p, &mut host, "b", json!({"bitrate": 8e6, "heat_fps": 20}));
    says(&mut p, &mut host, "c", json!({"bitrate": 8e6}));
    says(&mut p, &mut host, "c", json!({"bitrate": 2e6, "dynamic_fps": 24}));
    let mut snap = calm();
    snap.app.effort = lighter();
    p.on_stats_at(&mut host, &snap, SECOND);
    (p, host)
}

#[test]
fn each_cameras_rows_stand_under_its_name_and_the_computers_under_all_cameras() {
    let (mut p, mut host) = busy();
    assert_eq!(listed(&p), ["# Tripod", "Lower frame rate", "# Door", "Lower bitrate", "Lower frame rate", "# All cameras", "Lighter effects"]);
    // An icon in the colour a person gave the camera, at the next reading after they pick one
    let look = |p: &AdjustmentsPlugin| ["icon", "system", "colour"].map(|key| p.lines[0].0[key].as_str().unwrap().to_string());
    assert_eq!(look(&p), ["phone", "android", ""]);
    host.running[1].colour = "rose".into();
    p.on_stats_at(&mut host, &{ let mut snap = calm(); snap.app.effort = lighter(); snap }, 2 * SECOND);
    assert_eq!(look(&p), ["phone", "android", "rose"]);
    let props = p.header_props();
    assert_eq!((props["text"].as_str(), props["status"].as_str()), (Some("Adjusting · 4"), Some("")), "headings aren't counted and each has its own status");
    assert_eq!(p.lines[0].0["why"], "Smooth at 30 fps");
    assert!(props["tip-detail"].as_str().unwrap().contains("Tripod and Door"), "{}", props["tip-detail"]);
    // The shown one comes first
    host.focused = Some("c".into());
    p.on_event(&mut host, &Event::DeviceChanged { source_id: "c".into() });
    assert_eq!(listed(&p)[..4], ["# Door", "Lower bitrate", "Lower frame rate", "# Tripod"], "and what is known of each stays through a switch");
}

#[test]
fn an_undo_reaches_the_camera_of_its_row_and_stays_through_switches_and_stops() {
    let (mut p, mut host) = busy();
    let door = p.rows.iter().position(|row| row.kind == Kind::Bitrate).unwrap();
    click(&mut p, &mut host, door, 0);
    assert_eq!(host.events, [held("c", PICK_BITRATE, true)]);
    assert_eq!(listed(&p), ["# Tripod", "Lower frame rate", "# All cameras", "Lighter effects"]);
    // Desk slows down too, which Door's pick says nothing about
    says(&mut p, &mut host, "a", json!({"bitrate": 8e6}));
    says(&mut p, &mut host, "a", json!({"bitrate": 2e6}));
    p.on_stats_at(&mut host, &calm(), 2 * SECOND);
    assert_eq!(listed(&p)[..2], ["# Desk", "Lower bitrate"]);
    // Door is shown, stops, and comes back
    host.focused = Some("c".into());
    p.on_event(&mut host, &Event::DeviceChanged { source_id: "c".into() });
    let gone = host.running.pop().unwrap();
    p.on_event(&mut host, &Event::StreamsChanged { count: 2 });
    host.running.push(gone);
    p.on_event(&mut host, &Event::StreamsChanged { count: 3 });
    says(&mut p, &mut host, "c", json!({"bitrate": 8e6}));
    says(&mut p, &mut host, "c", json!({"bitrate": 2e6, "dynamic_fps": 24}));
    p.on_stats_at(&mut host, &calm(), 3 * SECOND);
    assert!(p.rows.iter().all(|row| row.camera.as_deref() != Some("c")), "{:?}", p.rows);
    p.shutdown(&mut host);
    assert_eq!(host.events.last(), Some(&held("c", PICK_BITRATE, false)), "nothing stays held without the plugin");
}

#[test]
fn a_camera_that_stops_while_the_list_is_open_folds_away_and_a_late_undo_does_nothing() {
    let (mut p, mut host) = busy();
    p.on_ui(&mut host, &UiEvent { ui: "header".into(), callback: "opened".into(), args: vec![] });
    let door = p.rows.iter().find(|row| row.kind == Kind::Bitrate).unwrap().key();
    host.running.pop();
    let late = UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(door), json!(0)] };
    p.on_ui(&mut host, &late);
    assert!(host.events.is_empty(), "{:?}", host.events);
    assert_eq!(listed(&p), ["# Tripod", "Lower frame rate", "(# Door)", "(Lower bitrate)", "(Lower frame rate)", "# All cameras", "Lighter effects"]);
    p.on_event(&mut host, &Event::StreamsChanged { count: 2 });
    p.on_ui(&mut host, &late);
    assert!(host.events.is_empty());
    // Numbers that come meanwhile leave them be, and what is over goes with one timer
    assert_eq!(host.scheduled, [(FOLDS_MS, FOLDED.to_string())]);
    host.scheduled.clear();
    p.refresh(&mut host);
    assert!(listed(&p).contains(&"(# Door)".to_string()) && host.scheduled.is_empty(), "{:?}", listed(&p));
    let folded = Event::TimerFired { owner: NAME.into(), token: FOLDED.into() };
    p.on_event(&mut host, &folded);
    assert_eq!(listed(&p), ["# Tripod", "Lower frame rate", "# All cameras", "Lighter effects"]);
    // Down to one camera the headings go too
    host.running.retain(|c| c.source_id == "b");
    host.focused = Some("b".into());
    p.on_event(&mut host, &Event::StreamsChanged { count: 1 });
    p.on_event(&mut host, &folded);
    assert_eq!(listed(&p), ["Lighter effects", "Lower frame rate"]);
}

#[test]
fn a_camera_that_drops_out_has_no_rows_until_it_is_back_and_a_new_name_shows() {
    let (mut p, mut host) = busy();
    p.on_event(&mut host, &Event::StreamLost { source_id: "b".into() });
    assert_eq!(listed(&p)[0], "# Door");
    host.running[1].name = "Window".into();
    p.on_event(&mut host, &Event::StreamConnected { source_id: "b".into() });
    assert_eq!(listed(&p)[..2], ["# Window", "Lower frame rate"]);
}

#[test]
fn one_banner_names_every_camera_that_falls_behind() {
    let (mut p, mut host) = three();
    let mut snap = streams(&[("a", 0), ("b", 6), ("c", 6)]);
    snap.app.effort = lightest();
    p.on_stats_at(&mut host, &snap, 0);
    assert_eq!(host.issues.len(), 1);
    assert_eq!(host.issues[0].1.title, "Telescope is falling behind on Tripod and Door");
    dismiss(&mut p, &mut host);
    let mut all = streams(&[("a", 6), ("b", 6), ("c", 6)]);
    all.app.effort = lightest();
    p.on_stats_at(&mut host, &all, SECOND);
    assert!(host.issues.is_empty(), "one more camera isn't a new cause");
}

#[test]
fn cameras_made_lighter_share_one_banner_and_its_button_is_about_all_of_them() {
    let (mut p, mut host) = three();
    p.on_stats_at(&mut host, &calm(), 0);
    p.on_event(&mut host, &trimmed("b", (1280, 720, 30), (1920, 1080, 30), true));
    assert_eq!(host.issues[0].1.title, "Smaller picture from Tripod for now: 1280 × 720 at 30 fps");
    p.on_event(&mut host, &trimmed("c", (1920, 1080, 30), (1920, 1080, 60), true));
    assert_eq!((host.issues.len(), host.issues[0].1.title.as_str()), (1, "Lighter streams for now: Tripod and Door"));
    // Tripod is back at its pick
    p.on_event(&mut host, &trimmed("b", (1920, 1080, 30), (1920, 1080, 30), false));
    assert_eq!(host.issues[0].1.title, "Lower frame rate from Door for now: 1920 × 1080 at 30 fps");
    p.on_issue_action(&mut host, LIGHTER, A_PICKED);
    assert_eq!(host.events, [held("c", PICK_SIZE, true)]);
    assert!(host.issues.is_empty());
}

#[test]
fn a_camera_that_is_lighter_for_the_main_one_has_its_own_row_and_no_banner() {
    let (mut p, mut host) = three();
    p.on_stats_at(&mut host, &calm(), 0);
    let mut sent = trimmed("c", (640, 360, 15), (1920, 1080, 30), true);
    if let Event::CameraSizeTrimmed { for_main, .. } = &mut sent { *for_main = true }
    p.on_event(&mut host, &sent);
    p.on_stats_at(&mut host, &calm(), SECOND);
    assert_eq!(listed(&p), ["# Door", "Lighter stream"]);
    assert_eq!(p.lines[1].0["why"], "640 × 360 at 15 fps, for the main camera");
    assert!(host.issues.is_empty(), "the main camera is as it was");
    click(&mut p, &mut host, 0, 0);
    assert_eq!(host.events, [held("c", PICK_SIZE, true)]);
}

#[test]
fn hardware_acceleration_reconnects_the_cameras_that_need_it() {
    let (_, mut host) = three();
    host.plugins.push("setup".into());
    host.plugin_configs.insert("setup".into(), json!({"hw_decode": false}));
    let mut p = AdjustmentsPlugin::new(Arc::new(CardMedia(on_processor())));
    let mut snap = calm();
    snap.sources[1] = SourceSnapshot { source_id: "b".into(), ..slow_decoder().sources.remove(0) };
    p.on_stats_at(&mut host, &snap, 0);
    assert!(host.issues[0].1.title.ends_with(" on Tripod"), "{}", host.issues[0].1.title);
    p.on_issue_action(&mut host, BANNER, A_CARD);
    assert_eq!(host.calls.iter().filter(|c| c.starts_with("reconnect")).collect::<Vec<_>>(), ["reconnect_source b"]);
}

#[test]
fn h264_is_suggested_only_when_every_slow_camera_sends_h265() {
    let behind = |cameras: &[(&str, bool, bool)]| {
        let (mut p, mut host) = three();
        let mut snap = calm();
        for &(id, slow, h265) in cameras {
            let source = snap.sources.iter_mut().find(|s| s.source_id == id).unwrap();
            *source = SourceSnapshot { source_id: id.into(), h265_on_processor: h265, ..if slow { slow_decoder().sources.remove(0) } else { source.clone() } };
        }
        p.on_stats_at(&mut host, &snap, 0);
        let issue = host.issues.remove(0).1;
        (issue.title, issue.text.contains("H.264"))
    };
    let title = |names: &str| format!("Telescope is falling behind on {names}");
    assert_eq!(behind(&[("b", true, false), ("c", false, true)]), (title("Tripod"), false), "Door's H.265 is no trouble");
    assert_eq!(behind(&[("b", true, false), ("c", true, true)]), (title("Tripod and Door"), false), "Tripod sends H.264 already");
    assert_eq!(behind(&[("b", true, true), ("c", true, true)]), (title("Tripod and Door"), true));
}

#[test]
fn phones_nobody_asks_are_asked_only_while_the_window_shows() {
    let (mut p, mut host) = three();
    let asked = |host: &mut FakeHost| std::mem::take(&mut host.calls).iter().filter(|c| c.starts_with("request_phone_state")).count();
    p.on_stats_at(&mut host, &calm(), 0);
    assert_eq!(asked(&mut host), 0, "they were just heard");
    let now = monotonic_ns() + ASK_AFTER_NS;
    p.on_event(&mut host, &Event::WindowShown { shown: false });
    p.on_stats_at(&mut host, &calm(), now);
    assert_eq!(asked(&mut host), 0, "nobody looks");
    p.on_event(&mut host, &Event::WindowShown { shown: true });
    p.on_stats_at(&mut host, &calm(), now);
    assert_eq!(asked(&mut host), 3);
    p.on_stats_at(&mut host, &calm(), now + SECOND);
    assert_eq!(asked(&mut host), 0, "once, until the next time");
}

#[test]
fn switching_a_thing_off_for_good_says_it_counts_for_every_camera() {
    let (p, _) = busy();
    let row = &p.lines.iter().find(|(line, _)| line["name"] == "Lower bitrate").unwrap().0;
    assert_eq!(row["a-says"], "Use a fixed bitrate, Door");
    assert!(row["b-tip"].as_str().unwrap().ends_with("This counts for every camera."));
}
