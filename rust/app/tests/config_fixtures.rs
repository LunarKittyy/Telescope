// `telescope-rs config-snapshot` starts the real window offscreen with every
// built-in plugin in a throwaway profile, applies the fixture's settings, saves and prints what came of it. Nothing is left out of the comparison.
// Linux only: the expected files are recorded there
#![cfg(target_os = "linux")]

use serde_json::Value;
use std::path::{Path, PathBuf};
use telescope_core::json;

fn fixtures() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/configs");
    let mut folders: Vec<PathBuf> = std::fs::read_dir(root).unwrap().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    folders.sort();
    folders
}

/// The first path where two snapshots differ, with both values.
fn first_difference(path: &str, want: &Value, got: &Value) -> Option<String> {
    let (Some(w), Some(g)) = (want.as_object(), got.as_object()) else {
        return (want != got).then(|| format!("{path}: expected {want}, got {got}"));
    };
    w.keys().chain(g.keys()).find_map(|k| match (w.get(k), g.get(k)) {
        (Some(a), Some(b)) => first_difference(&format!("{path}.{k}"), a, b),
        (a, b) => Some(format!("{path}.{k}: expected {a:?}, got {b:?}")),
    })
}

// The fixtures have paired phones, so a copy with adb would check them on every plugged-in phone
#[test]
fn a_test_build_finds_no_adb_of_its_own() {
    std::env::remove_var("TELESCOPE_ADB");
    assert_eq!(telescope_link::adb::adb_exe(), None);
}

telescope_core::shares!(the_app_ends_up_where_the_fixture_says: a, b, c, d, e, f, g, h, i, j, k);

fn the_app_ends_up_where_the_fixture_says(share: telescope_core::testing::Share) {
    let folders = fixtures();
    assert!(folders.len() >= 11, "{folders:?}");
    for folder in share.of(folders) {
        let name = folder.file_name().unwrap().to_string_lossy().into_owned();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_telescope-rs")).arg("config-snapshot").arg(&folder).output().unwrap();
        assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
        let got = json::loads(&String::from_utf8(out.stdout).unwrap()).unwrap();
        let want = json::loads(&std::fs::read_to_string(folder.join("expected.json")).unwrap()).unwrap();
        // As JSON values, so 50 and 50.0 differ: the two apps must save the same text
        assert_eq!(first_difference("", &want, &got), None, "{name}");
    }
}

/// 5.4.1's settings with the effect in use on a phone, in a preset of it and in a shortcut, and what this version saves from them.
fn updated_with(effect: &str, option: &str) -> (Value, String) {
    use serde_json::json;
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/configs/linux-two-phones");
    let mut config = json::loads(&std::fs::read_to_string(folder.join("telescope_config.json")).unwrap()).unwrap();
    let fun = json!({"effect": effect, "across": false, "edges": 4, "fade": 6, "brightness": 6, "spread": 45, "smear": 1});
    for (_, phone) in config["devices"].as_object_mut().unwrap() {
        phone["plugin_configs"]["fun_pack"] = fun.clone();
        phone["plugin_configs"]["presets"]["presets"] = json!([{"name": "Party", "fun_pack": fun, "filters": {"on": true}}]);
    }
    config["plugin_configs"]["shortcuts"]["bindings"] = json!([{"id": "a", "keys": "Ctrl+F5", "action": "fun_pack.effect", "params": {"op": "set", "option": option}, "global": false}]);
    let dir = telescope_core::testing::scratch_dir("old-effect");
    std::fs::write(dir.join("telescope_config.json"), json::dumps(&config, json::Style::CONFIG)).unwrap();
    std::fs::copy(folder.join("expected.json"), dir.join("expected.json")).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_telescope-rs")).arg("config-snapshot").arg(&dir).output().unwrap();
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{said}");
    (json::loads(&String::from_utf8(out.stdout).unwrap()).unwrap(), said)
}

#[test]
fn the_stick_figure_of_5_4_1_is_off_after_the_update_and_everything_else_stays() {
    let ((mut old, said), (off, said_off)) = (updated_with("stick", "Stick figure"), updated_with("off", "Off"));
    assert_eq!(old["set_aside"], false);
    let picked = old["saved"]["selected_device"].as_str().unwrap().to_string();
    let phones: Vec<String> = old["saved"]["devices"].as_object().unwrap().keys().cloned().collect();
    assert!(phones.contains(&picked) && phones.len() > 1);
    for phone in phones {
        let mine = &mut old["saved"]["devices"][&phone]["plugin_configs"];
        // One that wasn't picked since the update has its settings as they were
        assert_eq!((mine["fun_pack"]["effect"].clone(), mine["fun_pack"]["edges"].clone()), (if phone == picked { "off" } else { "stick" }.into(), 4.into()));
        mine["fun_pack"]["effect"] = "off".into();
        // The preset is kept as it was saved, and its name for the effect means Off here
        let preset = &mut mine["presets"]["presets"][0]["fun_pack"]["effect"];
        assert!(["stick", "off"].iter().any(|kept| preset == kept), "{preset}");
        *preset = "off".into();
    }
    let option = &mut old["saved"]["plugin_configs"]["shortcuts"]["bindings"][0]["params"]["option"];
    assert_eq!(option, "Stick figure");
    *option = "Off".into();
    assert_eq!(first_difference("", &off, &old), None);
    assert_eq!(said.lines().count(), said_off.lines().count(), "nothing more to complain about: {said}");
}

/// Where a damaged value can go: every value below a plugin's section or a phone's.
fn places(value: &Value, here: &mut Vec<String>, found: &mut Vec<Vec<String>>) {
    found.push(here.clone());
    match value {
        Value::Object(map) => map.iter().for_each(|(k, v)| {
            here.push(k.clone());
            places(v, here, found);
            here.pop();
        }),
        Value::Array(items) => items.iter().take(40).enumerate().for_each(|(i, v)| {
            here.push(i.to_string());
            places(v, here, found);
            here.pop();
        }),
        _ => {}
    }
}

fn put(value: &mut Value, at: &[String], new: Value) {
    let Some((last, parents)) = at.split_last() else { return };
    let mut node = value;
    // An earlier change may have replaced a parent, and then there is nothing left to damage there
    for key in parents {
        let next = match node {
            Value::Object(map) => map.get_mut(key),
            Value::Array(items) => key.parse::<usize>().ok().and_then(|i| items.get_mut(i)),
            _ => None,
        };
        let Some(next) = next else { return };
        node = next;
    }
    match node {
        Value::Object(map) => drop(map.insert(last.clone(), new)),
        Value::Array(items) => {
            if let Some(slot) = last.parse::<usize>().ok().and_then(|i| items.get_mut(i)) {
                *slot = new;
            }
        }
        _ => {}
    }
}

telescope_core::shares!(values_of_the_wrong_kind_in_the_settings_never_stop_the_app_starting: a, b, c, d);

fn values_of_the_wrong_kind_in_the_settings_never_stop_the_app_starting(share: telescope_core::testing::Share) {
    use serde_json::json;
    let weird = [
        json!(null), json!(true), json!(false), json!(0), json!(-1), json!(2147483648u64), json!(i64::MIN), json!(u64::MAX), json!(1e308), json!(-1e308), json!(0.5),
        json!(""), json!("x"), json!("nan"), json!("-5"), json!("12abc"), json!("\u{0}"), json!("a".repeat(5000)), json!([]), json!({}), json!([1, 2, 3]),
        json!([null]), json!({"a": 1}), json!([[]]), json!({"": {}}), json!([1e308, -1e308]), json!(vec!["x"; 50]),
    ];
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut pick = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as usize % n
    };
    let mut cases = Vec::new();
    for name in ["linux-two-phones", "windows-usb-phone", "linux-dev-profile"] {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/configs").join(name);
        let text = std::fs::read_to_string(folder.join("telescope_config.json")).unwrap();
        let base = json::loads(text.trim_start_matches('\u{feff}')).unwrap();
        let mut spots = Vec::new();
        for section in ["plugin_configs", "devices"] {
            places(&base[section], &mut vec![section.to_string()], &mut spots);
        }
        spots.retain(|s| s.len() >= 2);
        for round in 0..8 {
            let mut config = base.clone();
            for _ in 0..[1, 1, 2, 3, 6, 12][pick(6)] {
                let spot = &spots[pick(spots.len())];
                put(&mut config, spot, weird[pick(weird.len())].clone());
            }
            cases.push((format!("{name} {round}"), folder.join("expected.json"), json::dumps(&config, json::Style::CONFIG)));
        }
    }
    // Dealt out only now, so every share made up the same ones
    let cases: Vec<_> = share.of(cases).collect();
    let failures = std::sync::Mutex::new(Vec::new());
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some((name, expected, config)) = cases.get(i) else { break };
                let dir = telescope_core::testing::scratch_dir("damaged-values");
                std::fs::write(dir.join("telescope_config.json"), config).unwrap();
                std::fs::copy(expected, dir.join("expected.json")).unwrap();
                let out = std::process::Command::new(env!("CARGO_BIN_EXE_telescope-rs")).arg("config-snapshot").arg(&dir).output().unwrap();
                let stderr = String::from_utf8_lossy(&out.stderr);
                // A plugin that panics is caught and the app carries on, so the log is where it shows
                if !out.status.success() || stderr.contains("panicked") {
                    failures.lock().unwrap().push(format!("{name}: {}\n{config}", stderr.lines().rev().take(5).collect::<Vec<_>>().join("\n")));
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap();
    assert!(failures.is_empty(), "{} of {} damaged settings stopped the app:\n{}", failures.len(), cases.len(), failures.join("\n\n"));
}
