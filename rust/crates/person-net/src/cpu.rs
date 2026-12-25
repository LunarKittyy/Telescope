//! What the processor here can do, for the functions built more than once. It lives here so that core can use it and this crate needs nothing of ours.

/// Whether the AVX2 build of a function should run: the processor has it, and a test hasn't asked for the plain loops.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub fn avx2_wanted() -> bool {
    #[cfg(any(test, feature = "scalar-switch"))]
    if scalar_switch::on() {
        return false;
    }
    std::arch::is_x86_feature_detected!("avx2")
}

/// Whether the SSE4.1 build of a function should run, when AVX2 isn't there: the processor has it, and a test hasn't asked for the plain loops.
#[cfg(target_arch = "x86_64")]
#[inline(always)]
pub fn sse41_wanted() -> bool {
    #[cfg(any(test, feature = "scalar-switch"))]
    if scalar_switch::on() {
        return false;
    }
    std::arch::is_x86_feature_detected!("sse4.1")
}

/// Lets a test run code on the plain loops of every function that has an AVX2 build, to compare them with the AVX2 ones.
#[cfg(any(test, feature = "scalar-switch"))]
pub mod scalar_switch {
    use std::cell::Cell;

    thread_local! {
        static PLAIN: Cell<bool> = const { Cell::new(false) };
    }

    struct Reset(bool);

    impl Drop for Reset {
        fn drop(&mut self) {
            PLAIN.set(self.0);
        }
    }

    /// Whether this thread is on the plain loops.
    pub fn on() -> bool {
        PLAIN.get()
    }

    /// f with every function that has an AVX2 build on its plain loops. Only for this thread, which also takes every part of the work
    /// it would have spread over the workers, so tests running beside it keep their AVX2.
    pub fn plain<R>(f: impl FnOnce() -> R) -> R {
        let _reset = Reset(PLAIN.replace(true));
        f()
    }
}
