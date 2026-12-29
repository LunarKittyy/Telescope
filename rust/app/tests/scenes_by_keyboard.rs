//! Every kind of dialog, menu and card state `telescope-rs scenes` can draw, gone through with Tab and as a screen reader hears it. A new scene is in here by itself.
use std::process::Command;

fn scenes(args: &[&str]) -> std::process::Output {
    // Most scenes have the same few windows, and compiling them again for each was two thirds of the time
    let windows = std::env::var_os("TELESCOPE_SAVED_WINDOWS").unwrap_or_else(|| concat!(env!("CARGO_TARGET_TMPDIR"), "/scenes-by-keyboard").into());
    Command::new(env!("CARGO_BIN_EXE_telescope-rs")).arg("scenes").args(args).env("TELESCOPE_LANG", "en").env("TELESCOPE_SAVED_WINDOWS", windows).output().unwrap()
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

telescope_core::shares!(every_kind_works_with_the_keyboard_and_a_screen_reader:
    n01, n02, n03, n04, n05, n06, n07, n08, n09, n10, n11, n12, n13, n14, n15, n16, n17, n18, n19, n20,
    n21, n22, n23, n24, n25, n26, n27, n28, n29, n30, n31, n32, n33, n34, n35, n36, n37, n38, n39, n40);

fn every_kind_works_with_the_keyboard_and_a_screen_reader(share: telescope_core::testing::Share) {
    let ids: Vec<String> = share.of(one_of_each()).collect();
    assert!(!ids.is_empty());
    let out = telescope_core::testing::scratch_dir("scenes-by-keyboard");
    let args: Vec<&str> = std::iter::once(out.to_str().unwrap()).chain(ids.iter().map(String::as_str)).chain(["--check"]).collect();
    let done = scenes(&args);
    let said = String::from_utf8_lossy(&done.stdout);
    let troubles: Vec<&str> = said.lines().collect();
    assert!(done.status.success(), "{}\n{}", troubles.join("\n"), String::from_utf8_lossy(&done.stderr).lines().last().unwrap_or_default());
}

#[test]
fn these_scenes_draw_what_they_are_called() {
    let out = telescope_core::testing::scratch_dir("scenes-that-drew-nothing");
    let ids = ["cable-done", "menu-control-pan"];
    let done = scenes(&[out.to_str().unwrap(), ids[0], ids[1], "--scale", "1"]);
    let said = String::from_utf8_lossy(&done.stderr);
    let why: Vec<&str> = said.lines().filter(|l| l.starts_with("couldn't")).collect();
    for id in ids {
        assert!(out.join(format!("1x/{id}.png")).exists(), "{id}: {why:?}");
    }
}
