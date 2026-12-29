// Plugins really are plugins: the window starts, streams and quits with any one of them left
// out, Connection aside. Every built-in plugin as main.rs lists them, with what reaches this computer stood in for.
use crate::rig;
use crate::stand_ins::{NoAutostart, NoLink, NoTunnels, NoUpdates, Offers, OneCamera, TestMic};

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use serde_json::Value;
use slint::ComponentHandle;
use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_core::frame::PixelFormat;
use telescope_core::link::Link;
use telescope_core::media::Media;
use telescope_core::output::{Held, Outputs, Slot, VideoOutput, WaitScreen};
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::services::Services;
use telescope_core::ui::SlintSource;
use telescope_shell::plugins::ORDER;
use telescope_shell::window::{self, Window};
use telescope_system::shortcuts::{RemoteActions, ShortcutsPlugin};
use telescope_system::updates_plugin::UpdatesPlugin;

const REQUIRED: [&str; 1] = ["connection"];

/// OneCamera whose watch the test speaks for: what was asked to watch the main camera hears it say whether an app reads it.
#[derive(Default)]
struct WatchedCamera {
    watches: Arc<Mutex<Vec<Arc<Watch>>>>,
    /// Whether the black picture the window can hold is on the camera.
    black: Arc<std::sync::atomic::AtomicBool>,
}

struct Black(Arc<std::sync::atomic::AtomicBool>);

impl Held for Black {
    fn start(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    fn stop(&self) {
        self.0.store(false, Ordering::SeqCst);
    }
    fn running(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

impl WaitScreen for Black {
    fn show(&self, _width: u32, _height: u32, _what: &telescope_core::output::Shown, _mirror: bool) {
        self.start();
    }
    fn set_watched(&self, _watched: bool) {}
}

struct Watch {
    on_change: Box<dyn Fn(bool) + Send + Sync>,
    running: std::sync::atomic::AtomicBool,
}

struct WatchHandle(Arc<Watch>);

impl Held for WatchHandle {
    fn start(&self) {
        self.0.running.store(true, Ordering::SeqCst);
    }
    fn stop(&self) {
        self.0.running.store(false, Ordering::SeqCst);
    }
    fn running(&self) -> bool {
        self.0.running.load(Ordering::SeqCst)
    }
}

impl WatchedCamera {
    /// An app opens or lets go of the camera, told to whatever watches it now.
    fn says(&self, watched: bool) {
        let running: Vec<_> = self.watches.lock().unwrap().iter().filter(|w| w.running.load(Ordering::SeqCst)).cloned().collect();
        assert_eq!(running.len(), 1, "the main camera has one watch");
        (running[0].on_change)(watched);
    }
}

impl Outputs for WatchedCamera {
    fn slots(&self) -> Vec<Slot> {
        OneCamera.slots()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        OneCamera.formats()
    }
    fn open(&self, slot: u32, width: u32, height: u32, fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        OneCamera.open(slot, width, height, fps)
    }
    fn watch(&self, on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn Held>> {
        let watch = Arc::new(Watch { on_change, running: Default::default() });
        self.watches.lock().unwrap().push(watch.clone());
        Some(Box::new(WatchHandle(watch)))
    }
    fn blank_screen(&self) -> Option<Box<dyn WaitScreen>> {
        Some(Box::new(Black(self.black.clone())))
    }
}

struct NoSenders;

impl telescope_outputs::spout_send::Backend for NoSenders {
    fn open(&self, _name: &str, _width: u32, _height: u32) -> Result<Box<dyn telescope_outputs::spout_send::Sender>, String> {
        Err("no picture sharing in tests".into())
    }
}

thread_local! {
    /// Which computer Setup shows its rows for.
    static LINUX: Cell<bool> = const { Cell::new(cfg!(target_os = "linux")) };
}

/// Every built-in plugin there is.
pub fn every_plugin(bus: &telescope_core::BusSender) -> Vec<Box<dyn Plugin>> {
    every_plugin_on(bus, Arc::new(OneCamera), Arc::new(NoLink))
}

/// Every built-in plugin as main.rs lists them, with these virtual cameras and this link to phones.
pub fn every_plugin_on(bus: &telescope_core::BusSender, outputs: Arc<dyn Outputs>, link: Arc<dyn Link>) -> Vec<Box<dyn Plugin>> {
    let media: Arc<dyn Media> = Arc::new(telescope_media::FfmpegMedia);
    let pictures = telescope_effects::shared::picture_reader(media.clone());
    let web: Arc<dyn telescope_core::web::Web> = Arc::new(telescope_link::web::SystemWeb);
    let server = telescope_link::browser::plugin::system_server(web, telescope_core::testing::scratch_dir("browser-camera"), media.clone());
    let browser = telescope_link::browser::plugin::BrowserCameraPlugin::new(server, Vec::new);
    let scrcpy = telescope_streams::scrcpy::ScrcpyPlugin::new(telescope_streams::scrcpy::Adb { find: || None, serve: || () }, telescope_core::testing::scratch_dir("scrcpy"));
    let lenslink = telescope_streams::lenslink::LensLinkPlugin::new(None).without_discovery();
    let mobcam = telescope_streams::mobcam::MobcamPlugin::new(media.clone(), false).without_discovery();
    let streams = telescope_streams::network::NetworkStreamPlugin::new(media.clone(), None);
    let microphone = telescope_audio::plugin::MicrophonePlugin::new(Arc::new(TestMic), None).with_denoise_problem(Box::new(String::new))
        .with_source_audio(Arc::new(browser.mics())).with_source_audio(scrcpy.mics()).with_source_audio(lenslink.mics()).with_source_audio(mobcam.mics()).with_source_audio(streams.mics());
    let mut plugins: Vec<Box<dyn Plugin>> = vec![
        Box::new(telescope_setup::setup::SetupPlugin::new(outputs.clone(), link.clone(), media, "1.0", telescope_setup::setup::Language::found(&[])).for_platform(LINUX.get())),
        Box::new(telescope_link::plugin::ConnectionPlugin::new(link, telescope_link::shared::Shared::new(Arc::new(NoTunnels))).with_outputs(outputs.clone())),
        Box::new(browser),
        Box::new(telescope_outputs::webcam::WebcamPlugin::new(Box::new(|| Ok(Vec::new())), Box::new(|_| None), Default::default())),
        Box::new(scrcpy),
        Box::new(telescope_outputs::spout::SpoutPlugin::system()),
        Box::new(telescope_outputs::spout_send::SpoutSendPlugin::new(Some(Arc::new(NoSenders)))),
        Box::new(telescope_effects::cinema::CinemaPlugin::new()),
        Box::new(telescope_effects::background::BackgroundPlugin::with_reader(pictures.clone())),
        Box::new(telescope_effects::face_exposure::FaceExposurePlugin::new()),
        Box::new(telescope_effects::chroma_key::ChromaKeyPlugin::with_reader(pictures.clone())),
        Box::new(telescope_effects::fun_pack::FunPackPlugin::new()),
        Box::new(telescope_effects::privacy_blur::PrivacyBlurPlugin::new()),
        Box::new(telescope_effects::colour_grading::ColourGradingPlugin::new()),
        Box::new(telescope_effects::filters::FiltersPlugin::new()),
        Box::new(telescope_outputs::stream_output::StreamOutputPlugin::new(true)),
        Box::new(telescope_effects::transforms::TransformsPlugin::new()),
        Box::new(telescope_effects::framing::FramingPlugin::new()),
        Box::new(telescope_effects::desk::DeskPlugin::new()),
        Box::new(telescope_effects::name_tag::NameTagPlugin::new()),
        Box::new(telescope_effects::notes::NotesPlugin::new()),
        Box::new(telescope_effects::stereo_plugin::StereoPlugin::new()),
        Box::new(telescope_effects::composite_plugin::CompositePlugin::with(pictures, Some(outputs.clone()))),
        Box::new(microphone),
        Box::new(UpdatesPlugin::new(Arc::new(NoUpdates), "stable")),
        Box::new(telescope_outputs::wait_screen_plugin::WaitScreenPlugin::new(outputs.clone())),
        Box::new(ShortcutsPlugin::with_backend(RemoteActions::default(), Box::new(|_| None))),
        Box::new(telescope_system::startup::StartupPlugin::new(Arc::new(NoAutostart))),
        Box::new(telescope_effects::photos::PhotosPlugin::new()),
        Box::new(telescope_effects::phototrap::PhototrapPlugin::new()),
        Box::new(telescope_effects::stargazer::StargazerPlugin::new()),
        Box::new(telescope_effects::qr_reader::QrReaderPlugin::new()),
        Box::new(telescope_effects::on_air_plugin::OnAirPlugin::new(Arc::new(telescope_link::web::SystemWeb))),
        Box::new(telescope_setup::monitoring::MonitoringPlugin::new()),
        Box::new(telescope_setup::stats::StatsPlugin::new()),
        Box::new(telescope_setup::adjustments::AdjustmentsPlugin::new(Arc::new(telescope_media::FfmpegMedia))),
        Box::new(telescope_system::mcp::McpPlugin::new(telescope_system::mcp::McpHandle::default())),
        Box::new(lenslink),
        Box::new(mobcam),
        Box::new(streams),
    ];
    plugins.extend(telescope_shell::plugins::builtins(None, bus));
    plugins
}

/// Built-in plugins that stay out of presets, with why. A new plugin has to be in presets or be added here.
const NOT_IN_PRESETS: &[(&str, &str)] = &[
    ("setup", "machine-wide options, not a look"),
    ("connection", "connection state, not a look"),
    ("lenslink", "the iPhones added, not a look"),
    ("mobcam", "the iPhones added, not a look"),
    ("network_stream", "the streams added, not a look"),
    ("monitoring", "a readout, nothing to recall"),
    ("stats", "a readout, nothing to recall"),
    ("adjustments", "what the computer does to cope, not a look"),
    ("updates", "per-machine update channel"),
    ("shortcuts", "per-machine key bindings"),
    ("mcp", "per-machine tool server"),
    ("startup", "per-machine autostart"),
    ("onboarding", "first-run state, not a look"),
    ("presets", "holds the presets themselves"),
    ("preview", "viewer preferences, not the output"),
    ("cinema", "preview-only aids that never reach the output"),
    ("on_air", "holds a token and addresses"),
    ("qr_reader", "a tool that starts nothing a look needs"),
    ("privacy_blur", "it hides people on every camera, so one camera's preset must not switch it off"),
    ("wait_screen", "an image path and a size cache, both machine-bound"),
    ("notes", "the teleprompter's text and display are people's own content, kept out on purpose"),
    ("browser_camera", "its address and known browsers belong to one computer"),
    ("scrcpy", "which phone is connected to this computer and its camera"),
    ("spout_send", "where pictures are shared with other programs on this computer, not a look"),
];

#[test]
fn every_built_in_plugin_is_in_presets_or_has_a_reason_not_to_be() {
    let bus = telescope_core::EventBus::default();
    let infos: Vec<PluginInfo> = every_plugin(&bus.sender()).iter().map(|p| p.info()).collect();
    let names: BTreeSet<&str> = infos.iter().map(|i| i.name.as_str()).collect();
    let missing: Vec<&str> = infos.iter().filter(|i| !i.in_presets && !NOT_IN_PRESETS.iter().any(|(n, _)| *n == i.name)).map(|i| i.name.as_str()).collect();
    assert!(missing.is_empty(), "in neither presets nor NOT_IN_PRESETS: {missing:?}");
    for (name, why) in NOT_IN_PRESETS {
        assert!(names.contains(name), "{name} is not a built-in plugin any more, drop it from NOT_IN_PRESETS");
        assert!(!why.is_empty());
        assert!(!infos.iter().any(|i| i.name == *name && i.in_presets), "{name} is in presets now, drop it from NOT_IN_PRESETS");
    }
}

/// The Presets window lists each card with a few words: without an "on" switch a plugin gives its own (Plugin::preset_words).
#[test]
fn every_plugin_in_presets_says_what_a_preset_has_of_it() {
    // About the picked webcam or sender, and none is picked here
    const ABOUT_ONE_PICKED: [&str; 2] = ["webcam", "spout"];
    let bus = telescope_core::EventBus::default();
    for p in every_plugin(&bus.sender()).iter().filter(|p| p.info().in_presets) {
        let (name, words) = (p.info().name, p.preset_words(&p.preset_config()));
        assert_eq!(words.is_empty(), ABOUT_ONE_PICKED.contains(&name.as_str()), "{name} says {words:?}");
        assert_ne!(words, "Saved", "{name} needs a preset_words of its own");
        let (mut saved, mut now) = (p.preset_config(), p.preset_config());
        p.preset_compare(&mut saved, &mut now);
        assert!(!telescope_core::settings::moved_away(&saved, &now, &p.get_config()), "{name} differs from itself");
    }
}

/// With no phone and with one that isn't streaming, whatever an action refuses has a reason, and an action whose plugin is off can name it.
#[test]
fn every_refused_action_gives_a_reason() {
    use telescope_core::event::Event;
    let bus = telescope_core::EventBus::default();
    for count in [0, 1] {
        let (mut without, mut strays) = (Vec::new(), Vec::new());
        for mut plugin in every_plugin(&bus.sender()) {
            let mut host = telescope_core::testing::FakeHost::new();
            plugin.setup(&mut host);
            plugin.on_event(&mut host, &Event::PhonesChanged { count });
            for action in plugin.actions() {
                if telescope_core::actions::owner_of(&action.id) != plugin.info().name {
                    strays.push((action.id.clone(), plugin.info().name));
                }
                let params = Value::Object(action.params.iter().filter_map(|p| Some((p["name"].as_str()?.to_string(), p["default"].clone()))).collect());
                if plugin.run_action(&mut host, &action.id, &params).is_none() && plugin.why_not(&mut host, &action.id, &params).is_none() {
                    without.push(action.id);
                }
            }
        }
        assert!(strays.is_empty(), "core::actions::owner_of doesn't know whose they are: {strays:?}");
        assert!(without.is_empty(), "refused with {count} phones and no reason: {without:?}");
    }
}

fn init() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    if !DONE.replace(true) {
        i_slint_backend_testing::init_no_event_loop();
    }
}

/// A window with the built-in plugins but left_out, saving to folder.
pub fn build(folder: &Path, left_out: Option<&str>) -> Rc<Window> {
    build_on(folder, left_out, Arc::new(OneCamera))
}

/// build() on a computer with these virtual cameras.
fn build_on(folder: &Path, left_out: Option<&str>, outputs: Arc<dyn Outputs>) -> Rc<Window> {
    build_without(folder, &left_out.map(String::from).into_iter().collect(), outputs)
}

/// build() with only what can't be left out, for a test that brings the plugin it is about.
pub fn build_bare(folder: &Path) -> Rc<Window> {
    build_with(folder, &[], Arc::new(OneCamera))
}

/// build_on() with only these of the plugins that can be left out, for a test about them: a window takes the longer to compile and to start the more cards it has.
fn build_with(folder: &Path, only: &[&str], outputs: Arc<dyn Outputs>) -> Rc<Window> {
    let left_out = optional().into_iter().filter(|name| !only.contains(&name.as_str())).collect();
    build_without(folder, &left_out, outputs)
}

/// build_with() the ones whose sources people add.
fn build_adding(folder: &Path) -> Rc<Window> {
    build_with(folder, &["lenslink", "network_stream"], Arc::new(OneCamera))
}

/// build_on() with any number of plugins left out.
fn build_without(folder: &Path, left_out: &BTreeSet<String>, outputs: Arc<dyn Outputs>) -> Rc<Window> {
    init();
    let left_out = left_out.clone();
    let services = Arc::new(Services {
        link: Arc::new(NoLink), media: Arc::new(telescope_media::FfmpegMedia), outputs: outputs.clone(), audio: None, notifier: None, autostart: None,
        tray: None, plugins: Box::new(Vec::new), vision: None, plugin_problems: Default::default(), plugin_admin: None,
    });
    let file = ConfigFile::at(folder.join(CONFIG_FILENAME));
    assert!(file.update(|cfg| {
        cfg["plugins"] = serde_json::json!({"on": ORDER}); // the optional ones start out off
    }));
    let w = window::build(file, move |bus| {
        let mut plugins = every_plugin_on(bus, outputs, Arc::new(NoLink));
        plugins.retain(|p| !left_out.contains(&p.info().name));
        plugins.push(Box::new(Offers));
        telescope_shell::plugins::in_order(plugins)
    }, Some(services), None).unwrap();
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    w.process();
    w
}

fn every_name() -> BTreeSet<String> {
    init();
    let bus = telescope_core::EventBus::default();
    every_plugin(&bus.sender()).iter().map(|p| p.info().name).collect()
}

/// Every plugin that can be left out.
fn optional() -> Vec<String> {
    every_name().into_iter().filter(|n| !REQUIRED.contains(&n.as_str())).collect()
}

struct Errors(Mutex<Vec<String>>);

impl log::Log for Errors {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        // wgpu logs a missing Vulkan driver (as on CI runners) at error level; that's the machine, not a plugin
        metadata.level() <= log::Level::Error && !metadata.target().starts_with("wgpu")
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            self.0.lock().unwrap().push(format!("{}", record.args()));
        }
    }
    fn flush(&self) {}
}

static ERRORS: Errors = Errors(Mutex::new(Vec::new()));

fn starts_streams_and_quits(left_out: &BTreeSet<String>) {
    let dir = telescope_core::testing::scratch_dir("plugin-removal");
    let w = build_without(&dir, left_out, Arc::new(OneCamera));
    let names: BTreeSet<String> = w.state.borrow().slots.iter().map(|s| s.info.name.clone()).collect();
    assert!(names.is_disjoint(left_out));
    assert!(names.contains("connection"));

    // Every tab builds and comes up, whatever's missing
    telescope_shell::settings::open(&w, "general");
    let settings = telescope_shell::settings::current().expect("the settings window");
    let tabs = settings.tabs();
    for tab in &tabs {
        assert!(settings.show_tab(tab), "{tab}");
        w.process();
    }
    let has = |t: &str| tabs.iter().any(|x| x == t);
    assert_eq!(has("shortcuts"), !left_out.contains("shortcuts"), "{tabs:?}");
    assert_eq!(has("video") && has("audio") && has("devices"), !left_out.contains("setup"), "{tabs:?}");
    assert!(has("plugins"));
    telescope_shell::settings::forget();

    let workers: Arc<Mutex<Vec<Arc<rig::FakeWorker>>>> = Arc::default();
    *w.streams.maker.borrow_mut() = Some(rig::worker_maker(workers.clone()));
    w.stream_plugin_source("test:cam");
    w.process();
    assert!(w.is_streaming(), "without {left_out:?}");
    // A worker runs from the moment it's made
    let worker = workers.lock().unwrap().last().expect("a worker").clone();
    assert!(!worker.is_stopped());
    let source = w.streams.flow.borrow().sessions.find(Some("test:cam")).expect("the stream");
    w.worker_status(&source, "ok", "Streaming", None);
    assert!(w.state.borrow_mut().save_now());
    assert!(!w.state.borrow().diagnostics().is_empty());
    w.stop_all_streams();
    w.process();
    assert!(!w.is_streaming());
    assert!(worker.stops());
    w.shut_down();
    window::forget(); // the window is kept for callbacks from other threads until it's let go
}

/// Sets to leave out that between them have every plugin on while each other one is off, so one that can't do without another shows in at
/// least one of them: each is off in half of the sets, and no two in the same ones.
fn halves(names: &[String], sets: u32) -> Vec<BTreeSet<String>> {
    let off_in: Vec<u32> = (0..1 << sets).filter(|n: &u32| n.count_ones() == sets / 2).collect();
    assert!(names.len() <= off_in.len(), "{} plugins need more sets", names.len());
    let sets: Vec<BTreeSet<String>> = (0..sets).map(|set| names.iter().zip(&off_in).filter(|(_, off)| *off >> set & 1 == 1).map(|(n, _)| n.clone()).collect()).collect();
    for (a, b) in names.iter().flat_map(|a| names.iter().map(move |b| (a, b))).filter(|(a, b)| a != b) {
        assert!(sets.iter().any(|off| off.contains(a) && !off.contains(b)), "{b} is never tried without {a}");
    }
    sets
}

telescope_core::shares!(the_app_starts_streams_and_quits_without_any_one_optional_plugin:
    n01, n02, n03, n04, n05, n06, n07, n08, n09, n10, n11, n12, n13, n14, n15, n16, n17, n18, n19, n20,
    n21, n22);

/// With everything on and with each plugin that can be left out off, which is what GitHub runs (TELESCOPE_FULL_SWEEPS=true, on pull requests too).
/// Without that, for a quick run on your own computer, half of them are off at a time, eight times over.
fn the_app_starts_streams_and_quits_without_any_one_optional_plugin(share: telescope_core::testing::Share) {
    let _ = log::set_logger(&ERRORS);
    log::set_max_level(log::LevelFilter::Error);
    let full = std::env::var("TELESCOPE_FULL_SWEEPS").is_ok_and(|v| v == "true");
    let mut all = vec![BTreeSet::new()];
    all.extend(if full { optional().into_iter().map(|name| BTreeSet::from([name])).collect() } else { halves(&optional(), 8) });
    std::thread::Builder::new().stack_size(32 * 1024 * 1024).spawn(move || {
        for left_out in share.of(all) {
            // A panic says nothing of what was off
            println!("without {left_out:?}");
            starts_streams_and_quits(&left_out);
            // Compiling a window leaves most of a gigabyte freed but held by glibc
            telescope_system::memory::release_freed_memory();
        }
    }).unwrap().join().unwrap();
    // The host logs a plugin hook that panics instead of letting it through, so the log is where breakage shows
    assert_eq!(*ERRORS.0.lock().unwrap(), Vec::<String>::new());
}

#[test]
fn every_card_in_the_window_folds() {
    let dir = telescope_core::testing::scratch_dir("plugin-removal-folds");
    let w = build(&dir, None);
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0)); // a card scrolled out of view can't be found
    w.ui.show().unwrap();
    let titles: Vec<String> = {
        let st = w.state.borrow();
        st.cards().into_iter().filter_map(|i| {
            let card = &st.slots[i].card.as_ref()?.ui;
            let SlintSource::Text(text) = &card.source else { return None };
            telescope_shell::slint_source::heading(text, &card.component)
        }).collect()
    };
    assert!(titles.len() > 20, "{titles:?}");
    // Three show only while their source is picked, which Python's findChildren doesn't mind
    for name in ["browser_camera", "webcam", "scrcpy", "spout", "spout_send"] {
        w.state.borrow_mut().effects.push(telescope_shell::shell::Effect::Props { plugin: name.into(), ui: "card".into(), props: serde_json::json!({"visible": true}) });
    }
    w.process();
    let unfolding: Vec<&String> = titles.iter().filter(|t| !ElementHandle::find_by_accessible_label(&w.ui, t).any(|e| e.accessible_expandable() == Some(true))).collect();
    // These two have no rows until a phone is paired, and a card with nothing in it is not a fold
    let unfolding: Vec<&&String> = unfolding.iter().filter(|t| !["Microphone", "Expose for my face"].contains(&t.as_str())).collect();
    assert!(unfolding.is_empty(), "these don't fold: {unfolding:?}");
    let toggle = |label: &str, key: &str| {
        let e = ElementHandle::find_by_accessible_label(&w.ui, label).find(|e| e.accessible_role() == Some(AccessibleRole::Button) && e.accessible_expandable() == Some(true)).unwrap_or_else(|| panic!("{label}"));
        e.invoke_accessible_default_action();
        assert!(w.state.borrow().collapse.is_folded(key), "{key}");
    };
    // The cards fold by their titles now: no card keeps a heading of its own for a section
    toggle("Camera", "camera_control/Camera");
    toggle("Phone", "monitoring/Phone");
    w.shut_down();
}

#[test]
fn every_card_takes_the_props_a_plugin_may_set_on_it() {
    let dir = telescope_core::testing::scratch_dir("plugin-removal-card-props");
    let w = build(&dir, None);
    let names: Vec<String> = {
        let st = w.state.borrow();
        st.cards().into_iter().filter(|&i| st.slots[i].info.optional).map(|i| st.slots[i].info.name.clone()).collect()
    };
    assert!(names.iter().any(|n| n == "spout_send"), "{names:?}");
    for name in &names {
        for prop in ["enabled", "blocked"] {
            assert!(w.set_card_property(name, "card", prop, &Value::Bool(false)), "the {name} card has no {prop}");
        }
    }
    w.shut_down();
}

#[test]
fn a_plugin_switched_off_and_on_again_has_its_folds_as_it_left_them() {
    let dir = telescope_core::testing::scratch_dir("plugin-removal-off-and-on");
    let start = |only: &[&str]| build_with(&dir, only, Arc::new(OneCamera));
    let first = start(&["transforms", "camera_control", "monitoring"]);
    first.state.borrow_mut().collapse.set_folded("transforms/Transforms", true);
    first.state.borrow_mut().collapse.set_folded("camera_control/Camera", true);
    assert!(first.state.borrow_mut().save_now());
    first.shut_down();

    let without = start(&["camera_control", "monitoring"]); // Transforms is off for this run
    assert!(without.state.borrow().index("transforms").is_none());
    assert!(without.state.borrow().collapse.is_folded("camera_control/Camera"));
    assert!(without.state.borrow_mut().save_now());
    let saved = without.state.borrow().file.load();
    assert!(saved["collapsed"].as_array().unwrap().contains(&Value::String("transforms/Transforms".into())));
    without.shut_down();

    let again = start(&["transforms", "camera_control", "monitoring"]);
    assert!(again.state.borrow().collapse.is_folded("transforms/Transforms"));
    assert!(!again.state.borrow().collapse.is_folded("monitoring/Phone"));
    again.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0));
    again.ui.show().unwrap();
    // Open on screen: a title says it is expanded while what is under it shows
    let open = |label: &str| ElementHandle::find_by_accessible_label(&again.ui, label).find(|e| e.accessible_expandable() == Some(true)).unwrap_or_else(|| panic!("{label}")).accessible_expanded();
    assert_eq!((open("Transforms"), open("Camera"), open("Phone")), (Some(false), Some(false), Some(true)));
    let height = |label: &str| ElementHandle::find_by_accessible_label(&again.ui, label).map(|e| e.size().height).fold(0.0, f32::max);
    assert_eq!((height("Rotation"), height("Sharpening")), (0.0, 0.0), "what's under a folded title takes up no room");
    assert!(height("Battery under") > 0.0, "the Phone card stays open");
    let title = ElementHandle::find_by_accessible_label(&again.ui, "Transforms").find(|e| e.accessible_expandable() == Some(true)).expect("its title");
    title.invoke_accessible_default_action();
    // A person's fold glides
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(400));
    assert!(height("Rotation") > 0.0, "and unfolded, it's back");
    again.shut_down();
}

#[test]
fn only_connection_is_required() {
    let names = every_name();
    assert_eq!(names, ORDER.iter().map(|n| n.to_string()).collect(), "the built-in plugins are the Python app's");
    assert!(REQUIRED.iter().all(|n| names.contains(*n)));
    assert_eq!(names.len() - REQUIRED.len(), ORDER.len() - 1);
}

#[test]
fn the_list_here_is_the_one_the_app_starts_with() {
    let main = include_str!("../src/main.rs");
    let start = main.find("let mut plugins: Vec<Box<dyn telescope_core::plugin::Plugin>> = vec![").expect("main.rs lists the plugins");
    let list = &main[start..][..main[start..].find("];").unwrap()];
    let in_main = list.lines().filter(|l| l.trim_start().starts_with("Box::new(")).count();
    let bus = telescope_core::EventBus::default();
    let here = every_plugin(&bus.sender()).len() - telescope_shell::plugins::builtins(None, &bus.sender()).len();
    assert_eq!(here, in_main, "a plugin added in main.rs also goes in every_plugin here, and the other way round");
    let mics = |code: &str| code.matches(&format!(".with_source_audio{}", '(')).count();
    assert_eq!(mics(include_str!("plugin_removal.rs")), mics(main), "a source's mic given to Microphone in main.rs is given to it here too");
}

#[test]
fn no_plugin_folder_can_take_a_built_in_plugins_name() {
    use telescope_plugin_host::package::PluginFolder;
    use telescope_plugin_host::switches::Switches;
    let root = telescope_core::testing::scratch_dir("plugin-folder-reserved");
    let plugins = root.join("plugins");
    std::fs::create_dir_all(&plugins).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for dir in [&root, &plugins] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let names = every_name();
    for name in &names {
        let dir = plugins.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("plugin.json"), serde_json::json!({"name": name, "api": 2}).to_string()).unwrap();
        std::fs::write(dir.join("main.lua"), "return {}\n").unwrap();
    }
    let folder = PluginFolder::new(plugins, Switches::new(telescope_core::config::ConfigFile::at(root.join("telescope_config.json"))), ORDER.iter().map(|n| n.to_string()));
    let found = folder.find_installed();
    assert_eq!(found.len(), names.len());
    for item in found {
        assert!(item.problem.contains("already has that name"), "{}: {}", item.name, item.problem);
    }
}

#[test]
fn every_built_in_plugin_says_what_it_is_for_the_plugins_tab() {
    init();
    let bus = telescope_core::EventBus::default();
    let infos: Vec<PluginInfo> = every_plugin(&bus.sender()).iter().map(|p| p.info()).collect();
    for p in &infos {
        assert!(!p.title.is_empty() && !p.about.is_empty(), "{}", p.name);
        assert!(p.needs.is_empty(), "{}: a built-in plugin can't need another (ARCHITECTURE.md)", p.name);
    }
    let required: BTreeSet<&str> = infos.iter().filter(|p| p.required).map(|p| p.name.as_str()).collect();
    assert_eq!(required, BTreeSet::from(["connection", "setup", "updates"]));
}

// Real queries against the real tabs of a window with every plugin
fn opened(name: &str) -> (Rc<Window>, Rc<telescope_shell::settings::Settings>) {
    let w = build(&telescope_core::testing::scratch_dir(name), None);
    telescope_shell::settings::open(&w, "general");
    (w, telescope_shell::settings::current().expect("the settings window"))
}

fn names(settings: &telescope_shell::settings::Settings, query: &str) -> Vec<String> {
    settings.search_results(query).into_iter().map(|e| e.name).collect()
}

/// (what someone might type, the setting that should come up, how far down the list it may be)
const FINDS: &[(&str, &str, usize)] = &[
    ("120 fps", "Overdrive", 1),
    ("slow motion", "Overdrive", 1),
    // the name, or a part of it
    ("hardware acceleration", "Hardware acceleration", 1),
    ("canvas", "Canvas size", 1),
    ("max zoom", "Max zoom", 1),
    ("limiter", "Limiter", 1),
    ("wait screen", "Wait screen", 1),
    ("card colours", "Card colours", 1),
    ("copy diagnostics", "Bug reports", 2),
    ("wait before", "Wait before stopping", 1),
    ("sign in", "Open Telescope when I sign in", 1),
    ("keyboard", "Keyboard shortcuts", 1),
    // typos and the other spelling
    ("hardwre accel", "Hardware acceleration", 1),
    ("reslution", "Canvas size", 2),
    ("colour", "Card colours", 2),
    ("color", "Card colours", 2),
    ("limitr", "Limiter", 1),
    ("zomm", "Max zoom", 2),
    ("notificaton", "Tell me when it stops a stream", 3),
    ("mirorr", "Mirror it for apps that flip the camera", 2),
    ("web page", "Show the sign on a web page", 3),
    // what it does, in other words
    ("gpu", "Hardware acceleration", 2),
    ("nvidia", "Hardware acceleration", 2),
    ("hw accel", "Hardware acceleration", 1),
    ("hwaccel", "Hardware acceleration", 1),
    ("resolution", "Canvas size", 1),
    ("1080p", "Canvas size", 2),
    ("4k", "Canvas size", 3),
    ("portrait", "Canvas size", 2),
    ("aspect ratio", "Canvas size", 2),
    ("volume", "Max gain", 2),
    ("microphone boost", "Max gain", 2),
    ("quiet mic", "Max gain", 3),
    ("clipping", "Limiter", 2),
    ("distortion", "Limiter", 2),
    ("startup", "Open Telescope when I sign in", 2),
    ("run on startup", "Open Telescope when I sign in", 2),
    ("autostart", "Open Telescope when I sign in", 1),
    ("login", "Open Telescope when I sign in", 2),
    ("tray", "Open Telescope when I sign in", 3),
    ("start automatically", "Start", 3),
    ("stop when idle", "Stop", 3),
    ("delay", "Wait before stopping", 2),
    ("timeout", "Wait before stopping", 2),
    ("notify", "Tell me when it stops a stream", 3),
    ("black screen", "Wait screen", 2),
    ("custom image", "Wait screen", 3),
    ("placeholder", "Wait screen", 2),
    ("flip", "Mirror it for apps that flip the camera", 3),
    ("theme", "Card colours", 2),
    ("monochrome", "Card colours", 1),
    ("purple", "Card colours", 2),
    ("update", "Check daily", 4),
    ("nightly", "Channel", 1),
    ("stable", "Channel", 2),
    ("auto update", "Check daily", 2),
    ("version", "This version", 2),
    ("bug report", "Bug reports", 1),
    ("logs", "Bug reports", 2),
    ("debug", "Bug reports", 2),
    ("hotkey", "Shortcuts", 2),
    ("push to talk", "Shortcuts", 3),
    ("keybinding", "Shortcuts", 2),
    ("install plugin", "Added plugins", 2),
    ("extensions", "Added plugins", 4),
    ("apk", "Telescope.apk", 1),
    ("install the phone app", "Telescope.apk", 2),
    // asked as a question
    ("how do i change the resolution", "Canvas size", 1),
    ("where is the gpu setting", "Hardware acceleration", 2),
    ("turn on autostart", "Open Telescope when I sign in", 2),
];

/// Only a Linux desktop has settings of its own for these keys, elsewhere the card about them comes first. Goes by the computer the test runs on.
const GLOBAL_SHORTCUTS: (&str, &str, usize) = if cfg!(target_os = "linux") { ("global shortcuts", "Desktop shortcut settings", 3) } else { ("global shortcuts", "Everywhere", 1) };

const LINUX_ONLY: &[(&str, &str, usize)] = &[
    ("kernel module", "Kernel module", 1),
    ("v4l2loopback", "Kernel module", 2),
    ("load at boot", "Load when the computer starts", 1),
    ("reboot", "Load when the computer starts", 2),
    ("virtual camera not showing", "Kernel module", 4),
];

const WINDOWS_ONLY: &[(&str, &str, usize)] = &[
    ("driver", "Driver", 1),
    ("unitycapture", "Driver", 1),
    ("adb", "ADB", 1),
    ("usb", "ADB", 3),
    ("virtual camera not showing", "Driver", 3),
];

fn finds(name: &str, linux: bool, more: &[(&str, &str, usize)]) {
    LINUX.set(linux);
    let (_w, settings) = opened(name);
    // Python's fixture has no plugin tiles or groups on its Plugins tab
    let entries: Vec<_> = settings.entries().into_iter().filter(|e| e.tab != "plugins" || e.name == "Plugins" || e.name == "Added plugins").collect();
    let misses: Vec<String> = FINDS.iter().chain([&GLOBAL_SHORTCUTS]).chain(more).filter_map(|(query, wanted, within)| {
        let found: Vec<String> = telescope_shell::search::search_ex(&entries, query, 12).0.into_iter().map(|e| e.name).collect();
        let shown = &found[..found.len().min(*within)];
        (!shown.iter().any(|n| n == wanted)).then(|| format!("{query:?}: wanted {wanted:?} in the first {within}, got {:?}", &found[..found.len().min(5)]))
    }).collect();
    assert!(misses.is_empty(), "\n{}", misses.join("\n"));
    telescope_shell::settings::forget();
}

#[test]
fn finds_what_people_would_look_for_on_linux() {
    finds("search-linux", true, LINUX_ONLY);
}

#[test]
fn finds_what_people_would_look_for_on_windows() {
    finds("search-windows", false, WINDOWS_ONLY);
}

#[test]
fn sharing_with_other_programs_is_found_by_the_names_people_know_it_by() {
    let (_w, settings) = opened("search-programs");
    let (input, output) = if cfg!(target_os = "linux") { ("PipeWire input", "PipeWire output") } else { ("Spout capture", "Spout send") };
    for (query, wanted) in [("pipewire", input), ("pipewire", output), ("spout", input), ("spout", output), ("obs", output),
                            ("share", output), ("virtual camera", output), ("output", output), ("game", input)] {
        let found = names(&settings, query);
        assert!(found.iter().any(|n| n == wanted), "{query:?} doesn't find {wanted}: {found:?}");
    }
    telescope_shell::settings::forget();
}

#[test]
fn nonsense_finds_nothing() {
    let (_w, settings) = opened("search-nonsense");
    for query in ["zzzzzz", "qwertyuiop", "banana bread", "xx", "kubernetes"] {
        assert_eq!(names(&settings, query), Vec::<String>::new(), "{query}");
    }
    telescope_shell::settings::forget();
}

#[test]
fn results_say_where_the_setting_is() {
    let (_w, settings) = opened("search-where");
    let first = settings.search_results("canvas size").remove(0);
    assert_eq!((first.name.as_str(), first.tab.as_str(), first.path().as_str()), ("Canvas size", "video", "Video"));
    telescope_shell::settings::forget();
}

#[test]
fn one_letter_slips_and_swapped_letters_still_find_it() {
    let (_w, settings) = opened("search-slips");
    for query in ["hardwrae", "acceleraton", "lmiter", "cavnas", "micorphone"] {
        assert!(!names(&settings, query).is_empty(), "{query}");
    }
    telescope_shell::settings::forget();
}

#[test]
fn every_setting_can_be_found_by_its_own_name() {
    let (_w, settings) = opened("search-own-name");
    let entries = settings.entries();
    assert!(entries.len() > 25, "{}", entries.len());
    let lost: Vec<&str> = entries.iter().filter(|e| !telescope_shell::search::search_ex(&entries, &e.name, 5).0.contains(e)).map(|e| e.name.as_str()).collect();
    assert!(lost.is_empty(), "{lost:?}");
    telescope_shell::settings::forget();
}

fn remove_lenslink(video: Option<Vec<Vec<u8>>>) {
    use std::io::{ErrorKind, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use telescope_core::media::FrameSlot;
    use telescope_shell::worker::{StreamWorker, WorkerEvent};

    fn send(socket: &mut impl Write, kind: u8, keyframe: bool, payload: &[u8]) {
        let mut bytes = vec![b'O', b'B', b'S', b'C', 1, kind, 0, u8::from(keyframe)];
        bytes.extend_from_slice(&0u64.to_be_bytes());
        bytes.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        bytes.extend_from_slice(payload);
        socket.write_all(&bytes).unwrap();
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let dir = telescope_core::testing::scratch_dir("lenslink-removal");
    let w = build_bare(&dir);
    let plugin = telescope_streams::lenslink::LensLinkPlugin::new(Some(telescope_streams::lenslink::Target::Address(listener.local_addr().unwrap()))).without_discovery();
    assert!(!w.streams.plugin_sources.borrow().contains_key("lenslink:camera"));
    w.state.borrow_mut().register(Box::new(plugin)).unwrap();
    w.process();

    let (standby, waiting) = mpsc::channel();
    let frame_slot = Arc::new(Mutex::new(None::<Arc<dyn FrameSlot>>));
    let worker_slot = frame_slot.clone();
    *w.streams.maker.borrow_mut() = Some(Rc::new(move |setup, slot, events| {
        *worker_slot.lock().unwrap() = Some(slot.clone());
        let standby = standby.clone();
        let events = Arc::new(move |event| {
            if matches!(&event, WorkerEvent::Status(_, text) if text == "Starting the camera on the iPhone") {
                let _ = standby.send(());
            }
            events(event);
        });
        Arc::new(StreamWorker::start(setup, Arc::new(telescope_media::FfmpegMedia), Arc::new(OneCamera), slot, events).unwrap())
    }));
    w.stream_plugin_source("lenslink:camera");
    assert!(w.is_streaming());

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("LensLink did not connect: {error}"),
        }
    };
    socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    send(&mut socket, 1, false, br#"{"protocol":1,"kind":"camera","standby":true}"#);
    waiting.recv_timeout(Duration::from_secs(30)).unwrap();
    if let Some(video) = video {
        send(&mut socket, 2, false, br#"{"codec":"h264","width":64,"height":64}"#);
        for unit in video {
            send(&mut socket, 3, true, &unit);
        }
        let slot = frame_slot.lock().unwrap().clone().unwrap();
        assert!(slot.wait_newer(0, Duration::from_secs(3)), "LensLink did not publish a picture");
    }

    let i = w.state.borrow().index(telescope_streams::lenslink::PLUGIN_NAME).unwrap();
    w.state.borrow_mut().call(i, |plugin, host| plugin.shutdown(host)).unwrap();
    w.process();
    assert!(!w.streams.plugin_sources.borrow().contains_key("lenslink:camera"));
    assert!(!w.is_streaming());
    let mut commands = Vec::new();
    socket.read_to_end(&mut commands).expect("removal closes the connection");
    assert!(String::from_utf8_lossy(&commands).contains("start_stream"));
    w.shut_down();
    window::forget();
}

#[test]
fn an_added_iphone_is_still_a_source_after_a_restart() {
    let dir = telescope_core::testing::scratch_dir("lenslink-restart");
    let w = build_adding(&dir);
    let id = add_source(&w, "lenslink", "", "192.168.1.20");
    assert!(w.state.borrow_mut().save_now());
    w.shut_down();
    window::forget();

    let again = build_adding(&dir);
    assert_eq!(added(&again, "lenslink"), BTreeSet::from([id]));
    again.shut_down();
    window::forget();
}

#[test]
fn an_added_network_stream_is_still_a_source_after_a_restart() {
    let dir = telescope_core::testing::scratch_dir("network-restart");
    let w = build_adding(&dir);
    let id = add_source(&w, "network", "srt", "9000");
    assert!(w.state.borrow_mut().save_now());
    w.shut_down();
    window::forget();

    let again = build_adding(&dir);
    assert_eq!(added(&again, "network"), BTreeSet::from([id]));
    again.shut_down();
    window::forget();
}

/// The ids of the added sources of one kind.
fn added(w: &Window, kind: &str) -> BTreeSet<String> {
    w.streams.plugin_sources.borrow().keys().filter(|id| id.starts_with(&format!("{kind}:"))).cloned().collect()
}

/// Adds a source the way the Add a source dialog does and gives the id it got.
fn add_source(w: &Rc<Window>, kind: &str, choice: &str, address: &str) -> String {
    let before = added(w, kind);
    w.emit(telescope_core::Event::SourceAddressEntered { kind: kind.into(), address: address.into(), choice: choice.into() });
    w.process();
    let mut new = added(w, kind).into_iter().filter(|id| !before.contains(id));
    let id = new.next().expect("a new source");
    assert_eq!(new.next(), None);
    id
}

/// Every source there is without a webcam or a Spout sender here: its plugin, what the Microphone card calls its mic and what it says it is.
const SOURCES: [(&str, &str, &str, &str); 5] = [
    ("browser_camera", "Browser microphone", "wifi", "Any device with a browser"),
    ("scrcpy", "Phone microphone", "phone", "Android phone"),
    ("lenslink", "Phone microphone", "video", "iPhone with LensLink"),
    ("network_stream", "Camera microphone", "stream", "Network stream"),
    ("mobcam", "Camera microphone", "video", "iPhone with Moblin"),
];

/// A window with everything but left_out, with the id each plugin in SOURCES gave its source.
fn with_every_source(left_out: &BTreeSet<String>) -> (Rc<Window>, Vec<(&'static str, &'static str, String)>) {
    let dir = telescope_core::testing::scratch_dir("source-removal");
    // An iPhone with Moblin is only added from a cable, so this one is in the settings already
    let phones = serde_json::json!({"phones": [{"id": "mobcam:1", "name": "Desk iPhone", "udid": "00008030-000000000001"}]});
    assert!(ConfigFile::at(dir.join(CONFIG_FILENAME)).update(|cfg| cfg["plugin_configs"]["mobcam"] = phones.clone()));
    let w = build_without(&dir, left_out, Arc::new(OneCamera));
    w.process();
    let sources = SOURCES.iter().filter(|(plugin, ..)| !left_out.contains(*plugin)).map(|&(plugin, mic, icon, description)| {
        let id = match plugin {
            "lenslink" => add_source(&w, "lenslink", "", "192.168.1.20"),
            "network_stream" => add_source(&w, "network", "srt", "9000"),
            "mobcam" => "mobcam:1".into(),
            "browser_camera" => "browser".to_string(),
            _ => plugin.into(),
        };
        let about = w.streams.plugin_sources.borrow()[&id].lock().unwrap().about();
        assert_eq!((about.icon.as_str(), about.description.as_str(), about.added), (icon, description, matches!(plugin, "browser_camera" | "scrcpy")), "{plugin}");
        (plugin, mic, id)
    }).collect();
    (w, sources)
}

/// What the Microphone card calls the picked source's mic, when there's a card.
fn mic_name(w: &Window) -> Option<String> {
    let name = (0..200).find_map(|i| w.ui.get_property(&format!("p{i}-toggle-name")).ok())?;
    slint::SharedString::try_from(name).ok().map(String::from)
}

fn pick(w: &Rc<Window>, id: &str) {
    w.emit(telescope_core::Event::SelectSource { source_id: id.into() });
    w.process();
}

#[test]
fn a_sources_plugin_can_go_while_its_source_is_picked() {
    // Browser camera only stops its server here: it goes at a restart, which the next test covers
    for (plugin, ..) in SOURCES.into_iter().filter(|(plugin, ..)| *plugin != "browser_camera") {
        let (w, sources) = with_every_source(&BTreeSet::new());
        let offered = |id: &str| w.streams.plugin_sources.borrow().contains_key(id);
        let (_, mic, id) = sources.iter().find(|(p, ..)| *p == plugin).unwrap();
        pick(&w, id);
        assert_eq!(w.state.borrow().selected.as_deref(), Some(id.as_str()));
        assert_eq!(mic_name(&w).as_deref(), Some(*mic), "{id}");

        let i = w.state.borrow().index(plugin).unwrap();
        w.state.borrow_mut().call(i, |plugin, host| plugin.shutdown(host)).unwrap();
        w.process();
        assert!(!offered(id), "{id} goes with {plugin}");
        assert_ne!(w.state.borrow().selected.as_deref(), Some(id.as_str()));
        for (other, _, id) in sources.iter().filter(|(p, ..)| *p != plugin) {
            assert!(offered(id), "{other} keeps its source without {plugin}");
        }
        w.shut_down();
        window::forget();
    }
}

#[test]
fn a_source_can_be_picked_without_the_microphone_card_or_any_other_sources_plugin() {
    let about_sources: Vec<String> = ["microphone"].into_iter().chain(SOURCES.map(|(plugin, ..)| plugin)).map(String::from).collect();
    // The other optional plugins have nothing to do with sources, and with them each window takes three times as long to compile
    let others: BTreeSet<String> = optional().into_iter().filter(|n| !about_sources.contains(n)).collect();
    for left_out in halves(&about_sources, 4) {
        let (w, sources) = with_every_source(&left_out.union(&others).cloned().collect());
        assert!(!sources.is_empty());
        for (plugin, mic, id) in &sources {
            pick(&w, id);
            assert_eq!(w.state.borrow().selected.as_deref(), Some(id.as_str()), "{plugin} without {left_out:?}");
            assert_eq!(mic_name(&w).as_deref(), (!left_out.contains("microphone")).then_some(*mic), "{plugin} without {left_out:?}");
        }
        w.shut_down();
        window::forget();
    }
}

/// What the settings file holds under a source's id: its name in Sources, its virtual camera and its own settings.
fn saved_under(dir: &Path, id: &str) -> [Value; 3] {
    let cfg = ConfigFile::at(dir.join(CONFIG_FILENAME)).load();
    [&cfg["plugin_configs"]["connection"]["source_names"], &cfg["output_slots"], &cfg["devices"]].map(|by_id| by_id[id].clone())
}

#[test]
fn a_source_added_after_a_reset_or_a_removal_never_gets_an_old_ones_settings() {
    for (kind, choice, first, second, third) in [("lenslink", "", "192.168.1.20", "192.168.1.21", "192.168.1.22"), ("network", "srt", "9000", "9001", "9002")] {
        let dir = telescope_core::testing::scratch_dir("added-source-ids");
        let restart = |w: Rc<Window>| {
            w.shut_down();
            window::forget();
            build_adding(&dir)
        };
        let w = build_adding(&dir);
        let old = add_source(&w, kind, choice, first);
        assert!(w.state.borrow_mut().save_now());
        w.shut_down();
        window::forget();
        assert!(ConfigFile::at(dir.join(CONFIG_FILENAME)).update(|cfg| {
            cfg["plugin_configs"]["connection"]["source_names"][&old] = "Desk".into();
            cfg["output_slots"][&old] = 2.into();
            cfg["devices"][&old]["plugin_configs"]["name_tag"]["name"] = "Old".into();
        }));
        let before = saved_under(&dir, &old);
        assert!(before.iter().all(|v| !v.is_null()), "{before:?}");

        let w = build_adding(&dir);
        w.state.borrow_mut().reset_all_settings().unwrap();
        let w = restart(w);
        assert_eq!(added(&w, kind), BTreeSet::from([old.clone()]), "a reset keeps the {kind} sources people added");
        assert_eq!(saved_under(&dir, &old)[..2], before[..2], "and what goes with them");
        let new = add_source(&w, kind, choice, second);
        assert!(w.state.borrow_mut().save_now());
        assert_ne!(new, old);
        assert_eq!(saved_under(&dir, &new)[0], Value::Null, "{new} came with a name");

        // Removing the newest and adding another doesn't hand its id on either
        w.emit(telescope_core::Event::ForgetSourceRequested { source_id: new.clone() });
        w.process();
        let again = add_source(&w, kind, choice, third);
        assert!(again != old && again != new, "{again}");
        w.shut_down();
        window::forget();
    }
}

/// A file that was reset by an older Telescope, which dropped the added sources but left what was saved under their ids.
#[test]
fn a_new_source_skips_what_an_earlier_reset_left_behind() {
    let dir = telescope_core::testing::scratch_dir("added-source-leftovers");
    assert!(ConfigFile::at(dir.join(CONFIG_FILENAME)).update(|cfg| {
        cfg["version"] = 3.into();
        for id in ["lenslink:1", "network:1"] {
            cfg["plugin_configs"]["connection"]["source_names"][id] = "Desk".into();
            cfg["output_slots"][id] = 2.into();
        }
    }));
    let w = build_adding(&dir);
    assert_ne!(add_source(&w, "lenslink", "", "192.168.1.20"), "lenslink:1");
    assert_ne!(add_source(&w, "network", "srt", "9000"), "network:1");
    w.shut_down();
    window::forget();
}

#[test]
fn automatic_streaming_starts_for_a_camera_app_without_any_one_optional_plugin() {
    for left_out in [None, Some("wait_screen")] {
        let dir = telescope_core::testing::scratch_dir("automatic-removal");
        assert!(ConfigFile::at(dir.join(CONFIG_FILENAME)).update(|cfg| {
            cfg["version"] = 3.into();
            cfg["plugin_configs"]["startup"]["start_on"] = "watched".into();
        }));
        let camera = Arc::new(WatchedCamera::default());
        let w = match left_out {
            None => build_on(&dir, None, camera.clone()),
            // The one it is about, so the smallest window it can start in
            Some(_) => build_with(&dir, &["startup"], camera.clone()),
        };
        w.state.borrow_mut().selected = Some("test:cam".into()); // as picked in the header bar
        let workers: Arc<Mutex<Vec<Arc<rig::FakeWorker>>>> = Arc::default();
        *w.streams.maker.borrow_mut() = Some(rig::worker_maker(workers.clone()));
        w.emit(telescope_core::Event::PhoneReady { phone_id: "test:cam".into(), ready: true });
        w.process();
        assert!(!w.is_streaming(), "nothing reads the camera yet");
        // Without Wait screen the window holds the camera itself: v4l2loopback offers it to apps only while something writes to it
        let black = || camera.black.load(Ordering::SeqCst);
        let stands_in = left_out == Some("wait_screen");
        assert_eq!(black(), stands_in, "apps can open the camera without {left_out:?}");
        camera.says(true);
        w.process();
        assert!(w.is_streaming(), "without {left_out:?}");
        assert!(!black(), "the stream has the camera");
        // The stream can leave the camera while it goes on (the phone's camera turned off with the mic on)
        w.emit(telescope_core::Event::IdleOutputs { slots: vec![0] });
        w.process();
        assert_eq!(black(), stands_in);
        // And come back to it
        w.emit(telescope_core::Event::IdleOutputs { slots: vec![] });
        w.process();
        assert!(!black(), "the stream has the camera again");
        w.stop_all_streams();
        w.process();
        assert!(!w.is_streaming());
        assert_eq!(black(), stands_in);
        w.shut_down();
        assert!(!black(), "quitting lets the camera go");
        window::forget();
    }
}

#[test]
fn lenslink_can_be_removed_while_connecting() {
    remove_lenslink(None);
}

#[test]
fn lenslink_can_be_removed_while_streaming() {
    if let Some(video) = telescope_media::test_h264(&[96, 112], 64, 64, 1, false) {
        remove_lenslink(Some(video));
    }
}

#[test]
fn network_stream_listens_only_while_streaming_and_can_be_removed_while_waiting() {
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;
    use telescope_core::media::NetworkStream;
    use telescope_shell::worker::{StreamWorker, WorkerEvent};

    let port = telescope_core::testing::free_port();
    let free = || TcpListener::bind(("0.0.0.0", port)).is_ok();
    let dir = telescope_core::testing::scratch_dir("network-stream-removal");
    let w = build_bare(&dir);
    let media: Arc<dyn telescope_core::media::Media> = Arc::new(telescope_media::FfmpegMedia);
    let plugin = telescope_streams::network::NetworkStreamPlugin::new(media, Some(NetworkStream::RtmpListen { port }));
    w.state.borrow_mut().register(Box::new(plugin)).unwrap();
    w.process();
    assert!(w.streams.plugin_sources.borrow().contains_key("network:stream"));
    assert!(free(), "adding the source opens no port");

    let (waiting_tx, waiting) = mpsc::channel();
    *w.streams.maker.borrow_mut() = Some(Rc::new(move |setup, slot, events| {
        let waiting_tx = waiting_tx.clone();
        let events = Arc::new(move |event| {
            if matches!(&event, WorkerEvent::Status(_, text) if text.starts_with("Waiting for the app to send RTMP")) {
                let _ = waiting_tx.send(());
            }
            events(event);
        });
        Arc::new(StreamWorker::start(setup, Arc::new(telescope_media::FfmpegMedia), Arc::new(OneCamera), slot, events).unwrap())
    }));
    w.stream_plugin_source("network:stream");
    assert!(w.is_streaming());
    waiting.recv().expect("the source says it is waiting for the app");
    // Open while the source waits. Asking takes the port for a moment, and a source that comes just then tries again later
    while free() {
        std::thread::sleep(Duration::from_millis(50));
    }

    let i = w.state.borrow().index(telescope_streams::network::PLUGIN_NAME).unwrap();
    w.state.borrow_mut().call(i, |plugin, host| plugin.shutdown(host)).unwrap();
    w.process();
    assert!(!w.streams.plugin_sources.borrow().contains_key("network:stream"));
    assert!(!w.is_streaming());
    // Removal frees the port
    while !free() {
        std::thread::sleep(Duration::from_millis(50));
    }
    w.shut_down();
    window::forget();
}
