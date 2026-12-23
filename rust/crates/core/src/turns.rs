//! One photo at a time per camera: whoever asks while another is being taken waits in line.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// How many may wait behind the one being taken.
pub const MAX_WAITING: usize = 8;

#[derive(Default)]
struct Lines {
    by_camera: HashMap<String, VecDeque<u64>>,
    next: u64,
}

#[derive(Clone, Default)]
pub struct Turns(Arc<(Mutex<Lines>, Condvar)>);

/// A place in line; dropping it lets the next one go.
pub struct Turn {
    turns: Turns,
    camera: String,
    number: u64,
}

impl Turns {
    /// A place in the camera's line, None when it's full.
    pub fn join(&self, camera: &str) -> Option<Turn> {
        let mut lines = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        if lines.by_camera.get(camera).is_some_and(|line| line.len() > MAX_WAITING) {
            return None;
        }
        lines.next += 1;
        let number = lines.next;
        lines.by_camera.entry(camera.into()).or_default().push_back(number);
        Some(Turn { turns: self.clone(), camera: camera.into(), number })
    }

    pub fn busy(&self, camera: &str) -> bool {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner()).by_camera.contains_key(camera)
    }
}

impl Turn {
    /// Waits until it's this one's turn, as long as `go_on` says to (asked every now and then); false when it gave up.
    pub fn wait(&self, go_on: impl Fn() -> bool) -> bool {
        let mut lines = self.turns.0.0.lock().unwrap_or_else(|e| e.into_inner());
        while lines.by_camera.get(&self.camera).and_then(|line| line.front()) != Some(&self.number) {
            lines = self.turns.0.1.wait_timeout(lines, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
            if !go_on() {
                return false;
            }
        }
        true
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let mut lines = self.turns.0.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(line) = lines.by_camera.get_mut(&self.camera) {
            line.retain(|n| *n != self.number);
            if line.is_empty() {
                lines.by_camera.remove(&self.camera);
            }
        }
        self.turns.0.1.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_gets_a_turn_in_the_order_they_came() {
        let turns = Turns::default();
        let first = turns.join("phone").unwrap();
        assert!(first.wait(|| true) && turns.busy("phone") && !turns.busy("other"));
        let (tx, rx) = std::sync::mpsc::channel();
        for n in 0..3 {
            let (turn, tx) = (turns.join("phone").unwrap(), tx.clone());
            std::thread::spawn(move || {
                assert!(turn.wait(|| true));
                tx.send(n).unwrap();
            });
        }
        assert!(turns.join("other").unwrap().wait(|| true), "another camera has a line of its own");
        assert!(rx.recv_timeout(Duration::from_millis(120)).is_err());
        drop(first);
        assert_eq!((0..3).map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap()).collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn a_full_line_takes_no_more_and_one_that_gives_up_leaves_it() {
        let turns = Turns::default();
        let mut line: Vec<Turn> = (0..=MAX_WAITING).map(|_| turns.join("phone").unwrap()).collect();
        assert!(turns.join("phone").is_none());
        assert!(!line[1].wait(|| false));
        line.remove(1);
        assert!(turns.join("phone").is_some());
        line.clear();
        assert!(!turns.busy("phone"));
    }
}
