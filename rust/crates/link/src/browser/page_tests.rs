//! The Browser camera page's script run in Node against stand-ins for the browser (tests/page_harness.js), on the app.js served here.

use std::path::PathBuf;
use std::process::Command;

const SCENARIOS: [&str; 50] = [
    "the_page_offers_and_applies_the_answer", "the_page_says_which_browser_and_system_it_runs_on", "a_superseded_offer_is_not_sent", "a_failed_connection_offers_again",
    "flip_keeps_the_mic", "the_mirror_follows_the_camera_not_the_request", "the_mic_follows_the_computer",
    "a_lost_mic_comes_back", "a_mic_that_recovers_clears_its_error_on_the_computer", "a_start_whose_camera_fails_after_the_mic_opened_leaves_no_mic_open", "a_refused_mic_leaves_the_camera_working",
    "an_old_mic_failure_does_not_blame_the_new_mic", "a_size_the_camera_ignores_reopens_it",
    "a_frame_rate_the_camera_ignores_reopens_it", "a_new_bitrate_cap_offers_again", "a_new_link_stops_the_page",
    "a_connect_or_offer_that_hangs_is_given_up", "a_slow_answer_that_the_link_is_gone_still_stops_the_page",
    "a_dropped_socket_reconnects", "a_camera_stopped_on_the_computer_says_so", "stats_report_what_is_sent", "one_camera_hides_flip", "a_front_camera_lights_the_screen",
    "a_camera_that_zooms_gets_a_slider", "asking_for_the_zoom_never_costs_the_camera", "a_flash_stays_on_through_a_new_size", "stop_while_the_camera_opens", "a_double_tap_wakes_the_black_screen",
    "a_lone_tap_times_out", "the_button_tap_is_not_half_a_double_tap", "black_screen_without_full_screen",
    "iphone_black_screen_uses_the_video_player", "a_stalled_camera_closes_the_iphone_player",
    "a_moving_camera_keeps_the_iphone_player", "a_black_video_that_does_not_play_is_not_used",
    "a_failing_black_video_leaves_start_working", "the_player_works_again_after_ios_paused_the_video",
    "pausing_in_the_player_resumes", "stop_closes_the_iphone_player", "no_black_video_where_the_page_can_go_full_screen",
    "stop_wakes_the_black_screen", "a_dropped_wake_lock_is_asked_for_again",
    "a_lock_dropped_straight_away_is_not_asked_for_again", "a_third_tap_after_waking_does_not_press_stop",
    "firefox_has_its_step_downs_cleared", "chrome_has_nothing_cleared", "a_paused_capture_is_not_called_connected",
    "resume_reopens_the_camera", "a_camera_that_did_not_reopen_is_not_called_streaming",
    "the_page_tells_a_lost_certificate_from_an_old_code",
];

fn harness() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/page_harness.js")
}

/// The harness's output for these arguments. None without Node, which skips the test, unless CI is set: there a missing Node is a failure.
fn run(args: &[&str]) -> Option<std::process::Output> {
    let served = concat!(env!("CARGO_MANIFEST_DIR"), "/web/app.js");
    let out = Command::new("node").arg(harness()).args(args).env("TELESCOPE_PAGE_SCRIPT", served).output();
    if out.is_err() && std::env::var_os("CI").is_some() {
        panic!("the page scenarios need Node.js, and CI is set");
    }
    out.ok()
}

#[test]
fn every_scenario_is_run() {
    let Some(out) = run(&["--list"]) else { return };
    let listed: Vec<String> = String::from_utf8_lossy(&out.stdout).split_whitespace().map(String::from).collect();
    assert_eq!(listed, SCENARIOS);
}

#[test]
fn page_scenario() {
    let Some(out) = run(&SCENARIOS) else { return };
    let said = String::from_utf8_lossy(&out.stdout);
    let ended: Vec<&str> = said.lines().filter_map(|line| line.strip_prefix("ended ")).collect();
    assert!(out.status.success() && ended == SCENARIOS, "{} ended with {}: {}", ended.len(), out.status, String::from_utf8_lossy(&out.stderr));
}
