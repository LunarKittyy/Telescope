//! The window-less modes: pairing from a terminal, a headless stream and the config snapshot, for testing and measuring.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use telescope_core::config::ConfigFile;
use telescope_core::link::{PhoneSession, RoutePrefs, StreamRequest};
use telescope_core::services::Services;
use telescope_core::source::Phones;
use telescope_core::stats::Hub;
use telescope_core::Value;
use telescope_core::media::OpenStop;
use telescope_shell::worker::{Opened, StreamWorker, WorkerEvent, WorkerSetup};
use telescope_shell::WindowOptions;

pub struct Args {
    pub usb: bool,
    pub package: String,
    pub device: Option<String>,
    pub vaapi: bool,
    pub seconds: u64,
    pub route: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub autostart: bool,
    pub quit_after: Option<u64>,
}

impl Args {
    fn prefs(&self) -> RoutePrefs {
        RoutePrefs { usb: self.route != "wifi", network: self.route != "usb" }
    }

    fn request(&self) -> StreamRequest {
        StreamRequest { width: self.width, height: self.height, fps: self.fps, camera_off: false, h264: false, overdrive: false }
    }

    pub fn window(&self, snapshot: Option<String>, minimized: bool, on_shown: Option<telescope_shell::ShownHook>) -> WindowOptions {
        WindowOptions {
            prefs: self.prefs(),
            request: self.request(),
            hardware_decode: self.vaapi,
            package: self.package.clone(),
            autostart: self.autostart,
            quit_after: self.quit_after,
            snapshot,
            minimized,
            on_shown,
            // A launch during the shutdown waits and takes over, rather than asking a window that is going to show itself
            on_closing: Some(crate::closing),
        }
    }
}

fn load_phones(services: &Services) -> (ConfigFile, Phones) {
    let file = ConfigFile::default();
    let cfg = file.load();
    let phones = Phones::from_section(cfg.pointer("/plugin_configs/connection"), || services.link.new_identity());
    (file, phones)
}

pub fn pair(args: &Args, services: &Services) -> Result<(), String> {
    let (file, mut phones) = load_phones(services);
    services.link.configure_presence(&phones.computer_id, &telescope_system::version::display_version(), &phones.phones);
    let offer = services.link.pair(&phones.computer_id, &phones.computer_name)?;
    let code = qrcode::QrCode::new(offer.payload().as_bytes()).map_err(|e| e.to_string())?;
    println!("{}", code.render::<qrcode::render::unicode::Dense1x2>().quiet_zone(true).build());
    println!("Scan this with the Telescope app (port {}), or wait for the USB offer.", offer.port());
    if args.usb {
        println!("USB offer to {}: {} phone(s) took it", args.package, offer.offer_over_usb(&args.package));
    }
    let until = Instant::now() + Duration::from_secs(120);
    let phone = loop {
        if let Some(p) = offer.poll() {
            break p;
        }
        if Instant::now() > until {
            return Err("No phone paired within 2 minutes".into());
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    println!("Paired with {} ({})", phone.name, phone.id);
    phones.add_phone(phone);
    let saved = file.update(|cfg| record_pairing(cfg, phones.to_section(), phones.selected_phone.clone()));
    if saved { Ok(()) } else { Err(format!("Couldn't save {}", file.path().display())) }
}

/// The paired phones into a config, which may not have a plugin_configs object yet.
fn record_pairing(cfg: &mut Value, section: Value, selected: Option<String>) {
    if !cfg.get("plugin_configs").is_some_and(Value::is_object) {
        cfg["plugin_configs"] = serde_json::json!({});
    }
    cfg["plugin_configs"]["connection"] = section;
    cfg["selected_device"] = selected.map_or(Value::Null, Value::String);
}

/// What the stream's worker says, on the terminal.
fn say(event: WorkerEvent, session: &dyn PhoneSession) {
    match event {
        WorkerEvent::Status(_, text) => eprintln!("{text}"),
        WorkerEvent::Running(running) => println!("{}", running.sentence()),
        WorkerEvent::NeedsKeyframe => {
            if let Some(controls) = session.controls() {
                controls.send(&serde_json::json!({"action": "keyframe"}));
            }
        }
        _ => {}
    }
}

fn session_for(args: &Args, services: &Services) -> Result<Arc<dyn PhoneSession>, String> {
    let (_, phones) = load_phones(services);
    let phone = phones.selected().ok_or("No phone paired yet: run `telescope-rs pair` first")?;
    if args.route != "usb" {
        std::thread::sleep(Duration::from_millis(1500)); // give mDNS a moment to hear the phone
    }
    services.link.resolve(phone, args.prefs()).map(Arc::from).map_err(|e| format!("Can't reach {}: {e:?}", phone.name))
}

pub fn stream(args: &Args, services: &Services) -> Result<(), String> {
    let started = Instant::now();
    let session = session_for(args, services)?;
    println!("Route: {} (found in {} ms)", session.describe(), started.elapsed().as_millis());
    session.start(args.request())?;
    println!("Phone streaming after {} ms", started.elapsed().as_millis());
    let (opened, said) = (session.clone(), session.clone());
    let setup = WorkerSetup { label: "stream".into(), url: session.video_url(), fps: args.fps, slot: 0, source_id: "stream".into(), hardware_decode: args.vaapi, hardware_default: false,
        opener: Arc::new(move |stop: &OpenStop| opened.open_video_stoppable(stop).map(|video| Opened::of_session(&*opened, video))),
        width: None, height: None, canvas: (None, None), plugin_source: false, waiting_text: None, vision: None, steps: Vec::new(), gate: None, idle: None };
    let slot = services.media.stream_frames().ok_or("no frames in this build")?.new_slot();
    let worker = StreamWorker::start(setup, services.media.clone(), services.outputs.clone(), slot, Arc::new(move |event| say(event, &*said)))?;
    let until = Instant::now() + Duration::from_secs(args.seconds);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_secs(1).min(until.saturating_duration_since(Instant::now())));
        // Asking also keeps the phone counting this computer as its viewer
        let _ = session.state();
        if let Some(stream) = Hub::shared().snapshot().sources.first() {
            let decode = stream.series.decode_ms.last().copied().unwrap_or_default();
            println!("{:.1} fps {:.1} Mbps decode {decode:.2} ms/frame {}", stream.now.decoded_fps, stream.now.mbps, services.media.decoding_status().backends.join(", "));
        }
    }
    worker.stop();
    let _ = session.stop();
    session.release();
    Ok(())
}

/// Sends one /v1/control body to the streaming phone and prints what /v1/state says afterwards for its action.
pub fn control(args: &Args, services: &Services, body: &str) -> Result<(), String> {
    let session = session_for(args, services)?;
    let body: Value = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let action = body.get("action").and_then(|a| a.as_str()).unwrap_or("").to_string();
    let before = session.state()?;
    session.send(&body)?;
    std::thread::sleep(Duration::from_millis(700));
    let after = session.state()?;
    println!("{action}: {} -> {}", before.get(&action).unwrap_or(&Value::Null), after.get(&action).unwrap_or(&Value::Null));
    session.release();
    Ok(())
}

/// NOW, 28 October 2026, for what the app forgets after a while.
pub const SNAPSHOT_NOW: f64 = 1793188800.0;

/// No virtual cameras to touch, for config-snapshot.
pub struct NoCameras;

impl telescope_core::output::Outputs for NoCameras {
    fn slots(&self) -> Vec<telescope_core::output::Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<telescope_core::PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn telescope_core::output::VideoOutput>, String> {
        Err("no cameras in a snapshot".into())
    }
}

/// No servers, and the address quiet_sign gives the On Air sign, for config-snapshot.
pub struct NoServers;

impl telescope_core::web::Web for NoServers {
    fn addresses(&self) -> Vec<String> {
        vec!["192.168.1.20".into()]
    }
    fn certificate(&self, _folder: &Path, _hosts: &[String]) -> Result<telescope_core::web::Certificate, String> {
        Err("no servers in a snapshot".into())
    }
    fn serve(&self, _certificate: &telescope_core::web::Certificate, _serve: &telescope_core::web::Serve, _handler: Arc<dyn telescope_core::web::PageHandler>) -> Result<Box<dyn telescope_core::web::WebServer>, String> {
        Err("no servers in a snapshot".into())
    }
}

/// A throwaway profile for config-snapshot, with the environment pointed at it, before anything reads a folder.
pub fn snapshot_profile() -> Result<std::path::PathBuf, String> {
    let scratch = leave_the_profile();
    std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    Ok(scratch)
}

/// Points the environment at a profile that isn't there, so nothing here can read or change the person's own.
fn leave_the_profile() -> std::path::PathBuf {
    let scratch = std::env::temp_dir().join(format!("telescope-rs-config-snapshot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    // Only this thread runs yet, so changing the environment can't race anything
    std::env::set_var(telescope_core::config::DEV_PROFILE_ENV, &scratch);
    for (name, folder) in [("XDG_CONFIG_HOME", "xdg"), ("XDG_DATA_HOME", "xdg-data"), ("APPDATA", "appdata"), ("LOCALAPPDATA", "localappdata")] {
        std::env::set_var(name, scratch.join(folder));
    }
    scratch
}

/// Compiles a start's windows into their files. `words` is nothing for a fresh start's, which a package has beside its program, or the folder
/// and the cards a running Telescope passes on (shell's next_start.rs), or `mine` for the main window of this person's next start, which the
/// updater asks the version it just put in for.
pub fn save_windows(words: &[String], services: impl FnOnce() -> Arc<Services>) -> Result<(), String> {
    use telescope_shell::saved;
    if words == ["mine"] {
        crate::use_own_profile();
        let cfg = telescope_core::config::ConfigFile::default().load();
        saved::use_usual_folder();
        leave_the_profile();
        return telescope_shell::window::save_own_window(&services(), &cfg);
    }
    leave_the_profile();
    let cards = match words {
        [] => {
            let folder = saved::shipped_folder();
            let beside = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("ui-kit");
            if folder.parent() != Some(beside.as_path()) {
                return Err(format!("The windows a package comes with go in its ui-kit folder, and {} isn't one", beside.display()));
            }
            // Whatever an earlier build left there isn't this one's
            let _ = std::fs::remove_dir_all(&folder);
            saved::use_folder(Some(folder));
            serde_json::Value::Null
        }
        [folder, cards] => {
            telescope_core::priority::behind_the_frames();
            saved::use_folder(Some(folder.into()));
            serde_json::from_str(cards).map_err(|e| format!("These aren't cards: {e}"))?
        }
        _ => return Err("Usage: telescope-rs save-windows [mine | FOLDER CARDS]".into()),
    };
    telescope_shell::window::save_windows(&services(), &cards)
}

/// Starts `save-windows` for a running Telescope, hidden.
pub fn start_saving_windows(folder: &Path, cards: &str) -> std::io::Result<std::process::Child> {
    // Not start_command: this one ends before the program does, so an AppImage's own mount will do
    let program = telescope_core::system::current_exe()?;
    let mut command = std::process::Command::new(&program);
    command.arg("save-windows").arg(folder).arg(cards).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    // What start.sh and AppRun add on a system without libva or fontconfig, which this run has to load and never uses
    #[cfg(target_os = "linux")]
    if let Some(lib) = program.parent().map(|dir| dir.join("lib")) {
        let own = std::env::var_os("LD_LIBRARY_PATH");
        let folders = own.iter().flat_map(std::env::split_paths).chain([lib.join("fallback"), lib.join("fallback-fonts")]);
        if let Ok(all) = std::env::join_paths(folders) {
            command.env("LD_LIBRARY_PATH", all);
        }
    }
    command.spawn()
}

/// Prints what the real window, with every built-in plugin, makes of a config fixture folder, in the shape of its expected.json.
pub fn config_snapshot(folder: Option<&str>, services: Arc<Services>, scratch: &Path) -> Result<(), String> {
    use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
    let folder = Path::new(folder.ok_or("Usage: telescope-rs config-snapshot <fixture folder>")?);
    if !folder.is_dir() {
        return Err(format!("{} isn't a folder", folder.display()));
    }
    let source = folder.join(CONFIG_FILENAME);
    let file = scratch.join(CONFIG_FILENAME);
    if source.exists() {
        std::fs::copy(&source, &file).map_err(|e| e.to_string())?;
    }
    telescope_shell::offscreen::install();
    let window = telescope_shell::window::build_app(ConfigFile::at(&file), services, None)?;
    window.process();
    let plugins: Vec<String> = {
        let mut state = window.state.borrow_mut();
        state.save_now();
        state.file.settle();
        state.slots.iter().map(|s| s.info.name.clone()).filter(|n| !n.is_empty()).collect()
    };
    let result = telescope_core::snapshot::result(folder, scratch, &plugins).map_err(|e| e.to_string());
    let _ = std::fs::remove_dir_all(scratch);
    print!("{}", telescope_core::snapshot::dump(&result?));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_pairing_is_saved_even_when_the_config_has_no_plugin_section() {
        for mut cfg in [json!({}), json!({"plugin_configs": 3}), json!({"plugin_configs": {"setup": {}}, "language": "sv"})] {
            record_pairing(&mut cfg, json!({"phones": [1]}), Some("phone".into()));
            assert_eq!(cfg["plugin_configs"]["connection"], json!({"phones": [1]}));
            assert_eq!(cfg["selected_device"], "phone");
        }
        let mut kept = json!({"plugin_configs": {"setup": {"limiter": false}}});
        record_pairing(&mut kept, json!({}), None);
        assert_eq!(kept["plugin_configs"]["setup"], json!({"limiter": false}), "the others stay");
    }
}
