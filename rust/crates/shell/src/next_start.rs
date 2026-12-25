//! Switching or moving a card makes the next start's window another one. A hidden run of the same program compiles it while this one goes on
//! (window::save_windows), so the restart only has to read it. It's told which cards and in which order and nothing else, it runs behind
//! everything else on the computer, and it ends when Telescope closes or restarts.

use crate::switches;
use crate::window::{with_window, Window};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::io::Read;
use std::process::Child;
use std::time::Duration;

/// Switching a few cards in a row starts one run, for the last of them.
const SETTLED: Duration = Duration::from_millis(500);
/// How much of what a run says is kept for the log.
const SAID: u64 = 4000;

#[derive(Default)]
struct Ahead {
    timer: slint::Timer,
    /// The cards of the last run, or of this start before there was one.
    cards: Option<Value>,
    run: Option<Child>,
}

thread_local! {
    static AHEAD: RefCell<Ahead> = RefCell::default();
}

/// The part of the settings that decides what the windows are made of.
pub(crate) fn cards(cfg: &Value) -> Value {
    json!({"plugins": {"on": switches::optional_on(cfg), "off": switches::builtin_off(cfg)}, "card_layout": cfg["card_layout"]})
}

/// A hidden run would run an added plugin's code a second time, so it's left out while one is on.
pub(crate) fn has_added(cfg: &Value) -> bool {
    cfg["plugins"]["added"].as_object().is_some_and(|added| !added.is_empty())
}

/// The person may have switched or moved a card just now.
pub(crate) fn changed() {
    if crate::saved::folder().is_some() {
        AHEAD.with_borrow(|ahead| ahead.timer.start(slint::TimerMode::SingleShot, SETTLED, || with_window(|window| start(window))));
    }
}

fn start(window: &Window) {
    let Some(folder) = crate::saved::folder() else { return };
    let (cfg, started_with) = { let state = window.state.borrow(); (state.file.load(), state.started_with.clone()) };
    let next = cards(&cfg);
    if AHEAD.with_borrow(|ahead| *ahead.cards.as_ref().unwrap_or(&started_with) == next) {
        return;
    }
    stop();
    AHEAD.with_borrow_mut(|ahead| ahead.cards = Some(next.clone()));
    if next == started_with || has_added(&cfg) {
        return;
    }
    match (crate::window::app_hooks().save_windows)(&folder, &next.to_string()) {
        Ok(mut run) => {
            if let Some(said) = run.stderr.take() {
                std::thread::spawn(move || {
                    let mut text = String::new();
                    let _ = said.take(SAID).read_to_string(&mut text);
                    if !text.trim().is_empty() {
                        log::warn!("Saving the next start's windows: {}", text.trim());
                    }
                });
            }
            AHEAD.with_borrow_mut(|ahead| ahead.run = Some(run));
        }
        Err(e) => log::warn!("The next start's windows can't be saved: {e}"),
    }
}

/// Ends the run, if there's one: a restart mustn't share the computer with it.
pub(crate) fn stop() {
    let run = AHEAD.with_borrow_mut(|ahead| { ahead.timer.stop(); ahead.run.take() });
    if let Some(mut run) = run {
        let _ = run.kill();
        let _ = run.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_is_only_told_about_the_cards() {
        let cfg = json!({
            "plugins": {"on": ["scrcpy"], "off": ["notes"], "noticed": ["notes"], "added": {}, "auto_update": true},
            "card_layout": {"left": ["camera_control"], "right": ["connection"]},
            "plugin_configs": {"connection": {"phones": [{"token": "secret"}]}}, "selected_device": "phone",
        });
        assert_eq!(cards(&cfg), json!({"plugins": {"on": ["scrcpy"], "off": ["notes"]}, "card_layout": {"left": ["camera_control"], "right": ["connection"]}}));
        assert!(!has_added(&cfg));
        assert!(has_added(&json!({"plugins": {"added": {"mine": "abc"}}})));
    }
}
