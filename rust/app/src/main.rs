// No console window behind the app, as telescope.spec's console=False; a debug build keeps one for its logs
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! telescope-rs: the Rust rewrite of the Telescope desktop app, wiring every crate together.
//!
//!   telescope-rs                          the window
//!   telescope-rs pair [--usb]             pair a phone from the terminal (QR code, or the USB offer over adb)
//!   telescope-rs stream                   stream without a window, printing stats each second
//!   telescope-rs control JSON             send one /v1/control body to a streaming phone and show the state it changed
//!   telescope-rs snapshot OUT             save the window as a PPM once it has drawn, for comparing with the Qt one
//!   telescope-rs config-snapshot FOLDER   what this app makes of a config fixture, in the shape of its expected.json
//!   telescope-rs scenes OUT [ids]         every card, dialog and Settings page, drawn offscreen
//!   telescope-rs scenes OUT --card NAME   one plugin's card alone with settings (--config JSON, --config-lines FILE), for the site's clips
//!   telescope-rs effect NAME W H          raw RGBA frames on stdin through a plugin's picture change to stdout, for the site's clips
//!   telescope-rs camera-wait-screen OUT   the Windows 11 camera's built-in wait screen (build_windows.ps1 builds it into the DLL)
//!   telescope-rs save-windows             a fresh start's windows, compiled into the ui-kit folder of the package this program is in
//!   telescope-rs save-windows mine        the main window of this person's next start, for the updater before it restarts into a new version
//!   telescope-rs build-info               version, build, channel and commit as JSON, for the package checks
//!   telescope-rs dev [--keep] [--reset] [--plugin FOLDER ...]   the dev desktop, in a profile of its own (dev.rs)
//!
//! --autostart starts streaming once the window is up and --quit-after SECS closes it, for measuring.
//!
//! The app's own options: --action ID [NAME=VALUE ...] runs a shortcut action in the running copy, --list-actions
//! lists them, --minimized starts in the tray, --after-update and --restarted wait for the old copy to let go of
//! the lock, --moved-from FOLDER is the unzipped copy the installed one replaced, which it removes once it has started fine.

#[cfg(target_os = "linux")]
mod camera_check;
mod cli;
mod confirm;
mod dev;
mod effect_frames;
mod pictures;
mod scenes;

/// The translations built into the program (build.rs).
mod locale {
    include!(concat!(env!("OUT_DIR"), "/locale.rs"));
}

use std::path::PathBuf;
use std::sync::Arc;
use telescope_core::config::DEV_PROFILE_ENV;
use telescope_core::i18n::tr;
use telescope_core::services::Services;

/// Until the rewrite replaces the Python app, a source build keeps its settings in its own profile unless asked not to. A stamped
/// release is the real app: it takes over the real settings, phones and cameras.
fn use_own_profile() {
    let release = telescope_system::version::channel() != "dev";
    if release || std::env::var_os(DEV_PROFILE_ENV).is_some() || std::env::var("TELESCOPE_RS_REAL_CONFIG").as_deref() == Ok("1") {
        return;
    }
    let folder = std::env::var_os("TELESCOPE_RS_PROFILE").map(PathBuf::from)
        .unwrap_or_else(|| telescope_core::config::PathEnv::current().own_profile_folder());
    // Only this thread runs yet, so changing the environment can't race anything
    std::env::set_var(DEV_PROFILE_ENV, folder);
}

/// Hands the graphics card choices in Settings > Video to the code that opens cards, before any window does.
fn pick_graphics_card() {
    let cfg = telescope_core::config::ConfigFile::default().load();
    let video = &cfg["plugin_configs"]["setup"];
    // "" is Automatic, and only a saved choice makes it DirectX 12 first
    telescope_core::gpu_pick::set_choice(video["gpu_card"].as_str().unwrap_or_default());
    telescope_core::gpu_pick::set_dx12_first(telescope_core::gpu_pick::dx12_first_for(video["graphics_mode"].as_str().unwrap_or_default()));
}

/// The same without a window: cards the start guard skipped stay skipped, and nothing is marked.
fn pick_unmarked_card() {
    pick_graphics_card();
    telescope_core::gpu_marker::load_skipped(&telescope_core::config::config_path().parent().map(PathBuf::from).unwrap_or_default());
}

/// The language picked in Settings > General ("" for the system's), read before any window exists.
fn chosen_language() -> String {
    let cfg = telescope_core::config::ConfigFile::default().load();
    cfg["plugin_configs"]["setup"]["language"].as_str().unwrap_or_default().to_string()
}

/// Loads the language before any window or dialog is built, from the catalogs in the program (TELESCOPE_LOCALE_DIR names a folder of
/// .po files to try instead), once the profile is settled.
fn start_language() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        register_languages();
        telescope_core::i18n::start(&chosen_language());
    });
}

/// How long a start goes without a word before it says it's still at it.
const SLOW_START: std::time::Duration = std::time::Duration::from_secs(5);

/// Set once there's a window (or a message in its place) to look at.
static SOMETHING_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A start that takes a while says so, once, as nothing else shows it until its window is up. Windows has the splash for that.
fn say_when_slow() {
    std::thread::spawn(|| {
        std::thread::sleep(SLOW_START);
        say_still_starting();
    });
}

fn say_still_starting() {
    use telescope_core::system::Notifier;
    if cfg!(windows) || SOMETHING_SHOWN.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    start_language();
    telescope_system::Desktop.notify(&tr("Telescope is still starting"), &tr("This can take a minute on a slow computer."), false);
}

/// How long the process may take to end once its window is closing, on top of a photo that's still being saved.
const CLOSE_LIMIT: std::time::Duration = std::time::Duration::from_secs(40);

/// The window is about to go: later launches wait for this copy to end, and it does end, even when something in it is stuck.
fn closing() {
    telescope_system::single_instance::leaving();
    std::thread::spawn(|| {
        std::thread::sleep(CLOSE_LIMIT);
        telescope_outputs::webcam_capture::gphoto_stills::finish_photos(std::time::Duration::from_secs(35));
        log::error!("Closing got stuck (at: {}), ending without the rest", telescope_shell::window::closing_at());
        telescope_core::system::end_now(telescope_shell::window::exit_code());
    });
}

fn register_languages() {
    telescope_core::i18n::use_source(telescope_core::i18n::Source::Embedded { template: locale::TEMPLATE, catalogs: locale::CATALOGS });
}

type Splash = Arc<dyn telescope_system::splash::SplashWindow>;

/// The Windows start-up splash with its text in the person's language, for a start with a window; none elsewhere.
fn start_splash(minimized: bool) -> Option<Splash> {
    #[cfg(windows)]
    {
        use telescope_core::away;
        use telescope_system::{splash, splash_windows};
        use_own_profile();
        register_languages();
        let window = splash_windows::Splash::open();
        away::step_aside(if minimized { away::TRAY_WAITS } else { away::WINDOW_WAITS });
        let window: Splash = window?;
        splash::show_text(Some(window.clone()), chosen_language, splash_windows::since_launch(), splash::WHY_AFTER);
        Some(window)
    }
    #[cfg(not(windows))]
    {
        let _ = minimized;
        None
    }
}

fn close_splash(splash: &Option<Splash>) {
    if let Some(splash) = splash {
        splash.close();
    }
}

/// Points the sign-in entry at this copy; a source build or a copy on a profile of its own mustn't repoint the real app's.
fn refresh_sign_in_entry(source_build: bool, command: &[String], place: &telescope_system::autostart::Place) -> bool {
    owns_the_entries(source_build) && telescope_system::autostart::refresh(command, place)
}

/// Linux: the app menu entry follows this copy too, under the same rule. data is the data home, None for the real one.
fn refresh_menu_entry(source_build: bool, command: &[String], data: Option<&std::path::Path>) -> bool {
    owns_the_entries(source_build) && telescope_system::autostart::refresh_menu_entry(command, data)
}

/// Only a release build on the real profile may repoint the sign-in and menu entries.
fn owns_the_entries(source_build: bool) -> bool {
    // The own profile counts as a dev profile, so it has to be chosen before asking
    use_own_profile();
    !source_build && telescope_core::config::dev_profile().is_none()
}

/// The Updates plugin, with the adb server stopped before an install replaces the folder it runs from.
fn updates_plugin() -> telescope_system::updates_plugin::UpdatesPlugin {
    use telescope_system::updates_plugin::{RealBackend, UpdatesPlugin};
    let mut backend = RealBackend::default();
    backend.stop_adb = Some(Arc::new(telescope_link::adb::stop_adb_server));
    UpdatesPlugin::new(Arc::new(backend), telescope_system::version::channel())
}

/// Browser camera on web's addresses, with its certificate next to the settings file.
fn browser_camera(web: Arc<dyn telescope_core::web::Web>, media: Arc<dyn telescope_core::media::Media>) -> telescope_link::browser::plugin::BrowserCameraPlugin {
    let folder = telescope_core::config::config_path().parent().map(std::path::Path::to_path_buf).unwrap_or_default();
    let server = telescope_link::browser::plugin::system_server(web.clone(), folder, media);
    telescope_link::browser::plugin::BrowserCameraPlugin::new(server, move || web.addresses())
}

/// What the plugins reach this computer through: all of it, or none of it for config-snapshot and save-windows, which only want what they say.
struct Machine {
    outputs: Arc<dyn telescope_core::output::Outputs>,
    web: Arc<dyn telescope_core::web::Web>,
    quiet: bool,
}

impl Machine {
    fn real(device: Option<String>) -> Machine {
        // A dev copy only touches a camera it was given with --device (the real app's one is in use next to it)
        let hands_off_when_idle = device.is_none() && telescope_core::config::dev_profile().is_some();
        Machine { outputs: Arc::new({ let mut cameras = telescope_outputs::VirtualCameras::default(); cameras.device = device; cameras.hands_off_when_idle = hands_off_when_idle; cameras }), web: Arc::new(telescope_link::web::SystemWeb), quiet: false }
    }

    /// Quiet system and plugin settings, as the Python window left them.
    fn quiet() -> Machine {
        Machine { outputs: Arc::new(cli::NoCameras), web: Arc::new(cli::NoServers), quiet: true }
    }

    /// What adds microphones to PipeWire; without it the Microphone card uses the slower pipe source.
    fn microphones(&self) -> Option<Arc<dyn telescope_core::audio::MicDevices>> {
        #[cfg(target_os = "linux")]
        if !self.quiet {
            return Some(Arc::new(telescope_outputs::pipewire::Microphones));
        }
        None
    }

    fn webcam(&self) -> telescope_outputs::webcam::WebcamPlugin {
        use telescope_outputs::webcam::{System, WebcamPlugin};
        if self.quiet { WebcamPlugin::new(Box::new(|| Ok(Vec::new())), Box::new(|_| None), System::default()) } else { WebcamPlugin::system() }
    }

    fn scrcpy(&self) -> telescope_streams::scrcpy::ScrcpyPlugin {
        use telescope_streams::scrcpy::{Adb, ScrcpyPlugin};
        let adb = if self.quiet { Adb { find: || None, serve: || () } } else { Adb { find: telescope_link::adb::adb_exe, serve: telescope_link::adb::ensure_adb_server } };
        let folder = telescope_core::config::config_path().parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        ScrcpyPlugin::new(adb, folder)
    }

    fn spout(&self) -> telescope_outputs::spout::SpoutPlugin {
        if self.quiet { telescope_outputs::spout::SpoutPlugin::new(None) } else { telescope_outputs::spout::SpoutPlugin::system() }
    }

    fn spout_send(&self) -> telescope_outputs::spout_send::SpoutSendPlugin {
        if self.quiet { telescope_outputs::spout_send::SpoutSendPlugin::new(None) } else { telescope_outputs::spout_send::SpoutSendPlugin::system() }
    }

    fn shortcuts(&self, remote: telescope_system::shortcuts::RemoteActions) -> telescope_system::shortcuts::ShortcutsPlugin {
        use telescope_system::shortcuts::ShortcutsPlugin;
        if self.quiet { ShortcutsPlugin::with_backend(remote, Box::new(|_| None)) } else { ShortcutsPlugin::new(remote) }
    }

    fn browser(&self, media: Arc<dyn telescope_core::media::Media>) -> telescope_link::browser::plugin::BrowserCameraPlugin {
        let browser = browser_camera(self.web.clone(), media);
        if self.quiet {
            return browser.with_clock(|| cli::SNAPSHOT_NOW);
        }
        // The links are secrets: a file of their own beside the settings
        let links = telescope_core::config::config_path().with_file_name(telescope_link::browser::links::LINKS_FILE);
        browser.with_links(links).with_names(telescope_link::browser::names::SystemNames::default())
    }
}

/// The phone links, for what quitting leaves to finish once the window is gone.
static LINK: std::sync::Mutex<Option<Arc<telescope_link::LinkService>>> = std::sync::Mutex::new(None);

/// How long the window gets to quit when the system ends Telescope, which leaves a moment for the adb forwards.
const QUIT_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// tray: the window's run, which shows the tray icon.
fn services(machine: Machine, remote: telescope_system::shortcuts::RemoteActions, tray: bool) -> Arc<Services> {
    let desktop_version = telescope_system::version::display_version();
    let link = if machine.quiet { telescope_link::LinkService::quiet() } else { telescope_link::LinkService::new() };
    let link = Arc::new(link.with_desktop_version(&desktop_version));
    *LINK.lock().unwrap_or_else(|e| e.into_inner()) = Some(link.clone());
    if let Some(folder) = telescope_core::config::config_path().parent() {
        link.keep_photo_notes_in(folder);
        telescope_link::LinkService::clear_after_kill(folder.join("adb-forwards"));
        telescope_core::photo_file::clear_after_kill(folder.join("photo-folders.json"));
    }
    let ending = link.clone();
    telescope_system::update_guard::before_terminate(move || {
        telescope_shell::window::quit_and_wait(QUIT_WAIT);
        ending.remove_forwards_now();
    });
    let problems = telescope_core::services::PluginProblems::default();
    // Added plugins can't take a built-in's name (a test checks this list is every built-in plugin)
    let lenslink = dev::lenslink_target();
    let reserved: Vec<String> = telescope_shell::plugins::ORDER.iter().map(|n| n.to_string()).collect();
    let mobcam = dev::mobcam();
    let network = dev::network_stream();
    let admin: Arc<dyn telescope_core::plugin_admin::PluginAdmin> = Arc::new(telescope_plugin_host::admin::Admin::app(reserved.clone()));
    let added = telescope_plugin_host::load::factory(reserved, telescope_core::i18n::language(), problems.clone());
    let needs_admin = admin.clone();
    let media: Arc<dyn telescope_core::media::Media> = Arc::new(telescope_media::FfmpegMedia);
    let pictures = telescope_effects::shared::picture_reader(media.clone());
    let browser_media = media.clone();
    let connection = link.clone();
    let mic_link: Arc<dyn telescope_core::link::Link> = link.clone();
    let outputs = machine.outputs.clone();
    let setup_media = media.clone();
    let languages = telescope_setup::setup::Language::found(&[]);
    Arc::new(Services {
        link,
        media,
        outputs: outputs.clone(),
        audio: (!machine.quiet).then(|| Arc::new(telescope_audio::VirtualMic::default()) as _),
        notifier: Some(Arc::new(telescope_system::Desktop)),
        autostart: Some(Arc::new(telescope_system::Desktop)),
        tray: if tray { telescope_system::system_tray().map(std::sync::Mutex::new) } else { None },
        plugin_problems: problems,
        plugin_admin: Some(admin),
        vision: Some(Arc::new(telescope_vision::VisionHost::system())),
        plugins: Box::new(move || {
            let browser = machine.browser(browser_media.clone());
            let browser_mics = Arc::new(browser.mics());
            // One watcher of the iPhones' cables for the plugins that use them
            let cables = telescope_streams::Cables::default();
            let lenslink = telescope_streams::lenslink::LensLinkPlugin::new(lenslink).with_cables(cables.clone());
            let scrcpy = machine.scrcpy();
            let mut microphone = telescope_audio::plugin::MicrophonePlugin::with_link(mic_link.clone(), machine.microphones()).with_source_audio(browser_mics).with_source_audio(scrcpy.mics());
            microphone = microphone.with_source_audio(lenslink.mics());
            let mobcam = telescope_streams::mobcam::MobcamPlugin::new(setup_media.clone(), mobcam).with_cables(cables);
            microphone = microphone.with_source_audio(mobcam.mics());
            let streams = telescope_streams::network::NetworkStreamPlugin::new(setup_media.clone(), network.clone()).with_web(machine.web.clone());
            microphone = microphone.with_source_audio(streams.mics());
            let mut plugins: Vec<Box<dyn telescope_core::plugin::Plugin>> = vec![
                // In the order of the plugin list, which is also the order frames go through them within a stage
                Box::new({
                    let mut setup = telescope_setup::setup::SetupPlugin::new(outputs.clone(), mic_link.clone(), setup_media.clone(), &telescope_system::version::display_version(), languages.clone());
                    // Open log is there once the desktop log is (diagnostics.events.path)
                    setup.log_path = telescope_core::diagnostics::events().path().map(|p| p.display().to_string());
                    setup
                }),
                Box::new(connection.connection_plugin().with_outputs(outputs.clone())
                    .with_desktop_version(&desktop_version)),
                Box::new(browser),
                Box::new(machine.webcam()),
                Box::new(scrcpy),
                Box::new(machine.spout()),
                Box::new(machine.spout_send()),
                Box::new(lenslink),
                Box::new(mobcam),
                Box::new(streams),
                Box::new(telescope_effects::cinema::CinemaPlugin::new()),
                Box::new(telescope_effects::background::BackgroundPlugin::with_reader(pictures.clone())
                    .remembering_in(telescope_core::config::config_path().with_file_name("background_pictures.json"))),
                Box::new(telescope_effects::face_exposure::FaceExposurePlugin::new()),
                Box::new(telescope_effects::chroma_key::ChromaKeyPlugin::with_reader(pictures.clone())),
                Box::new(telescope_effects::fun_pack::FunPackPlugin::new()),
                Box::new(telescope_effects::privacy_blur::PrivacyBlurPlugin::new()),
                Box::new(telescope_effects::colour_grading::ColourGradingPlugin::new()),
                Box::new(telescope_effects::filters::FiltersPlugin::new()),
                Box::new(telescope_outputs::stream_output::StreamOutputPlugin::new(telescope_media::ffmpeg_available())),
                Box::new(telescope_effects::transforms::TransformsPlugin::new()),
                Box::new(telescope_effects::framing::FramingPlugin::new()),
                Box::new(telescope_effects::desk::DeskPlugin::new()),
                Box::new(telescope_effects::name_tag::NameTagPlugin::new()),
                Box::new(telescope_effects::notes::NotesPlugin::new()),
                Box::new(telescope_effects::stereo_plugin::StereoPlugin::with_web(machine.web.clone())),
                Box::new(telescope_effects::composite_plugin::CompositePlugin::with(pictures.clone(), Some(outputs.clone()))),
                Box::new(microphone),
                Box::new(updates_plugin()),
                Box::new(telescope_outputs::wait_screen_plugin::WaitScreenPlugin::new(outputs.clone())),
                Box::new(machine.shortcuts(remote.clone())),
                Box::new(telescope_system::startup::StartupPlugin::new(Arc::new(telescope_system::Desktop))),
                Box::new(telescope_effects::photos::PhotosPlugin::new()),
                Box::new(telescope_effects::phototrap::PhototrapPlugin::new()),
                Box::new(telescope_effects::stargazer::StargazerPlugin::new()),
                Box::new(telescope_effects::qr_reader::QrReaderPlugin::new()),
                Box::new(telescope_effects::on_air_plugin::OnAirPlugin::new(machine.web.clone())),
                Box::new(telescope_setup::monitoring::MonitoringPlugin::new()),
                Box::new(telescope_setup::stats::StatsPlugin::new()),
                Box::new(telescope_setup::adjustments::AdjustmentsPlugin::new(setup_media.clone())),
                Box::new(telescope_system::mcp::McpPlugin::new(telescope_system::mcp::McpHandle::global())),
            ];
            // An added plugin whose built-in plugins aren't switched on is left out before any of its code runs
            let gate = telescope_shell::shell::needs_gate(plugins.iter().map(|p| p.info()).collect(), needs_admin.clone());
            plugins.extend(added(&gate));
            plugins
        }),
    })
}

/// Log lines from every crate to stderr, at the level RUST_LOG names; when unset, warnings from this app's crates and
/// only errors from libraries (wgpu warns about every Vulkan driver it skips).
struct Stderr {
    level: log::LevelFilter,
    quiet_libraries: bool,
}

impl log::Log for Stderr {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        let floor = if self.quiet_libraries && !meta.target().starts_with("telescope") { log::Level::Error } else { log::Level::Trace };
        meta.level() <= self.level && meta.level() <= floor
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("[{} {}] {}", record.level(), record.target(), record.args());
        }
    }
    fn flush(&self) {}
}

/// The terminal and the desktop log (Copy diagnostics shows its latest lines), which wants Info from this app's crates.
struct Both {
    stderr: Stderr,
    events: &'static telescope_core::diagnostics::EventLog,
}

impl log::Log for Both {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        self.stderr.enabled(meta) || self.events.enabled(meta)
    }
    fn log(&self, record: &log::Record) {
        self.stderr.log(record);
        self.events.log(record);
    }
    fn flush(&self) {}
}

fn start_logging() {
    let asked = std::env::var("RUST_LOG").ok().and_then(|v| v.parse::<log::LevelFilter>().ok());
    let level = asked.unwrap_or(log::LevelFilter::Warn);
    let stderr = Stderr { level, quiet_libraries: asked.is_none() };
    let logger: &'static Both = Box::leak(Box::new(Both { stderr, events: telescope_core::diagnostics::events() }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(level.max(log::LevelFilter::Info));
    }
}

/// Log to the desktop log file and keep panics in it (diagnostics.install), once the profile is settled.
fn start_diagnostics() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(open_diagnostics);
}

fn open_diagnostics() {
    let version = telescope_system::version::display_version();
    // An AppImage's folder is often Downloads, where nobody expects a log link to turn up
    let link_folder = telescope_core::system::appimage().is_none().then(app_dir);
    telescope_core::diagnostics::start(telescope_core::diagnostics::events(), &telescope_core::diagnostics::log_dir(), link_folder.as_deref(), &version);
}

/// The preview's frames painted by media's GPU scaler on the window's own device (see media's CardPreview).
struct GpuPreview(telescope_media::gpu::CardPreview);

impl telescope_shell::preview::TexturePainter for GpuPreview {
    fn paint_picture(&mut self, frame: &telescope_core::media::PipelineFrame, width: u32, height: u32, tint: Option<&telescope_core::preview::TintSpec>) -> Option<telescope_shell::preview::wgpu::Texture> {
        self.0.paint_picture(frame, width, height, tint)
    }

    fn paint(&mut self, frame: &telescope_core::Frame, width: u32, height: u32, tint: Option<&telescope_core::preview::TintSpec>) -> Option<telescope_shell::preview::wgpu::Texture> {
        self.0.paint(frame, width, height, tint)
    }

    fn lost(&self) -> bool {
        self.0.is_lost()
    }

    fn lost_now(&self) -> bool {
        self.0.is_lost_now()
    }

    fn on_card(&self) -> bool {
        self.0.on_card()
    }

    fn scope(&mut self, wanted: bool) {
        self.0.want_scope(wanted);
    }

    fn take_scope(&mut self) -> Option<telescope_core::Frame> {
        self.0.take_scope()
    }

    fn restart(&mut self) {
        self.0.restart();
    }
}

/// What --help and --version print; None for any other word.
fn about(word: &str) -> Option<String> {
    match word {
        "--version" | "-V" => Some(format!("Telescope {}", telescope_system::version::version())),
        "--help" | "-h" => Some([
            "telescope                                Open Telescope, or show it if it's running",
            "telescope --minimized                    Start in the tray",
            "telescope --list-actions                 List what the running Telescope can do",
            "telescope --action ID [NAME=VALUE ...]   Do one of them, like microphone.mute mode=toggle",
            "telescope mcp                            Connect an MCP app to the running Telescope",
            "telescope --version                      Print the version",
        ].join("\n")),
        _ => None,
    }
}

/// --action / --list-actions: talk to the running copy, print what it says, and exit (run_action).
fn run_action(words: Option<Vec<String>>) -> i32 {
    use telescope_system::single_instance as si;
    let request = match words {
        Some(words) => match si::action_request(&words) {
            Ok(mut r) => {
                r[telescope_system::remote::IN_TERMINAL] = std::io::IsTerminal::is_terminal(&std::io::stderr()).into();
                r
            }
            Err(e) => {
                eprintln!("telescope: {e}");
                return 2;
            }
        },
        None => serde_json::json!({"list": true}),
    };
    let key = si::control_key_path(&telescope_core::config::config_path());
    let (ok, text) = si::send_action(&si::Address::current(), &key, &request);
    if ok { println!("{text}") } else { eprintln!("{text}") }
    if ok { 0 } else { 1 }
}

/// The single-instance lock for the window, or None after the running copy was asked to show itself (the
/// acquire_single_instance, write_control_key and listen_for_raise). The lock's thread answers later launches.
fn take_lock(wait: bool, remote: &telescope_system::shortcuts::RemoteActions, splash: &Option<Splash>) -> Option<()> {
    use telescope_system::single_instance as si;
    let address = si::Address::current();
    let acquired = si::acquire(&address, std::time::Duration::from_secs(if wait { 30 } else { 0 }));
    let si::Acquired::Lock(lock) = acquired else {
        SOMETHING_SHOWN.store(true, std::sync::atomic::Ordering::SeqCst);
        close_splash(splash);
        if let Some((title, text)) = si::notice(&acquired, &address) {
            // Quitting without a word looks like a crash when the lock is held by something that isn't Telescope
            eprintln!("{title}: {text}");
            if let Err(e) = telescope_shell::notice::show(&title, &text) {
                log::warn!("Couldn't show the message: {e}");
            }
        }
        return None;
    };
    telescope_system::update_guard::note_start(&app_dir());
    telescope_core::away::start_empty();
    // Straight away: an --action from a sign-in script mustn't find the last run's key
    let key = si::write_control_key(&si::control_key_path(&telescope_core::config::config_path()));
    let remote = remote.clone();
    // The MCP server's connections ride the same socket and key; they're turned away while its plugin is off
    let mcp = telescope_system::mcp::McpHandle::global();
    let raised = || {
        // Clicked again while the first one is still loading
        if telescope_shell::window::opening() {
            say_still_starting();
        }
        telescope_shell::window::raise();
    };
    si::listen_with_mcp(lock, raised, move |request| remote.handle(request), move || telescope_system::mcp::accept(&mcp), key);
    Some(())
}

/// Linux: a source left by a crashed run goes, unless another copy shares that source's name and may be using it.
fn remove_stale_mic() {
    #[cfg(target_os = "linux")]
    {
        use telescope_audio::virtual_mic::{remove_stale_source_in_background, run_within, source};
        if telescope_system::single_instance::sole_user_of(source()) {
            remove_stale_source_in_background(|cmd: &[String]| run_within(cmd, std::time::Duration::from_secs(2)));
        }
    }
}

/// The folder this program runs from, which an update replaces.
fn app_dir() -> PathBuf {
    telescope_system::app_dir()
}

/// $XDG_DATA_HOME, or ~/.local/share.
fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| telescope_core::config::home().join(".local").join("share"))
}

/// The new version has started fine this long after its window came up (or once it's closed normally).
const STARTED_FINE: std::time::Duration = std::time::Duration::from_secs(3);

/// Started fine: stop being ready to roll this version back, and delete what earlier ones left.
fn started_fine() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        let dir = app_dir();
        telescope_system::update_guard::confirm_running(&dir);
        if let Some(venv) = telescope_system::update_guard::python_venv_left(&dir, Some(telescope_system::version::build()), &data_home()) {
            // Tens of thousands of files, and nothing waits for them
            std::thread::spawn(move || telescope_system::update_guard::remove(&venv));
        }
        // Every start, not just after an update: an old version's files can still be locked the first time
        telescope_system::update_guard::clean_up_after_update(&dir, Some(telescope_system::version::build()));
        telescope_system::setup_move::note_installed_version(&dir);
        // Only now: had this copy failed to start, the old one would still be there to use
        let moved_from = MOVED_FROM.get().cloned().flatten().or_else(|| telescope_system::setup_move::pending_move(&dir));
        if let Some(old) = moved_from {
            // Waited for at the end of main, so quitting straight away still lets it finish (a few seconds at most)
            let tidying = std::thread::spawn(move || {
                telescope_system::setup_move::finish_move(&old, &dir, &telescope_system::setup_move::desktop_folders());
            });
            *TIDYING.lock().unwrap_or_else(|e| e.into_inner()) = Some(tidying);
        }
    });
}

/// Removing the replaced copy, which a process that's quitting has to wait for (a non-daemon thread in Python).
static TIDYING: std::sync::Mutex<Option<std::thread::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// What only the copy holding the lock may do, after taking it: a command or a duplicate launch never gets here.
fn own_the_lock(take: impl FnOnce() -> Option<()>, clean_up: impl FnOnce()) -> Option<()> {
    take()?;
    clean_up();
    Some(())
}

/// dev --plugin: calls changed when one of the plugin's files is saved, so the change shows right away (_watch_dev_plugins).
fn watch_dev_plugins(folders: Vec<PathBuf>, every: std::time::Duration, changed: impl FnOnce() + Send + 'static) {
    use telescope_core::dev_profile::files_stamp;
    if folders.is_empty() {
        return;
    }
    let last = files_stamp(&folders);
    std::thread::spawn(move || loop {
        std::thread::sleep(every);
        if files_stamp(&folders) != last {
            let names: Vec<String> = folders.iter().filter_map(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
            eprintln!("Saw a change in {}", names.join(", "));
            changed();
            return;
        }
    });
}

/// --moved-from: the unzipped folder this installed copy replaced.
static MOVED_FROM: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

/// A word from the command line taken out, true if it was there.
fn take_flag(words: &mut Vec<String>, name: &str) -> bool {
    let found = words.iter().position(|w| w == name);
    found.map(|i| words.remove(i)).is_some()
}

/// An option and its value taken out, None if it wasn't there or had no value.
fn take_value(words: &mut Vec<String>, name: &str) -> Option<String> {
    let joined = format!("{name}=");
    if let Some(i) = words.iter().position(|w| w.starts_with(&joined)) {
        return Some(words.remove(i).split_off(joined.len()));
    }
    let i = words.iter().position(|w| w == name)?;
    words.remove(i);
    (i < words.len()).then(|| words.remove(i))
}

/// The app's own options, taken out of the words; what's left is for the commands.
#[derive(Debug, Default, PartialEq)]
struct Launch {
    minimized: bool,
    /// Started by an update: the old copy may still hold the lock.
    after_update: bool,
    restarted: bool,
    /// The unzipped folder the installed copy replaced, which it removes once it has started fine.
    moved_from: Option<PathBuf>,
}

fn take_launch(words: &mut Vec<String>) -> Launch {
    Launch {
        minimized: take_flag(words, "--minimized"),
        after_update: take_flag(words, "--after-update"),
        restarted: take_flag(words, "--restarted"),
        moved_from: take_value(words, "--moved-from").map(PathBuf::from),
    }
}

/// The terminal this was started from, if any: a windows-subsystem program has none of its own, and `pair` or `--list-actions` print to it.
#[cfg(windows)]
fn use_parent_console() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: takes no pointers, and failing just means there's nothing to print to
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// The main thread's COM mode before anything picks one: winit panics unless it's OLE's, and the Webcam scan and the sound
/// libraries that run here first ask for the multithreaded one, which then stays as it is.
#[cfg(windows)]
fn use_window_apartment() {
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn OleInitialize(reserved: *mut std::ffi::c_void) -> i32;
    }
    // SAFETY: the reserved pointer must be null, and this is the program's first COM call on this thread
    unsafe { OleInitialize(std::ptr::null_mut()) };
}

fn main() {
    // SAFETY: first thing in main, so no other thread runs and no descriptor of ours is open yet
    unsafe { telescope_core::system::leave_appimage_environment() };
    // Before any thread: it sets environment variables for libgphoto2
    // SAFETY: nothing has started a thread yet
    unsafe { telescope_outputs::webcam_capture::prepare_gphoto_environment() };
    telescope_shell::asleep::drop_hidden_windows();
    #[cfg(windows)]
    {
        use_parent_console();
        use_window_apartment();
    }
    use telescope_system::{memory, update_guard, version};
    telescope_shell::window::use_app_hooks(telescope_shell::window::AppHooks {
        build: version::display_version,
        commit: version::commit,
        release_memory: memory::release_freed_memory,
        release_memory_soon: memory::release_freed_memory_soon,
        frames_are_coming: |coming| {
            static COMING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if COMING.swap(coming, std::sync::atomic::Ordering::SeqCst) != coming {
                memory::frames_are_coming(coming);
            }
        },
        relaunch: update_guard::launch,
        save_windows: cli::start_saving_windows,
    });
    // Before the decoder and the stream start their threads, which would each get a pool of their own
    telescope_system::memory::limit_malloc_arenas(2);
    telescope_system::memory::frames_are_coming(false);
    start_logging();
    #[cfg(windows)]
    {
        use telescope_system::winapp;
        // Run from inside a zip it would lose its files with the temp folder; installed, it takes the Start menu entry's id
        if winapp::running_from_archive(&app_dir(), &std::env::temp_dir()) {
            // Its words are in the person's language
            use_own_profile();
            start_language();
            winapp::warn_running_from_archive();
            std::process::exit(1);
        }
        winapp::use_installed_app_id(&app_dir());
    }
    let mut words: Vec<String> = std::env::args().skip(1).collect();
    if words.first().map(String::as_str) == Some("dev") {
        std::process::exit(dev::run(&words[1..]));
    }
    // `telescope mcp`: what an AI app starts, a bridge from stdin and stdout to the running copy (it opens no window and no port)
    if words.first().map(String::as_str) == Some("mcp") {
        use_own_profile();
        telescope_core::away::step_aside(telescope_core::away::WINDOW_WAITS);
        std::process::exit(telescope_system::mcp_bridge::run_stdio());
    }
    if let Some(answer) = words.first().and_then(|w| about(w)) {
        println!("{answer}");
        return;
    }
    // --action takes every word after it
    let action = words.iter().position(|w| w == "--action").map(|i| words.split_off(i).split_off(1));
    let list_actions = words.iter().any(|w| w == "--list-actions");
    if action.is_some() || list_actions {
        use_own_profile();
        telescope_core::away::step_aside(telescope_core::away::WINDOW_WAITS);
        start_language();
        std::process::exit(run_action(action));
    }
    let (flag, value) = (take_flag, take_value);
    let args = cli::Args {
        usb: flag(&mut words, "--usb"),
        vaapi: flag(&mut words, "--vaapi"),
        package: value(&mut words, "--package").unwrap_or_else(|| "com.telescope.dev".into()),
        device: value(&mut words, "--device"),
        seconds: value(&mut words, "--seconds").and_then(|s| s.parse().ok()).unwrap_or(30),
        route: value(&mut words, "--route").unwrap_or_else(|| "auto".into()),
        width: value(&mut words, "--width").and_then(|s| s.parse().ok()).unwrap_or(0),
        height: value(&mut words, "--height").and_then(|s| s.parse().ok()).unwrap_or(0),
        fps: value(&mut words, "--fps").and_then(|s| s.parse().ok()).unwrap_or(30),
        autostart: flag(&mut words, "--autostart") || telescope_core::dev_profile::resume_stream(),
        quit_after: value(&mut words, "--quit-after").and_then(|s| s.parse().ok()),
    };
    let launch = take_launch(&mut words);
    let (minimized, wait_for_lock, after_update) = (launch.minimized, launch.after_update || launch.restarted, launch.after_update);
    let _ = MOVED_FROM.set(launch.moved_from);
    let remote = telescope_system::shortcuts::RemoteActions::default();
    if words.is_empty() {
        let (dir, channel) = (app_dir(), telescope_system::version::channel());
        use_own_profile();
        if !minimized {
            say_when_slow();
        }
        let guard = || {
            // What the guard does about an update belongs in the log, which otherwise opens later
            if telescope_system::update_guard::read_journal(&dir).is_some() {
                start_diagnostics();
            }
            telescope_system::update_guard::guard_start(&dir, after_update)
        };
        let left = || cfg!(windows) && telescope_system::winapp::left_its_folder(&dir, channel);
        match settle_start(guard, left) {
            Start::Done => return,
            Start::LeftItsFolder => {
                #[cfg(windows)]
                {
                    use_own_profile();
                    start_language();
                    telescope_system::winapp::warn_running_from_archive();
                }
                std::process::exit(1);
            }
            Start::Go => {}
        }
        // Only a window start, so a bridge or a command ending on SIGTERM never confirms the build
        telescope_system::update_guard::confirm_on_terminate(app_dir());
    }
    // Once an update is settled, and before the rest loads, which is most of a first start's wait
    let splash = if words.is_empty() { start_splash(minimized) } else { None };
    if words.is_empty() {
        use telescope_system::autostart;
        let source_build = cfg!(debug_assertions) || autostart::is_dev_checkout(telescope_system::version::channel());
        refresh_menu_entry(source_build, &autostart::launch_command(&app_dir(), false), None);
        // A copy that doesn't own the menu entry still needs a hidden one for Wayland to find the window's icon
        let app_id = telescope_system::shortcuts::portal_app_id();
        if cfg!(target_os = "linux") {
            autostart::ensure_portal_entry(&app_id, &autostart::launch_command(&app_dir(), false), None);
        }
        telescope_shell::window::use_app_id(app_id);
        refresh_sign_in_entry(source_build, &autostart::launch_command(&app_dir(), true), &autostart::here());
    }
    telescope_shell::preview::use_gpu_painter(Arc::new(|device, queue| {
        let gpu = Arc::new(telescope_media::gpu::Gpu::on_device(device, queue));
        telescope_media::gpu::Gpu::share_with_streams(gpu.clone());
        Box::new(GpuPreview(telescope_media::gpu::CardPreview::new(gpu, telescope_effects::scopes::SCOPE_WIDTH as u32)))
    }));
    telescope_shell::asleep::when_card_goes(telescope_media::gpu::Gpu::unshare);
    pictures::install(true);
    let command = words.first().map(String::as_str);
    if command == Some("scenes") {
        // In English unless TELESCOPE_LANG asks for another, whatever this computer speaks
        if std::env::var_os(telescope_core::i18n::ENV_LANGUAGE).is_some() {
            register_languages();
            telescope_core::i18n::start("");
        }
        if let Err(e) = scenes::run(&words[1..]) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if command == Some("effect") {
        if let Err(e) = effect_frames::run(&words[1..]) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if command == Some("build-info") {
        use telescope_system::version;
        println!("{}", serde_json::json!({"version": version::version(), "build": version::build(), "channel": version::channel(), "commit": version::commit()}));
        return;
    }
    if command == Some("app-icon") {
        let out = words.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("telescope.png"));
        if let Err(e) = std::fs::write(&out, telescope_system::autostart::app_icon_png(256)) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if command == Some("camera-wait-screen") {
        let out = words.get(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("wait_screen.bin"));
        if let Err(e) = telescope_outputs::wait_screen::camera_wait_screen().and_then(|data| std::fs::write(&out, data).map_err(|e| e.to_string())) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if command == Some("save-windows") {
        if let Err(e) = cli::save_windows(&words[1..], || services(Machine::quiet(), remote, false)) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }
    if command != Some("config-snapshot") {
        use_own_profile();
        start_diagnostics();
        // After the log file opens, so a copy of the diagnostics shows whether Windows took these
        telescope_core::system::opt_out_of_power_throttling();
        telescope_core::system::raise_gpu_scheduling_priority();
        start_language();
    }
    let result = match command {
        Some("config-snapshot") => {
            let done = cli::snapshot_profile().and_then(|scratch| cli::config_snapshot(words.get(1).map(String::as_str), services(Machine::quiet(), remote, false), &scratch));
            // The window's threads have nothing to finish
            std::process::exit(match done {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            });
        }
        #[cfg(target_os = "linux")]
        Some("camera-check") => camera_check::run(&words[1..], args.device.clone(), args.seconds, &services(Machine::real(args.device.clone()), remote, false)),
        Some("pair") => cli::pair(&args, &services(Machine::real(None), remote, false)),
        Some("stream") => {
            pick_unmarked_card();
            cli::stream(&args, &services(Machine::real(args.device.clone()), remote, false))
        }
        Some("control") => cli::control(&args, &services(Machine::real(None), remote, false), words.get(1).map(String::as_str).unwrap_or("{}")),
        Some("snapshot") => {
            let out = words.get(1).cloned().unwrap_or_else(|| "snapshot.ppm".into());
            pick_unmarked_card();
            telescope_shell::run(services(Machine::real(args.device.clone()), remote, false), args.window(Some(out), false, None))
        }
        Some(other) => Err(format!("Unknown command {other}")),
        None => match own_the_lock(|| take_lock(wait_for_lock, &remote, &splash), remove_stale_mic) {
            Some(()) => {
                begin_window_start();
                telescope_shell::saved::use_usual_folder();
                watch_dev_plugins(telescope_plugin_host::package::dev_plugin_folders(), std::time::Duration::from_millis(700), telescope_shell::window::restart);
                let confirm: Arc<dyn Fn() + Send + Sync> = Arc::new(started_fine);
                confirm::run_confirming(STARTED_FINE, confirm, |shown| {
                    // The splash goes once the window shows (or is put in the tray)
                    let (inner, gone) = (shown.0.clone(), splash.clone());
                    let shown = telescope_shell::ShownHook(Arc::new(move || {
                        close_splash(&gone);
                        window_shown();
                        inner();
                    }));
                    telescope_shell::run(services(Machine::real(args.device.clone()), remote, true), args.window(None, minimized, Some(shown)))
                })
            }
            None => Ok(()),
        },
    };
    close_splash(&splash);
    // With the window gone a new launch mustn't be answered as if this copy could still show it
    telescope_system::single_instance::leaving();
    let tidying = TIDYING.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(tidying) = tidying {
        let _ = tidying.join();
    }
    // A camera's photo is only in memory until it's saved. The longest is a 30 s exposure with the camera's own noise reduction after it
    telescope_outputs::webcam_capture::gphoto_stills::finish_photos(std::time::Duration::from_secs(75));
    if !telescope_core::busy::CARD.wait(std::time::Duration::from_secs(3)) {
        log::warn!("Something is still using the graphics card; ending without waiting for it any longer");
    }
    // A phone that was switching to the cable link as the window closed is sent back before the process ends
    let link = LINK.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(link) = link {
        link.finish_quitting();
    }
    if let Err(e) = result {
        eprintln!("{e}");
        // A start that failed with its reason in hand isn't a driver crash, so the card isn't blamed, unless the window failed after its card
        // opened (it couldn't be shown or drawn)
        telescope_core::gpu_marker::clear_unless_kept();
        telescope_core::diagnostics::show_start_failure(telescope_core::diagnostics::events(), &e);
        leave(1);
    }
    leave(telescope_shell::window::exit_code());
}

/// The window's start begins: panics and errors now end in a message box, and the graphics card about to be opened is noted until
/// the window has shown. A card the last start closed on is left out from now on, and the window says so once it is up.
fn begin_window_start() {
    telescope_core::diagnostics::set_starting(true);
    pick_graphics_card();
    let folder = telescope_core::config::config_path().parent().map(PathBuf::from).unwrap_or_default();
    *CRASHED_ON.lock().unwrap_or_else(|e| e.into_inner()) = telescope_core::gpu_marker::begin_start(&folder);
}

/// The graphics card the last start closed on, to say so once the window is up.
static CRASHED_ON: std::sync::Mutex<Option<telescope_core::gpu_marker::Card>> = std::sync::Mutex::new(None);

/// The window has shown: a failure from here on has the window to say it. The card is cleared by the window's second picture, not here.
fn window_shown() {
    SOMETHING_SHOWN.store(true, std::sync::atomic::Ordering::SeqCst);
    let crashed = CRASHED_ON.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(card) = crashed.filter(|_| cfg!(windows)) {
        // Its own thread: the box waits for OK, and the window must keep drawing meanwhile
        std::thread::spawn(move || {
            let (title, text) = telescope_core::gpu_marker::crash_text(&card);
            telescope_core::system::message_box(&title, &text);
        });
    }
}

/// Ends the process once the window is gone. Not with a normal exit on Linux and macOS: that takes the graphics driver down while its own threads may still be at the last pictures, which crashes, or waits for one that never ends.
fn leave(code: i32) {
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(unix)]
    telescope_core::system::end_now(code);
    #[cfg(not(unix))]
    if code != 0 {
        std::process::exit(code);
    }
}

/// What a start finds out before anything draws.
#[derive(Debug, PartialEq)]
enum Start {
    Go,
    /// A copy of the update guard started another one, or there is nothing more to do here.
    Done,
    /// A release without the folder it ships in.
    LeftItsFolder,
}

/// An update cut short is finished or rolled back first: it may be what left the folder without its ui-kit, and a release that
/// lost its folder can't draw anything.
fn settle_start(guard: impl FnOnce() -> bool, left_its_folder: impl FnOnce() -> bool) -> Start {
    if !guard() {
        return Start::Done;
    }
    if left_its_folder() { Start::LeftItsFolder } else { Start::Go }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_and_version_are_answered_and_other_words_are_not() {
        assert!(super::about("--help").unwrap().contains("--list-actions"));
        assert!(super::about("--version").unwrap().contains(&telescope_system::version::version().to_string()));
        assert!(super::about("pair").is_none() && super::about("--minimized").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn leaving_skips_the_clean_up_that_takes_the_graphics_driver_down() {
        extern "C" fn clean_up() {
            // SAFETY: _exit only ends the process
            unsafe { libc::_exit(9) }
        }
        const LEAVES: &str = "TELESCOPE_TEST_LEAVES";
        if std::env::var_os(LEAVES).is_some() {
            // SAFETY: the callback is a plain function that never returns
            unsafe { libc::atexit(clean_up) };
            leave(3);
        }
        let name = "tests::leaving_skips_the_clean_up_that_takes_the_graphics_driver_down";
        let ended = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", name]).env(LEAVES, "1").output().unwrap();
        assert_eq!(ended.status.code(), Some(3));
    }

    #[test]
    fn a_cut_short_update_is_settled_before_the_missing_ui_kit_is_held_against_the_folder() {
        // The guard's finishing the swap is what brings the ui-kit back, so the folder check must not run first
        let order = std::cell::RefCell::new(Vec::new());
        let start = settle_start(|| {
            order.borrow_mut().push("guard");
            false
        }, || {
            order.borrow_mut().push("folder");
            true
        });
        assert_eq!((start, order.take()), (Start::Done, vec!["guard"]));
        assert_eq!(settle_start(|| true, || true), Start::LeftItsFolder);
        assert_eq!(settle_start(|| true, || false), Start::Go);
    }

    // No refresh for a dev checkout or a dev profile, and this app is on a profile of its own unless asked not to be
    #[test]
    fn the_sign_in_entry_is_the_real_apps_to_repoint_only_on_the_real_profile() {
        use telescope_system::autostart::{desktop_file, enable, Place};
        let own = [DEV_PROFILE_ENV, "TELESCOPE_RS_PROFILE", "TELESCOPE_RS_REAL_CONFIG"];
        let home = telescope_core::testing::scratch_dir("signin");
        let (python, rust) = (vec!["/opt/telescope/start.sh".to_string(), "--minimized".to_string()], vec!["/opt/rs/telescope-rs".to_string()]);
        let entry = || std::fs::read_to_string(desktop_file(&home)).unwrap();
        let reset = || {
            own.iter().for_each(|name| std::env::remove_var(name));
            enable(&python, &Place::Xdg(home.clone())).unwrap();
        };
        let place = Place::Xdg(home.clone());
        // On its own profile (the default), a release build leaves the Python install's entry alone
        reset();
        std::env::set_var("TELESCOPE_RS_PROFILE", home.join("profile"));
        assert!(!refresh_sign_in_entry(false, &rust, &place));
        assert!(entry().contains("/opt/telescope/start.sh"), "{}", entry());
        // A source build leaves it alone on the real profile too
        reset();
        std::env::set_var("TELESCOPE_RS_REAL_CONFIG", "1");
        assert!(!refresh_sign_in_entry(true, &rust, &place));
        assert!(entry().contains("/opt/telescope/start.sh"));
        // Only a release build on the real profile repoints it
        assert!(refresh_sign_in_entry(false, &rust, &place));
        assert!(entry().contains("/opt/rs/telescope-rs") && !entry().contains("start.sh"));
        own.iter().for_each(|name| std::env::remove_var(name));
        #[cfg(target_os = "linux")]
        the_menu_entry_is_the_real_apps_to_write_only_on_the_real_profile();
    }

    // The app menu entry is written only where it repoints the sign-in one: never for a source build, a dev profile or the own profile
    // (run by the sign-in entry's test, since both set the profile in the environment)
    #[cfg(target_os = "linux")]
    fn the_menu_entry_is_the_real_apps_to_write_only_on_the_real_profile() {
        let own = [DEV_PROFILE_ENV, "TELESCOPE_RS_PROFILE", "TELESCOPE_RS_REAL_CONFIG"];
        let data = telescope_core::testing::scratch_dir("menu");
        let menu = telescope_system::autostart::menu_file(Some(&data));
        let command = vec!["/opt/rs/telescope-rs".to_string()];
        own.iter().for_each(|name| std::env::remove_var(name));
        // The own profile (the default) and a source build leave the real app's entry alone
        std::env::set_var("TELESCOPE_RS_PROFILE", data.join("profile"));
        assert!(!refresh_menu_entry(false, &command, Some(&data)));
        own.iter().for_each(|name| std::env::remove_var(name));
        std::env::set_var("TELESCOPE_RS_REAL_CONFIG", "1");
        assert!(!refresh_menu_entry(true, &command, Some(&data)));
        assert!(!menu.exists());
        // A release build on the real profile writes the entry and its icon
        assert!(refresh_menu_entry(false, &command, Some(&data)));
        assert!(std::fs::read_to_string(&menu).unwrap().contains("Exec=/opt/rs/telescope-rs\n"));
        assert!(telescope_system::autostart::icon_file(Some(&data)).exists());
        own.iter().for_each(|name| std::env::remove_var(name));
    }

    // A shipped build has no folder of catalogs: they're in the program, all of them, and they read like the files do
    #[test]
    fn the_translations_are_in_the_program() {
        use telescope_core::i18n::Source;
        let embedded = Source::Embedded { template: locale::TEMPLATE, catalogs: locale::CATALOGS };
        let folder = Source::Folder(std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../locale")).to_path_buf());
        assert_eq!(embedded.available(), folder.available());
        assert_eq!(embedded.available().len(), 16);
        for lang in embedded.available().iter().map(String::as_str).chain(["pseudo"]) {
            let (a, b) = (embedded.catalog(lang).unwrap(), folder.catalog(lang).unwrap());
            assert_eq!(a.len(), b.len(), "{lang}");
            // A floor that catches a missing catalogue: a changed English text starts over untranslated until the next translation pass
            assert!(a.len() > 1300, "{lang} has only {} texts", a.len());
            assert_eq!(embedded.is_draft(lang), folder.is_draft(lang), "{lang}");
        }
    }

    // A command or a duplicate launch changes nothing, and the one that gets the lock cleans up only after it has it
    #[test]
    fn only_the_copy_with_the_lock_touches_what_the_running_copy_owns() {
        let cleaned = std::cell::Cell::new(false);
        assert_eq!(own_the_lock(|| None, || cleaned.set(true)), None);
        assert!(!cleaned.get(), "a duplicate launch leaves it alone");
        let owned = std::cell::Cell::new(false);
        assert_eq!(own_the_lock(|| { owned.set(true); Some(()) }, || { assert!(owned.get()); cleaned.set(true); }), Some(()));
        assert!(cleaned.get());
    }

    // The app's own close reaches the splash, and none is no splash
    #[test]
    fn the_app_closes_the_splash_it_opened() {
        #[derive(Default)]
        struct Fake(std::sync::atomic::AtomicBool);

        impl telescope_system::splash::SplashWindow for Fake {
            fn update_text(&self, _text: &str) {}
            fn close(&self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let fake = Arc::new(Fake::default());
        close_splash(&Some(fake.clone() as Splash));
        assert!(fake.0.load(std::sync::atomic::Ordering::SeqCst));
        close_splash(&None);
    }

    #[test]
    fn saving_a_plugins_file_restarts_the_dev_copy() {
        let dir = telescope_core::testing::scratch_dir("dev-plugin");
        std::fs::write(dir.join("plugin.lua"), "one").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        watch_dev_plugins(vec![dir.clone()], std::time::Duration::from_millis(10), move || tx.send(()).unwrap());
        assert!(rx.recv_timeout(std::time::Duration::from_millis(100)).is_err(), "nothing changed yet");
        std::fs::write(dir.join("plugin.lua"), "changed").unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        // No folders, no watching
        watch_dev_plugins(Vec::new(), std::time::Duration::from_millis(1), || panic!("nothing to watch"));
    }

    #[test]
    fn minimized_and_moved_from_come_off_the_words_like_argparse_takes_them() {
        let mut words: Vec<String> = ["--minimized", "--moved-from=/old/Telescope", "-platform", "x"].map(String::from).to_vec();
        let launch = take_launch(&mut words);
        assert!(launch.minimized);
        assert_eq!(launch.moved_from, Some(PathBuf::from("/old/Telescope")));
        assert_eq!(words, ["-platform", "x"]);
    }

    #[test]
    fn main_takes_the_moved_from_folder() {
        let mut words: Vec<String> = ["--after-update", "--moved-from", r"C:\Users\l\Downloads\Telescope", "-style", "x"].map(String::from).to_vec();
        let launch = take_launch(&mut words);
        assert!(launch.after_update && !launch.restarted && !launch.minimized);
        assert_eq!(launch.moved_from, Some(PathBuf::from(r"C:\Users\l\Downloads\Telescope")));
        assert_eq!(words, ["-style", "x"]);
    }
}
