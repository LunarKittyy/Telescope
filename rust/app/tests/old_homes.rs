// Settings files that real older releases saved with nearly every setting changed (fixtures/homes), opened by this version. An update may
// not lose or change any of it. Linux only, like the settings fixtures
#![cfg(target_os = "linux")]

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use telescope_core::json as text;

const BROWSER: &str = "browser:aaaaaaaaaaaaaaaaaaaaaaaa";

/// What changes on purpose: the last release that saved it the old way, and where. `moved_on_purpose` checks where each went.
const MEANT: [(&str, &str); 9] = [
    ("5.0.0", "collapsed.2"),                         // the Notes card is called Teleprompter
    ("5.0.0", "plugin_configs.photos"),               // each phone has its own
    ("5.0.0", "plugin_configs.privacy_blur.mode"),    // blurring only some people went away
    ("5.4.1", "plugin_configs.browser_camera.known"), // cameras with a link each
    ("5.4.1", "plugin_configs.preview.smooth"),       // the preview always shows every frame
    ("5.4.1", "bar_pins.right"),                      // the load joins the pins once
    // Names nobody typed come from what the stream is
    ("5.4.1", "plugin_configs.network_stream.streams.0.numbered"),
    ("5.4.1", "plugin_configs.network_stream.streams.1.numbered"),
    ("5.4.1", "plugin_configs.network_stream.streams.2.numbered"),
];

fn homes() -> Vec<(String, Value)> {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/homes");
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect();
    files.sort();
    files.iter().map(|p| (p.file_stem().unwrap().to_string_lossy().into_owned(), text::loads(&std::fs::read_to_string(p).unwrap()).unwrap())).collect()
}

/// What this version saves right after starting on these settings.
fn start_on(settings: &Value) -> Value {
    let folder = telescope_core::testing::scratch_dir("old-home");
    std::fs::write(folder.join("telescope_config.json"), text::dumps(settings, text::Style::CONFIG)).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_telescope-rs")).arg("config-snapshot").arg(&folder).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let mut result = text::loads(&String::from_utf8(out.stdout).unwrap()).unwrap();
    assert_eq!(result["set_aside"], json!(false));
    result["saved"].take()
}

/// Every place in old that is gone or different in new. What new adds is fine.
fn lost(place: &str, old: &Value, new: &Value, found: &mut Vec<(String, String)>) {
    let inside = |key: &str| if place.is_empty() { key.to_string() } else { format!("{place}.{key}") };
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => a.iter().for_each(|(k, v)| match b.get(k) {
            Some(now) => lost(&inside(k), v, now, found),
            None => found.push((inside(k), format!("{v} is gone"))),
        }),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).enumerate().for_each(|(i, (v, now))| lost(&inside(&i.to_string()), v, now, found)),
        _ if old != new => found.push((place.into(), format!("{old} became {new}"))),
        _ => {}
    }
}

fn number(version: &str) -> Vec<u32> {
    version.split('.').map(|n| n.parse().unwrap()).collect()
}

fn moved_on_purpose(old: &Value, new: &Value) {
    let pins = |v: &Value| v["bar_pins"]["right"].as_array().unwrap().clone();
    assert_eq!(pins(new), [vec![json!("load")], pins(old)].concat());
    assert!(new["collapsed"].as_array().unwrap().contains(&json!("notes/Teleprompter")));
    assert!(new["plugin_configs"]["browser_camera"]["cameras"].as_array().unwrap().iter().any(|c| c["id"] == BROWSER && c["name"] == "Safari on iPad"));
    if let Some(shared) = old["plugin_configs"].get("photos") {
        let mut kept = shared.clone();
        // "5x1" is five photos, three thirds of a stop apart
        kept.as_object_mut().unwrap().shift_remove("bracket");
        kept["bracket_photos"] = json!(5);
        kept["bracket_gap"] = json!(3);
        let mut found = Vec::new();
        let phone = new["selected_device"].as_str().unwrap();
        lost("photos", &kept, &new["devices"][phone]["plugin_configs"]["photos"], &mut found);
        assert_eq!(found, []);
    }
}

telescope_core::shares!(an_update_from_any_kept_release_loses_nothing: a, b, c);

fn an_update_from_any_kept_release_loses_nothing(share: telescope_core::testing::Share) {
    let homes = homes();
    assert!(homes.len() >= 3);
    std::thread::scope(|scope| {
        for (version, old) in share.of(&homes) {
            scope.spawn(move || {
                let new = start_on(old);
                let mut found = Vec::new();
                lost("", old, &new, &mut found);
                found.retain(|(place, _)| !MEANT.iter().any(|(until, meant)| place == meant && number(version) <= number(until)));
                assert!(found.is_empty(), "updating from {version} loses or changes settings:\n{}", found.iter().map(|(p, what)| format!("  {p}: {what}")).collect::<Vec<_>>().join("\n"));
                moved_on_purpose(old, &new);
                assert_eq!(start_on(&new), new, "a second start after updating from {version} changes settings");
            });
        }
    });
}

#[test]
fn a_browser_only_a_layout_names_can_be_connected_again() {
    let mut old = homes().into_iter().find(|(version, _)| version == "5.4.1").unwrap().1;
    // 5.4.1 forgets a browser nothing was changed for, and its page brings the same id back
    old["devices"].as_object_mut().unwrap().shift_remove(BROWSER);
    old["plugin_configs"]["browser_camera"]["known"] = json!({});
    old["plugin_configs"]["browser_camera"].as_object_mut().unwrap().shift_remove("cameras");
    let new = start_on(&old);
    assert!(new["plugin_configs"]["browser_camera"]["cameras"].as_array().unwrap().iter().any(|c| c["id"] == BROWSER), "{}", new["plugin_configs"]["browser_camera"]);
}
