//! What keeps a panic inside a callback Windows calls, where unwinding further would end the program.

use std::panic::{catch_unwind, AssertUnwindSafe};

/// Runs `f`, logging a panic in it (the panic hook has already said where) and giving None for it.
pub fn caught<R>(what: &str, f: impl FnOnce() -> R) -> Option<R> {
    let result = catch_unwind(AssertUnwindSafe(f));
    if result.is_err() {
        log::error!("{what} panicked");
    }
    result.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_stops_here_and_a_result_comes_through() {
        assert_eq!(caught("a test", || 3), Some(3));
        assert_eq!(caught("a test", || -> u32 { panic!("on purpose") }), None);
    }
}
