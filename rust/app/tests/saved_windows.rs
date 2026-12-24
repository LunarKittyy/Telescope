//! Every kind of window goes to its file and comes back: one that has to be compiled again, or that comes back looking different, fails here.
use crate::plugin_removal::every_plugin;
use slint::ComponentHandle;
use std::path::Path;
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_core::testing::scratch_dir;
use telescope_plugin_host::package::PluginFolder;
use telescope_plugin_host::switches::Switches;
use telescope_shell::{compile, offscreen, saved, settings, window};

/// A start with this settings file: the main window, the pop-out and Settings, drawn, and how many of them were compiled.
fn start(folder: &Path, saved_in: Option<&Path>) -> (Vec<Vec<u8>>, usize) {
    saved::use_folder(saved_in.map(Path::to_path_buf));
    let before = compile::compiled();
    let file = ConfigFile::at(folder.join(CONFIG_FILENAME));
    let added = PluginFolder::new(folder.join("plugins"), Switches::new(file.clone()), []);
    let w = window::build(file, |bus| {
        let (added, failed) = added.load_enabled("en");
        assert!(failed.is_empty(), "{failed:?}");
        telescope_shell::plugins::in_order(every_plugin(bus).into_iter().chain(added).collect())
    }, None, None).unwrap();
    w.process();
    let mut drawn = vec![offscreen::draw(w.ui.window(), 1300.0, 900.0, 1.0).expect("the main window").rgba];
    assert!(w.call_ui("preview", "card", "pop-out"));
    w.paint_preview();
    drawn.push(offscreen::draw(w.popout_window().expect("the pop-out").window(), 640.0, 360.0, 1.0).expect("a picture").rgba);
    settings::open(&w, "plugins");
    drawn.push(offscreen::draw(settings::window().expect("Settings").window(), 900.0, 700.0, 1.0).expect("a picture").rgba);
    settings::forget();
    window::forget();
    (drawn, compile::compiled() - before)
}

fn saves_and_reads_back(folder: &Path) {
    let windows = folder.join("windows");
    let (compiled, _) = start(folder, None);
    assert_ne!(start(folder, Some(&windows)).1, 0, "nothing was saved yet");
    let (read, again) = start(folder, Some(&windows));
    assert_eq!(again, 0, "a window that was saved had to be compiled again");
    for (i, name) in ["main", "pop-out", "Settings"].into_iter().enumerate() {
        assert!(compiled[i] == read[i], "the {name} window looks different out of its file");
    }
}

fn prepare(name: &str) -> std::path::PathBuf {
    std::env::set_var("TELESCOPE_MOTION", "off");
    offscreen::install();
    scratch_dir(name)
}

#[test]
fn the_windows_of_a_fresh_start() {
    saves_and_reads_back(&prepare("saved-fresh"));
}

// What a package comes with, and what a switch in Settings has saved before the restart
#[test]
fn windows_saved_without_starting_a_plugin_are_the_ones_a_start_reads() {
    for (name, mut cfg) in [
        ("saved-before-fresh", serde_json::json!({})),
        ("saved-before-all", serde_json::json!({"plugins": {"on": telescope_shell::plugins::ORDER}, "card_layout": {"left": ["monitoring", "connection"], "right": ["microphone"]}})),
    ] {
        let folder = prepare(name);
        let windows = folder.join("windows");
        saved::use_folder(Some(windows.clone()));
        window::save_windows_of(|bus| telescope_shell::plugins::in_order(every_plugin(bus)), &cfg).unwrap();
        assert!(ConfigFile::at(folder.join(CONFIG_FILENAME)).save(&mut cfg));
        assert_eq!(start(&folder, Some(&windows)).1, 0, "{name}: a window wasn't the one that was saved");
        // The files hold English: a translated text written into a window's source would make it another window
        telescope_core::i18n::set_translator(|m| Some(format!("{m} in Swedish")));
        let compiled = start(&folder, Some(&windows)).1;
        telescope_core::i18n::set_translator(|_| None);
        assert_eq!(compiled, 0, "{name}: a window wasn't the one that was saved once the texts were translated");
    }
}

#[test]
fn the_windows_with_every_card_and_an_added_plugin() {
    let folder = prepare("saved-all");
    let plugin = folder.join("plugins/black_and_white");
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/plugin-host/example-plugins/black_and_white");
    crate::installed_plugin_frames::copy_dir(&example, &plugin);
    let file = ConfigFile::at(folder.join(CONFIG_FILENAME));
    assert!(file.update(|cfg| cfg["plugins"] = serde_json::json!({"on": telescope_shell::plugins::ORDER})));
    let added = PluginFolder::new(folder.join("plugins"), Switches::new(file), []);
    added.set_enabled(&added.find_installed()[0], true).unwrap();
    saves_and_reads_back(&folder);
}
