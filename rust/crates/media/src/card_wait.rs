//! Waiting for a picture that a graphics card decodes, with a limit. A card stuck on one is reset by the system, and its driver can't be
//! counted on after that, so once it happened no decoder on a card is fed, closed or opened again: software has every stream from then on.

use std::sync::atomic::{AtomicBool, Ordering};

static LOST: AtomicBool = AtomicBool::new(false);

/// Whether the card's decoder got stuck this run.
pub(crate) fn lost() -> bool {
    LOST.load(Ordering::SeqCst)
}

pub(crate) fn set_lost() {
    LOST.store(true, Ordering::SeqCst);
}

#[cfg(test)]
pub(crate) fn forget() {
    LOST.store(false, Ordering::SeqCst);
}

#[cfg(target_os = "linux")]
pub(crate) use vaapi::Picture;
#[cfg(target_os = "linux")]
pub(crate) use vaapi::{driver_stopped, keep_running};

#[cfg(target_os = "linux")]
mod vaapi {
    use super::*;
    use ffmpeg_sys_next as ff;
    use std::sync::{Once, OnceLock};
    use std::time::Duration;

    /// The longest a picture may take. The kernel calls a card stuck after 2 seconds, and it has to be left alone before that.
    const LIMIT: Duration = Duration::from_millis(1500);
    const TIMED_OUT: i32 = 0x26;

    /// A picture a VA-API card is decoding, without holding on to its memory.
    pub(crate) struct Picture {
        /// The decoder's pool, which keeps the display open and the number meaningful.
        pool: *mut ff::AVBufferRef,
        surface: u32,
    }

    // SAFETY: FFmpeg's buffer references are thread safe, and what this one leads to is only read
    unsafe impl Send for Picture {}

    impl Picture {
        /// The frame has to be a VA-API one.
        pub(crate) fn of(frame: &ff::AVFrame) -> Picture {
            // SAFETY: a VA-API frame has its pool for as long as it lives, and its surface's number is in data[3]
            unsafe { Picture { pool: ff::av_buffer_ref(frame.hw_frames_ctx), surface: frame.data[3] as usize as u32 } }
        }

        /// Waits until the card is done with it: false when it got stuck, None when the driver can't be asked.
        pub(crate) fn finished(&self) -> Option<bool> {
            type Sync = unsafe extern "C" fn(*mut libc::c_void, u32, u64) -> i32;
            static SYNC: OnceLock<Option<Sync>> = OnceLock::new();
            if lost() {
                return Some(false);
            }
            if self.pool.is_null() {
                return None;
            }
            // SAFETY: the name is libva's own, loaded with FFmpeg, and the type is its documented one
            let sync = (*SYNC.get_or_init(|| unsafe {
                let at = libc::dlsym(libc::RTLD_DEFAULT, c"vaSyncSurface2".as_ptr());
                (!at.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, Sync>(at))
            }))?;
            // SAFETY: the pool has its device and display for as long as it lives; the display is the first field of AVVAAPIDeviceContext
            let status = unsafe {
                let pool = (*self.pool).data as *const ff::AVHWFramesContext;
                let device = (*(*pool).device_ref).data as *const ff::AVHWDeviceContext;
                let display = *((*device).hwctx as *const *mut libc::c_void);
                sync(display, self.surface, LIMIT.as_nanos() as u64)
            };
            if status == TIMED_OUT {
                set_lost();
            }
            if lost() { Some(false) } else { (status == 0).then_some(true) }
        }
    }

    impl Drop for Picture {
        fn drop(&mut self) {
            // SAFETY: made by av_buffer_ref and freed exactly once
            unsafe { ff::av_buffer_unref(&mut self.pool) }
        }
    }

    static STOPPED: AtomicBool = AtomicBool::new(false);

    pub(crate) fn driver_stopped() -> bool {
        STOPPED.load(Ordering::SeqCst)
    }

    /// Mesa's AMD driver ends the process when the card was reset, by a game hanging it for one. From now on only its thread stops.
    pub(crate) fn keep_running() {
        static ONCE: Once = Once::new();
        // SAFETY: the handler only makes calls that are allowed in one
        ONCE.call_once(|| unsafe {
            libc::signal(libc::SIGABRT, on_abort as *const () as libc::sighandler_t);
        });
    }

    extern "C" fn on_abort(signal: libc::c_int) {
        let mut name = [0u8; 16];
        // SAFETY: prctl writes at most 16 bytes, and pause, signal and raise are allowed in a handler
        unsafe {
            libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr());
            if submits(&name) {
                STOPPED.store(true, Ordering::SeqCst);
                set_lost();
                loop {
                    libc::pause();
                }
            }
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }

    /// Whether a thread has the name Mesa gives the one that submits work to the card ("telescope-:cs0").
    fn submits(name: &[u8; 16]) -> bool {
        let name = name.split(|b| *b == 0).next().unwrap_or_default();
        let digits = name.iter().rev().take_while(|b| b.is_ascii_digit()).count();
        digits > 0 && name[..name.len() - digits].ends_with(b":cs")
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::os::unix::process::ExitStatusExt;

        /// The other half of the test below, in a process of its own: a thread by the given name aborts.
        #[test]
        #[ignore = "run by a_driver_that_gives_up_only_stops_its_own_thread"]
        fn abort_on_a_thread() {
            let Ok(name) = std::env::var("TELESCOPE_TEST_ABORT") else { return };
            keep_running();
            std::thread::Builder::new().name(name).spawn(|| std::process::abort()).unwrap();
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while !driver_stopped() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            // SAFETY: only ends the process
            unsafe { libc::_exit(if lost() { 7 } else { 8 }) }
        }

        #[test]
        fn a_driver_that_gives_up_only_stops_its_own_thread() {
            for (name, code, signal) in [("telescope-:cs0", Some(7), None), ("telescope-rs", None, Some(libc::SIGABRT)), ("stream:csv", None, Some(libc::SIGABRT))] {
                let ended = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "card_wait::vaapi::tests::abort_on_a_thread", "--ignored", "--nocapture"])
                    .env("TELESCOPE_TEST_ABORT", name)
                    .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
                    .status().unwrap();
                assert_eq!((ended.code(), ended.signal()), (code, signal), "{name}");
            }
        }
    }
}
