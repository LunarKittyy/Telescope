//! First-run checklist on the video stage: virtual camera, phone app, add a phone, start
//! streaming, pick Telescope in an app. It shows until the first stream has delivered frames and an app has read the
//! camera (or it was closed after that stream), then gets out of the way until setup_guide_requested opens it again;
//! the next one closes it.

use serde_json::{json, Value};
use std::sync::Arc;
use telescope_core::event::Event;
use telescope_core::i18n::{n_, tr, Fields};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo};
use telescope_core::ui::{CardSpec, SlintSource, UiEvent, UiSpec};
use telescope_core::host::RequestId;
use telescope_core::text::{app_font, Face, Weight, BODY_AVERAGE_CHAR};
use telescope_core::version::{release_asset_url, site_page};
use telescope_core::{BusSender, Host};

const PICK_TITLE: &str = n_("Pick Telescope in your app");
const LINUX_INSTALL_HINT: &str = n_("Install the v4l2loopback package. Fedora and Nobara: v4l2loopback (from RPM Fusion). Debian, Ubuntu and Arch: v4l2loopback-dkms.");

/// How far this computer's virtual camera is set up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VcamState {
    /// The camera is there for a stream to go to.
    pub ready: bool,
    /// Linux: the module is installed but not loaded, which the first stream does.
    pub installed: bool,
    /// Linux: why Secure Boot won't load it (SetupStatus::secure_boot).
    pub secure_boot: String,
    /// Linux: another app's cameras are loaded and Telescope's can't be added (SetupStatus::taken).
    pub taken: bool,
    /// Linux: the command that fixes it, to copy (installs the module, or enrols its key).
    pub command: String,
}

impl VcamState {
    fn to_json(&self) -> Value {
        json!({"ready": self.ready, "installed": self.installed, "secure_boot": self.secure_boot, "taken": self.taken, "command": self.command})
    }

    fn from_json(v: &Value) -> VcamState {
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        VcamState { ready: v.get("ready") == Some(&json!(true)), installed: v.get("installed") == Some(&json!(true)), secure_boot: text("secure_boot"), taken: v.get("taken") == Some(&json!(true)), command: text("command") }
    }
}

/// Checks this computer's virtual camera; run off the UI thread. None: nobody can tell (scenes).
pub type VcamCheck = Arc<dyn Fn() -> VcamState + Send + Sync>;

/// What the checklist's buttons do, each off the UI thread but usb_ready.
#[derive(Clone)]
pub struct Installers {
    /// Installs the virtual camera, saying how far it is: (whether it's there now, what went wrong).
    pub camera: Arc<dyn Fn(&dyn Fn(&str)) -> (bool, String) + Send + Sync>,
    /// The phone app is bundled and adb can put it on a phone.
    pub usb_ready: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Installs the phone app over USB; the error is what to tell the user.
    pub phone_app: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// The answer to a virtual camera check comes back on the bus as a RequestDone with this id.
const VCAM_CHECKED: RequestId = RequestId(u64::MAX - 1);
const VCAM_INSTALLED: RequestId = RequestId(u64::MAX - 2);
const APP_INSTALLED: RequestId = RequestId(u64::MAX - 3);
const VCAM_PROGRESS: RequestId = RequestId(u64::MAX - 4);

/// The lines a label's sizeHint gives this text at the body size, which the card's height follows on the stage.
fn hint_lines(text: &str, weight: Weight) -> u32 {
    app_font(weight).map_or(0, |font| Face::em(font, 13.0).qt_hint_lines(text, BODY_AVERAGE_CHAR))
}

pub struct Onboarding {
    phones: u32,
    vcam_ready: bool,
    vcam_checked: bool,
    /// What the last check found besides ready.
    vcam: VcamState,
    streaming: bool,
    streamed: bool,
    /// An app has read the virtual camera, or the checklist was closed with only that step left.
    picked: bool,
    source: String,
    asked: bool,
    check: Option<VcamCheck>,
    bus: Option<BusSender>,
    linux: bool,
    /// This system has no virtual camera at all (macOS): the step says so and doesn't hold the checklist open.
    no_vcam: bool,
    installers: Option<Installers>,
    /// The driver is installing, how far it is, and why it last didn't.
    vcam_busy: bool,
    vcam_progress: String,
    vcam_failed: String,
    /// The phone app is installing over USB, and what the last try came to: (text, kind), until something else changes.
    app_busy: bool,
    app_note: Option<(String, &'static str)>,
}

impl Onboarding {
    pub fn new(check: Option<VcamCheck>, bus: Option<BusSender>) -> Onboarding {
        Onboarding {
            phones: 0, vcam_ready: false, vcam_checked: false, vcam: VcamState::default(), streaming: false, streamed: false, picked: false,
            source: String::new(),
            asked: false, check, bus, linux: cfg!(target_os = "linux"), no_vcam: false, installers: None, vcam_busy: false, vcam_progress: String::new(), vcam_failed: String::new(),
            app_busy: false, app_note: None,
        }
    }

    pub fn with_installers(mut self, installers: Option<Installers>) -> Onboarding {
        self.installers = installers;
        self
    }

    pub fn without_virtual_camera(mut self, no_vcam: bool) -> Onboarding {
        self.no_vcam = no_vcam;
        self
    }

    /// _vcam_action on Windows.
    fn install_camera(&mut self, host: &mut dyn Host) {
        let (Some(installers), Some(bus)) = (self.installers.clone(), self.bus.clone()) else { return };
        self.vcam_busy = true;
        self.vcam_progress = tr("Installing…");
        self.vcam_failed.clear();
        self.render(host);
        std::thread::spawn(move || {
            let progress = |message: &str| bus.emit(Event::RequestDone { request: VCAM_PROGRESS, ok: true, message: message.into(), data: Value::Null });
            let (ready, detail) = reporting(&|| (installers.camera)(&progress)).unwrap_or_else(|stopped| (false, stopped));
            bus.emit(Event::RequestDone { request: VCAM_INSTALLED, ok: ready, message: detail, data: Value::Null });
        });
    }

    /// _install_apk.
    fn install_app(&mut self, host: &mut dyn Host) {
        let (Some(installers), Some(bus)) = (self.installers.clone(), self.bus.clone()) else { return };
        self.app_busy = true;
        self.app_note = None;
        self.render(host);
        std::thread::spawn(move || {
            let result = reporting(installers.phone_app.as_ref()).and_then(|done| done);
            let (ok, message) = (result.is_ok(), result.err().unwrap_or_default());
            bus.emit(Event::RequestDone { request: APP_INSTALLED, ok, message, data: Value::Null });
        });
    }

    fn check_virtual_camera(&mut self) {
        let (Some(check), Some(bus)) = (self.check.clone(), self.bus.clone()) else { return };
        std::thread::spawn(move || {
            let state = check();
            bus.emit(Event::RequestDone { request: VCAM_CHECKED, ok: state.ready, message: String::new(), data: state.to_json() });
        });
    }

    /// Whether the checklist shows now.
    pub fn needed(&self) -> bool {
        let has_device = self.phones > 0 || !self.source.is_empty();
        self.asked || !self.streaming && !(has_device && (self.vcam_ready || self.no_vcam) && self.streamed && (self.picked || self.no_vcam))
    }

    /// Only the last step is left: it can be closed without being asked for, since some cameras can't tell when an app reads them.
    fn only_picking_left(&self) -> bool {
        self.streamed && !self.picked && !self.no_vcam && !self.asked && self.needed()
    }

    /// The five steps as the card shows them.
    pub fn steps(&self) -> Vec<Value> {
        let step = |title: &str, text: String, kind: &str, done: bool, button: String, primary: bool| {
            let title = tr(title);
            json!({"title-lines": hint_lines(&title, Weight::SemiBold), "text-lines": hint_lines(&text, Weight::Regular), "title": title,
                   "text": text, "kind": if done && kind == "status_dim" { "status_ok" } else { kind },
                   "done": done, "button": button, "primary": primary, "busy": false, "tip": "", "command": "", "link": "", "url": ""})
        };
        // What a step says in a few words stays on the card, the way to do it goes in a tooltip
        let tipped = |mut s: Value, tip: String| {
            s["tip"] = json!(tip);
            s
        };
        let vcam = if self.no_vcam {
            tipped(step("Virtual camera", tr("Not on macOS yet"), "status_warn", true, String::new(), false),
                   tr("The picture shows in this window. Other apps can't use it as a camera on macOS yet."))
        } else if !self.vcam_checked {
            step("Virtual camera", tr("Checking…"), "status_dim", false, String::new(), false)
        } else if self.vcam_ready && self.linux && self.vcam.installed {
            tipped(step("Virtual camera", tr("Installed."), "status_dim", true, String::new(), false),
                   tr("The first stream switches it on, which asks for your password."))
        } else if self.vcam_ready {
            step("Virtual camera", tr("Installed."), "status_dim", true, String::new(), false)
        } else if self.linux {
            let secure_boot = (tr("How to get past Secure Boot"), "troubleshooting/virtual-camera-wont-load/#secure-boot");
            let (text, tip, (link, page)) = match self.vcam.secure_boot.as_str() {
                "pending" => (tr("Restart to finish"), tr("A blue screen comes up when the computer starts. Pick Enroll MOK, then Continue, then type the password you chose."), secure_boot),
                "unsigned" => (tr("Blocked by Secure Boot"), tr("Secure Boot only loads signed modules and this v4l2loopback isn't signed. The guide has the steps to sign it."), secure_boot),
                "not_enrolled" if self.vcam.command.is_empty() => (tr("Blocked by Secure Boot"),
                    tr("Secure Boot doesn't trust the key v4l2loopback is signed with yet. Enrol the key, then restart."), secure_boot),
                "not_enrolled" => (tr("Blocked by Secure Boot"),
                    tr("Secure Boot doesn't trust the key v4l2loopback is signed with yet. Run this, choose a password, restart and pick Enroll MOK on the blue screen."), secure_boot),
                _ if self.vcam.taken => (tr("Set up differently"), tr("Another app loaded v4l2loopback without Telescope's camera. Close that app, run this command, then check again."),
                    (tr("How to fix it"), "troubleshooting/virtual-camera-wont-load/#differently")),
                _ => (tr("Not installed"), tr(LINUX_INSTALL_HINT), (tr("What to install on your distro"), "troubleshooting/virtual-camera-wont-load/#package")),
            };
            let mut s = tipped(step("Virtual camera", text, "status_warn", false, tr("Check again"), false), tip);
            (s["link"], s["url"]) = (json!(link), json!(site_page(page)));
            s["command"] = json!(self.vcam.command);
            s
        } else if self.vcam_busy {
            let mut installing = step("Virtual camera", self.vcam_progress.clone(), "status_dim", false, tr("Install driver"), true);
            installing["busy"] = json!(true);
            installing
        } else if !self.vcam_failed.is_empty() {
            step("Virtual camera", tr("Didn't install: {detail}").field("detail", &self.vcam_failed), "status_err", false, tr("Try again"), true)
        } else {
            tipped(step("Virtual camera", tr("Not installed"), "status_dim", false, tr("Install driver"), true),
                   tr("Other apps see Telescope as a webcam through this driver. Installing it needs admin access."))
        };
        let no_phone = !self.source.is_empty() && !self.asked;
        let paired = self.phones > 0 || no_phone;
        let not_needed = |title: &str| tipped(step(title, tr("Not needed"), "status_dim", true, String::new(), false), tr("You picked a camera that isn't a phone."));
        let app = if no_phone {
            not_needed("Phone app")
        } else if paired {
            step("Phone app", tr("Installed."), "status_dim", true, String::new(), false)
        } else if self.app_busy {
            let mut installing = step("Phone app", tr("Installing over USB…"), "status_dim", false, tr("Install over USB"), false);
            installing["busy"] = json!(true);
            installing
        } else if let Some((text, kind)) = &self.app_note {
            step("Phone app", text.clone(), kind, false, tr("Install over USB"), false)
        } else {
            let usb = self.installers.as_ref().is_some_and(|i| (i.usb_ready)());
            let mut s = tipped(step("Phone app", tr("Scan to download"), "status_dim", false, if usb { tr("Install over USB") } else { String::new() }, false),
                   tr("Scan with the phone's camera and open Telescope.apk. Android asks to allow installs from the browser. If Play Protect warns about an unknown app, tap More details, then Install anyway. Install over USB skips that, but needs USB debugging on."));
            s["link"] = json!(tr("Using an iPhone?"));
            s
        };
        let pair = if no_phone {
            not_needed("Add your phone")
        } else if paired {
            step("Add your phone", tr("Paired."), "status_dim", true, String::new(), false)
        } else {
            tipped(step("Add your phone", tr("Not paired"), "status_dim", false, tr("Add a source"), true), tr("Open Telescope on the phone first."))
        };
        // Points at the real button rather than duplicating it, so people learn where it lives
        let start = if self.streamed {
            step("Start streaming", tr("Done."), "status_dim", true, String::new(), false)
        } else {
            tipped(step("Start streaming", tr("Top right of this window"), "status_dim", false, String::new(), false), tr("Click Start streaming in the top right corner of this window."))
        };
        let pick = if self.no_vcam {
            tipped(step(PICK_TITLE, tr("Not on macOS yet"), "status_dim", true, String::new(), false),
                   tr("The picture shows in this window. Other apps can't use it as a camera on macOS yet."))
        } else if self.picked {
            step(PICK_TITLE, tr("Done."), "status_dim", true, String::new(), false)
        } else {
            let tip = if self.linux {
                tr("Pick Telescope as the camera in Discord, Zoom or your browser, not OBS Virtual Camera. An app that was already open lists it once you open the app again.")
            } else {
                tr("Pick Telescope as the camera in Discord, Zoom or your browser. Quit an app that was already open fully (closing the window isn't enough if it's still in the tray) and open it again.")
            };
            tipped(step(PICK_TITLE, tr("Already open? Quit it and open it again."), "status_dim", false, String::new(), false), tip)
        };
        vec![vcam, app, pair, start, pick]
    }

    fn render(&self, host: &mut dyn Host) {
        let paired = self.phones > 0 || (!self.source.is_empty() && !self.asked);
        host.set_ui_props("card", &json!({"steps": self.steps(), "asked": self.asked, "closable": self.asked || self.only_picking_left(),
                                          "qr-shown": !paired, "visible": self.needed()}));
        host.emit(Event::SetupNeeded { showing: self.needed() });
    }
}

/// Runs an install so it always reports back, or its step stays on Installing….
fn reporting<T>(install: &(dyn Fn() -> T + Send + Sync)) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(install)).map_err(|panic| {
        let text = panic.downcast_ref::<String>().map(String::as_str).or(panic.downcast_ref::<&str>().copied());
        text.unwrap_or("the install stopped").to_string()
    })
}

/// The QR code's dark cells and size, shared with the other cards that show one.
pub use telescope_core::qr::encode as qr;

impl Plugin for Onboarding {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: "onboarding".into(),
            title: n_("Setup guide").into(),
            about: n_("Follow a step by step checklist until the first stream works.").into(),
            when_off: n_("Without the Setup guide plugin the setup checklist never shows, not even when nothing is set up yet.").into(),
            category: "extras".into(),
            icon: "check".into(),
            ..Default::default()
        }
    }

    fn setup(&mut self, _host: &mut dyn Host) {
        self.check_virtual_camera();
    }

    fn card(&mut self) -> Option<CardSpec> {
        let (cells, size) = qr(&release_asset_url("Telescope.apk"));
        let paired = self.phones > 0;
        Some(CardSpec {
            ui: UiSpec {
                source: SlintSource::Text(include_str!("../../ui/cards/onboarding.slint").into()),
                component: "OnboardingCard".into(),
                props: json!({"steps": self.steps(), "qr-cells": cells, "qr-size": size, "qr-shown": !paired, "closable": self.asked || self.only_picking_left(),
                              "visible": self.needed()}),
            },
            region: "center".into(),
        })
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.render(host);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        // What an install came to shows until the next redraw, as Python's _render goes back to the plain step
        let (note, failed) = (self.app_note.take(), std::mem::take(&mut self.vcam_failed));
        match event {
            Event::RequestDone { request, ok, data, .. } if *request == VCAM_CHECKED => {
                (self.vcam_checked, self.vcam_ready) = (true, *ok);
                self.vcam = VcamState::from_json(data);
            }
            Event::RequestDone { request, message, .. } if *request == VCAM_PROGRESS => {
                (self.app_note, self.vcam_progress) = (note, message.clone());
            }
            Event::RequestDone { request, ok, message, .. } if *request == VCAM_INSTALLED => {
                (self.vcam_checked, self.vcam_ready, self.vcam_busy) = (true, *ok, false);
                self.vcam_failed = if *ok { String::new() } else { message.clone() };
            }
            Event::RequestDone { request, ok, message, .. } if *request == APP_INSTALLED => {
                self.app_busy = false;
                self.app_note = Some(if *ok { (tr("Installed. Open Telescope on the phone for the next step."), "status_ok") } else { (message.clone(), "status_err") });
            }
            Event::PhonesChanged { count } => self.phones = *count,
            Event::SourceSelected { source_id } => self.source = source_id.clone(),
            Event::SetupGuideRequested => self.asked = !self.asked,
            Event::StreamStarted { .. } => {
                self.streaming = true;
                self.asked = false;
            }
            Event::StreamStopped => self.streaming = false,
            Event::StreamConnected { .. } if !self.streamed => {
                self.streamed = true;
                host.schedule_save();
            }
            Event::CameraWatched { watched: true } if !self.picked => {
                self.picked = true;
                host.schedule_save();
            }
            _ => {
                (self.app_note, self.vcam_failed) = (note, failed);
                return;
            }
        }
        self.render(host);
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        match (event.callback.as_str(), event.args.first().and_then(Value::as_i64)) {
            ("close", _) => {
                // Closed with only Pick Telescope left: the app may not be able to tell, so it counts as done
                if self.only_picking_left() {
                    self.picked = true;
                    host.schedule_save();
                }
                self.asked = false;
                self.vcam_failed.clear();
                self.render(host);
            }
            ("copy", _) => {
                if let Some(text) = event.args.first().and_then(Value::as_str) {
                    host.copy_text(text);
                }
            }
            // A stuck step's help page on the website
            ("open-url", _) => {
                if let Some(url) = event.args.first().and_then(Value::as_str).filter(|u| u.starts_with(&site_page(""))) {
                    host.open_url(url);
                }
            }
            // Add a source has the ways for an iPhone
            ("iphone", _) => host.emit(Event::AddIphoneRequested),
            ("step-clicked", Some(0)) if self.linux => {
                self.vcam_checked = false;
                self.render(host);
                self.check_virtual_camera();
            }
            ("step-clicked", Some(0)) => self.install_camera(host),
            ("step-clicked", Some(1)) => self.install_app(host),
            ("step-clicked", Some(2)) => host.emit(Event::AddPhoneRequested),
            _ => {}
        }
    }

    fn get_config(&self) -> Value {
        json!({"streamed": self.streamed, "picked": self.picked})
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.streamed = cfg.get("streamed") == Some(&Value::Bool(true));
        // Settings from before the step was there: whoever streamed then is past it
        self.picked = cfg.get("picked").map_or(self.streamed, |p| p == &Value::Bool(true));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::testing::FakeHost;

    /// The plugin on its own, its card drawn once, for the tests.
    struct Env {
        o: Onboarding,
        host: FakeHost,
    }

    impl Env {
        fn new() -> Env {
            let mut env = Env { o: Onboarding::new(None, None), host: FakeHost::new() };
            env.o.linux = true;
            env.o.on_plugins_ready(&mut env.host);
            env
        }

        fn windows() -> Env {
            let mut env = Env::new();
            env.o.linux = false;
            env
        }

        fn event(&mut self, event: Event) {
            self.o.on_event(&mut self.host, &event);
        }

        fn vcam(&mut self, ready: bool, detail: &str) {
            let request = if detail.is_empty() { VCAM_CHECKED } else { VCAM_INSTALLED };
            self.event(Event::RequestDone { request, ok: ready, message: detail.into(), data: Value::Null });
        }

        fn ready_and_streamed(&mut self) {
            self.o.set_config(&json!({"streamed": true})).unwrap();
            self.vcam(true, "");
        }

        fn close(&mut self) {
            self.o.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: "close".into(), args: vec![] });
        }

        /// The properties the card last got.
        fn card(&self) -> Value {
            let last = self.host.calls.iter().rev().find_map(|c| c.strip_prefix("set_ui_props card ")).expect("a redraw");
            serde_json::from_str(last).unwrap()
        }

        fn shown(&self) -> bool {
            self.card()["visible"] == true
        }

        fn qr(&self) -> bool {
            self.card()["qr-shown"] == true
        }

        /// The close button shows when the card has an action, which it does while asked.
        fn close_button(&self) -> bool {
            self.card()["asked"] == true
        }

        fn step(&self, i: usize) -> Value {
            self.card()["steps"][i].clone()
        }

        fn needed(&self) -> Vec<bool> {
            self.host.events.iter().filter_map(|e| match e { Event::SetupNeeded { showing } => Some(*showing), _ => None }).collect()
        }
    }

    #[test]
    fn starts_as_a_checklist_with_nothing_done() {
        let env = Env::new();
        assert!(env.shown());
        assert_eq!(env.needed().last(), Some(&true));
        assert_eq!(env.step(0)["text"], "Checking…");
        assert_eq!(env.step(2)["button"], "Add a source");
        assert!(env.qr());
        assert!((0..4).all(|i| env.step(i)["done"] == false));
    }

    #[test]
    fn missing_v4l2loopback_says_which_package() {
        let mut env = Env::new();
        env.vcam(false, "");
        assert!(env.step(0)["tip"].as_str().unwrap().contains("RPM Fusion"));
        assert!(env.step(0)["tip"].as_str().unwrap().contains("v4l2loopback-dkms"));
        assert_eq!(env.step(0)["button"], "Check again");
        assert!(env.step(0)["url"].as_str().unwrap().ends_with("#package"), "a link to what to install");
    }

    #[test]
    fn without_a_virtual_camera_the_step_says_so_and_the_checklist_can_finish() {
        let mut env = Env::new();
        env.o.no_vcam = true;
        env.o.set_config(&json!({"streamed": true})).unwrap();
        env.event(Event::PhonesChanged { count: 1 });
        assert_eq!(env.step(0)["text"], "Not on macOS yet");
        assert_eq!(env.step(0)["button"], "");
        assert!(!env.o.needed(), "nothing left to do");
    }

    #[test]
    fn windows_offers_to_install_the_driver() {
        let mut env = Env::windows();
        env.vcam(false, "");
        assert_eq!(env.step(0)["button"], "Install driver");
        env.vcam(false, "access denied");
        assert!(env.step(0)["text"].as_str().unwrap().contains("access denied"));
        assert_eq!(env.step(0)["kind"], "status_err");
        assert_eq!(env.step(0)["button"], "Try again");
        // A redraw for anything else goes back to the plain step, as Python's _render does
        env.event(Event::PhonesChanged { count: 1 });
        assert_eq!(env.step(0)["button"], "Install driver");
    }

    #[test]
    fn add_phone_goes_through_the_bus() {
        let mut env = Env::new();
        env.o.on_ui(&mut env.host, &UiEvent { ui: "card".into(), callback: "step-clicked".into(), args: vec![json!(2)] });
        assert_eq!(env.host.events.iter().filter(|e| matches!(e, Event::AddPhoneRequested)).count(), 1);
    }

    #[test]
    fn checklist_steps_aside_after_the_first_stream() {
        let mut env = Env::new();
        env.vcam(true, "");
        env.event(Event::PhonesChanged { count: 1 });
        assert!(env.shown(), "paired and ready, but step 4 still points at Start streaming");
        assert_eq!(env.step(2)["done"], true);
        assert!(env.step(3)["tip"].as_str().unwrap().contains("top right"));
        env.event(Event::StreamStarted { url: "url".into() });
        env.event(Event::StreamConnected { source_id: String::new() });
        env.event(Event::CameraWatched { watched: true });
        env.event(Event::StreamStopped);
        assert!(!env.shown());
        assert_eq!(env.needed().last(), Some(&false));
        assert_eq!(env.o.get_config(), json!({"streamed": true, "picked": true}));
    }

    #[test]
    fn without_an_app_reading_the_camera_the_last_step_waits_and_can_be_closed() {
        let mut env = Env::new();
        env.vcam(true, "");
        env.event(Event::PhonesChanged { count: 1 });
        assert_eq!(env.step(4)["text"], "Already open? Quit it and open it again.");
        assert!(env.card()["closable"] == false, "nothing to close before the first stream");
        env.event(Event::StreamStarted { url: "url".into() });
        assert!(!env.shown(), "the checklist never covers a stream");
        env.event(Event::StreamConnected { source_id: String::new() });
        env.event(Event::StreamStopped);
        assert!(env.shown(), "no app has read the camera yet");
        assert_eq!((env.step(3)["done"].as_bool(), env.step(4)["done"].as_bool()), (Some(true), Some(false)));
        assert!(env.card()["closable"] == true);
        env.close();
        assert!(!env.shown());
        assert_eq!(env.o.get_config(), json!({"streamed": true, "picked": true}), "closed counts as done, as some cameras can't tell");
    }

    #[test]
    fn settings_from_before_the_last_step_count_it_as_done() {
        let mut o = Onboarding::new(None, None);
        o.set_config(&json!({"streamed": true})).unwrap();
        assert!(o.picked);
        o.set_config(&json!({"streamed": false})).unwrap();
        assert!(!o.picked);
        o.set_config(&json!({"streamed": true, "picked": false})).unwrap();
        assert!(!o.picked);
    }

    #[test]
    fn the_iphone_link_opens_add_a_source() {
        let mut env = Env::new();
        assert_eq!(env.step(1)["link"], "Using an iPhone?");
        env.o.on_ui(&mut env.host, &UiEvent { ui: "card".into(), callback: "iphone".into(), args: vec![] });
        assert!(env.host.events.iter().any(|e| matches!(e, Event::AddIphoneRequested)));
        assert!(!env.host.events.iter().any(|e| matches!(e, Event::AddPhoneRequested)));
    }

    fn linux_vcam(env: &mut Env, state: VcamState) {
        env.event(Event::RequestDone { request: VCAM_CHECKED, ok: state.ready, message: String::new(), data: state.to_json() });
    }

    #[test]
    fn linux_tells_installed_from_loaded_from_blocked() {
        let mut env = Env::new();
        linux_vcam(&mut env, VcamState { ready: true, installed: true, ..Default::default() });
        assert_eq!((env.step(0)["text"].as_str(), env.step(0)["done"].as_bool()), (Some("Installed."), Some(true)));
        assert!(env.step(0)["tip"].as_str().unwrap().contains("password"), "the first stream loads it");
        let command = "sudo mokutil --import /var/lib/dkms/mok.pub";
        linux_vcam(&mut env, VcamState { secure_boot: "not_enrolled".into(), command: command.into(), ..Default::default() });
        assert_eq!((env.step(0)["text"].as_str(), env.step(0)["kind"].as_str()), (Some("Blocked by Secure Boot"), Some("status_warn")));
        assert_eq!(env.step(0)["command"], command);
        assert!(env.step(0)["url"].as_str().unwrap().ends_with("#secure-boot"), "a link to the steps");
        assert_eq!(env.step(0)["button"], "Check again");
        linux_vcam(&mut env, VcamState { taken: true, command: "sudo modprobe -r v4l2loopback".into(), ..Default::default() });
        assert_eq!((env.step(0)["text"].as_str(), env.step(0)["command"].as_str()), (Some("Set up differently"), Some("sudo modprobe -r v4l2loopback")));
        linux_vcam(&mut env, VcamState { secure_boot: "pending".into(), ..Default::default() });
        assert_eq!(env.step(0)["text"], "Restart to finish");
        linux_vcam(&mut env, VcamState { command: "sudo apt install v4l2loopback-dkms".into(), ..Default::default() });
        assert_eq!((env.step(0)["text"].as_str(), env.step(0)["command"].as_str()), (Some("Not installed"), Some("sudo apt install v4l2loopback-dkms")));
    }

    #[test]
    fn a_stuck_steps_link_opens_its_help_page_and_nothing_else() {
        let mut env = Env::new();
        let open = |env: &mut Env, url: &str| env.o.on_ui(&mut env.host, &UiEvent { ui: "card".into(), callback: "open-url".into(), args: vec![json!(url)] });
        open(&mut env, "https://example.org/");
        assert!(!env.host.calls.iter().any(|c| c.contains("example.org")), "{:?}", env.host.calls);
        open(&mut env, &site_page("troubleshooting/virtual-camera-wont-load/#package"));
        assert!(env.host.calls.iter().any(|c| c.contains("virtual-camera-wont-load")), "{:?}", env.host.calls);
    }

    #[test]
    fn copy_puts_the_command_on_the_clipboard() {
        let mut env = Env::new();
        env.o.on_ui(&mut env.host, &UiEvent { ui: "card".into(), callback: "copy".into(), args: vec![json!("sudo modprobe x")] });
        assert!(env.host.calls.iter().any(|c| c.contains("sudo modprobe x")), "{:?}", env.host.calls);
    }

    #[test]
    fn a_saved_first_stream_keeps_the_checklist_away() {
        let mut env = Env::new();
        env.ready_and_streamed();
        env.event(Event::PhonesChanged { count: 1 });
        assert!(!env.shown());
        env.event(Event::PhonesChanged { count: 0 });
        assert!(env.shown(), "every phone removed: back to the checklist");
    }

    #[test]
    fn a_paired_phone_alone_is_not_enough_without_the_camera() {
        let mut env = Env::new();
        env.event(Event::PhonesChanged { count: 1 });
        env.vcam(false, "");
        assert!(env.shown());
        assert_eq!(env.step(1)["done"], true);
        assert!(!env.qr());
    }

    #[test]
    fn a_stream_source_stands_in_for_the_phone_steps() {
        let mut env = Env::new();
        env.ready_and_streamed();
        env.event(Event::SourceSelected { source_id: "browser".into() });
        assert!(!env.shown(), "no phone, but nothing left to set up");
        assert_eq!(env.step(2)["text"], "Not needed");
        assert!(!env.qr());
        env.event(Event::SourceSelected { source_id: String::new() });
        assert!(env.shown());
    }

    #[test]
    fn the_help_button_brings_the_phone_steps_back_until_closed() {
        let mut env = Env::new();
        env.ready_and_streamed();
        env.event(Event::SourceSelected { source_id: "browser".into() });
        assert!(!env.shown() && !env.close_button());
        env.event(Event::SetupGuideRequested);
        assert!(env.shown());
        assert_eq!(env.needed().last(), Some(&true));
        assert_eq!(env.step(2)["button"], "Add a source", "not Not needed: a phone is why they asked");
        assert!(env.qr() && env.close_button());
        env.close();
        assert!(!env.shown());
        assert_eq!(env.needed().last(), Some(&false));
        assert_eq!(env.step(2)["text"], "Not needed");
        env.event(Event::SetupGuideRequested);
        env.event(Event::SetupGuideRequested);
        assert!(!env.shown(), "the same button closes it");
    }

    #[test]
    fn a_stream_starting_closes_the_guide() {
        let mut env = Env::new();
        env.ready_and_streamed();
        env.event(Event::PhonesChanged { count: 1 });
        env.event(Event::SetupGuideRequested);
        assert!(env.shown());
        env.event(Event::StreamStarted { url: "url".into() });
        assert!(!env.shown());
        env.event(Event::StreamStopped);
        assert!(!env.shown());
    }

    #[test]
    fn streaming_hides_the_checklist() {
        let mut env = Env::new();
        env.event(Event::StreamStarted { url: "url".into() });
        assert!(!env.shown());
        assert_eq!(env.needed().last(), Some(&false));
        env.event(Event::StreamStopped);
        assert!(env.shown());
    }

    #[test]
    fn the_qr_code_is_this_releases_download_link() {
        let card = Onboarding::new(None, None).card().unwrap();
        let (cells, size) = qr(&release_asset_url("Telescope.apk"));
        assert_eq!((card.ui.props["qr-cells"].clone(), card.ui.props["qr-size"].clone()), (json!(cells), json!(size)));
    }

    #[test]
    fn the_qr_code_has_the_cells_pythons_qrcode_draws() {
        // (size, dark cells, sum of their indexes) from qrcode.QRCode(ERROR_CORRECT_L).modules in Python
        for (data, want) in [("https://github.com/LunarKittyy/Telescope/releases/download/nightly/Telescope.apk", (37, 704, 483140)), ("telescope://pair?x=1", (25, 324, 102703)), ("hello", (21, 230, 49898))] {
            let (cells, size) = qr(data);
            assert_eq!((size, cells.len(), cells.iter().sum::<usize>()), want, "{data}");
        }
    }

    fn event(o: &mut Onboarding, host: &mut FakeHost, e: Event) {
        o.on_event(host, &e);
    }

    fn checked(ready: bool) -> (Onboarding, FakeHost) {
        let (mut o, mut host) = (Onboarding::new(None, None), FakeHost::new());
        event(&mut o, &mut host, Event::RequestDone { request: VCAM_CHECKED, ok: ready, message: String::new(), data: Value::Null });
        (o, host)
    }

    fn installers(usb: bool, camera: (bool, &'static str), app: Result<(), &'static str>) -> Option<Installers> {
        Some(Installers {
            camera: Arc::new(move |progress| {
                progress("Waiting");
                (camera.0, camera.1.to_string())
            }),
            usb_ready: Arc::new(move || usb),
            phone_app: Arc::new(move || app.map_err(String::from)),
        })
    }

    fn step_of(o: &Onboarding, i: usize) -> Value {
        o.steps()[i].clone()
    }

    #[test]
    fn usb_install_is_offered_only_with_a_bundled_apk_and_adb() {
        let (o, _) = checked(false);
        assert_eq!(step_of(&o, 1)["button"], "");
        let (o, _) = checked(false);
        let o = o.with_installers(installers(false, (true, ""), Ok(())));
        assert_eq!(step_of(&o, 1)["button"], "");
        let (o, _) = checked(false);
        let o = o.with_installers(installers(true, (true, ""), Ok(())));
        assert_eq!(step_of(&o, 1)["button"], "Install over USB");
    }

    fn click(o: &mut Onboarding, host: &mut FakeHost, step: i64) {
        o.on_ui(host, &UiEvent { ui: "card".into(), callback: "step-clicked".into(), args: vec![json!(step)] });
    }

    /// A checklist whose installs report back on a bus of its own.
    fn installing(camera: (bool, &'static str), app: Result<(), &'static str>) -> (Onboarding, FakeHost, telescope_core::EventBus) {
        let bus = telescope_core::EventBus::new();
        let (mut o, mut host) = (Onboarding::new(None, Some(bus.sender())).with_installers(installers(true, camera, app)), FakeHost::new());
        o.linux = false;
        event(&mut o, &mut host, Event::RequestDone { request: VCAM_CHECKED, ok: false, message: String::new(), data: Value::Null });
        (o, host, bus)
    }

    fn answer(o: &mut Onboarding, host: &mut FakeHost, bus: &telescope_core::EventBus) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < until {
            if let Some(e) = bus.next() {
                return event(o, host, e);
            }
            std::thread::yield_now();
        }
        panic!("no answer");
    }

    #[test]
    fn usb_install_reports_a_missing_phone() {
        let (mut o, mut host, bus) = installing((true, ""), Err("No phone found over USB."));
        click(&mut o, &mut host, 1);
        let busy = step_of(&o, 1);
        assert_eq!((busy["text"].as_str(), busy["busy"].as_bool()), (Some("Installing over USB…"), Some(true)));
        answer(&mut o, &mut host, &bus);
        let failed = step_of(&o, 1);
        assert_eq!((failed["text"].as_str(), failed["kind"].as_str(), failed["busy"].as_bool()), (Some("No phone found over USB."), Some("status_err"), Some(false)));
    }

    #[test]
    fn a_phone_app_installed_over_usb_says_what_comes_next_until_something_changes() {
        let (mut o, mut host, bus) = installing((true, ""), Ok(()));
        click(&mut o, &mut host, 1);
        answer(&mut o, &mut host, &bus);
        assert_eq!(step_of(&o, 1)["text"], "Installed. Open Telescope on the phone for the next step.");
        assert_eq!(step_of(&o, 1)["kind"], "status_ok");
        event(&mut o, &mut host, Event::StreamStopped);
        assert!(step_of(&o, 1)["tip"].as_str().unwrap().starts_with("Scan with the phone's camera"));
    }

    #[test]
    fn the_driver_installs_from_the_checklist_and_says_why_it_didnt() {
        let (mut o, mut host, bus) = installing((false, "Refused"), Ok(()));
        click(&mut o, &mut host, 0);
        let busy = step_of(&o, 0);
        assert_eq!((busy["text"].as_str(), busy["busy"].as_bool()), (Some("Installing…"), Some(true)));
        answer(&mut o, &mut host, &bus);
        let waiting = step_of(&o, 0);
        assert_eq!((waiting["text"].as_str(), waiting["busy"].as_bool()), (Some("Waiting"), Some(true)), "how far it is shows meanwhile");
        answer(&mut o, &mut host, &bus);
        let failed = step_of(&o, 0);
        assert_eq!((failed["text"].as_str(), failed["kind"].as_str(), failed["button"].as_str()), (Some("Didn't install: Refused"), Some("status_err"), Some("Try again")));

        let (mut o, mut host, bus) = installing((true, ""), Ok(()));
        click(&mut o, &mut host, 0);
        answer(&mut o, &mut host, &bus);
        answer(&mut o, &mut host, &bus);
        assert_eq!(step_of(&o, 0)["done"], true);
    }

    #[test]
    fn an_install_that_stops_still_reports_back() {
        let (mut o, mut host, bus) = installing((true, ""), Ok(()));
        o.installers = Some(Installers { camera: Arc::new(|_| panic!("boom")), usb_ready: Arc::new(|| true), phone_app: Arc::new(|| panic!("no adb")) });
        click(&mut o, &mut host, 0);
        answer(&mut o, &mut host, &bus);
        assert_eq!((step_of(&o, 0)["text"].as_str(), step_of(&o, 0)["busy"].as_bool()), (Some("Didn't install: boom"), Some(false)));
        click(&mut o, &mut host, 1);
        answer(&mut o, &mut host, &bus);
        assert_eq!((step_of(&o, 1)["text"].as_str(), step_of(&o, 1)["busy"].as_bool()), (Some("no adb"), Some(false)));
    }
}
