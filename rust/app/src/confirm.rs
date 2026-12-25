//! When a freshly updated copy counts as having started fine.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use telescope_shell::ShownHook;

/// Runs the window with `run`, and calls `confirm` `delay` after the window has been shown, or once it has closed normally. Never when
/// the window couldn't be built or run, so a broken build isn't confirmed and still gets rolled back.
pub fn run_confirming(delay: Duration, confirm: Arc<dyn Fn() + Send + Sync>, run: impl FnOnce(ShownHook) -> Result<(), String>) -> Result<(), String> {
    let failed = Arc::new(AtomicBool::new(false));
    let shown = {
        let (confirm, failed) = (confirm.clone(), failed.clone());
        ShownHook(Arc::new(move || {
            let (confirm, failed) = (confirm.clone(), failed.clone());
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                if !failed.load(Ordering::SeqCst) {
                    confirm();
                }
            });
        }))
    };
    let result = run(shown);
    match &result {
        Ok(()) => confirm(),
        Err(_) => failed.store(true, Ordering::SeqCst),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, TryRecvError};
    use std::time::Instant;

    const DELAY: Duration = Duration::from_millis(40);
    /// Only something that hangs takes this long.
    const HANG: Duration = Duration::from_secs(60);

    /// Says when it was confirmed, and is disconnected once nobody is left who could still confirm.
    fn confirmed() -> (Receiver<Instant>, Arc<dyn Fn() + Send + Sync>) {
        let (said, heard) = channel();
        (heard, Arc::new(move || {
            let _ = said.send(Instant::now());
        }))
    }

    #[test]
    fn a_window_that_could_not_be_built_is_not_confirmed() {
        let (heard, confirm) = confirmed();
        let result = run_confirming(DELAY, confirm, |_shown| Err("no GPU".to_string()));
        assert_eq!(result, Err("no GPU".to_string()));
        assert_eq!(heard.recv_timeout(HANG), Err(RecvTimeoutError::Disconnected));
    }

    #[test]
    fn the_wait_starts_when_the_window_is_shown_not_before() {
        let (heard, confirm) = confirmed();
        let result = run_confirming(DELAY, confirm, |shown| {
            // Building the window takes longer than the wait, and nothing is confirmed meanwhile
            std::thread::sleep(DELAY * 2);
            assert_eq!(heard.try_recv(), Err(TryRecvError::Empty));
            let shown_at = Instant::now();
            (shown.0)();
            let waited = heard.recv_timeout(HANG).expect("a confirm while the window is open") - shown_at;
            assert!(waited >= DELAY, "{waited:?}");
            Ok(())
        });
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn a_window_that_fails_after_showing_is_not_confirmed_late() {
        // A computer that stood still for the whole wait had confirmed before the window failed, which says nothing
        for _ in 0..100 {
            let (heard, confirm) = confirmed();
            let mut shown_at = None;
            let result = run_confirming(DELAY, confirm, |shown| {
                shown_at = Some(Instant::now());
                (shown.0)();
                Err("died".to_string())
            });
            let in_time = shown_at.unwrap().elapsed() < DELAY;
            assert!(result.is_err());
            let late = heard.recv_timeout(HANG);
            if in_time {
                return assert_eq!(late, Err(RecvTimeoutError::Disconnected));
            }
        }
        panic!("the window never failed within the wait");
    }

    #[test]
    fn closing_normally_confirms_straight_away() {
        let (heard, confirm) = confirmed();
        let result = run_confirming(Duration::from_secs(3600), confirm, |shown| {
            (shown.0)();
            Ok(())
        });
        assert_eq!(result, Ok(()));
        assert!(heard.try_recv().is_ok());
        assert_eq!(heard.try_recv(), Err(TryRecvError::Empty), "once");
    }
}
