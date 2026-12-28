// What a screen reader gets from the window: every control says what it is, so "Off" is never all there is to hear. The
// window is built with every plugin (and the example plugin from the plugins folder) and read through Slint's testing
// backend, which sees the same accessible tree AccessKit hands to Orca, NVDA and Narrator. Nothing reaches the desktop.

use crate::stand_ins::{NoAutostart, NoLink, NoTunnels, NoUpdates, Offers, OneCamera, TestMic};
use i_slint_backend_testing::ElementHandle;

use slint::ComponentHandle;
use std::cell::Cell;

use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_core::link::Link;
use telescope_core::media::Media;
use telescope_core::output::Outputs;
use telescope_core::plugin::Plugin;
use telescope_core::services::Services;

use telescope_shell::plugins::ORDER;
use telescope_shell::window::{self, Window};
use telescope_system::shortcuts::{RemoteActions, ShortcutsPlugin};
use telescope_system::updates_plugin::UpdatesPlugin;

thread_local! {
    /// Which computer Setup shows its rows for.
    static LINUX: Cell<bool> = const { Cell::new(cfg!(target_os = "linux")) };
}

/// Every built-in plugin there is.
fn every_plugin(bus: &telescope_core::BusSender) -> Vec<Box<dyn Plugin>> {
    let link: Arc<dyn Link> = Arc::new(NoLink);
    let outputs: Arc<dyn Outputs> = Arc::new(OneCamera);
    let media: Arc<dyn Media> = Arc::new(telescope_media::FfmpegMedia);
    let pictures = telescope_effects::shared::picture_reader(media.clone());
    let web: Arc<dyn telescope_core::web::Web> = Arc::new(telescope_link::web::SystemWeb);
    let server = telescope_link::browser::plugin::system_server(web, telescope_core::testing::scratch_dir("browser-camera"), media.clone());
    let mut plugins: Vec<Box<dyn Plugin>> = vec![
        Box::new(telescope_setup::setup::SetupPlugin::new(outputs.clone(), link.clone(), media, "1.0", telescope_setup::setup::Language::found(&[])).for_platform(LINUX.get())),
        Box::new(telescope_link::plugin::ConnectionPlugin::new(link, telescope_link::shared::Shared::new(Arc::new(NoTunnels))).with_outputs(outputs.clone())),
        Box::new(telescope_link::browser::plugin::BrowserCameraPlugin::new(server, Vec::new)),
        Box::new(telescope_outputs::webcam::WebcamPlugin::new(Box::new(|| Ok(Vec::new())), Box::new(|_| None), Default::default())),
        Box::new(telescope_outputs::spout::SpoutPlugin::system()),
        Box::new(telescope_outputs::spout_send::SpoutSendPlugin::system()),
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
        Box::new(telescope_audio::plugin::MicrophonePlugin::new(Arc::new(TestMic), None).with_denoise_problem(Box::new(String::new))),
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
    ];
    plugins.extend(telescope_shell::plugins::builtins(None, bus));
    plugins
}

fn init() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    if !DONE.replace(true) {
        i_slint_backend_testing::init_no_event_loop();
    }
}

/// The example plugin as the plugins folder hands it over, switched on.
fn installed(root: &Path) -> Vec<Box<dyn Plugin>> {
    use telescope_plugin_host::package::PluginFolder;
    use telescope_plugin_host::switches::Switches;
    let folder = root.join("plugins");
    std::fs::create_dir_all(&folder).unwrap();
    #[cfg(unix)]
    for path in [root, folder.as_path()] {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/plugin-host/example-plugins/black_and_white");
    let target = folder.join("black_and_white");
    std::fs::create_dir_all(target.join("shaders")).unwrap();
    for entry in std::fs::read_dir(&example).unwrap().flatten() {
        let to = target.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            for inner in std::fs::read_dir(entry.path()).unwrap().flatten() {
                std::fs::copy(inner.path(), to.join(inner.file_name())).unwrap();
            }
        } else {
            std::fs::copy(entry.path(), &to).unwrap();
        }
    }
    let p = PluginFolder::new(&folder, Switches::new(ConfigFile::at(root.join("telescope_config.json"))), []);
    let [found] = &p.find_installed()[..] else { panic!("one plugin") };
    p.set_enabled(found, true).unwrap();
    let (loaded, failed) = p.load_enabled("en");
    assert!(failed.is_empty(), "{failed:?}");
    loaded
}

/// A window with every built-in plugin and the example one, saving to folder.
fn build(folder: &Path) -> Rc<Window> {
    init();
    let services = Arc::new(Services {
        link: Arc::new(NoLink), media: Arc::new(telescope_media::FfmpegMedia), outputs: Arc::new(OneCamera), audio: None, notifier: None, autostart: None,
        tray: None, plugins: Box::new(Vec::new), vision: None, plugin_problems: Default::default(), plugin_admin: None,
    });
    let file = ConfigFile::at(folder.join(CONFIG_FILENAME));
    assert!(file.update(|cfg| {
        cfg["plugins"] = serde_json::json!({"on": ORDER}); // the optional ones start out off
    }));
    let added = Mutex::new(Some(installed(folder)));
    let w = window::build(file, move |bus| {
        let mut plugins = every_plugin(bus);
        plugins.push(Box::new(Offers));
        plugins.extend(added.lock().unwrap().take().unwrap_or_default());
        telescope_shell::plugins::in_order(plugins)
    }, Some(services), None).unwrap();
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    w.process();
    w
}

use i_slint_backend_testing::{AccessibleRole, ElementRoot};

/// Everything wrong with this window for someone who can't see it or has no mouse (telescope_shell::walk says what it looks for).
fn problems(ui: &slint_interpreter::ComponentInstance, window: &str) -> Vec<String> {
    telescope_shell::walk::walk(ui).troubles.into_iter().map(|t| format!("{window}: {t}")).collect()
}

#[test]
fn every_control_says_what_it_is_and_the_keyboard_gets_to_it() {
    let dir = telescope_core::testing::scratch_dir("a11y");
    let w = build(&dir);
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0)); // a card scrolled out of view has no place to be found at
    w.ui.show().unwrap();
    for name in ["browser_camera", "webcam", "spout", "spout_send"] {
        w.state.borrow_mut().effects.push(telescope_shell::shell::Effect::Props { plugin: name.into(), ui: "card".into(), props: serde_json::json!({"visible": true}) });
    }
    // What a paired phone adds
    w.state.borrow_mut().effects.push(telescope_shell::shell::Effect::Props { plugin: "connection".into(), ui: "card".into(), props: serde_json::json!({"route-shown": true, "route-row-shown": true}) });
    w.process();
    // Open every fold, so what's under a heading is in the tree too
    for _ in 0..3 {
        for e in w.ui.root_element().query_descendants().match_predicate(|e| e.accessible_expandable() == Some(true) && e.accessible_expanded() == Some(false) && e.accessible_role() == Some(AccessibleRole::Button)).find_all() {
            e.invoke_accessible_default_action();
        }
        // What opens slides in first
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(1));
    }
    let mut found = problems(&w.ui, "main window");
    let names: Vec<String> = w.state.borrow().slots.iter().map(|s| s.info.name.clone()).collect();
    assert!(names.iter().any(|n| n == "black_and_white"), "the example plugin's card is in the window: {names:?}");
    assert!(ElementHandle::find_by_accessible_label(&w.ui, "Black and white").next().is_some());

    telescope_shell::settings::open(&w, "general");
    let settings = telescope_shell::settings::current().expect("the settings window");
    settings.ui.window().set_size(slint::LogicalSize::new(940.0, 9000.0));
    for tab in settings.tabs() {
        assert!(settings.show_tab(&tab), "{tab}");
        w.process();
        found.extend(problems(&settings.ui, &format!("settings tab {tab}")));
    }
    telescope_shell::settings::forget();
    w.shut_down();
    found.sort();
    found.dedup();
    assert!(found.is_empty(), "{} things to fix for a screen reader or the keyboard:\n{}", found.len(), found.join("\n"));
}

/// Every piece of text the accessibility tree of this window carries, as the screen reader backends build it: only items
/// with an accessible property are nodes (the testing backend's ElementHandle also shows plain text items).
fn spoken(ui: &slint_interpreter::ComponentInstance) -> Vec<String> {
    use i_slint_core::accessibility::{accessible_descendents, AccessibleStringProperty as P};
    use i_slint_core::item_tree::ItemRc;
    fn walk(item: &ItemRc, said: &mut Vec<String>) {
        for node in accessible_descendents(item) {
            for p in [P::Label, P::Value, P::Description, P::Id, P::PlaceholderText] {
                said.extend(node.accessible_string_property(p).map(|s| s.to_string()));
            }
            walk(&node, said);
        }
    }
    let root = ItemRc::new_root(i_slint_core::window::WindowInner::from_pub(ui.window()).component());
    let mut said = Vec::new();
    walk(&root, &mut said);
    said
}

#[test]
fn search_keywords_never_reach_a_screen_reader() {
    let w = build(&telescope_core::testing::scratch_dir("a11y-keywords"));
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0));
    w.ui.show().unwrap();
    w.process();
    let mut tree = spoken(&w.ui);
    telescope_shell::settings::open(&w, "general");
    let settings = telescope_shell::settings::current().expect("the settings window");
    settings.ui.window().set_size(slint::LogicalSize::new(940.0, 9000.0));
    for tab in settings.tabs() {
        assert!(settings.show_tab(&tab), "{tab}");
        w.process();
        tree.extend(spoken(&settings.ui));
    }
    let keywords: Vec<String> = settings.entries().into_iter().flat_map(|e| [e.keywords, e.card_keywords, e.tab_keywords]).map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect();
    assert!(keywords.len() > 20, "the search has keywords to hide: {}", keywords.len());
    assert!(tree.len() > 200, "the tree was read: {} strings", tree.len());
    let mut leaked: Vec<String> = tree.iter().filter(|t| t.contains('\u{1f}') || t.contains("-words") || keywords.contains(&t.trim().to_string())).cloned().collect();
    leaked.sort();
    leaked.dedup();
    telescope_shell::settings::forget();
    w.shut_down();
    assert!(leaked.is_empty(), "search keywords in the accessibility tree: {leaked:?}");
}

#[test]
fn a_window_back_from_the_tray_reads_the_same_and_announces_nothing_old() {
    let w = build(&telescope_core::testing::scratch_dir("a11y-back-from-tray"));
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0));
    w.ui.show().unwrap();
    w.process();
    let a_moment = || i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_secs(4));
    a_moment();
    w.ui.set_property("spoken-status", slint_interpreter::Value::String("Stream dropped".into())).unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
    assert!(spoken(&w.ui).iter().any(|t| t == "Stream dropped"), "a change is announced");
    a_moment();
    let before = spoken(&w.ui);
    assert!(!before.iter().any(|t| t == "Stream dropped"), "and only once");
    telescope_shell::asleep::there_and_back(&w).unwrap();
    assert_eq!(w.ui.get_global_property("Motion", "off").unwrap(), slint_interpreter::Value::Bool(true), "nothing fades in a second time");
    w.ui.show().unwrap();
    w.process();
    telescope_shell::asleep::drawn(|| ());
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
    assert_eq!(w.ui.get_global_property("Motion", "off").unwrap(), slint_interpreter::Value::Bool(false), "and things move again once it's drawn");
    assert_eq!(spoken(&w.ui), before);
    w.ui.set_property("spoken-status", slint_interpreter::Value::String("Stream reconnected".into())).unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
    assert!(spoken(&w.ui).iter().any(|t| t == "Stream reconnected"), "it speaks again");
    w.shut_down();
}

#[test]
fn a_colour_wheel_says_where_its_puck_is_in_words() {
    let w = build(&telescope_core::testing::scratch_dir("a11y-wheel"));
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0));
    w.ui.show().unwrap();
    w.process();
    let wheel = |name: &str| ElementHandle::find_by_accessible_label(&w.ui, name).find(|e| e.accessible_role() == Some(AccessibleRole::Slider)).unwrap_or_else(|| panic!("no wheel {name}"));
    let value = |name: &str| wheel(name).accessible_value().unwrap_or_default().to_string();
    assert_eq!(value("Lift colour"), "neutral");
    assert!(wheel("Lift colour").accessible_description().unwrap_or_default().contains("Shift"), "the keys are described");
    let set = |x: [f64; 4], y: [f64; 4]| {
        w.state.borrow_mut().effects.push(telescope_shell::shell::Effect::Props { plugin: "colour_grading".into(), ui: "card".into(), props: serde_json::json!({"wheel-x": x, "wheel-y": y}) });
        w.process();
    };
    set([0.3, 0.0, 0.0, 0.0], [0.0, -0.5, 0.0, 1.0]);
    assert_eq!(value("Lift colour"), "towards blue, 30%");
    assert_eq!(value("Gamma colour"), "towards spring green, 50%");
    assert_eq!(value("Gain colour"), "neutral");
    assert_eq!(value("Offset colour"), "towards pink, 100%");
    set([-0.2, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.0]);
    assert_eq!(value("Lift colour"), "towards yellow, 20%");
    w.shut_down();
}

fn keys(w: &Window, text: slint::SharedString) {
    w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
    w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
}

#[test]
fn a_real_cards_dropdown_works_from_the_keyboard_and_says_so() {
    use slint::platform::Key;
    let w = build(&telescope_core::testing::scratch_dir("a11y-dropdown"));
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0));
    w.ui.show().unwrap();
    for name in ["browser_camera", "webcam", "spout", "spout_send"] {
        w.state.borrow_mut().effects.push(telescope_shell::shell::Effect::Props { plugin: name.into(), ui: "card".into(), props: serde_json::json!({"visible": true}) });
    }
    w.process();
    let boxes = || w.ui.root_element().query_descendants().match_predicate(|e| e.accessible_role() == Some(AccessibleRole::Combobox)).find_all();
    let all = boxes();
    assert!(all.len() > 5, "{} dropdowns", all.len());
    for e in &all {
        assert_eq!(e.accessible_expandable(), Some(true), "{:?} says it can open", e.accessible_label());
        assert_eq!(e.accessible_expanded(), Some(false), "{:?} says it is closed", e.accessible_label());
    }
    // Tab to the first dropdown a person can use
    let mut got = None;
    for _ in 0..400 {
        keys(&w, Key::Tab.into());
        let Some((x, y, fw, fh)) = telescope_shell::input::focused_box(&w.ui) else { continue };
        got = boxes().into_iter().find(|e| {
            let (p, s) = (e.absolute_position(), e.size());
            e.accessible_enabled() != Some(false) && (p.x - x).abs() < 1.0 && (p.y - y).abs() < 1.0 && (s.width - fw).abs() < 1.0 && (s.height - fh).abs() < 1.0
        });
        if got.is_some() {
            break;
        }
    }
    let dropdown = got.expect("Tab reaches a dropdown");
    let name = dropdown.accessible_label().unwrap_or_default().to_string();
    let before = dropdown.accessible_value().unwrap_or_default().to_string();
    keys(&w, " ".into());
    assert_eq!(dropdown.accessible_expanded(), Some(true), "{name}: Space opens it");
    let items = w.ui.root_element().query_descendants().match_predicate(|e| e.accessible_role() == Some(AccessibleRole::ListItem)).find_all();
    assert!(items.len() >= 2, "{name}: its list items are exposed");
    assert_eq!(items.iter().filter(|i| i.accessible_item_selected() == Some(true)).count(), 1, "{name}: one item is the highlighted one");
    // (a dropdown with nothing picked yet reads empty, or its placeholder, which isn't one of the items)
    assert_eq!(items.iter().filter(|i| i.accessible_label().as_deref() == Some(before.as_str())).count(), usize::from(!before.is_empty() && before != "Pick a source"), "{name}: the current choice {before:?} is among them ({:?})", items.iter().map(|i| i.accessible_label()).collect::<Vec<_>>());
    keys(&w, Key::Escape.into());
    assert_eq!(dropdown.accessible_expanded(), Some(false), "{name}: Esc closes it");
    assert_eq!(dropdown.accessible_value().unwrap_or_default(), before, "{name}: and keeps the choice");
    // The list eases out before the focus comes back to the field
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(300));
    keys(&w, Key::Return.into());
    assert_eq!(dropdown.accessible_expanded(), Some(true), "{name}: focus came back, so Enter opens it again");
    w.shut_down();
}

#[test]
fn a_dialog_of_a_card_out_of_view_is_still_read() {
    use i_slint_core::{accessibility::nearest_accessible_item, window::WindowInner};
    let folder = telescope_core::testing::scratch_dir("a11y-far-dialog");
    let order = serde_json::json!({"version": 3, "card_layout": {"left": ["transforms", "colour_grading", "background", "connection"], "right": ["composite"]}});
    std::fs::write(folder.join(CONFIG_FILENAME), order.to_string()).unwrap();
    let w = build(&folder);
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 500.0));
    w.ui.show().unwrap();
    // As the header's list, the Cameras window and a shortcut open it, wherever the card is
    w.state.borrow_mut().effects.push(telescope_shell::shell::Effect::Props { plugin: "connection".into(), ui: "card".into(), props: serde_json::json!({"add-open": true, "add-title": "Add a source"}) });
    w.process();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(20));
    let popups = WindowInner::from_pub(w.ui.window()).active_popups();
    let card = popups.last().expect("Add a source is open").parent_item.upgrade().unwrap();
    assert!(!card.is_visible(), "the Connection card is scrolled away: {:?}", card.map_to_window(card.geometry().origin));
    // Where the backend hangs what is in the dialog. Under something out of view a screen reader gets none of it
    assert!(nearest_accessible_item(card).is_visible());
    drop(popups);
    w.shut_down();
}

#[test]
fn a_card_folded_since_last_time_leaves_the_keys_to_the_window() {
    let folder = telescope_core::testing::scratch_dir("a11y-folded-keys");
    std::fs::write(folder.join(CONFIG_FILENAME), serde_json::json!({"version": 3, "collapsed": ["photos/Photos"]}).to_string()).unwrap();
    let w = build(&folder);
    w.ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(100));
    w.process();
    let focused = || telescope_shell::input::focused_box(&w.ui).map(|(_, _, width, height)| (width, height));
    let size = w.ui.window().size().to_logical(w.ui.window().scale_factor());
    assert_eq!(focused(), Some((size.width, size.height)));

    // The control with the focus goes away: the next key still finds the window
    let inner = i_slint_core::window::WindowInner::from_pub(w.ui.window());
    *inner.focus_item.borrow_mut() = Default::default();
    telescope_shell::input::keep_focus(&w.ui);
    assert_eq!(focused(), Some((size.width, size.height)));
    w.shut_down();
}

#[test]
fn the_zoom_slider_reads_its_value_with_units() {
    let w = build(&telescope_core::testing::scratch_dir("a11y-zoom"));
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0));
    w.ui.show().unwrap();
    w.process();
    let zoom: Vec<_> = w.ui.root_element().query_descendants().match_predicate(|e| e.accessible_role() == Some(AccessibleRole::Slider) && e.accessible_label().as_deref() == Some("Zoom")).find_all();
    assert!(!zoom.is_empty(), "a Zoom slider");
    for z in zoom {
        let value = z.accessible_value().unwrap_or_default().to_string();
        assert!(value.contains('\u{d7}') || value.contains('%'), "Zoom reads {value:?}, with its unit");
    }
    w.shut_down();
}

/// A Settings row's name is drawn beside its controls: "Not installed" alone doesn't say what isn't.
#[test]
fn every_settings_row_is_read_with_its_name() {
    let mut silent = Vec::new();
    for linux in [true, false] {
        LINUX.set(linux);
        let w = build(&telescope_core::testing::scratch_dir("a11y-rows"));
        telescope_shell::settings::open(&w, "general");
        let settings = telescope_shell::settings::current().expect("the settings window");
        settings.ui.window().set_size(slint::LogicalSize::new(940.0, 9000.0));
        for tab in settings.tabs() {
            assert!(settings.show_tab(&tab), "{tab}");
            w.process();
            let read: Vec<String> = spoken(&settings.ui).iter().map(|s| s.to_lowercase()).collect();
            let rows: Vec<String> = settings.entries().into_iter().filter(|e| e.tab == tab).map(|e| e.name).collect();
            silent.extend(rows.into_iter().filter(|name| !read.iter().any(|r| r.contains(&name.to_lowercase()))).map(|name| format!("{tab}: {name}")));
        }
        telescope_shell::settings::forget();
        w.shut_down();
    }
    LINUX.set(cfg!(target_os = "linux"));
    silent.sort();
    silent.dedup();
    assert!(silent.is_empty(), "rows whose name a screen reader never says:\n{}", silent.join("\n"));
}
