// Settings on a slow drive: no click waits for them, and nothing of them is lost.
use crate::rig;

use rig::{Listener, Rig};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_core::plugin::Plugin;
use telescope_shell::shell::State;

/// What one write takes here. A click may take half of it, which leaves room for a busy computer.
const SLOW: Duration = Duration::from_millis(700);

fn panel(heard: &rig::Log) -> Vec<Box<dyn Plugin>> {
    let mut panel = Listener::new("panel", heard);
    panel.config = json!({"zoom": 1});
    vec![Box::new(panel)]
}

/// What the file itself says.
fn on_the_drive(file: &ConfigFile) -> Value {
    serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap()
}

type Click = (&'static str, fn(&mut State));

/// Everything that saves from the window's thread.
const CLICKS: [Click; 7] = [
    ("a save asked for at once (Mute, camera off, a card moved)", |s| _ = s.save_now()),
    ("another camera picked", |s| s.switch_device(Some("pixel"), Some("oneplus"))),
    ("a camera's settings kept as its stream stops", |s| s.save_profile(Some("pixel"), &["panel".into()])),
    ("a phone removed", |s| s.forget_device_settings("oneplus")),
    ("a phone back with a new id", |s| s.move_device_settings("pixel", "new")),
    ("H.265 given up for a phone, a plugin switched", |s| _ = s.file.update(|cfg| cfg["plugins"]["on"] = json!(["framing"]))),
    ("the settings read again", |s| _ = s.file.load()),
];

/// How long each click takes with writes this slow, each on a drive of its own at the same time as the others.
fn clicks(name: &str, aside: bool, slow: (Duration, Duration)) -> Vec<(&'static str, Duration)> {
    std::thread::scope(|on| {
        let asked: Vec<_> = (0..CLICKS.len()).map(|i| on.spawn(move || one_click(name, i, aside, slow))).collect();
        asked.into_iter().map(|one| one.join().unwrap()).collect()
    })
}

fn one_click(name: &str, i: usize, aside: bool, (read, write): (Duration, Duration)) -> (&'static str, Duration) {
    let (what, click) = CLICKS[i];
    let file = ConfigFile::at(telescope_core::testing::scratch_dir(&format!("{name}-{i}")).join(CONFIG_FILENAME));
    assert!(file.save(&mut json!({"selected_device": "pixel", "devices": {"pixel": {"plugin_configs": {}}, "oneplus": {"plugin_configs": {}}}})));
    if aside {
        file.save_aside(|| {});
    }
    let mut s = State::new(ConfigFile::at(file.path()));
    s.load_builtins(panel(&Default::default())).unwrap();
    s.apply_saved_config();
    file.settle();
    file.slow_down(read, write);
    let began = Instant::now();
    click(&mut s);
    let took = began.elapsed();
    file.slow_down(Duration::ZERO, Duration::ZERO);
    assert!(file.settle());
    (what, took)
}

#[test]
fn no_click_waits_for_a_slow_drive() {
    let slow = (Duration::ZERO, SLOW);
    let (before, after) = std::thread::scope(|on| {
        let before = on.spawn(|| clicks("slow-waits", false, slow));
        let after = clicks("slow-aside", true, slow);
        (before.join().unwrap(), after)
    });
    for ((what, waited), (_, took)) in before.iter().zip(&after) {
        println!("{what}: {} ms before, {:.1} ms now", waited.as_millis(), took.as_secs_f64() * 1000.0);
        assert!(*took < SLOW / 2, "{what}: {took:?}");
    }
    assert!(before[..6].iter().all(|(_, waited)| *waited >= SLOW), "the drive isn't slow: {before:?}");
}

#[test]
fn a_drive_that_reads_slowly_holds_a_click_up_for_a_moment_at_most() {
    let slow = (SLOW * 2, SLOW);
    for (what, took) in clicks("slow-reads", true, slow) {
        println!("{what}: {:.1} ms", took.as_secs_f64() * 1000.0);
        assert!(took < SLOW, "{what}: {took:?}");
    }
}

#[test]
fn quitting_waits_for_a_slow_write_and_what_was_changed_during_it() {
    let r = Rig::with("slow-quit", |_, heard| panel(heard));
    r.w.state.borrow_mut().selected = Some("pixel".into());
    let file = r.w.state.borrow().file.clone();
    file.settle();
    file.slow_down(Duration::ZERO, SLOW / 2);
    r.configure("panel", json!({"zoom": 2}));
    assert!(r.w.state.borrow_mut().save_now());
    r.configure("panel", json!({"zoom": 3}));
    r.w.schedule_save();
    r.w.shut_down();
    assert_eq!(on_the_drive(&file)["devices"]["pixel"]["plugin_configs"]["panel"]["zoom"], 3);
}

#[test]
fn the_camera_turned_off_is_saved_at_once_and_reaches_a_slow_drive() {
    let r = Rig::with("slow-camera-off", |_, heard| panel(heard));
    let file = r.w.state.borrow().file.clone();
    file.settle();
    file.slow_down(Duration::ZERO, SLOW);
    let began = Instant::now();
    r.w.with_flow(|flow, host| flow.set_camera_on(host, false, false));
    r.w.process();
    assert!(began.elapsed() < SLOW / 2, "{:?}", began.elapsed());
    assert!(file.is_behind(), "nobody waits half a second before it's saved");
    assert_eq!(file.load()["cameras_off"], true);
    assert!(file.settle());
    assert_eq!(on_the_drive(&file)["cameras_off"], true);
}

#[test]
fn a_write_that_fails_shows_the_banner_until_one_works() {
    let r = Rig::with("slow-fails", |_, heard| panel(heard));
    let file = r.w.state.borrow().file.clone();
    file.settle();
    r.pump();
    file.refuse_saves(true);
    assert!(r.w.state.borrow_mut().save_now(), "it's handed over");
    r.until("the banner", |r| r.banner("save_failed").is_some());
    r.skip(1100);
    file.settle();
    r.pump();
    assert!(r.banner("save_failed").is_some(), "a second try that fails leaves it up");
    file.refuse_saves(false);
    r.until("a try that works", |r| {
        r.skip(1000);
        r.banner("save_failed").is_none()
    });
    assert!(file.settle());
}

#[test]
fn a_drive_that_is_only_slow_shows_no_banner() {
    let r = Rig::with("slow-quiet", |_, heard| panel(heard));
    let file = r.w.state.borrow().file.clone();
    file.settle();
    file.slow_down(SLOW, SLOW);
    r.w.state.borrow_mut().save_now();
    while file.is_behind() {
        r.pump();
        assert!(r.banner("save_failed").is_none());
        std::thread::sleep(Duration::from_millis(2));
    }
    r.pump();
    assert!(r.banner("save_failed").is_none());
}
