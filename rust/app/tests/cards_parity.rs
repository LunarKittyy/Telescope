//! Legacy Notes, Name tag and Desk settings and layout fixtures.

use serde_json::Value;
use std::path::PathBuf;
use telescope_core::plugin::Plugin;
use telescope_effects::name_tag::NameTagPlugin;
use telescope_effects::desk::DeskPlugin;
use telescope_effects::notes::NotesPlugin;
use telescope_effects::sheet::{self, Sheet};
#[cfg(not(windows))]
use telescope_effects::tag::{self, Spec};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates/effects/tests/fixtures")
}

fn json_of(name: &str) -> Value {
    telescope_core::json::loads(&std::fs::read_to_string(fixtures().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))).unwrap()
}

/// A saved number is the same number, whether it was written 100 or 100.0.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() <= 1e-9 * x.abs().max(1.0),
            _ => false,
        },
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|((ka, va), (kb, vb))| ka == kb && same(va, vb)),
        _ => a == b,
    }
}

#[test]
fn settings_load_and_save_as_python_does() {
    let mut checked = 0;
    for case in json_of("cards_configs.json").as_array().unwrap() {
        let mut plugin: Box<dyn Plugin> = match case["plugin"].as_str().unwrap() {
            "notes" => Box::new(NotesPlugin::new()),
            "name_tag" => Box::new(NameTagPlugin::new()),
            "desk" => Box::new(DeskPlugin::new()),
            other => panic!("{other}"),
        };
        let loaded = plugin.set_config(&case["input"]);
        if case["output"].is_null() {
            assert!(loaded.is_err(), "{} given {} should be refused", case["plugin"], case["input"]);
            continue;
        }
        loaded.unwrap();
        let got = plugin.get_config();
        assert!(same(&got, &case["output"]), "{} given {}:\n  rust   {got}\n  python {}", case["plugin"], case["input"], case["output"]);
        checked += 1;
    }
    assert!(checked > 10);
}

#[cfg(not(windows))]
fn rect(v: &Value) -> [f64; 4] {
    let a = v.as_array().unwrap();
    [a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a[2].as_f64().unwrap(), a[3].as_f64().unwrap()]
}

#[cfg(not(windows))]
fn spec_of(v: &Value) -> Spec {
    let s = |k: &str| v[k].as_str().unwrap().to_string();
    Spec { name: s("name"), pronouns: s("pronouns"), second: s("second"), style: s("style"), position: s("position"), size: s("size") }
}

#[cfg(not(windows))] // recorded with Linux's fonts
#[test]
fn name_tags_keep_their_legacy_layout() {
    let Some(fonts) = tag::Fonts::system() else {
        eprintln!("no font on this machine: the name tag comparison is skipped");
        return;
    };
    let all = json_of("nametag.json");
    for case in all["cases"].as_array().unwrap() {
        let (w, h) = (case["width"].as_u64().unwrap() as u32, case["height"].as_u64().unwrap() as u32);
        let spec = spec_of(&case["spec"]);
        let lay = tag::layout_with(&spec, w, h, &fonts).unwrap();
        let want = rect(&case["box"]);
        let got = [lay.box_.x, lay.box_.y, lay.box_.w, lay.box_.h];
        assert_eq!(got, want, "{}: the box", case["name"]);
    }
}

#[test]
fn desk_keeps_its_legacy_preview_geometry() {
    let all = json_of("desk.json");
    let (w, h) = (all["width"].as_u64().unwrap() as usize, all["height"].as_u64().unwrap() as usize);
    for case in all["cases"].as_array().unwrap() {
        let s = &case["settings"];
        let c = s["corners"].as_array().unwrap();
        let corners = [0, 1, 2, 3].map(|i| [c[i][0].as_f64().unwrap(), c[i][1].as_f64().unwrap()]);
        let stretch = [s["stretch"][0].as_i64().unwrap() as i32, s["stretch"][1].as_i64().unwrap() as i32];
        let sheet = Sheet { corners, cleanup: s["cleanup"].as_str().unwrap().into(), shape: s["shape"].as_str().unwrap().into(), stretch, geometry: Default::default() };
        let warp = sheet::warp_for(&sheet, w, h);
        let rect: Vec<u64> = case["rect"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
        assert_eq!([warp.rect.0 as u64, warp.rect.1 as u64, warp.rect.2 as u64, warp.rect.3 as u64], rect[..], "{}: where the sheet goes", case["name"]);
        for (row, want) in warp.on_preview.iter().zip(case["on_preview"].as_array().unwrap()) {
            for (got, want) in row.iter().zip(want.as_array().unwrap()) {
                assert!((got - want.as_f64().unwrap()).abs() < 1e-6 * want.as_f64().unwrap().abs().max(1.0), "{}: the preview's warp", case["name"]);
            }
        }
    }
}
