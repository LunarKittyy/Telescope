//! An added plugin that hides things, is switched on and can't start: what an app reading the virtual cameras gets, from the first picture on.
use crate::first_pictures_hide::{Camera, Clip, Sent, SIZE, STRIPES};
use crate::rig::{Rig, PROBLEMS};
use serde_json::{json, Value};
use slint_interpreter::Value as SValue;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_core::media::{Codec, VideoFeed};
use telescope_core::testing::scratch_dir;
use telescope_media::FfmpegMedia;
use telescope_plugin_host::load::factory_in;
use telescope_plugin_host::package::PluginFolder;
use telescope_plugin_host::switches::Switches;
use telescope_shell::worker::{Opener, StreamWorker};

/// The settings of a computer with one or two cameras and the plugin folder next to them.
fn folder(root: &Path) -> PluginFolder {
    let plugins = root.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    #[cfg(unix)]
    for dir in [root, &plugins] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    PluginFolder::new(plugins, Switches::new(ConfigFile::at(root.join(CONFIG_FILENAME))), [])
}

fn curtain(root: &Path, stage: &str, code: &str, needs: &[&str]) {
    let dir = folder(root).folder.join("curtain");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.json"), json!({"name": "curtain", "title": "Curtain", "version": "1.0", "api": 2, "frame_stage": stage, "needs": needs}).to_string()).unwrap();
    std::fs::write(dir.join("main.lua"), code).unwrap();
    switch(root, true);
}

fn switch(root: &Path, on: bool) {
    let p = folder(root);
    p.set_enabled(&p.find("curtain").unwrap(), on).unwrap();
}

/// A start with these settings and plugins, whose streams run in real workers into cameras that write down what they get.
fn started(name: &str, root: &Path, packets: &Arc<Vec<Vec<u8>>>, cameras: usize) -> (Rig, Arc<Sent>) {
    let problems = PROBLEMS.with(|p| p.clone());
    let at = root.to_path_buf();
    let load = factory_in(move || folder(&at), "en".into(), problems);
    let mut saved: Value = ConfigFile::at(root.join(CONFIG_FILENAME)).load();
    saved["selected_device"] = json!("pixel");
    let r = Rig::seeded(name, saved, |_, _| load(&|needs| (!needs.is_empty()).then(|| "It needs Photos, which is switched off.".to_string())));
    PROBLEMS.with(|p| p.lock().unwrap().clear());
    let sent = Arc::<Sent>::default();
    let (camera, packets) = (sent.clone(), packets.clone());
    *r.w.streams.maker.borrow_mut() = Some(Rc::new(move |mut setup, slot, events| {
        let packets = packets.clone();
        let opener: Opener = Arc::new(move |_| Ok((Codec::H264, Box::new(Clip(packets.clone(), 0, Instant::now(), Arc::new(AtomicBool::new(false)))) as Box<dyn VideoFeed>).into()));
        (setup.opener, setup.canvas, setup.hardware_decode) = (opener, (Some(SIZE.0), Some(SIZE.1)), false);
        Arc::new(StreamWorker::start(setup, Arc::new(FfmpegMedia), Arc::new(Camera(camera.clone())), slot, events).unwrap())
    }));
    r.w.toggle_stream();
    r.until("the stream", |r| r.streaming().len() == 1);
    if cameras == 2 {
        r.w.with_flow(|flow, host| flow.add_stream(host, "oneplus"));
        r.until("the second stream", |r| r.streaming().len() == 2);
    }
    (r, sent)
}

fn pictures(r: &Rig, sent: &Sent, n: usize) -> Vec<&'static str> {
    let from = sent.0.lock().unwrap().len();
    r.until("pictures", |_| sent.0.lock().unwrap().len() >= from + n);
    sent.0.lock().unwrap()[from..].to_vec()
}

fn everything(sent: &Sent) -> Vec<&'static str> {
    sent.0.lock().unwrap().clone()
}

type Break = (&'static str, fn(&Path));

const BROKEN: [Break; 4] = [
    ("its files changed", |root| {
        curtain(root, "privacy", "return {}\n", &[]);
        std::fs::write(folder(root).folder.join("curtain/main.lua"), "return { }\n").unwrap();
    }),
    ("its code throws", |root| curtain(root, "cover", "error('no')\n", &[])),
    ("what it needs is off", |root| curtain(root, "background", "return {}\n", &["photos"])),
    ("its plugin.json broke", |root| {
        curtain(root, "privacy", "return {}\n", &[]);
        std::fs::write(folder(root).folder.join("curtain/plugin.json"), "{").unwrap();
    }),
];

#[test]
fn without_a_plugin_that_hides_no_camera_is_clear_until_somebody_turns_them_on() {
    let Some(packets) = telescope_media::test_h264_stripes(STRIPES, 30, SIZE.0, SIZE.1).map(Arc::new) else { return eprintln!("skipped: no H.264 encoder") };
    for cameras in [1, 2] {
        for (why, breaks) in BROKEN {
            let root = scratch_dir("hider-missing");
            breaks(&root);
            let (r, sent) = started("hider-missing-window", &root, &packets, cameras);
            pictures(&r, &sent, 10 * cameras);
            let seen = everything(&sent);
            assert!(!seen.contains(&"clear"), "{why}, {cameras}: {seen:?}");
            let banner = r.banner("plugins").unwrap_or_else(|| panic!("{why}: nothing says so"));
            assert!(banner["title"].starts_with("Couldn't start ") && banner["text"].contains("cameras are off"), "{why}: {banner:?}");
            assert!(!r.host_says_camera_on(), "{why}");
            assert!(r.w.state.borrow_mut().save_now() && r.w.state.borrow().file.settle());
            assert!(r.w.state.borrow().file.load().get("cameras_off").is_none(), "{why}: nobody turned them off, so without the plugin the next start has them on");
            if cameras == 1 {
                r.w.ui.invoke("banner-action", &[SValue::String("plugins".into()), SValue::Number(0.0)]).unwrap();
                r.pump();
            } else {
                r.w.set_camera_on(true, false);
                r.pump();
                let banner = r.banner("plugins").expect("it still didn't start");
                assert!(!banner["text"].contains("cameras are off"), "{why}: {banner:?}");
            }
            r.until("a clear picture", |_| everything(&sent).last() == Some(&"clear"));
            assert!(r.host_says_camera_on(), "{why}");
        }
    }
}

#[test]
fn a_plugin_that_never_hides_or_is_switched_off_covers_nothing() {
    let Some(packets) = telescope_media::test_h264_stripes(STRIPES, 30, SIZE.0, SIZE.1).map(Arc::new) else { return eprintln!("skipped: no H.264 encoder") };
    for stage in ["effects", "privacy"] {
        let root = scratch_dir("hider-off");
        curtain(&root, stage, "error('no')\n", &[]);
        if stage == "privacy" {
            switch(&root, false);
        }
        let (r, sent) = started("hider-off-window", &root, &packets, 1);
        let seen = pictures(&r, &sent, 5);
        assert!(seen.contains(&"clear") && r.host_says_camera_on(), "{stage}: {seen:?}");
        assert_eq!(r.banner("plugins").is_some(), stage == "effects");
    }
}

#[test]
fn turned_off_by_hand_as_well_they_stay_off_at_the_next_start() {
    let root = scratch_dir("hider-hand");
    curtain(&root, "privacy", "error('no')\n", &[]);
    let at = root.clone();
    let load = factory_in(move || folder(&at), "en".into(), PROBLEMS.with(|p| p.clone()));
    let r = Rig::seeded("hider-hand-window", ConfigFile::at(root.join(CONFIG_FILENAME)).load(), |_, _| load(&|_| None));
    PROBLEMS.with(|p| p.lock().unwrap().clear());
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(r.w.state.borrow_mut().save_now() && r.w.state.borrow().file.settle());
    assert_eq!(r.w.state.borrow().file.load()["cameras_off"], true);
}
