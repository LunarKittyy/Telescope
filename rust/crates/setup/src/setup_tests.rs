//! Tests for the Setup plugin.

use super::*;
use std::sync::Mutex;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::link::{PairingOffer, PhoneSession, RoutePrefs, Unreachable, UsbDevice};
use telescope_core::media::{Codec, DecodeOptions, Decoder, DecodingStatus, Scaler};
use telescope_core::output::{SetupStatus, Slot, VideoOutput};
use telescope_core::source::PairedPhone;
use telescope_core::testing::FakeHost;

#[derive(Default)]
struct FakeOutputs {
    status: Mutex<SetupStatus>,
    ready: Mutex<Vec<u32>>,
    actions: Mutex<Vec<SetupAction>>,
    /// What set_up answers (ok with "done" when None).
    answer: Mutex<Option<SetupResult>>,
    /// set_up panics, like a driver install that throws.
    panics: bool,
    /// Said as progress before answering.
    progress: Option<String>,
}

impl Outputs for FakeOutputs {
    fn slots(&self) -> Vec<Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _w: u32, _h: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no".into())
    }
    fn slot_ready(&self, slot: u32) -> bool {
        slot == 0 || self.ready.lock().unwrap().contains(&slot)
    }
    fn setup_status(&self) -> SetupStatus {
        self.status.lock().unwrap().clone()
    }
    fn set_up(&self, action: SetupAction, progress: &dyn Fn(&str)) -> SetupResult {
        self.actions.lock().unwrap().push(action);
        if self.panics {
            panic!("read-only folder");
        }
        if let Some(say) = &self.progress {
            progress(say);
        }
        self.answer.lock().unwrap().clone().unwrap_or(SetupResult { ok: true, message: "done".into(), command: None })
    }
}

#[derive(Default)]
struct FakeLink {
    adb: Mutex<bool>,
    cable: Mutex<Option<CableAccess>>,
    apk: Mutex<Option<String>>,
    serials: Mutex<Vec<String>>,
    installs: Mutex<Vec<(String, String)>>,
    install_answer: Mutex<Option<String>>,
    adb_answers: Mutex<Vec<Result<String, String>>>,
}

impl Link for FakeLink {
    fn new_identity(&self) -> (String, String) {
        (String::new(), String::new())
    }
    fn resolve(&self, _phone: &PairedPhone, _prefs: RoutePrefs) -> Result<Box<dyn PhoneSession>, Unreachable> {
        Err(Unreachable::NoAnswer)
    }
    fn pair(&self, _id: &str, _name: &str) -> Result<Arc<dyn PairingOffer>, String> {
        Err("no".into())
    }
    fn adb_available(&self) -> bool {
        *self.adb.lock().unwrap()
    }
    fn cable_access(&self) -> Option<CableAccess> {
        *self.cable.lock().unwrap()
    }
    fn usb_devices(&self) -> Vec<UsbDevice> {
        self.serials.lock().unwrap().iter().map(|s| UsbDevice { serial: s.clone(), state: "device".into(), model: String::new() }).collect()
    }
    fn bundled_apk(&self) -> Option<String> {
        self.apk.lock().unwrap().clone()
    }
    fn install_app(&self, serial: &str, apk: &str) -> Result<(), String> {
        self.installs.lock().unwrap().push((serial.into(), apk.into()));
        match self.install_answer.lock().unwrap().clone() {
            Some(why) => Err(why),
            None => Ok(()),
        }
    }
    fn get_adb(&self, _own: Option<&str>, _progress: &dyn Fn(&str)) -> Result<String, String> {
        self.adb_answers.lock().unwrap().remove(0)
    }
}

struct NoScaler;

impl Scaler for NoScaler {
    fn rgb(&mut self, _frame: &Frame, _w: u32, _h: u32) -> Vec<u8> {
        Vec::new()
    }
}

#[derive(Default)]
struct FakeMedia {
    status: Mutex<DecodingStatus>,
    looked: Mutex<u32>,
}

impl Media for FakeMedia {
    fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
        Err("no".into())
    }
    fn scaler(&self) -> Box<dyn Scaler> {
        Box::new(NoScaler)
    }
    fn decoding_status(&self) -> DecodingStatus {
        *self.looked.lock().unwrap() += 1;
        self.status.lock().unwrap().clone()
    }
}

struct Rig {
    plugin: SetupPlugin,
    host: FakeHost,
    outputs: Arc<FakeOutputs>,
    link: Arc<FakeLink>,
    media: Arc<FakeMedia>,
}

impl Rig {
    fn with(linux: bool, outputs: FakeOutputs) -> Rig {
        let (outputs, link, media) = (Arc::new(outputs), Arc::new(FakeLink::default()), Arc::new(FakeMedia::default()));
        let langs = vec![Language { code: "en".into(), name: "English".into(), draft: false },
                         Language { code: "sv".into(), name: "Svenska".into(), draft: false }];
        // Jobs run where they're started, as _ImmediateThread did
        let plugin = SetupPlugin::new(outputs.clone(), link.clone(), media.clone(), "3.0.0", langs)
            .with_runner(Arc::new(|job| job())).for_platform(linux);
        let mut host = FakeHost::new();
        host.report = "Telescope test report".into();
        let mut r = Rig { plugin, host, outputs, link, media };
        r.plugin.setup(&mut r.host);
        r
    }

    fn linux() -> Rig {
        Rig::with(true, FakeOutputs::default())
    }

    fn windows() -> Rig {
        Rig::with(false, FakeOutputs::default())
    }

    /// The posts the jobs made reach the plugin, as the host thread would hand them over.
    fn deliver(&mut self) {
        loop {
            let posts: Vec<(String, Value)> = std::mem::take(&mut *self.host.posted.lock().unwrap());
            if posts.is_empty() {
                return;
            }
            for (token, data) in posts {
                self.plugin.on_event(&mut self.host, &Event::Posted { owner: NAME.into(), token, data });
            }
        }
    }

    fn ui(&mut self, section: &str, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: section.into(), callback: callback.into(), args });
        self.deliver();
    }

    fn events(&self) -> Vec<Event> {
        self.host.events.clone()
    }

    fn saves(&self) -> usize {
        self.host.calls.iter().filter(|c| *c == "schedule_save").count()
    }

    /// The last request id the host handed out, which its RequestDone answers.
    fn done(&mut self, request: RequestId, ok: bool, message: &str, command: &str) {
        let data = if command.is_empty() { json!({}) } else { json!({"command": command}) };
        self.plugin.on_event(&mut self.host, &Event::RequestDone { request, ok, message: message.into(), data });
    }

    fn pick_custom(&mut self, w: u32, h: u32) {
        self.plugin.panel.canvas_current = canvas::PRESETS.len() - 1;
        self.plugin.panel.custom_w = w;
        self.plugin.panel.custom_h = h;
    }
}

fn status(ready: bool, loaded: bool, persisted: bool) -> SetupStatus {
    SetupStatus { ready, loaded, persisted, ..SetupStatus::default() }
}

#[test]
fn dialog_preset_visibility_and_apply_callback() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({"canvas_preset": "Custom...", "custom_canvas_w": 1000, "custom_canvas_h": 700})).unwrap();
    r.plugin.sync_panel();
    assert_eq!(r.plugin.video_props()["custom-shown"], json!(true));
    r.ui("video", "apply-clicked", vec![]);
    assert!(r.host.calls.contains(&"restart_vcam_canvas 1000x700".to_string()));
    assert_eq!(r.plugin.video_props()["apply-enabled"], json!(false));
    assert_eq!(r.plugin.video_props()["canvas-status-shown"], json!(true));
    r.ui("video", "canvas-picked", vec![json!(1)]);
    assert_eq!(r.plugin.video_props()["custom-shown"], json!(false));
}

#[test]
fn v4l_status_states() {
    for (ready, loaded, taken, obs_node, text, kind) in [(true, true, false, true, "Ready:", "status_ok"), (true, true, false, false, "Ready", "status_ok"),
                                                         (false, true, true, true, "another config", "status_warn"), (false, true, false, true, "Not loaded", "status_dim"),
                                                         (false, false, false, false, "Not loaded", "status_dim")] {
        let mut r = Rig::linux();
        *r.outputs.status.lock().unwrap() = SetupStatus { taken, obs_node, ..status(ready, loaded, false) };
        r.ui("virtual-camera", "check-clicked", vec![]);
        assert!(r.plugin.panel.v4l.text.contains(text), "{}", r.plugin.panel.v4l.text);
        assert_eq!(r.plugin.panel.v4l.kind, kind);
    }
}

#[test]
fn v4l_async_load_unload_and_results() {
    let mut r = Rig::linux();
    *r.outputs.answer.lock().unwrap() = Some(SetupResult { ok: true, message: "loaded".into(), command: None });
    r.ui("virtual-camera", "load-clicked", vec![]);
    assert_eq!(r.plugin.panel.v4l, Line::new("Loaded - loaded", "status_ok"));
    *r.outputs.answer.lock().unwrap() = Some(SetupResult { ok: false, message: "busy".into(), command: None });
    r.ui("virtual-camera", "unload-clicked", vec![]);
    assert_eq!(r.plugin.panel.v4l, Line::new("Failed - busy", "status_err"));
    assert_eq!(*r.outputs.actions.lock().unwrap(), vec![SetupAction::Load { persist: false, extras: false }, SetupAction::Unload]);
}

#[test]
fn refresh_persist_status() {
    for persisted in [true, false] {
        let mut r = Rig::linux();
        *r.outputs.status.lock().unwrap() = status(true, true, persisted);
        r.plugin.v4l_check(&mut r.host);
        r.deliver();
        assert_eq!(r.plugin.panel.persist_checked, persisted);
    }
}

#[test]
fn persist_toggle_runs_correct_action_and_displays_success() {
    let mut r = Rig::linux();
    *r.outputs.answer.lock().unwrap() = Some(SetupResult { ok: true, message: "enabled".into(), command: None });
    r.ui("virtual-camera", "persist-toggled", vec![json!(true)]);
    assert!(r.plugin.panel.persist_enabled);
    assert_eq!(r.plugin.panel.persist, Some(Line::new("enabled", "status_ok")));
    r.ui("virtual-camera", "persist-toggled", vec![json!(false)]);
    assert_eq!(*r.outputs.actions.lock().unwrap(), vec![SetupAction::Persist { on: true }, SetupAction::Persist { on: false }]);
}

#[test]
fn failed_persist_action_reverts_checkbox() {
    let mut r = Rig::linux();
    r.plugin.panel.persist_checked = true;
    r.plugin.on_persist_result(false, "denied", "");
    assert!(!r.plugin.panel.persist_checked);
    assert_eq!(r.plugin.panel.persist, Some(Line::new("denied", "status_err")));
}

#[test]
fn windows_setup_status() {
    for (uc, adb, uc_text, button, adb_text) in [
        ("Telescope", true, "Ready", "Reinstall", "Ready"),
        ("", false, "Not installed", "Install driver", "Not found. Pairing and installing over USB need adb; Wi-Fi doesn't."),
    ] {
        let mut r = Rig::windows();
        r.plugin.on_win_checks(uc, adb, false, false, "", true); // the DLLs are there
        assert_eq!(r.plugin.panel.uc.text, uc_text);
        assert_eq!(r.plugin.panel.uc_button, button);
        assert_eq!(r.plugin.panel.adb.text, adb_text);
        assert_ne!(r.plugin.panel.adb.kind, "status_err", "adb is optional, so a missing one isn't an error");
    }
}

#[test]
fn windows_status_offers_download_when_dll_missing() {
    let mut r = Rig::windows();
    r.plugin.on_win_checks("", true, false, false, "", false);
    assert_eq!(r.plugin.panel.uc_button, "Install driver");
    assert!(r.plugin.panel.uc.text.contains("downloads"));
}

#[test]
fn windows_background_check_emits_current_status() {
    // Windows 10 with UnityCapture registered as Telescope, and no adb
    let mut r = Rig::with(false, FakeOutputs { status: Mutex::new(SetupStatus { ready: true, loaded: true, registered_name: "Telescope".into(),
                                                                                ..SetupStatus::default() }), ..FakeOutputs::default() });
    r.plugin.check_win_setup(&mut r.host);
    r.deliver();
    assert_eq!(r.plugin.panel.uc.text, "Ready");
    assert!(r.plugin.panel.adb.text.contains("Not found"));
}

#[test]
fn a_camera_that_isnt_telescopes_is_not_shown_as_ready() {
    // Something is registered and loaded, but not as Telescope's own UnityCapture: no name to show
    let mut r = Rig::with(false, FakeOutputs { status: Mutex::new(SetupStatus { ready: true, loaded: true, ..SetupStatus::default() }),
                                               ..FakeOutputs::default() });
    r.plugin.check_win_setup(&mut r.host);
    r.deliver();
    assert!(r.plugin.panel.uc.text.starts_with("Not installed"), "{}", r.plugin.panel.uc.text);
    assert_eq!(r.plugin.panel.uc_button, "Install driver");
}

#[test]
fn without_adb_advanced_offers_to_get_it() {
    let mut r = Rig::windows();
    r.plugin.on_win_checks("Telescope", true, false, false, "", true);
    assert!(!r.plugin.panel.adb_row);
    r.plugin.on_win_checks("Telescope", false, false, false, "", true);
    assert!(r.plugin.panel.adb_row);
    r.link.adb_answers.lock().unwrap().extend([Err("Couldn't download adb: <urlopen error x>".into()), Ok("37.0.1".into())]);
    r.ui("virtual-camera", "adb-clicked", vec![]);
    assert_eq!(r.plugin.panel.adb.text, "Couldn't download adb: <urlopen error x>");
    assert!(r.plugin.panel.adb_button == "Try again" && r.plugin.panel.adb_enabled);
    r.ui("virtual-camera", "adb-clicked", vec![]);
    assert_eq!(r.plugin.panel.adb.text, "Ready (adb 37.0.1, from Google)");
    assert!(!r.plugin.panel.adb_row);
}

#[test]
fn an_old_registration_offers_the_rename() {
    let mut r = Rig::windows();
    r.plugin.on_win_checks("Unity Video Capture", true, false, false, "", true);
    assert_eq!(r.plugin.panel.uc_button, "Rename");
    assert!(r.plugin.panel.uc.text.contains("Unity Video Capture"));
}

#[test]
fn a_registration_in_the_app_folder_asks_for_a_reinstall_and_says_why() {
    let mut r = Rig::windows();
    r.plugin.on_win_checks("Telescope", true, true, false, "", true);
    assert_eq!(r.plugin.panel.uc_button, "Reinstall");
    assert!(r.plugin.panel.uc.text.contains("security"));
    assert!(r.plugin.panel.uc_tip.contains("Program Files"));
    r.plugin.on_uc_done(true, "Installed");
    assert!(r.plugin.panel.uc.text == "Ready" && r.plugin.panel.uc_tip.is_empty());
}

#[test]
fn cameras_browsers_mix_up_ask_for_a_reinstall() {
    let mut r = Rig::windows();
    r.plugin.on_win_checks("Telescope", true, false, true, "", true);
    assert!(r.plugin.panel.uc.text.contains("tell the cameras apart") && r.plugin.panel.uc_button == "Reinstall" && r.plugin.panel.uc_primary);
    r.plugin.on_win_checks("Telescope", true, false, true, "ready", true);
    assert_eq!(r.plugin.panel.uc.text, "Ready", "the Windows 11 camera has no such trouble");
}

#[test]
fn install_driver_shows_progress_then_ready() {
    let mut r = Rig::with(false, FakeOutputs { progress: Some("Installing…".into()), ..FakeOutputs::default() });
    r.plugin.install_uc(&mut r.host);
    let (token, data) = {
        let mut posts = r.host.posted.lock().unwrap();
        posts.remove(0)
    };
    assert_eq!(token, "uc-msg");
    r.plugin.on_event(&mut r.host, &Event::Posted { owner: NAME.into(), token, data });
    assert_eq!(r.plugin.panel.uc.text, "Installing…", "on screen while it runs");
    r.deliver();
    assert_eq!(r.plugin.panel.uc.text, "Ready");
    assert_eq!(r.plugin.panel.uc_button, "Reinstall");
}

#[test]
fn reinstalling_the_driver_keeps_the_extra_cameras() {
    for (ready, devices) in [(vec![], 1), (vec![1, 2, 3], 4)] {
        let mut r = Rig::with(false, FakeOutputs { ready: Mutex::new(ready), ..FakeOutputs::default() });
        r.plugin.install_uc(&mut r.host);
        assert_eq!(*r.outputs.actions.lock().unwrap(), vec![SetupAction::Install { devices, reset: false }]);
    }
}

#[test]
fn install_driver_failure_offers_a_retry() {
    let mut r = Rig::windows();
    *r.outputs.answer.lock().unwrap() = Some(SetupResult { ok: false, message: "offline".into(), command: None });
    r.ui("virtual-camera", "uc-clicked", vec![]);
    assert_eq!(r.plugin.panel.uc.text, "Failed: offline");
    assert_eq!(r.plugin.panel.uc_button, "Retry");
}

#[test]
fn the_windows_11_camera_installed_is_ready() {
    let mut r = Rig::windows();
    r.plugin.on_win_checks("", true, false, false, "ready", false);
    assert_eq!(r.plugin.panel.uc.text, "Ready");
    assert_eq!(r.plugin.panel.uc_button, "Reinstall");
}

#[test]
fn windows_11_offers_its_camera_over_an_older_one() {
    for (uc, mf, text) in [("Telescope", "offer", "Some apps can't see the camera"), ("", "update", "Update ready")] {
        let mut r = Rig::windows();
        r.plugin.on_win_checks(uc, true, false, false, mf, false);
        assert_eq!(r.plugin.panel.uc.text, text);
        assert_eq!(r.plugin.panel.uc_button, "Update");
        assert!(r.plugin.panel.uc_tip.contains("Windows 11"));
    }
}

#[test]
fn windows_11_with_nothing_installed_has_nothing_to_download() {
    let mut r = Rig::windows();
    r.plugin.on_win_checks("", true, false, false, "offer", false);
    assert_eq!(r.plugin.panel.uc.text, "Not installed");
    assert_eq!(r.plugin.panel.uc_button, "Install driver");
}

#[test]
fn apk_install_rejects_missing_adb_or_device() {
    let mut r = Rig::linux();
    r.ui("phone-app", "apk-clicked", vec![]);
    assert!(r.plugin.panel.apk.text.contains("needs adb"));
    *r.link.adb.lock().unwrap() = true;
    *r.link.apk.lock().unwrap() = Some("/tmp/Telescope.apk".into());
    r.ui("phone-app", "apk-clicked", vec![]);
    assert!(r.plugin.panel.apk.text.contains("No phone found over USB"));
}

#[test]
fn apk_install_uses_selected_device_and_reports_success() {
    let mut r = Rig::linux();
    *r.link.adb.lock().unwrap() = true;
    *r.link.apk.lock().unwrap() = Some("/tmp/Telescope.apk".into());
    *r.link.serials.lock().unwrap() = vec!["a".into(), "b".into()];
    r.ui("phone-app", "apk-clicked", vec![]);
    assert_eq!(r.plugin.apk_props()["pick-shown"], json!(true));
    r.ui("phone-app", "pick-done", vec![json!(1)]);
    assert_eq!(*r.link.installs.lock().unwrap(), vec![("b".to_string(), "/tmp/Telescope.apk".to_string())]);
    assert_eq!(r.plugin.panel.apk, Line::new("Installed", "status_ok"));
}

#[test]
fn apk_install_cancel_and_failure_detail() {
    let mut r = Rig::linux();
    *r.link.adb.lock().unwrap() = true;
    *r.link.apk.lock().unwrap() = Some("/tmp/Telescope.apk".into());
    *r.link.serials.lock().unwrap() = vec!["a".into(), "b".into()];
    r.ui("phone-app", "apk-clicked", vec![]);
    r.ui("phone-app", "pick-cancelled", vec![]);
    assert!(r.plugin.panel.apk_enabled && r.link.installs.lock().unwrap().is_empty());

    *r.link.serials.lock().unwrap() = vec!["a".into()];
    *r.link.install_answer.lock().unwrap() = Some("Failure [bad apk]".into());
    r.ui("phone-app", "apk-clicked", vec![]);
    assert_eq!(r.plugin.panel.apk, Line::new("Failure [bad apk]", "status_err"));
}

#[test]
fn apk_picker_cancel_and_selected_file() {
    let mut r = Rig::linux();
    *r.link.adb.lock().unwrap() = true;
    let initial = r.plugin.panel.apk.clone();
    r.ui("phone-app", "apk-clicked", vec![]);
    assert!(r.host.calls.iter().any(|c| c == "pick_file Open Select APK"));
    let first = r.plugin.apk_pick.unwrap();
    r.done(first, false, "", ""); // cancelled
    assert_eq!(r.plugin.panel.apk, initial);

    *r.link.serials.lock().unwrap() = vec!["phone".into()];
    *r.link.install_answer.lock().unwrap() = Some("adb install failed".into());
    r.ui("phone-app", "apk-clicked", vec![]);
    let second = r.plugin.apk_pick.unwrap();
    r.plugin.on_event(&mut r.host, &Event::RequestDone { request: second, ok: true, message: String::new(),
                                                         data: json!({"path": "/x/chosen.apk", "filter": "Android Package (*.apk)"}) });
    r.deliver();
    assert_eq!(*r.link.installs.lock().unwrap(), vec![("phone".to_string(), "/x/chosen.apk".to_string())]);
    assert_eq!(r.plugin.panel.apk.text, "adb install failed");
}

#[test]
fn setup_plugin_builds_its_cards_and_syncs_config() {
    let mut r = Rig::linux();
    assert!(r.plugin.card().is_none());
    r.plugin.set_config(&json!({"canvas_preset": "Custom...", "custom_canvas_w": 900, "custom_canvas_h": 600})).unwrap();
    let sections = r.plugin.settings_sections();
    let video = sections.iter().find(|s| s.id == "video").unwrap();
    assert_eq!(video.ui.props["canvas-current"], json!(canvas::PRESETS.len() - 1));
    assert_eq!(video.ui.props["custom-w-text"], json!("900 px"));
    r.plugin.set_config(&json!({"canvas_preset": "720p 16:9 - 1280 x 720"})).unwrap();
    r.ui("video", "shown", vec![]); // the saved value changed while Settings was closed
    assert_eq!(r.plugin.panel.canvas_current, 3);
    r.ui("about", "diag-clicked", vec![]);
    assert_eq!(r.host.clipboard.as_deref(), Some("Telescope test report"));
    assert_eq!(r.plugin.about_props()["diag-text"], json!("Copied"));
    r.plugin.on_event(&mut r.host, &Event::TimerFired { owner: NAME.into(), token: "copied".into() });
    assert_eq!(r.plugin.about_props()["diag-text"], json!("Copy"));
    r.host.clipboard = None;
    r.ui("about", "bug-clicked", vec![]);
    assert_eq!(r.host.clipboard.as_deref(), Some("Telescope test report"));
    assert!(r.host.calls.contains(&format!("open_url {BUG_REPORT_URL}")));
}

#[cfg(unix)]
#[test]
fn open_log_shows_once_there_is_a_log_and_opens_it_with_any_name() {
    let mut r = Rig::linux();
    assert_eq!(r.plugin.about_props()["log-shown"], json!(false));
    r.plugin.log_path = Some("/tmp/telescope-me #1/telescope.log".into());
    assert_eq!(r.plugin.about_props()["log-shown"], json!(true));
    r.ui("about", "log-clicked", vec![]);
    assert!(r.host.calls.contains(&"open_url file:///tmp/telescope-me%20%231/telescope.log".to_string()), "{:?}", r.host.calls);
}

#[test]
fn show_event_refreshes_platform_specific_status() {
    let mut r = Rig::linux();
    r.ui("devices", "shown", vec![]);
    assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props virtual-camera")));
    assert!(r.plugin.panel.v4l.text.contains("Not loaded"), "looked at the module");
    for persisted in [true, false] {
        *r.outputs.status.lock().unwrap() = status(false, false, persisted);
        r.ui("devices", "shown", vec![]);
        r.deliver();
        assert_eq!(r.plugin.panel.persist_checked, persisted, "looked at the boot files too");
    }
    let mut w = Rig::with(false, FakeOutputs { status: Mutex::new(SetupStatus { windows_camera: true, ..SetupStatus::default() }),
                                               ..FakeOutputs::default() });
    w.ui("devices", "shown", vec![]);
    assert_eq!(w.plugin.panel.uc.text, "Ready", "looked at the Windows camera");
}

#[test]
fn setup_contributes_settings_sections_instead_of_a_panel() {
    let mut r = Rig::linux();
    assert!(r.plugin.card().is_none());
    let mut tabs: Vec<String> = r.plugin.settings_sections().into_iter().map(|s| s.tab).collect();
    tabs.sort();
    tabs.dedup();
    assert_eq!(tabs, ["about", "audio", "devices", "general", "streaming", "video"]);
    // A section's on_show: the window tells each one "shown", and each goes and looks
    for section in r.plugin.settings_sections() {
        r.outputs.actions.lock().unwrap().clear();
        r.host.calls.clear();
        *r.outputs.status.lock().unwrap() = status(true, true, false);
        r.plugin.panel.v4l = Line::default();
        r.ui(&section.id, "shown", vec![]);
        r.deliver();
        assert!(!r.plugin.panel.v4l.text.is_empty(), "{}", section.id);
        assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props")), "{}", section.id);
        assert_eq!(r.plugin.panel.video_visible, section.id == "video");
    }
}

#[test]
fn overdrive_is_off_until_switched_on_and_no_reset_touches_it() {
    let mut r = Rig::linux();
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!((r.host.shared("setup.overdrive"), r.plugin.get_config().get("overdrive")), (None, None));
    r.ui("frame-rate", "overdrive-toggled", vec![json!(true)]);
    assert_eq!((r.host.shared("setup.overdrive"), &r.plugin.get_config()["overdrive"]), (Some(json!(true)), &json!(true)));
    assert!(r.saves() >= 1);
    for section in ["video", "microphone", "look"] {
        r.ui(section, "reset-clicked", vec![]);
    }
    assert_eq!(r.host.shared("setup.overdrive"), Some(json!(true)));
    // Saved, it's shared at the next start
    let mut next = Rig::linux();
    next.plugin.set_config(&r.plugin.get_config()).unwrap();
    next.plugin.on_plugins_ready(&mut next.host);
    assert_eq!(next.host.shared("setup.overdrive"), Some(json!(true)));
    next.ui("frame-rate", "overdrive-toggled", vec![json!(false)]);
    assert_eq!(next.host.shared("setup.overdrive"), None);
}

#[test]
fn max_zoom_loads_with_a_safe_fallback_and_is_announced() {
    for (stored, want) in [(None, 10), (Some(json!(15)), 15), (Some(json!(1)), 10), (Some(json!(99)), 10), (Some(json!("8")), 10),
                           (Some(json!(true)), 10)] {
        let mut r = Rig::linux();
        r.plugin.set_config(&stored.map_or(json!({}), |v| json!({"max_zoom": v}))).unwrap();
        r.plugin.on_plugins_ready(&mut r.host);
        assert_eq!(r.plugin.get_config()["max_zoom"], json!(want));
        let seen: Vec<_> = r.events().into_iter().filter(|e| matches!(e, Event::MaxZoomChanged { .. })).collect();
        assert_eq!(seen, vec![Event::MaxZoomChanged { max_zoom: want }]);
    }
}

#[test]
fn max_zoom_spinbox_applies_straight_away() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({"max_zoom": 12})).unwrap();
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!(r.plugin.settings_sections()[1].ui.props["zoom-text"], json!("12×"));
    r.ui("video", "zoom-committed", vec![json!("20×")]);
    let seen: Vec<_> = r.events().into_iter().filter(|e| matches!(e, Event::MaxZoomChanged { .. })).collect();
    assert_eq!(seen, vec![Event::MaxZoomChanged { max_zoom: 12 }, Event::MaxZoomChanged { max_zoom: 20 }]);
    assert_eq!(r.plugin.get_config()["max_zoom"], json!(20));
    assert!(r.saves() >= 1);
}

#[test]
fn a_number_with_junk_after_it_is_not_taken_and_the_old_one_stays() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({"max_zoom": 12, "custom_canvas_w": 900, "custom_canvas_h": 600})).unwrap();
    r.plugin.on_plugins_ready(&mut r.host);
    r.ui("video", "shown", vec![]);
    assert_eq!(r.plugin.panel.custom_w, 900);
    for typed in ["12garbage", "1e3", "20 x 3", "+20", "-5", "2.5", "", "x", "99999999999999999999"] {
        r.ui("video", "zoom-committed", vec![json!(typed)]);
        assert_eq!(r.plugin.get_config()["max_zoom"], json!(12), "{typed:?}");
        r.ui("video", "custom-committed", vec![json!("w"), json!(typed)]);
        assert_eq!(r.plugin.panel.custom_w, 900, "{typed:?}");
    }
    assert_eq!(r.plugin.settings_sections()[1].ui.props["zoom-text"], json!("12×"), "the box goes back to the saved value");
    // What the boxes show themselves, and a bare number, are taken
    for typed in ["20×", "20", " 20 ", "20x", "20 X"] {
        r.ui("video", "zoom-committed", vec![json!(typed)]);
        assert_eq!(r.plugin.get_config()["max_zoom"], json!(20), "{typed:?}");
        r.ui("video", "zoom-committed", vec![json!("12")]);
    }
    for typed in ["1280 px", "1280px", "1280"] {
        r.ui("video", "custom-committed", vec![json!("w"), json!(typed)]);
        assert_eq!(r.plugin.panel.custom_w, 1280, "{typed:?}");
        r.ui("video", "custom-committed", vec![json!("w"), json!("900")]);
    }
}

#[test]
fn max_gain_loads_with_a_safe_fallback_and_is_announced() {
    for (stored, want) in [(None, 12), (Some(json!(48)), 48), (Some(json!(24)), 24), (Some(json!(30)), 12), (Some(json!("36")), 12),
                           (Some(json!(true)), 12)] {
        let mut r = Rig::linux();
        r.plugin.set_config(&stored.map_or(json!({}), |v| json!({"max_gain": v}))).unwrap();
        r.plugin.on_plugins_ready(&mut r.host);
        assert_eq!(r.plugin.get_config()["max_gain"], json!(want));
        let seen: Vec<_> = r.events().into_iter().filter(|e| matches!(e, Event::MaxGainChanged { .. })).collect();
        assert_eq!(seen, vec![Event::MaxGainChanged { max_gain: want }]);
    }
}

#[test]
fn max_gain_buttons_apply_straight_away() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({"max_gain": 36})).unwrap();
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!(r.plugin.mic_props()["gain-current"], json!(2));
    r.ui("microphone", "gain-picked", vec![json!(3)]);
    let seen: Vec<_> = r.events().into_iter().filter(|e| matches!(e, Event::MaxGainChanged { .. })).collect();
    assert_eq!(seen, vec![Event::MaxGainChanged { max_gain: 36 }, Event::MaxGainChanged { max_gain: 48 }]);
    assert!(r.plugin.get_config()["max_gain"] == json!(48) && r.saves() >= 1);
}

#[test]
fn a_driver_install_that_crashes_still_frees_the_button() {
    let mut r = Rig::with(false, FakeOutputs { panics: true, ..FakeOutputs::default() });
    r.ui("virtual-camera", "uc-clicked", vec![]);
    assert!(r.plugin.panel.uc_enabled);
    assert!(r.plugin.panel.uc.text.contains("read-only folder"), "{}", r.plugin.panel.uc.text);
}

#[test]
fn limiter_defaults_on_and_is_announced() {
    for (stored, want) in [(None, true), (Some(json!(false)), false), (Some(json!(true)), true), (Some(json!("off")), true)] {
        let mut r = Rig::linux();
        r.plugin.set_config(&stored.map_or(json!({}), |v| json!({"limiter": v}))).unwrap();
        r.plugin.on_plugins_ready(&mut r.host);
        assert_eq!(r.plugin.get_config()["limiter"], json!(want));
        let seen: Vec<_> = r.events().into_iter().filter(|e| matches!(e, Event::LimiterChanged { .. })).collect();
        assert_eq!(seen, vec![Event::LimiterChanged { on: want }]);
    }
}

#[test]
fn limiter_switch_applies_straight_away() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({})).unwrap();
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!(r.plugin.mic_props()["limiter-checked"], json!(true));
    r.ui("microphone", "limiter-toggled", vec![json!(false)]);
    let seen: Vec<_> = r.events().into_iter().filter(|e| matches!(e, Event::LimiterChanged { .. })).collect();
    assert_eq!(seen, vec![Event::LimiterChanged { on: true }, Event::LimiterChanged { on: false }]);
    assert!(r.plugin.get_config()["limiter"] == json!(false) && r.saves() >= 1);
}

#[test]
fn extra_cameras_show_up_and_can_be_removed() {
    let mut r = Rig::with(true, FakeOutputs { ready: Mutex::new(vec![1, 2]), ..FakeOutputs::default() });
    r.ui("devices", "shown", vec![]);
    assert!(r.plugin.panel.extras_shown && r.plugin.panel.extras_enabled);
    assert_eq!(r.plugin.panel.extras.text, "Telescope #2, Telescope #3");

    r.ui("virtual-camera", "extras-clicked", vec![]);
    assert!(r.host.calls.contains(&"remove_extra_cameras".to_string()));
    r.outputs.ready.lock().unwrap().clear();
    let request = r.plugin.extras_request.unwrap();
    r.done(request, true, "", "");
    assert_eq!(r.plugin.panel.extras.text, "Removed");
    assert!(r.plugin.panel.extras_shown && !r.plugin.panel.extras_button);

    r.host.streaming = true;
    *r.outputs.ready.lock().unwrap() = vec![1];
    // Several can stream for one picture on the first camera, and one alone can go to an extra one
    for (streams, slot, free) in [(3, 0, true), (1, 1, false)] {
        r.host.streams = Some(streams);
        r.host.cameras = vec![(slot, "network:1".into(), None, None)];
        r.ui("devices", "shown", vec![]);
        assert_eq!((r.plugin.panel.extras_enabled, r.plugin.panel.extras_tip.contains("Stop the streams")), (free, !free), "{streams} streams, one on {slot}");
    }

    // With the tab still open
    for (slots, free) in [(vec![], true), (vec![0, 1], false), (vec![0], true)] {
        r.host.cameras = slots.iter().map(|slot| (*slot, format!("network:{slot}"), None, None)).collect();
        r.plugin.on_event(&mut r.host, &Event::StreamsChanged { count: slots.len() as u32 });
        assert_eq!((r.plugin.panel.extras_enabled, r.plugin.panel.extras_tip.contains("Stop the streams")), (free, !free), "streams on {slots:?}");
        assert_eq!(r.plugin.camera_props()["extras-enabled"], json!(free));
    }
    r.ui("virtual-camera", "extras-clicked", vec![]);
    r.plugin.on_event(&mut r.host, &Event::StreamsChanged { count: 0 });
    assert!(!r.plugin.panel.extras_enabled && r.plugin.panel.extras.text == "Removing…", "a stream that stops meanwhile changes nothing");
}

#[test]
fn the_graphics_card_row_waits_for_settings_and_fills_in_after() {
    let mut r = Rig::linux();
    r.media.status.lock().unwrap().hardware_device = Some("cuda".into());
    assert!(*r.media.looked.lock().unwrap() == 0 && !r.plugin.panel.hw_enabled);
    r.plugin.look_for_graphics_card(&mut r.host);
    r.plugin.look_for_graphics_card(&mut r.host);
    r.deliver();
    assert!(*r.media.looked.lock().unwrap() == 1 && r.plugin.panel.hw_enabled);
    assert!(r.plugin.panel.hw_line.contains("NVIDIA CUDA"));
}

#[test]
fn the_graphics_card_row_says_what_really_happens() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({"hw_decode": true})).unwrap();
    let checked = |r: &Rig| r.plugin.video_props()["hw-checked"] == json!(true);
    assert!(checked(&r), "on, while the card is being looked for");
    r.plugin.show_graphics_card(None, false);
    assert!(!checked(&r), "nothing to decode on, so it doesn't look on");
    assert_eq!(r.plugin.get_config()["hw_decode"], json!(true), "and the setting isn't touched");
    r.plugin.show_graphics_card(Some("vaapi"), false);
    assert!(checked(&r) && r.plugin.panel.hw_line.contains("Found"));
    r.plugin.show_graphics_card(Some("vaapi"), true);
    assert!(checked(&r) && r.plugin.panel.hw_line.contains("until you restart"));
    r.plugin.panel.hw_slow = true;
    r.plugin.show_graphics_card(Some("vaapi"), false);
    assert!(r.plugin.panel.hw_line.contains("too slow") && !r.plugin.panel.hw_line.contains("failed"));
    r.plugin.panel.hw_slow = false;
    r.plugin.on_hw_decode(&mut r.host, false);
    assert!(!checked(&r));
}


#[test]
fn setup_plugin_canvas_config() {
    for (cfg, want) in [
        (json!({}), (None, None)),
        (json!({"canvas_preset": "1280 × 720"}), (None, None)),
        (json!({"canvas_preset": "720p 16:9 - 1280 x 720"}), (Some(1280), Some(720))),
        (json!({"canvas_preset": "Custom...", "custom_canvas_w": 1112, "custom_canvas_h": 778}), (Some(1112), Some(778))),
        (json!({"canvas_preset": "Custom...", "custom_canvas_w": 1111, "custom_canvas_h": 777}), (Some(1112), Some(778))),
        (json!({"canvas_preset": "Custom...", "custom_canvas_w": 7680, "custom_canvas_h": 4319}), (Some(7680), Some(4320))),
        (json!({"canvas_preset": "Custom...", "custom_canvas_w": "1920", "custom_canvas_h": 1080}), (Some(1920), Some(1080))),
        (json!({"canvas_preset": "Custom...", "custom_canvas_w": 0, "custom_canvas_h": 720}), (Some(1920), Some(1080))),
    ] {
        let mut r = Rig::linux();
        r.plugin.set_config(&cfg).unwrap();
        assert_eq!(r.plugin.canvas_dims(), want, "{cfg}");
    }
}

#[test]
fn setup_plugin_config_round_trip() {
    let mut r = Rig::linux();
    let cfg = json!({"canvas_preset": "Custom...", "custom_canvas_w": 2048, "custom_canvas_h": 1536, "max_zoom": 15, "max_gain": 36,
                     "limiter": false, "hw_decode": true, "power_saving": true, "plugin_hues": false, "look": "classic", "language": "sv"});
    r.plugin.set_config(&cfg).unwrap();
    assert_eq!(r.plugin.get_config(), cfg);
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!(r.host.plugin_hues, Some(false));
    assert_eq!(r.host.look, Some(Look::Classic));
}

#[test]
fn the_graphics_card_choice_is_saved_by_id_and_waits_for_a_restart() {
    let mut r = Rig::linux();
    assert!(r.plugin.get_config().get("gpu_card").is_none(), "Automatic writes nothing");
    assert_eq!((&r.plugin.video_props()["gpu-current"], &r.plugin.video_props()["gpu-restart"]), (&json!(0), &json!(false)));
    r.plugin.set_config(&json!({"gpu_card": "AB12:0001", "gpu_card_name": "Test Card 9000"})).unwrap();
    let props = r.plugin.video_props();
    assert_eq!((&props["gpu-items"][1], &props["gpu-current"], &props["gpu-restart"]), (&json!("Test Card 9000 (not found)"), &json!(1), &json!(true)), "a saved card stays in the list even when it isn't found");
    r.ui("video", "gpu-picked", vec![json!(0), json!("Automatic")]);
    assert!(r.plugin.get_config().get("gpu_card").is_none());
    assert_eq!(r.plugin.video_props()["gpu-restart"], json!(false));
    r.plugin.set_config(&json!({"gpu_card": "ab12:0001", "gpu_card_name": "Test Card 9000"})).unwrap();
    r.ui("video", "gpu-picked", vec![json!(1), json!("Test Card 9000 (not found)")]);
    let saved = r.plugin.get_config();
    assert_eq!((&saved["gpu_card"], &saved["gpu_card_name"]), (&json!("ab12:0001"), &json!("Test Card 9000")), "the label is saved without the not found note");
}

#[test]
fn always_h264_is_saved_once_picked_and_reset_goes_back_to_automatic() {
    let mut r = Rig::linux();
    assert!(r.plugin.get_config().get("h265").is_none());
    r.ui("video", "format-picked", vec![json!(1)]);
    assert_eq!((&r.plugin.get_config()["h265"], &r.plugin.video_props()["format-current"]), (&json!("never"), &json!(1)));
    r.ui("microphone", "reset-clicked", vec![]);
    assert_eq!(r.plugin.get_config()["h265"], "never", "another section's reset leaves it");
    r.ui("video", "reset-clicked", vec![]);
    assert!(r.plugin.get_config().get("h265").is_none());
}

#[test]
fn the_graphics_api_choice_is_saved_once_picked_hidden_on_linux_and_waits_for_a_restart() {
    let mut r = Rig::windows();
    assert!(r.plugin.get_config().get("graphics_mode").is_none(), "nothing is written before a pick");
    assert_eq!((&r.plugin.video_props()["mode-shown"], &r.plugin.video_props()["mode-items"][1]), (&json!(true), &json!("DirectX 12 first")));
    r.ui("video", "mode-picked", vec![json!(0)]);
    let props = r.plugin.video_props();
    assert_eq!((&r.plugin.get_config()["graphics_mode"], &props["mode-current"], &props["gpu-restart"]), (&json!("vulkan"), &json!(0), &json!(false)));
    r.ui("video", "mode-picked", vec![json!(1)]);
    let props = r.plugin.video_props();
    assert_eq!((&r.plugin.get_config()["graphics_mode"], &props["mode-current"], &props["gpu-restart"]), (&json!("dx12"), &json!(1), &json!(true)), "a change waits for a restart");
    r.plugin.set_config(&json!({"graphics_mode": "nonsense"})).unwrap();
    assert!(r.plugin.get_config().get("graphics_mode").is_none(), "an unknown value counts as no choice");
    assert_eq!(Rig::linux().plugin.video_props()["mode-shown"], json!(false));
}

#[test]
fn hardware_decoding_follows_the_card_until_a_choice_is_made() {
    let mut r = Rig::linux();
    let fresh = r.plugin.get_config();
    assert_eq!((&fresh["hw_decode"], fresh.get("hw_decode_chosen")), (&json!(false), None), "a new install saves the false older versions did, with no mark");
    assert!(!r.plugin.hw_decode(), "and nothing is on before a card is found");
    r.plugin.show_graphics_card(Some("vaapi"), false);
    assert!(r.plugin.hw_decode() && r.plugin.video_props()["hw-checked"] == json!(true), "VA-API is on by default");
    r.plugin.show_graphics_card(Some("cuda"), false);
    assert!(!r.plugin.hw_decode(), "any other card stays off until turned on");
    r.plugin.show_graphics_card(None, false);
    assert!(!r.plugin.hw_decode());
    r.plugin.show_graphics_card(Some("vaapi"), false);
    // Settings from before there was a default: older versions always saved a false, and one nobody chose counts as untouched
    r.plugin.set_config(&json!({"hw_decode": false})).unwrap();
    assert!(r.plugin.hw_decode(), "a saved false without the mark is the old default");
    r.plugin.set_config(&json!({})).unwrap();
    assert!(r.plugin.hw_decode(), "settings from before it was saved");
    // Switched off here, it stays off across a save and a read
    r.ui("video", "hw-toggled", vec![json!(false)]);
    let saved = r.plugin.get_config();
    assert_eq!((&saved["hw_decode"], &saved["hw_decode_chosen"]), (&json!(false), &json!(true)));
    r.plugin.set_config(&saved).unwrap();
    assert!(!r.plugin.hw_decode(), "a choice to switch it off is kept");
    // Turned on, it stays on, and a card that isn't VA-API is used then
    r.ui("video", "hw-toggled", vec![json!(true)]);
    let saved = r.plugin.get_config();
    assert_eq!(saved["hw_decode"], json!(true));
    r.plugin.set_config(&saved).unwrap();
    r.plugin.show_graphics_card(Some("cuda"), false);
    assert!(r.plugin.hw_decode(), "a choice made here");
    // Anything that isn't plainly true or false is no choice, so the default for the card found
    for saved in [json!("yes"), json!(1)] {
        r.plugin.set_config(&json!({"hw_decode": saved})).unwrap();
        r.plugin.show_graphics_card(Some("vaapi"), false);
        assert!(r.plugin.hw_decode(), "{saved}");
        r.plugin.show_graphics_card(Some("cuda"), false);
        assert!(!r.plugin.hw_decode(), "{saved}");
    }
    r.ui("video", "hw-toggled", vec![json!(true)]);
    assert_eq!(r.plugin.get_config()["hw_decode"], json!(true));
    assert_eq!(r.plugin.diagnostics(), vec![
        ("Decoding".to_string(), "not streaming (graphics card selected)".to_string()),
        ("Stream colours".to_string(), "not seen yet".to_string()),
    ]);
    r.media.status.lock().unwrap().stream_colours = Some("BT.709, limited range (converted)".into());
    assert_eq!(r.plugin.diagnostics()[1].1, "BT.709, limited range (converted)");
    r.media.status.lock().unwrap().backends = vec!["processor".into()];
    r.media.status.lock().unwrap().decoded_pictures = Some("stay on the card".into());
    r.media.status.lock().unwrap().backends = vec!["vaapi".into()];
    assert_eq!(r.plugin.diagnostics()[0].1, "graphics card (vaapi), decoded pictures stay on the card");
    r.media.status.lock().unwrap().decoded_pictures = None;
    r.media.status.lock().unwrap().backends = vec!["processor".into()];
    r.media.status.lock().unwrap().hardware_failed = true;
    assert_eq!(r.plugin.diagnostics()[0].1, "processor (graphics card failed; processor until restart)");
    r.media.status.lock().unwrap().backends = vec![];
    assert_eq!(r.plugin.diagnostics()[0].1, "not streaming (graphics card failed; processor until restart)");
}

#[test]
fn the_stream_decoder_choice_reads_the_saved_settings_and_the_card() {
    use telescope_core::media::{hardware_decode_choice, hardware_decode_default};
    let vaapi = Some("vaapi");
    // Never chosen: the card decides, on Linux only
    assert!(hardware_decode_default(true, vaapi) && !hardware_decode_default(false, vaapi));
    assert!(!hardware_decode_default(true, Some("cuda")) && !hardware_decode_default(true, None));
    assert_eq!(hardware_decode_choice(Some(&json!({}))), None);
    assert_eq!(hardware_decode_choice(None), None);
    assert_eq!(hardware_decode_choice(Some(&json!({"hw_decode": false}))), None, "an old config's false");
    // Chosen: the card doesn't matter
    assert_eq!(hardware_decode_choice(Some(&json!({"hw_decode": false, "hw_decode_chosen": true}))), Some(false));
    assert_eq!(hardware_decode_choice(Some(&json!({"hw_decode": true}))), Some(true));
    assert_eq!(hardware_decode_choice(Some(&json!({"hw_decode": "yes"}))), None, "not a boolean");
}

#[test]
fn power_saving_effects_are_off_unless_turned_on() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({"power_saving": "yes"})).unwrap();
    assert_eq!(r.plugin.get_config()["power_saving"], json!(false));
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!(r.host.power_saving, Some(false));
    r.ui("video", "saving-toggled", vec![json!(true)]);
    assert_eq!(r.plugin.get_config()["power_saving"], json!(true));
    assert_eq!(r.host.power_saving, Some(true));
}

#[test]
fn setup_plugin_apply_canvas_persists_and_reports_result() {
    let mut r = Rig::linux();
    r.ui("video", "shown", vec![]);
    r.pick_custom(900, 700);
    r.ui("video", "apply-clicked", vec![]);
    assert_eq!(r.plugin.canvas_dims(), (Some(900), Some(700)));
    assert!(r.host.calls.contains(&"restart_vcam_canvas 900x700".to_string()));
    let (request, _) = r.plugin.canvas_request.clone().unwrap();
    let before = r.saves();
    r.done(request, true, "done", "");
    assert_eq!(r.saves(), before + 1);
    assert_eq!(r.plugin.panel.canvas_status, Some(Line::new("Done - loopback reloaded.", "status_ok")));
}

#[test]
fn setup_plugin_keeps_a_canvas_the_host_refused() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({"canvas_preset": "Custom...", "custom_canvas_w": 1920, "custom_canvas_h": 1080})).unwrap();
    r.pick_custom(1280, 720);
    r.ui("video", "apply-clicked", vec![]);
    let (request, _) = r.plugin.canvas_request.clone().unwrap();
    r.done(request, false, "Stop all but one camera first", "");
    assert_eq!(r.plugin.canvas_dims(), (Some(1920), Some(1080)));
    assert_eq!(r.plugin.get_config()["custom_canvas_w"], json!(1920));
    assert_eq!(r.plugin.panel.canvas_status, Some(Line::new("Failed: Stop all but one camera first", "status_err")));
}

#[test]
fn setup_plugin_shows_a_command_to_run_where_it_was_asked_for() {
    let mut r = Rig::linux();
    r.ui("video", "shown", vec![]);
    r.plugin.panel.canvas_current = 3;
    r.ui("video", "apply-clicked", vec![]);
    let (request, _) = r.plugin.canvas_request.clone().unwrap();
    r.done(request, false, "Run this", "sudo modprobe v4l2loopback");
    assert_eq!(r.plugin.panel.canvas_command, "sudo modprobe v4l2loopback");
    assert!(r.host.issues.is_empty());
    r.ui("about", "shown", vec![]); // moved on while it ran: the main window says it instead
    r.ui("video", "apply-clicked", vec![]);
    let (request, _) = r.plugin.canvas_request.clone().unwrap();
    r.done(request, false, "Run this", "sudo modprobe v4l2loopback");
    assert_eq!(r.host.issues.iter().map(|(_, i)| i.details.clone()).collect::<Vec<_>>(), ["sudo modprobe v4l2loopback"]);
}

#[test]
fn setup_plugin_uses_the_new_canvas_for_the_restart_it_asks_for() {
    let mut r = Rig::linux();
    r.plugin.panel.canvas_current = 3;
    r.ui("video", "apply-clicked", vec![]);
    // The window reads the canvas from these settings for the restart, once this handler is done
    assert_eq!(r.host.calls.iter().filter(|c| c.starts_with("restart_vcam_canvas")).collect::<Vec<_>>(), ["restart_vcam_canvas 1280x720"]);
    assert_eq!(r.plugin.canvas_dims(), (Some(1280), Some(720)));
    let (request, _) = r.plugin.canvas_request.clone().unwrap();
    r.done(request, true, "", "");
    assert_eq!(r.plugin.canvas_dims(), (Some(1280), Some(720)));
}

#[test]
fn setup_dialog_rounds_an_odd_custom_size_up_to_even() {
    let mut r = Rig::linux();
    r.pick_custom(1921, 1081);
    assert_eq!(r.plugin.selected_dims(), (Some(1922), Some(1082)));
    assert_eq!((r.plugin.panel.custom_w, r.plugin.panel.custom_h), (1922, 1082));
    // The arrows step by 2
    r.ui("video", "custom-step", vec![json!("w"), json!(1)]);
    assert_eq!(r.plugin.panel.custom_w, 1924);
}

#[test]
fn setup_dialog_canvas_dimension_selection_and_result_messages() {
    let mut r = Rig::linux();
    r.pick_custom(1234, 568);
    assert_eq!(r.plugin.selected_dims(), (Some(1234), Some(568)));
    r.plugin.panel.canvas_current = 0;
    assert_eq!(r.plugin.selected_dims(), (None, None));
    r.plugin.set_canvas_apply_result(false, "device in use", "");
    assert!(r.plugin.panel.canvas_status.clone().unwrap().text.contains("Close OBS"));
    r.plugin.set_canvas_apply_result(false, "permission denied", "");
    assert_eq!(r.plugin.panel.canvas_status.clone().unwrap().text, "Failed: permission denied");
    r.plugin.set_canvas_apply_result(true, "ok", "");
    assert!(r.plugin.panel.canvas_status.clone().unwrap().text.contains("Done"));
}

#[test]
fn the_theme_applies_and_saves() {
    let mut r = Rig::linux();
    assert_eq!(r.plugin.look_props()["theme-current"], json!(0));
    for (index, look) in [(1, Look::Classic), (2, Look::Oled), (3, Look::Light)] {
        r.ui("look", "theme-picked", vec![json!(index)]);
        assert_eq!(r.host.look, Some(look));
        assert_eq!(r.plugin.get_config()["look"], json!(look.name()));
        assert_eq!(r.plugin.look_props()["theme-current"], json!(index));
    }
    r.ui("look", "theme-picked", vec![json!(0)]);
    assert_eq!(r.host.look, Some(Look::Dark));
    assert!(r.plugin.get_config().get("look").is_none(), "the default look leaves the config as an older Telescope wrote it");
}

#[test]
fn the_appearance_options_apply_save_and_come_back() {
    use telescope_core::host::{Appearance, ContrastChoice, Corners, Density, MotionChoice, TextSize};
    let mut r = Rig::linux();
    assert!(r.plugin.get_config().get("appearance").is_none(), "an untouched Appearance leaves the config as an older Telescope wrote it");
    r.ui("look", "corners-picked", vec![json!(2)]);
    r.ui("look", "text-picked", vec![json!(2)]);
    r.ui("look", "density-picked", vec![json!(0)]);
    r.ui("look", "contrast-picked", vec![json!(1)]);
    r.ui("look", "motion-picked", vec![json!(3)]);
    r.ui("look", "tip-delay-moved", vec![json!(1230.0)]);
    r.ui("look", "tip-warm-toggled", vec![json!(false)]);
    r.ui("look", "start-picked", vec![json!(3)]);
    let picked = Appearance { corners: Corners::Round, text: TextSize::Large, density: Density::Compact, contrast: ContrastChoice::On, motion: MotionChoice::Off, tip_delay_ms: 1200, tip_warm: false, start: "iris" };
    assert_eq!(r.host.appearance, Some(picked));
    let saved = r.plugin.get_config();
    assert_eq!(saved["appearance"], json!({"corners": "round", "text": "large", "density": "compact", "contrast": true, "motion": "off", "tip_delay_ms": 1200, "tip_warm": false, "start": "iris"}));
    let props = r.plugin.look_props();
    assert_eq!((props["corners-current"].clone(), props["text-current"].clone(), props["density-current"].clone(), props["motion-current"].clone()), (json!(2), json!(2), json!(0), json!(3)));
    assert_eq!((props["contrast-current"].clone(), props["tip-warm-checked"].clone(), props["tip-delay"].clone()), (json!(1), json!(false), json!(1200)));
    assert_eq!(props["tip-delay-text"], json!("1.2 s"));
    // A fresh plugin loads the same
    let mut fresh = Rig::linux();
    fresh.plugin.set_config(&saved).unwrap();
    assert_eq!(fresh.plugin.appearance, picked);
    fresh.plugin.on_plugins_ready(&mut fresh.host);
    assert_eq!(fresh.host.appearance, Some(picked));
    // Instant is the far end of the slider, and a value out of range or a word that isn't one falls back
    r.ui("look", "tip-delay-moved", vec![json!(-40.0)]);
    assert_eq!(r.plugin.look_props()["tip-delay-text"], json!("Instant"));
    fresh.plugin.set_config(&json!({"appearance": {"corners": "pointy", "tip_delay_ms": 99999, "motion": 3, "start": "fireworks"}})).unwrap();
    assert_eq!(fresh.plugin.appearance, Appearance { tip_delay_ms: 1500, ..Appearance::default() });
}

#[test]
fn the_start_animation_can_follow_the_wait_screen() {
    use telescope_core::start;
    let mut r = Rig::linux();
    let at = start::choices().position(|id| id == start::WITH_WAIT_SCREEN).unwrap();
    let shares = |r: &mut Rig, look: Value| {
        r.host.share("wait_screen", "start", Some(look)).unwrap();
        r.plugin.on_event(&mut r.host, &Event::SharedChanged { key: "wait_screen.start".into() });
    };
    r.ui("look", "start-picked", vec![json!(at)]);
    assert_eq!(r.host.appearance.unwrap().start, "simple", "a wait screen without one of its own, and none at all");
    shares(&mut r, json!("star_trails"));
    assert_eq!(r.host.appearance.unwrap().start, "star_trails");
    let props = r.plugin.look_props();
    assert_eq!((&props["start-current"], &props["start-ids"][at], &props["start-items"][at]), (&json!(at), &json!("star_trails"), &json!("Wait screen")));
    assert_eq!(r.plugin.get_config()["appearance"]["start"], json!(start::WITH_WAIT_SCREEN));
    r.host.share("wait_screen", "picture", Some(json!("wait:camp"))).unwrap();
    r.plugin.on_event(&mut r.host, &Event::SharedChanged { key: "wait_screen.picture".into() });
    assert_eq!((&r.plugin.look_props()["start-wait-picture"], &r.plugin.look_props()["start-waits"]), (&json!("wait:camp"), &json!(at)));
    shares(&mut r, Value::Null);
    assert_eq!(r.host.appearance.unwrap().start, "simple");
    r.ui("look", "start-picked", vec![json!(2)]);
    shares(&mut r, json!("iris"));
    assert_eq!(r.host.appearance.unwrap().start, start::LOOKS[2].id, "one picked by hand stays");
}

/// A settings file from before the choice has true or nothing, and an older Telescope reads what this one writes.
#[test]
fn higher_contrast_follows_the_system_until_the_person_picks() {
    use telescope_core::host::{Appearance, ContrastChoice};
    let read = |saved: Value| Appearance::from_json(Some(&saved)).contrast;
    assert_eq!((read(json!({})), read(json!({"contrast": true})), read(json!({"contrast": false}))), (ContrastChoice::System, ContrastChoice::On, ContrastChoice::Off));
    let saved = |contrast| Appearance { contrast, ..Appearance::default() }.to_json();
    assert_eq!((saved(ContrastChoice::System), saved(ContrastChoice::Off)), (None, Some(json!({"contrast": false}))), "Off is kept, so the system can't switch it on again");
}

#[test]
fn the_looks_reset_puts_the_appearance_back_and_the_others_leave_it() {
    let mut r = Rig::linux();
    r.ui("look", "text-picked", vec![json!(2)]);
    r.ui("look", "contrast-picked", vec![json!(1)]);
    r.ui("video", "reset-clicked", vec![]);
    r.ui("microphone", "reset-clicked", vec![]);
    assert!(r.plugin.appearance.contrast == telescope_core::host::ContrastChoice::On && r.plugin.reset_shown("look"));
    r.ui("look", "reset-clicked", vec![]);
    assert_eq!(r.plugin.appearance, Default::default());
    assert_eq!(r.host.appearance, Some(Default::default()), "the window is told");
    assert!(!r.plugin.reset_shown("look"));
}

#[test]
fn a_config_from_before_the_looks_loads_classic_as_classic() {
    let mut r = Rig::linux();
    r.plugin.set_config(&json!({"classic_theme": true})).unwrap();
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!(r.host.look, Some(Look::Classic));
    r.plugin.set_config(&json!({"classic_theme": false})).unwrap();
    assert_eq!(r.plugin.look_props()["theme-current"], json!(0));
    r.plugin.set_config(&json!({"look": "oled", "classic_theme": true})).unwrap();
    assert_eq!(r.plugin.look_props()["theme-current"], json!(2));
}

#[test]
fn the_card_colours_and_language_apply_and_save() {
    let mut r = Rig::linux();
    r.ui("look", "hues-picked", vec![json!(1)]);
    assert_eq!(r.host.plugin_hues, Some(false));
    assert_eq!(r.plugin.get_config()["plugin_hues"], json!(false));
    r.ui("look", "lang-picked", vec![json!(2)]);
    assert_eq!(r.plugin.get_config()["language"], json!("sv"));
    assert_eq!(r.plugin.look_props()["lang-restart"], json!(true));
    r.ui("look", "restart-clicked", vec![]);
    assert!(r.host.calls.contains(&"restart_app".to_string()));
}

#[test]
fn the_credit_link_splits_around_its_name() {
    assert_eq!(split_link("Made by <a href=\"{url}\">LunarKittyy</a>"), ("Made by ".into(), "LunarKittyy".into(), String::new()));
    assert_eq!(split_link("Von <a href=\"x\">LunarKittyy</a> gemacht"), ("Von ".into(), "LunarKittyy".into(), " gemacht".into()));
}

#[test]
fn each_reset_puts_back_only_its_own_section() {
    let mut r = Rig::linux();
    let fresh = r.plugin.defaults();
    r.ui("video", "zoom-committed", vec![json!("20×")]);
    r.ui("video", "saving-toggled", vec![json!(true)]);
    r.ui("video", "hw-toggled", vec![json!(false)]);
    r.ui("video", "canvas-picked", vec![json!(2)]);
    r.ui("microphone", "gain-picked", vec![json!(2)]);
    r.ui("microphone", "limiter-toggled", vec![json!(false)]);
    r.ui("look", "hues-picked", vec![json!(1)]);
    r.ui("look", "theme-picked", vec![json!(1)]);
    r.ui("look", "lang-picked", vec![json!(2)]);
    assert!(r.plugin.reset_shown("video") && r.plugin.reset_shown("microphone") && r.plugin.reset_shown("look"));

    r.ui("video", "reset-clicked", vec![]);
    let cfg = r.plugin.get_config();
    assert_eq!((cfg["max_zoom"].clone(), cfg["power_saving"].clone(), cfg.get("hw_decode_chosen").cloned()), (fresh["max_zoom"].clone(), fresh["power_saving"].clone(), None));
    assert_eq!((cfg["max_gain"].clone(), cfg["limiter"].clone(), cfg["plugin_hues"].clone(), cfg["language"].clone()), (json!(36), json!(false), json!(false), json!("sv")));
    assert!(!r.plugin.reset_shown("video") && r.plugin.reset_shown("microphone") && r.plugin.reset_shown("look"));
    assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props video") && c.contains("\"reset-shown\":false")));

    r.ui("microphone", "reset-clicked", vec![]);
    assert!(!r.plugin.reset_shown("microphone") && r.plugin.reset_shown("look"));
    assert_eq!(r.plugin.get_config()["language"], json!("sv"));

    r.ui("look", "reset-clicked", vec![]);
    assert_eq!(r.plugin.get_config(), fresh);
    assert!(!r.plugin.reset_shown("look"));
    assert_eq!(r.host.plugin_hues, Some(true));
    assert_eq!(r.plugin.look_props()["lang-restart"], json!(false));
    assert!(r.host.calls.iter().any(|c| c == "schedule_save"));
}

#[test]
fn the_declared_settings_round_trip() {
    let mut r = Rig::linux();
    telescope_core::testing::settings_round_trip(&mut r.plugin, &mut r.host);
}

#[test]
fn a_status_read_during_a_persist_prompt_doesnt_unstick_the_cancelled_toggle() {
    let mut r = Rig::linux();
    r.plugin.panel.persist_checked = true;
    r.plugin.panel.persist_enabled = false; // the prompt is open
    r.plugin.show_v4l_status(true, true, false, true, false);
    assert!(r.plugin.panel.persist_checked, "the read doesn't decide while the switch is being applied");
    r.plugin.on_persist_result(false, "cancelled", "");
    assert!(!r.plugin.panel.persist_checked, "cancelling puts the switch back off");
}

#[test]
fn windows_background_check_knows_when_the_driver_files_are_there() {
    let status = |driver_files| SetupStatus { driver_files, ..SetupStatus::default() };
    for (there, text) in [(true, "Not installed"), (false, "Not installed (Install driver downloads it first)")] {
        let mut r = Rig::with(false, FakeOutputs { status: Mutex::new(status(there)), ..FakeOutputs::default() });
        r.plugin.check_win_setup(&mut r.host);
        r.deliver();
        assert_eq!(r.plugin.panel.uc.text, text);
    }
}

#[test]
fn a_finished_driver_install_is_no_longer_the_primary_button() {
    let mut r = Rig::windows();
    r.plugin.on_win_checks("", true, false, false, "", true);
    assert!(r.plugin.panel.uc_primary);
    r.plugin.on_uc_done(true, "");
    assert!(!r.plugin.panel.uc_primary);
}

#[test]
fn the_setup_guide_hears_when_the_driver_was_installed_from_settings() {
    let mut r = Rig::windows();
    let told = |r: &Rig| r.host.events.iter().filter(|e| matches!(e, Event::Posted { owner, token, .. } if owner == "onboarding" && token == "camera_changed")).count();
    r.plugin.install_uc(&mut r.host);
    assert_eq!(told(&r), 0);
    r.deliver();
    assert_eq!(told(&r), 1);
}

#[test]
fn a_preset_applied_while_idle_reaches_the_host_and_the_open_sections() {
    let mut r = Rig::linux();
    r.plugin.on_plugins_ready(&mut r.host);
    r.host.events.clear();
    r.host.calls.clear();
    r.plugin.apply_preset(&mut r.host, &json!({"limiter": false, "plugin_hues": false})).unwrap();
    assert!(r.events().iter().any(|e| matches!(e, Event::LimiterChanged { on: false })));
    assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props microphone ")));
}

// ── The cameras and the USB link are two pieces: all four mixes read right and act on their own ──

fn pieces(cameras: bool, rule: bool) -> SetupStatus {
    SetupStatus { ready: cameras, loaded: cameras, persisted: cameras, usb_rule: rule, ..SetupStatus::default() }
}

#[test]
fn the_usb_row_says_what_the_link_may_do_and_the_button_goes_by_telescopes_own_rule() {
    use CableAccess::{Allowed, NoRule, SeatOnly};
    for (rule, access, text, kind, tip) in [
        (true, Some(Allowed), "Ready", "status_ok", "can use the USB cable"),
        (false, Some(Allowed), "Already allowed", "status_ok", "nothing to set up"),
        (true, Some(SeatOnly), "Using adb", "status_warn", "Sign in at this computer"),
        (false, Some(SeatOnly), "Using adb", "status_warn", "Sign in at this computer"),
        (true, Some(NoRule), "Not working", "status_warn", "set it up again"),
        (false, Some(NoRule), "Not set up", "status_dim", "uses adb"),
        // A link that can't say: only what the rule file tells
        (true, None, "Set up", "status_dim", "is on this computer"),
        (false, None, "Not set up", "status_dim", "isn't on this computer"),
    ] {
        let mut r = Rig::linux();
        *r.outputs.status.lock().unwrap() = pieces(false, rule);
        *r.link.cable.lock().unwrap() = access;
        r.ui("virtual-camera", "check-clicked", vec![]);
        let what = format!("rule {rule}, access {access:?}");
        assert_eq!(r.plugin.panel.usb, Line::new(text, kind), "{what}");
        let props = r.plugin.camera_props();
        assert!(props["usb-detail"].as_str().unwrap().contains(tip), "{what}: {}", props["usb-detail"]);
        assert_eq!(props["usb-button"], json!(if rule { "Remove" } else { "Set up" }), "{what}");
        assert!(r.plugin.panel.usb_enabled, "{what}");
        // Another rule that already opens the cable makes "instead of through adb" untrue
        assert_eq!(props["usb-tip"].as_str().unwrap().contains("instead of through adb"), rule || access != Some(Allowed), "{what}: {}", props["usb-tip"]);
    }
}

#[test]
fn remove_all_shows_only_with_cameras_and_rule_and_load_promises_the_rule_only_when_missing() {
    for (cameras, rule) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut r = Rig::linux();
        *r.outputs.status.lock().unwrap() = pieces(cameras, rule);
        r.ui("virtual-camera", "check-clicked", vec![]);
        let what = format!("cameras {cameras}, rule {rule}");
        let props = r.plugin.camera_props();
        assert_eq!(props["all-shown"], json!(cameras && rule), "{what}");
        assert_eq!(props["load-tip"].as_str().unwrap().contains("USB link"), !rule, "{what}: {}", props["load-tip"]);
    }
}

#[test]
fn the_usb_button_sets_up_what_is_missing_and_removes_only_what_is_there() {
    for (rule, expected) in [(false, SetupAction::UsbRule { on: true }), (true, SetupAction::UsbRule { on: false })] {
        for cameras in [false, true] {
            let mut r = Rig::linux();
            *r.outputs.status.lock().unwrap() = pieces(cameras, rule);
            r.ui("virtual-camera", "check-clicked", vec![]);
            r.ui("virtual-camera", "usb-clicked", vec![]);
            assert_eq!(*r.outputs.actions.lock().unwrap(), vec![expected.clone()], "cameras {cameras}, rule {rule}");
        }
    }
}

#[test]
fn remove_all_is_one_action_and_only_offered_when_both_are_there() {
    let mut r = Rig::linux();
    *r.outputs.status.lock().unwrap() = pieces(true, true);
    r.ui("virtual-camera", "check-clicked", vec![]);
    assert_eq!(r.plugin.camera_props()["all-shown"], json!(true));
    // Once it has run, the next look finds neither
    *r.outputs.status.lock().unwrap() = pieces(false, false);
    r.ui("virtual-camera", "all-clicked", vec![]);
    assert_eq!(*r.outputs.actions.lock().unwrap(), vec![SetupAction::RemoveAll]);
    assert_eq!(r.plugin.camera_props()["all-shown"], json!(false));
    assert_eq!(r.plugin.panel.usb.kind, "status_dim");
    assert_eq!(r.plugin.panel.v4l.kind, "status_dim", "the camera line follows the fresh look");
}

#[test]
fn a_usb_rule_that_fails_or_is_cancelled_says_so_and_can_be_tried_again() {
    for (message, kind) in [("denied", "status_err"), (CANCELLED, "status_dim")] {
        let mut r = Rig::linux();
        *r.outputs.status.lock().unwrap() = pieces(false, false);
        r.ui("virtual-camera", "check-clicked", vec![]);
        *r.outputs.answer.lock().unwrap() = Some(SetupResult { ok: false, message: message.into(), command: None });
        r.ui("virtual-camera", "usb-clicked", vec![]);
        assert_eq!(r.plugin.panel.usb, Line::new(format!("Failed - {message}"), kind));
        assert!(r.plugin.panel.usb_enabled);
        assert_eq!(r.plugin.panel.usb_button, "Set up");
    }
}

#[test]
fn a_usb_rule_with_no_prompt_to_ask_shows_the_command_to_paste() {
    let mut r = Rig::linux();
    *r.outputs.answer.lock().unwrap() = Some(SetupResult { ok: false, message: "no prompt".into(), command: Some("sudo tee x".into()) });
    r.ui("virtual-camera", "usb-clicked", vec![]);
    assert_eq!(r.plugin.camera_props()["usb-command"], json!("sudo tee x"));
}

#[test]
fn loading_the_cameras_refreshes_the_usb_row_since_it_sets_up_the_rule_too() {
    let mut r = Rig::linux();
    *r.outputs.status.lock().unwrap() = pieces(false, false);
    r.ui("virtual-camera", "check-clicked", vec![]);
    assert_eq!(r.plugin.panel.usb_button, "Set up");
    *r.outputs.status.lock().unwrap() = pieces(true, true);
    r.ui("virtual-camera", "load-clicked", vec![]);
    assert_eq!(r.plugin.panel.usb_button, "Remove");
    assert!(r.plugin.panel.all_shown);
}

#[test]
fn a_remove_all_that_got_halfway_shows_what_is_left_and_why() {
    let mut r = Rig::linux();
    *r.outputs.status.lock().unwrap() = pieces(true, true);
    r.ui("virtual-camera", "check-clicked", vec![]);
    // The rule went, the cameras were busy
    *r.outputs.status.lock().unwrap() = pieces(true, false);
    *r.outputs.answer.lock().unwrap() = Some(SetupResult { ok: false, message: "busy".into(), command: None });
    r.ui("virtual-camera", "all-clicked", vec![]);
    assert!(!r.plugin.panel.usb_rule, "the USB row follows a fresh look");
    assert_eq!(r.plugin.panel.v4l.kind, "status_ok", "and so does the camera line");
    let props = r.plugin.camera_props();
    assert_eq!((&props["all-shown"], &props["all-text"]), (&json!(true), &json!("Failed - busy")));
}

#[test]
fn removing_the_rule_says_a_plugged_in_phone_keeps_access() {
    let mut r = Rig::linux();
    *r.outputs.status.lock().unwrap() = pieces(false, true);
    r.ui("virtual-camera", "check-clicked", vec![]);
    *r.outputs.status.lock().unwrap() = pieces(false, false);
    r.ui("virtual-camera", "usb-clicked", vec![]);
    assert_eq!(r.plugin.panel.usb.text, "Removed");
    assert!(r.plugin.panel.usb_detail.contains("until you unplug it"), "{}", r.plugin.panel.usb_detail);
    // Set up again and the note is gone
    *r.outputs.status.lock().unwrap() = pieces(false, true);
    r.ui("virtual-camera", "usb-clicked", vec![]);
    assert_eq!(r.plugin.panel.usb.text, "Set up");
}

// ── The banner that offers the USB link's Set up ──

/// A Linux rig with a phone that just turned up on the cable and no USB rule.
fn offered(access: Option<CableAccess>, rule: bool) -> Rig {
    let mut r = Rig::linux();
    *r.outputs.status.lock().unwrap() = pieces(true, rule);
    *r.link.cable.lock().unwrap() = access;
    plug(&mut r, true);
    r
}

fn plug(r: &mut Rig, plugged: bool) {
    hear(r, Event::UsbLinkPhone { plugged });
}

fn hear(r: &mut Rig, event: Event) {
    r.plugin.on_event(&mut r.host, &event);
    r.deliver();
}

fn offer(r: &Rig) -> Option<&Issue> {
    r.host.issues.iter().find(|(key, _)| key == USB_OFFER).map(|(_, issue)| issue)
}

fn press(r: &mut Rig, id: &str) {
    r.plugin.on_issue_action(&mut r.host, USB_OFFER, id);
    r.deliver();
}

#[test]
fn the_usb_link_is_offered_only_where_setting_it_up_would_help() {
    use CableAccess::{Allowed, NoRule, SeatOnly};
    let r = offered(Some(NoRule), false);
    let issue = offer(&r).expect("offered");
    assert_eq!((issue.kind.as_str(), issue.tell_dismiss, issue.actions[0].label.as_str()), ("info", true, "Set up"));
    for (access, rule) in [(Some(Allowed), false), (Some(Allowed), true), (Some(SeatOnly), false), (Some(NoRule), true), (None, false)] {
        assert!(offer(&offered(access, rule)).is_none(), "{access:?}, rule {rule}");
    }
}

#[test]
fn the_offer_waits_for_streams_and_the_checklist_and_leaves_with_the_cable() {
    for (streaming, starting) in [(true, false), (false, true)] {
        let mut r = Rig::linux();
        *r.outputs.status.lock().unwrap() = pieces(true, false);
        *r.link.cable.lock().unwrap() = Some(CableAccess::NoRule);
        (r.host.streaming, r.host.starting) = (streaming, starting);
        plug(&mut r, true);
        assert!(offer(&r).is_none());
    }
    let mut r = Rig::linux();
    *r.outputs.status.lock().unwrap() = pieces(true, false);
    *r.link.cable.lock().unwrap() = Some(CableAccess::NoRule);
    hear(&mut r, Event::SetupNeeded { showing: true });
    plug(&mut r, true);
    assert!(offer(&r).is_none(), "the checklist is up");
    hear(&mut r, Event::SetupNeeded { showing: false });
    assert!(offer(&r).is_some());
    plug(&mut r, false);
    assert!(offer(&r).is_none(), "unplugged");
    plug(&mut r, true);
    assert!(offer(&r).is_none(), "once a run");

    let mut r = offered(Some(CableAccess::NoRule), false);
    hear(&mut r, Event::StreamStartBegan);
    assert!(offer(&r).is_none(), "a stream is starting");
}

#[test]
fn set_up_on_the_offer_is_the_settings_rows_action_and_says_how_it_went() {
    for (answer, left) in [
        (SetupResult { ok: true, message: String::new(), command: None }, None),
        (SetupResult { ok: false, message: CANCELLED.into(), command: None }, None),
        (SetupResult { ok: false, message: "denied".into(), command: Some("sudo sh".into()) }, Some("Failed - denied")),
    ] {
        let mut r = offered(Some(CableAccess::NoRule), false);
        *r.outputs.answer.lock().unwrap() = Some(answer);
        press(&mut r, "set-up");
        assert_eq!(*r.outputs.actions.lock().unwrap(), vec![SetupAction::UsbRule { on: true }]);
        assert_eq!(offer(&r).map(|i| i.text.as_str()), left);
        assert_eq!(offer(&r).map(|i| i.kind.as_str()), left.map(|_| "warn"), "a failure is a warning");
        // Onboarding says this whenever it redraws; a failure stays up through it
        hear(&mut r, Event::SetupNeeded { showing: false });
        assert_eq!(offer(&r).map(|i| i.text.as_str()), left);
        assert_eq!(r.plugin.get_config()["usb_offer_dismissed"], json!(true), "answered, so never asked again");
    }
}

#[test]
fn a_closed_offer_stays_closed_over_a_restart_and_a_reset() {
    let mut r = offered(Some(CableAccess::NoRule), false);
    press(&mut r, "dismiss");
    let saved = r.plugin.get_config();
    assert_eq!(saved["usb_offer_dismissed"], json!(true));
    let mut next = Rig::linux();
    next.plugin.set_config(&saved).unwrap();
    next.plugin.set_config(&json!({})).unwrap();
    *next.outputs.status.lock().unwrap() = pieces(true, false);
    *next.link.cable.lock().unwrap() = Some(CableAccess::NoRule);
    plug(&mut next, true);
    assert!(offer(&next).is_none());
    next.ui("video", "reset-clicked", vec![]);
    assert_eq!(next.plugin.get_config()["usb_offer_dismissed"], json!(true));
}

#[test]
fn using_the_rows_button_takes_the_offer_down() {
    let mut r = offered(Some(CableAccess::NoRule), false);
    r.ui("virtual-camera", "usb-clicked", vec![]);
    assert!(offer(&r).is_none());
    assert_eq!(r.plugin.get_config()["usb_offer_dismissed"], json!(true));
}
