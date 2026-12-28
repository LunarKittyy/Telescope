// A change made just before quitting while the settings' server doesn't answer: closing waits for it.
use serde_json::{json, Value};
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_shell::window;

#[test]
fn quitting_waits_for_the_settings_server_with_a_one_shot_change() {
    telescope_shell::offscreen::install();
    let file = telescope_core::testing::scratch_dir("held-changes").join(CONFIG_FILENAME);
    let w = window::build(ConfigFile::at(file.clone()), |_| Vec::new(), None, None).unwrap();
    w.process();
    let back = w.state.borrow().file.stop_answering();
    assert!(w.state.borrow().file.update(|cfg| cfg["plugins"] = json!({"off": ["presets"]})));
    assert!(!w.state.borrow().file.settle() && w.state.borrow().file.holds_changes());
    let server = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(back);
    });
    w.shut_down();
    server.join().unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["plugins"]["off"], json!(["presets"]));
}
