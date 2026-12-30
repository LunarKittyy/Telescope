//! A window that was put away in the tray comes back as it was: the same pixels, controls and scroll positions. All scenes: `telescope-rs scenes OUT --hidden`.
use std::process::Command;

fn check(ids: &[&str]) {
    let out = telescope_core::testing::scratch_dir(&format!("scenes-after-hiding-{}", ids[0]));
    let windows = concat!(env!("CARGO_TARGET_TMPDIR"), "/scenes-after-hiding");
    let done = Command::new(env!("CARGO_BIN_EXE_telescope-rs")).arg("scenes").arg(&out).args(ids).arg("--hidden")
        .env("TELESCOPE_LANG", "en").env("TELESCOPE_SAVED_WINDOWS", windows).output().unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    assert!(done.status.success(), "{said}\n{}", String::from_utf8_lossy(&done.stderr).lines().last().unwrap_or_default());
    assert!(said.contains(&format!("{} came back the same", ids.len())), "one wasn't put away: {said}");
}

#[test]
fn whole_windows_scrolled_part_of_the_way() {
    check(&["main-wide", "main-narrow"]);
}

telescope_core::shares!(cards_banners_and_lists: a, b, c, d, e);

fn cards_banners_and_lists(share: telescope_core::testing::Share) {
    let ids: Vec<&str> = share.of(["banner-plugins-off-several", "stats-nerd", "refused-key", "photos-phone", "link-browser"]).collect();
    check(&ids);
}
