//! Every kind of dialog, menu and card state `telescope-rs scenes` can draw, gone through with Tab and as a screen reader hears it. A new scene is in here by itself.
use std::process::Command;

fn scenes(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_telescope-rs")).arg("scenes").args(args).env("TELESCOPE_LANG", "en").output().unwrap()
}

/// One scene of each kind, called by the first two words of its id, but for the whole windows, which accessibility.rs goes through.
fn one_of_each() -> Vec<String> {
    let list = scenes(&["--list"]).stdout;
    let list: serde_json::Value = serde_json::from_slice(&list).expect("the list of scenes");
    let mut kinds = std::collections::BTreeSet::new();
    let ids = list["scenes"].as_array().expect("scenes").iter().filter_map(|id| id.as_str());
    ids.filter(|id| !id.starts_with("main-") && !id.starts_with("r2set-"))
        .filter(|id| kinds.insert(id.split('-').take(2).collect::<Vec<_>>().join("-")))
        .map(str::to_string)
        .collect()
}

/// A part of them, so that the parts can run beside each other.
fn check(part: usize) {
    const PARTS: usize = 6;
    let ids: Vec<String> = one_of_each().into_iter().skip(part).step_by(PARTS).collect();
    assert!(!ids.is_empty());
    let out = telescope_core::testing::scratch_dir(&format!("scenes-by-keyboard-{part}"));
    let args: Vec<&str> = std::iter::once(out.to_str().unwrap()).chain(ids.iter().map(String::as_str)).chain(["--check"]).collect();
    let done = scenes(&args);
    let said = String::from_utf8_lossy(&done.stdout);
    let troubles: Vec<&str> = said.lines().collect();
    assert!(done.status.success(), "{}\n{}", troubles.join("\n"), String::from_utf8_lossy(&done.stderr).lines().last().unwrap_or_default());
}

macro_rules! parts {
    ($($name:ident $part:literal)*) => { $(#[test] fn $name() { check($part); })* };
}
parts!(part_1 0 part_2 1 part_3 2 part_4 3 part_5 4 part_6 5);
