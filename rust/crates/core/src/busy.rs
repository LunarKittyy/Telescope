//! Work on other threads that the process mustn't end in the middle of: held while it runs, waited for (never for long) at the end.
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// Threads that may be using the graphics card: a process that ends under one can crash in the card's driver.
pub static CARD: Busy = Busy::new();

pub struct Busy(Mutex<usize>, Condvar);

/// One piece of that work, until it is dropped.
pub struct Held(&'static Busy);

impl Busy {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Busy {
        Busy(Mutex::new(0), Condvar::new())
    }

    /// Taken before the thread starts, so the end can't come in between.
    pub fn hold(&'static self) -> Held {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        Held(self)
    }

    pub fn is_busy(&self) -> bool {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) > 0
    }

    /// Waits until nothing holds it, for at most `limit`. Whether nothing does.
    pub fn wait(&self, limit: Duration) -> bool {
        let held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (held, _) = self.1.wait_timeout_while(held, limit, |held| *held > 0).unwrap_or_else(|e| e.into_inner());
        *held == 0
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        *self.0 .0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0 .1.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_waits_for_what_is_held_and_only_so_long() {
        static WORK: Busy = Busy::new();
        assert!(!WORK.is_busy() && WORK.wait(Duration::ZERO));
        let (held, other) = (WORK.hold(), WORK.hold());
        assert!(WORK.is_busy() && !WORK.wait(Duration::from_millis(5)));
        let work = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            drop((held, other));
        });
        assert!(WORK.wait(Duration::from_secs(10)));
        work.join().unwrap();
    }
}
