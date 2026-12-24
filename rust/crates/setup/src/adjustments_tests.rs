use super::*;
use telescope_core::effort::MOST;
use telescope_core::frame::Frame;
use telescope_core::media::{Codec, DecodeOptions, Decoder, Scaler};
use telescope_core::monitor::ProcessUse;
use telescope_core::stats::{DropReason, Hub};
use telescope_core::testing::FakeHost;

const SECOND: u64 = 1_000_000_000;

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
    let hub = Hub::new();
    let stats = hub.register("phone", 0);
    stats.set_target_fps(30);
    let began = telescope_core::time::monotonic_ns();
    let mut last = hub.snapshot_at(began, None, None);
    for second in 1..=8 {
        stats.received(30, 250_000);
        stats.decoded(30);
        stats.dropped(DropReason::Paced, shed);
        last = hub.snapshot_at(began + second * SECOND, None, None);
    }
    last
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
    let click = |p: &mut AdjustmentsPlugin, host: &mut FakeHost, b: u64| p.on_ui(host, &UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(0), json!(b)] });
    click(&mut p, &mut host, 0);
    assert!(host.calls.contains(&"hold_effects_full true".to_string()));
    assert_eq!(p.get_config()["power"], true, "that one isn't saved");
    // Turn off is the saved switch, and leaves the lighter-effects-while-late switch alone
    click(&mut p, &mut host, 1);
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
fn dynamic_shows_a_lowered_bitrate_and_frame_rate_the_phones_heat_has_no_override() {
    let phone = |bitrate: f64, dynamic: Option<i64>, heat: Option<i64>| Phone { bitrate_bps: Some(bitrate), peak_bps: 8e6, dynamic_fps: dynamic, heat_fps: heat, h265_helps: false };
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
    let seen = Seen { trimmed: Some(Sent { size: (1920, 1080), fps: 30, picked: (3840, 2160), picked_fps: 30, slow: false }), ..quiet() };
    let all = items(&seen);
    assert_eq!(kinds(&seen), [Kind::StreamSize]);
    assert_eq!(all[0].overrides, [Override::KeepPickedSize, Override::TurnOff]);
    let why = why_of(&all[0].reason);
    assert!(why.contains("1920 × 1080") && why.contains("3840 × 2160"), "{why}");
}

#[test]
fn every_item_has_a_name_a_reason_and_a_tooltip_for_each_button() {
    let seen = Seen {
        effort: EffortSnapshot { heads: true, ..lighter() },
        balance: BalanceSnapshot { on_card: false, ..Default::default() },
        dynamic_in_use: true,
        phone: Phone { bitrate_bps: Some(2e6), peak_bps: 8e6, dynamic_fps: Some(20), heat_fps: None, h265_helps: false },
        decoding_slow: true,
        trimmed: Some(Sent { size: (1920, 1080), fps: 30, picked: (3840, 2160), picked_fps: 30, slow: false }),
        ..Default::default()
    };
    for item in items(&seen) {
        let row = row_json(&item);
        for key in ["name", "why", "tip"] {
            assert!(!row[key].as_str().unwrap().is_empty(), "{:?} {key}", item.kind);
        }
        for (side, at) in [("a", 0), ("b", 1)] {
            let has = item.overrides.get(at).is_some();
            for part in ["icon", "label", "tip"] {
                assert_eq!(!row[format!("{side}-{part}")].as_str().unwrap().is_empty(), has, "{:?} {side}-{part}", item.kind);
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
    let say = |cause: Option<Cause>, effect: Option<&str>| behind_issue(SlowPart::Effects, cause.as_ref(), effect);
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
    let list = costs(&snap.sources[0], &[timing("people", 9.0)], &looks);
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
    let (mut p, _) = plugin();
    let none = p.header_props(None, &[]);
    assert_eq!((none["shown"].as_bool(), none["rows"].as_array().map(Vec::len)), (Some(false), Some(0)));
    p.rows = items(&Seen { effort: lighter(), decoding_slow: true, ..quiet() });
    let two = p.header_props(Some(("Smooth at 30 fps".into(), "ok")), &[]);
    assert_eq!((two["shown"].as_bool(), two["text"].as_str(), two["short-text"].as_str()), (Some(true), Some("Adjusting · 2"), Some("2")));
}

#[test]
fn the_overrides_reach_the_host_through_its_methods_and_an_event() {
    let (mut p, mut host) = plugin();
    p.rows = items(&Seen { effort: lighter(), balance: BalanceSnapshot { on_card: false, ..Default::default() }, dynamic_in_use: true, phone: Phone { bitrate_bps: Some(2e6), peak_bps: 8e6, ..Default::default() }, ..Default::default() });
    let click = |p: &mut AdjustmentsPlugin, host: &mut FakeHost, row: u64, which: u64| {
        p.on_ui(host, &UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(row), json!(which)] });
    };
    click(&mut p, &mut host, 0, 0);
    assert!(host.calls.contains(&"hold_effects_full true".to_string()));
    click(&mut p, &mut host, 1, 0);
    assert!(host.calls.contains(&"keep_steps_on_card true".to_string()));
    click(&mut p, &mut host, 2, 0);
    assert_eq!(host.events, [Event::FixedBitrateRequested { on: true }]);
    // Turn off is the saved switch
    host.calls.clear();
    click(&mut p, &mut host, 0, 1);
    assert_eq!(p.get_config()["effects"], false);
    assert!(host.calls.contains(&"set_effects_step_down false".to_string()) && host.calls.contains(&"schedule_save".to_string()));
}

#[test]
fn keeping_the_picked_size_asks_stream_output_and_turn_off_is_the_saved_switch() {
    let (mut p, mut host) = plugin();
    p.on_event(&mut host, &Event::StreamSizeTrimmed { trimmed: true, width: 1920, height: 1080, picked_width: 3840, picked_height: 2160, fps: 30, picked_fps: 30, slow: false });
    assert_eq!(p.trimmed.map(|s| (s.size, s.picked)), Some(((1920, 1080), (3840, 2160))));
    p.rows = items(&Seen { trimmed: p.trimmed, ..quiet() });
    let click = |p: &mut AdjustmentsPlugin, host: &mut FakeHost, which: u64| {
        p.on_ui(host, &UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(0), json!(which)] });
    };
    click(&mut p, &mut host, 0);
    assert_eq!(host.events, [Event::StreamSizeHeld { on: true }]);
    click(&mut p, &mut host, 1);
    assert_eq!(p.get_config()["stream_size"], false);
    p.on_event(&mut host, &Event::StreamStopped);
    assert_eq!(p.trimmed, None, "a new stream starts untrimmed");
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
    let row = p.rows.iter().position(|r| r.kind == Kind::Format).expect("listed");
    assert_eq!(why_of(&p.rows[row].reason), "The phone's H.265 encoder was too slow");
    p.on_ui(&mut host, &UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(row), json!(0)] });
    assert_eq!(host.events, [Event::H265Again { source_id: "phone".into() }]);
    // Another phone's trouble isn't this one's, and Always H.264 misses nothing
    p.on_event(&mut host, &Event::H265Rests { source_id: "phone".into(), why: String::new() });
    p.on_event(&mut host, &Event::H265Rests { source_id: "tablet".into(), why: "card".into() });
    p.on_stats(&mut host, &stream(0));
    assert!(p.rows.iter().all(|r| r.kind != Kind::Format));
    host.focused = Some("tablet".into());
    host.plugin_configs.insert("setup".into(), json!({"h265": "never"}));
    p.on_stats(&mut host, &stream(0));
    assert!(p.rows.iter().all(|r| r.kind != Kind::Format));
}

#[test]
fn a_lighter_stream_is_told_once_and_the_button_goes_back_to_the_pick() {
    let (mut p, mut host) = plugin();
    let lighter = |height: u32, slow: bool| Event::StreamSizeTrimmed { trimmed: slow, width: height * 16 / 9, height, picked_width: 1920, picked_height: 1080, fps: 30, picked_fps: 60, slow };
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
    p.on_event(&mut host, &lighter(540, true));
    p.on_event(&mut host, &lighter(1080, false));
    p.on_event(&mut host, &lighter(720, true));
    assert!(host.issues.iter().all(|(key, _)| key != LIGHTER), "once a stream");
    p.rows = items(&Seen { trimmed: p.trimmed, ..quiet() });
    assert_eq!(p.rows[0].kind, Kind::Lighter);
    p.on_issue_action(&mut host, LIGHTER, A_PICKED);
    assert_eq!(host.events, [Event::StreamSizeHeld { on: true }]);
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
    assert!(behind_issue(SlowPart::Effects, None, None).tell_dismiss && behind_issue(SlowPart::Decoder { card_off: true, h265: false }, None, None).tell_dismiss);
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
    p.rows = items(&Seen { effort: EffortSnapshot { level: 1, floor: 1, auto: true, heads: true, ..Default::default() }, ..quiet() });
    let click = |p: &mut AdjustmentsPlugin, host: &mut FakeHost, which: u64| {
        p.on_ui(host, &UiEvent { ui: "header".into(), callback: "override-clicked".into(), args: vec![json!(1), json!(which)] });
    };
    host.calls.clear();
    click(&mut p, &mut host, 0);
    assert_eq!(host.calls, ["allow_heads false"]);
    assert_eq!(p.get_config()["heads"], true, "only for this run");
    click(&mut p, &mut host, 1);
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
    assert_eq!(p.phone.bitrate_bps, Some(3e6));
    assert_eq!(p.phone.peak_bps, 8e6);
    assert_eq!(p.phone.dynamic_fps, Some(24));
    p.on_event(&mut host, &Event::PhonePolled { source_id: "other".into(), session: 1, shown: false, state: json!({"bitrate": 1e6}) });
    assert_eq!(p.phone.bitrate_bps, Some(3e6), "a phone that isn't shown is left alone");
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
    for second in 1..=4 {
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
    assert!(host.calls.iter().any(|c| c == "schedule_save") && host.calls.iter().any(|c| c.starts_with("reconnect_stream")), "{:?}", host.calls);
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
    let h265 = DecodingStatus { h265_on_processor: true, ..on_processor() };
    let (_, host) = slow_decoder_on(h265.clone(), json!({"hw_decode": true}));
    let issue = &host.issues.last().unwrap().1;
    assert!(issue.text.contains("H.264") && issue.actions.is_empty(), "{}", issue.text);
    let (_, host) = slow_decoder_on(h265, json!({"hw_decode": false}));
    assert_eq!(host.issues.last().unwrap().1.actions.len(), 1, "the card first");
}

#[test]
fn a_card_another_program_keeps_busy_is_not_offered() {
    let game = Cause::GpuBusy { name: Some("Game".into()) };
    let issue = behind_issue(SlowPart::Decoder { card_off: true, h265: false }, Some(&game), None);
    assert!(issue.actions.is_empty() && issue.text.starts_with("Game is keeping the graphics card busy."), "{}", issue.text);
}
