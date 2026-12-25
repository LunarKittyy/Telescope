//! Work on other threads that the process mustn't end in the middle of: held while it runs, waited for (never for long) at the end.
use std::cell::Cell;
use std::sync::{Condvar, Mutex, RwLock};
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

/// Shared by everything that sends the card work, held alone by a window that is setting itself up on it.
static SENDING: RwLock<()> = RwLock::new(());

thread_local! {
    /// This thread has its turn, so what is called back from inside it doesn't wait for another.
    static IN_TURN: Cell<bool> = const { Cell::new(false) };
}

struct Turn;

impl Drop for Turn {
    fn drop(&mut self) {
        IN_TURN.set(false);
    }
}

fn in_turn<G, T>(take: impl FnOnce() -> G, work: impl FnOnce() -> T) -> T {
    if IN_TURN.get() {
        return work();
    }
    let _held = take();
    IN_TURN.set(true);
    let _turn = Turn;
    work()
}

/// Sends the card work, once no window is setting itself up on it.
pub fn sending_to_card<T>(send: impl FnOnce() -> T) -> T {
    in_turn(|| SENDING.read().unwrap_or_else(|e| e.into_inner()), send)
}

/// Sets a window up on the card while nothing sends it work: wgpu gives up on the window otherwise (upstream-bugs.md, "wgpu gives up on a window").
pub fn alone_on_card(set_up: &mut dyn FnMut()) {
    in_turn(|| SENDING.write().unwrap_or_else(|e| e.into_inner()), set_up)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_inside_a_turn_waits_for_nothing() {
        let mut ran = false;
        alone_on_card(&mut || sending_to_card(|| alone_on_card(&mut || ran = true)));
        assert!(ran && !IN_TURN.get());
    }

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
