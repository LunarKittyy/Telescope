//! What keeps somebody from being heard or seen closes the moment a key or `--action` arrives, on whatever thread that is. The window may be
//! busy or wait for a slow drive, and only opens it again once it has handled the press.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// One thing that can be closed: the microphone's sound or every camera's picture.
#[derive(Debug, Default)]
pub struct Hush {
    on: AtomicBool,
    /// Presses that arrived and wait for the window.
    early: AtomicUsize,
}

impl Hush {
    pub fn hushed(&self) -> bool {
        self.on.load(Ordering::SeqCst) || self.early.load(Ordering::SeqCst) > 0
    }

    /// What the window decided.
    pub fn set(&self, on: bool) {
        self.on.store(on, Ordering::SeqCst);
    }
}

/// Keeps it closed until the window has handled the press.
#[derive(Debug)]
pub struct Early(Arc<Hush>);

impl Drop for Early {
    fn drop(&mut self) {
        self.0.early.fetch_sub(1, Ordering::SeqCst);
    }
}

type Offered = (&'static str, &'static str, Weak<Hush>);

static OFFERED: Mutex<Vec<Offered>> = Mutex::new(Vec::new());

/// A press of any of these actions closes hush, unless it runs in the one mode named with it, which only opens.
pub fn offer(hush: &Arc<Hush>, actions: &[(&'static str, &'static str)]) {
    let mut offered = OFFERED.lock().unwrap_or_else(|e| e.into_inner());
    offered.retain(|(_, _, old)| old.strong_count() > 0);
    offered.extend(actions.iter().map(|(id, opens)| (*id, *opens, Arc::downgrade(hush))));
}

/// A press has arrived: everything it closes, which is nothing for most actions.
pub fn arrived(action: &str, mode: &str) -> Vec<Early> {
    let offered = OFFERED.lock().unwrap_or_else(|e| e.into_inner());
    offered.iter().filter(|(id, opens, _)| *id == action && *opens != mode).filter_map(|(_, _, hush)| hush.upgrade()).map(|hush| {
        hush.early.fetch_add(1, Ordering::SeqCst);
        Early(hush)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_closes_it_at_once_and_the_window_decides_what_stays() {
        let hush = Arc::new(Hush::default());
        offer(&hush, &[("test.mute", "off")]);
        assert!(arrived("test.other", "toggle").is_empty() && arrived("test.mute", "off").is_empty());
        let press = arrived("test.mute", "toggle");
        assert!(hush.hushed(), "before the window knows");
        hush.set(true);
        drop(press);
        assert!(hush.hushed());
        let press = arrived("test.mute", "toggle");
        hush.set(false);
        assert!(hush.hushed(), "another press is still on its way");
        drop(press);
        assert!(!hush.hushed());
        drop(hush);
        assert!(arrived("test.mute", "on").is_empty(), "its plugin was switched off");
    }
}
