//! Waiting for a picture that a graphics card decodes, with a limit. A card stuck on one is reset by the system, and what its driver had open
//! can't be counted on after that: no decoder opened before is fed or closed again, and none is opened until the reset is surely over. Then
//! the card has another go, until it has been stuck too often.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long no stream uses the card after it got stuck: the kernel resets it within 2 to 10 seconds.
pub(crate) const REST: Duration = Duration::from_secs(30);
/// A card stuck this often isn't used again this run.
pub(crate) const TOO_OFTEN: u32 = 3;

/// The driver stopped for good, which a signal handler may have to say.
static STOPPED: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Card {
    /// The last decoder that was opened, counted from 1.
    newest: u64,
    /// Decoders up to this one were open when the card got stuck.
    gone: u64,
    /// The decoders it got stuck in.
    stuck_in: Vec<u64>,
    rests_until: Option<Instant>,
    /// Which decoder a VA-API device belongs to, by its address. One that is left alone is never freed, so its address stays its own.
    #[cfg(target_os = "linux")]
    devices: std::collections::HashMap<usize, u64>,
}

static CARD: LazyLock<Mutex<Card>> = LazyLock::new(Mutex::default);

fn card() -> MutexGuard<'static, Card> {
    CARD.lock().unwrap_or_else(|e| e.into_inner())
}

/// A decoder is being opened: its number.
pub(crate) fn opened() -> u64 {
    let mut card = card();
    card.newest += 1;
    card.newest
}

/// Whether a decoder on the card is left alone from now on.
pub(crate) fn gone(decoder: u64) -> bool {
    STOPPED.load(Ordering::SeqCst) || decoder <= card().gone
}

/// Whether the card got stuck in this decoder, and not in another one.
pub(crate) fn stuck_in(decoder: u64) -> bool {
    card().stuck_in.contains(&decoder)
}

/// The card didn't finish a picture of this decoder. One already left alone isn't counted again.
pub(crate) fn got_stuck(decoder: u64, now: Instant) {
    let mut card = card();
    if decoder > card.gone {
        card.gone = card.newest;
        card.stuck_in.push(decoder);
        card.rests_until = Some(now + REST);
    }
}

/// How often the card got stuck this run.
pub(crate) fn times() -> u32 {
    card().stuck_in.len() as u32
}

/// Whether nothing is opened on the card for now, because it got stuck a moment ago.
pub(crate) fn resting(now: Instant) -> bool {
    card().rests_until.is_some_and(|until| now < until)
}

/// Whether the card is out of use until the next start.
pub(crate) fn over() -> bool {
    STOPPED.load(Ordering::SeqCst) || times() >= TOO_OFTEN
}

#[cfg(test)]
pub(crate) fn forget() {
    let mut card = card();
    (card.gone, card.rests_until) = (0, None);
    card.stuck_in.clear();
}

#[cfg(target_os = "linux")]
pub(crate) use vaapi::Picture;
#[cfg(target_os = "linux")]
pub(crate) use vaapi::{belongs_to, driver_stopped, keep_running};

#[cfg(target_os = "linux")]
mod vaapi {
    use super::*;
    use ffmpeg_sys_next as ff;
    use std::sync::{Once, OnceLock};

    /// The longest a picture may take. The kernel calls a card stuck after 2 seconds, and it has to be left alone before that.
    const LIMIT: Duration = Duration::from_millis(1500);
    const TIMED_OUT: i32 = 0x26;

    /// Notes which decoder a VA-API device was opened for, so its pictures can be told apart wherever they end up.
    pub(crate) fn belongs_to(device: *const ff::AVBufferRef, decoder: u64) {
        // SAFETY: the reference is live, and only the address it leads to is used
        card().devices.insert(unsafe { (*device).data } as usize, decoder);
    }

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
            if self.pool.is_null() {
                return None;
            }
            // SAFETY: the pool has its device for as long as it lives, and only the address is used
            let device = unsafe { (*(*((*self.pool).data as *const ff::AVHWFramesContext)).device_ref).data } as usize;
            let decoder = card().devices.get(&device).copied().unwrap_or(u64::MAX);
            if gone(decoder) {
                return Some(false);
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
                got_stuck(decoder, crate::slow::now());
            }
            if status == TIMED_OUT || gone(decoder) { Some(false) } else { (status == 0).then_some(true) }
        }
    }

    impl Drop for Picture {
        fn drop(&mut self) {
            // SAFETY: made by av_buffer_ref and freed exactly once
            unsafe { ff::av_buffer_unref(&mut self.pool) }
        }
    }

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
            unsafe { libc::_exit(if over() && gone(u64::MAX) { 7 } else { 8 }) }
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
