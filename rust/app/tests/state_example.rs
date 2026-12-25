// docs/state.json is one /v1/state that the phone's StateExampleTest.kt checks it still sends; this checks the desktop still reads it
use serde_json::Value;
use std::path::{Path, PathBuf};
use telescope_core::models::PhoneState;
use telescope_core::view::PhoneZoomCaps;
use telescope_link::stills::StillCaps;
use telescope_shell::plugins::camera_control::derive_camera_control_view;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn example() -> Value {
    serde_json::from_str(&std::fs::read_to_string(root().join("docs/state.json")).unwrap()).unwrap()
}

#[test]
fn the_desktop_reads_the_phones_state() {
    let raw = example();
    let state = PhoneState::from_value(&raw).unwrap();
    assert!(!state.is_empty());
    assert_eq!((state.iso, state.shutter_ns, state.battery), (Some(400), Some(16_666_666), Some(87)));
    let camera = &state.cameras[0];
    assert_eq!((camera.id.as_str(), camera.iso_max, camera.lens_zooms.clone()), ("2", 3200, vec![3.0]));
    assert_eq!((state.auto, state.wb_manual, state.ois, state.focus_mode.as_str(), state.focus_distance), (false, true, false, "manual", 2.5));
    assert_eq!((state.ae_comp, state.nr_mode, state.edge_mode, state.black_level_lock, state.torch), (-3, 2, 2, true, true));
    assert_eq!((state.charging, state.battery_temp_c), (Some(true), Some(32.5)));
    let overdrive = (raw["overdrive"].as_bool(), raw["overdrive_active"].as_bool(), raw["overdrive_error_code"].as_str());
    assert_eq!(overdrive, (Some(true), Some(true), Some("refused")));
    assert_eq!(raw["cameras"][0]["overdrive"][0], serde_json::json!({"width": 1920, "height": 1080, "rates": [120]}));
    assert_eq!(raw["lens_focus"].as_f64(), Some(2.5), "the photo cards' focus mark reads where the lens is");
    assert_eq!((raw["frame_iso"].as_i64(), raw["af_state"].as_str()), (Some(400), Some("focused")));
    let first = &raw["cameras"][0];
    assert_eq!((first["facing"].as_str(), first["focalMm"].as_i64(), first["lensKind"].as_str()), (Some("back"), Some(24), Some("physical")));
    assert_eq!((camera.logical_id.as_deref(), camera.current, camera.has_ois, camera.iso_min), (Some("0"), true, true, 50));
    assert_eq!((camera.shutter_min_ns, camera.shutter_max_ns, camera.min_focus_distance), (100_000, 1_000_000_000, 10.0));
    assert!(camera.supports_manual_sensor && camera.supports_manual_wb && camera.supports_manual_focus);
    assert!(camera.supports_focus_point && camera.supports_meter_point);
    assert!(camera.supports_flash && camera.freeform_crop);
    assert_eq!((camera.zoom_ratio_max, camera.crop_zoom_max, camera.hw_level.as_str()), (10.0, 8.0, "FULL"));
    assert_eq!((camera.ae_comp_min, camera.ae_comp_max), (-12, 12));
    assert!((camera.ae_comp_step - 0.16666667).abs() < 1e-9);
    assert_eq!(state.raw, raw);
}

#[test]
fn nested_camera_and_control_consumers_read_the_same_contract() {
    let state = example();
    let view = derive_camera_control_view(&state).expect("a view");
    assert!(view.manual_exposure && view.manual_wb && view.manual_focus);
    assert!(view.low_light && view.torch);
    let caps = PhoneZoomCaps::from_camera(Some(&state["cameras"][0])).expect("zoom caps");
    assert_eq!((caps.ratio_max, caps.crop_max, caps.lens_zooms), (10.0, 8.0, vec![3.0]));
    let stills = StillCaps::from_state(Some(&state)).expect("still caps");
    assert_eq!(stills.formats, ["jpeg", "heic", "ultrahdr", "raw"]);
    assert_eq!(stills.max_res, Some((8064, 6048)));
    assert_eq!(stills.extensions, ["night", "hdr", "bokeh"]);
    assert_eq!((stills.burst_max, stills.distortion), (60, true));

    // Python's ContractDict fails on a field the example doesn't have, in the consumers themselves. A serde value can't, so what these four
    // functions ask of it is read from their source: a misspelled name that would quietly take its default fails here
    let mut known = Vec::new();
    every_key(&state, &mut known);
    for (file, function) in CONSUMERS {
        let source = std::fs::read_to_string(root().join(file)).unwrap();
        let body = body_of(&source, function);
        let names: Vec<&str> = body.split('"').skip(1).step_by(2).filter(|s| is_name(s)).collect();
        assert!(names.len() >= 4, "{file}: found only {names:?} in {function}");
        for name in names {
            assert!(known.iter().any(|k| k == name) || NOT_FIELDS.contains(&name) || FROM_OTHER_APPS.contains(&name), "{file} asks for {name:?}, which docs/state.json doesn't have");
        }
    }
}

/// Where each consumer of the state starts: (file, its signature).
const CONSUMERS: [(&str, &str); 5] = [
    ("rust/crates/shell/src/plugins/camera_control.rs", "pub fn derive_camera_control_view("),
    ("rust/crates/core/src/view.rs", "pub fn from_camera("),
    ("rust/crates/link/src/stills.rs", "pub fn from_state("),
    ("rust/crates/core/src/models.rs", "pub fn from_value(raw: &Value) -> Result<CameraCapabilities"),
    ("rust/crates/core/src/models.rs", "pub fn from_value(raw: &Value) -> Result<PhoneState"),
];

/// Texts in those functions that are not fields: a format, focus modes and the name errors go by.
const NOT_FIELDS: [&str; 5] = ["jpeg", "manual", "point", "continuous", "state"];

/// Fields only another camera app's state has: our phone app sends none of them, and the card does without.
const FROM_OTHER_APPS: [&str; 11] = ["exposure_half", "exposure_halves", "stabilization", "anti_flicker", "wb_point", "own_format", "frame_rates", "stream_fps",
                                     "phone_quality", "mics", "mic"];

/// Fields only a network camera with the camera API has (docs/development/camera-api.md).
const FROM_CAMERA_API: [&str; 1] = ["aperture"];

#[test]
fn fields_from_the_camera_api_are_ones_it_tells_and_our_phone_does_not() {
    let source = std::fs::read_to_string(root().join("rust/crates/streams/src/network/camera_api.rs")).unwrap();
    let body = body_of(&source, "pub fn to_state(");
    let mut ours = Vec::new();
    every_key(&example(), &mut ours);
    for name in FROM_CAMERA_API {
        assert!(body.contains(&format!("state[\"{name}\"]")), "a network camera's state has no {name:?}");
        assert!(!ours.iter().any(|k| k == name), "our phone sends {name:?} now: take it off the list");
    }
}

#[test]
fn fields_from_other_apps_are_ones_lenslink_sends_and_our_phone_does_not() {
    let source = std::fs::read_to_string(root().join("rust/crates/streams/src/lenslink/state.rs")).unwrap();
    let body = body_of(&source, "pub(super) fn to_state(");
    let mut ours = Vec::new();
    every_key(&example(), &mut ours);
    for name in FROM_OTHER_APPS {
        assert!(body.contains(&format!("\"{name}\"")), "LensLink's state has no {name:?}");
        assert!(!ours.iter().any(|k| k == name), "our phone sends {name:?} now: take it off the list");
    }
}

fn every_key(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Object(fields) => fields.iter().for_each(|(k, v)| {
            out.push(k.clone());
            every_key(v, out);
        }),
        Value::Array(items) => items.iter().for_each(|v| every_key(v, out)),
        _ => {}
    }
}

fn is_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The function that starts at this signature, up to its closing brace.
fn body_of<'a>(source: &'a str, signature: &str) -> &'a str {
    let at = source.find(signature).unwrap_or_else(|| panic!("no {signature}"));
    let indent = at - source[..at].rfind('\n').map_or(0, |n| n + 1);
    let end = format!("\n{}}}\n", " ".repeat(indent));
    &source[at..at + source[at..].find(&end).unwrap()]
}

/// The names asked of a state in this source, from `state.get("name")`, `state["name"]` and helpers like `get_bool(state, "name", false)`.
fn asked(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for pattern in ["state.get(\"", "state[\"", "(state, \""] {
        for (at, _) in text.match_indices(pattern) {
            // origin_of takes a control group's name, not a state field's
            if text[..at].ends_with("origin_of") {
                continue;
            }
            let before = text[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !pattern.starts_with('(') {
                continue;
            }
            let name: String = text[at + pattern.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            if text[at + pattern.len() + name.len()..].starts_with('"') && !name.is_empty() {
                found.push(name);
            }
        }
    }
    found
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if !["target", "tests", "fixtures"].contains(&name.as_str()) {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
            out.push(path);
        }
    }
}

#[test]
fn every_state_field_the_desktop_asks_for_is_one_the_phone_sends() {
    // A field renamed or dropped on the phone shows up here, instead of as a control that quietly stops working
    let sent = example();
    let sent = sent.as_object().unwrap();
    let mut files = Vec::new();
    sources(&root().join("rust/crates"), &mut files);
    let mut unknown: Vec<String> = Vec::new();
    let mut total = 0;
    for file in files {
        // The On Air sign's own page state, not the phone's
        if file.ends_with("effects/src/on_air.rs") {
            continue;
        }
        // Other camera apps' own states, which have their own protocols
        if file.starts_with(root().join("rust/crates/streams")) {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        for name in asked(&text) {
            total += 1;
            if !sent.contains_key(&name) && !FROM_OTHER_APPS.contains(&name.as_str()) && !FROM_CAMERA_API.contains(&name.as_str()) {
                unknown.push(format!("{}: {name}", file.strip_prefix(root()).unwrap_or(&file).display()));
            }
        }
    }
    assert!(total > 10, "the pattern no longer finds anything: update it");
    assert!(unknown.is_empty(), "asked of the state but not in docs/state.json:\n{}", unknown.join("\n"));
}
