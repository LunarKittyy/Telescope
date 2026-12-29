//! Drawing windows without putting anything on screen, for the scene renders and the UI tests: Slint's software
//! renderer behind a platform of our own.

use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType, SoftwareRenderer, TargetPixel};
use slint::platform::{EventLoopProxy, Platform, WindowAdapter, WindowEvent};
use slint::{EventLoopError, PlatformError};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

type Job = Box<dyn FnOnce() + Send>;

/// What other threads handed slint::invoke_from_event_loop, run by pump().
static JOBS: Mutex<Vec<Job>> = Mutex::new(Vec::new());
/// Slint keeps one proxy per process, and a second one would keep the next thread from getting a platform at all.
static PROXY_TAKEN: AtomicBool = AtomicBool::new(false);
/// How far skip() has moved the clock on, in milliseconds.
static SKIPPED_MS: AtomicU64 = AtomicU64::new(0);

/// While set, the clock stops following real time and only skip() moves it on, in nanoseconds since start.
static FROZEN_AT: Mutex<Option<Duration>> = Mutex::new(None);

thread_local! {
    static WINDOWS: std::cell::RefCell<Vec<Rc<MinimalSoftwareWindow>>> = const { std::cell::RefCell::new(Vec::new()) };
}

thread_local! {
    /// With `scenes --check`, which walks through the windows and never looks at a picture.
    static ONLY_LAID_OUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// From now on draw() draws this thread's windows once to lay them out, and gives back an empty picture.
pub fn only_lay_out() {
    ONLY_LAID_OUT.set(true);
}

thread_local! {
    static CLIPBOARD: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

struct Offscreen;

impl Platform for Offscreen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        WINDOWS.with(|w| w.borrow_mut().push(window.clone()));
        Ok(window)
    }

    fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
        (!PROXY_TAKEN.swap(true, Ordering::SeqCst)).then(|| Box::new(Proxy) as Box<dyn EventLoopProxy>)
    }

    fn duration_since_start(&self) -> Duration {
        static START: Mutex<Option<Instant>> = Mutex::new(None);
        let real = START.lock().unwrap().get_or_insert_with(Instant::now).elapsed();
        let elapsed = FROZEN_AT.lock().unwrap().unwrap_or(real);
        elapsed + Duration::from_millis(SKIPPED_MS.load(Ordering::SeqCst))
    }

    /// A text cursor that never blinks, so a picture doesn't depend on when it was drawn.
    fn cursor_flash_cycle(&self) -> Duration {
        Duration::ZERO
    }

    fn set_clipboard_text(&self, text: &str, clipboard: slint::platform::Clipboard) {
        if clipboard == slint::platform::Clipboard::DefaultClipboard {
            CLIPBOARD.with(|c| *c.borrow_mut() = Some(text.to_string()));
        }
    }

    fn clipboard_text(&self, clipboard: slint::platform::Clipboard) -> Option<String> {
        (clipboard == slint::platform::Clipboard::DefaultClipboard).then(|| CLIPBOARD.with(|c| c.borrow().clone())).flatten()
    }
}

struct Proxy;

impl EventLoopProxy for Proxy {
    fn quit_event_loop(&self) -> Result<(), EventLoopError> {
        Ok(())
    }

    fn invoke_from_event_loop(&self, event: Job) -> Result<(), EventLoopError> {
        JOBS.lock().unwrap().push(event);
        Ok(())
    }
}

/// Runs what other threads sent to the event loop since the last pump, and the timers that are due; whether anything ran.
pub fn pump() -> bool {
    let jobs = std::mem::take(&mut *JOBS.lock().unwrap());
    let ran = !jobs.is_empty();
    for job in jobs {
        job();
    }
    slint::platform::update_timers_and_animations();
    ran
}

/// Whether another thread of this program, or a program one of them started, is at work (none of them waits for something): None where the
/// system can't be asked this simply.
pub fn others_at_work() -> Option<bool> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let this = std::fs::read_link("/proc/thread-self").ok()?;
    let me = this.file_name()?;
    for task in std::fs::read_dir("/proc/self/task").ok()?.flatten().filter(|t| t.file_name() != me) {
        // One that ended meanwhile has no files any more
        let read = |file: &str| std::fs::read_to_string(task.path().join(file)).unwrap_or_default();
        // Its name in brackets can hold anything, the letter after it says what it does
        let waits = read("stat").rsplit_once(") ").is_none_or(|(_, rest)| !rest.starts_with(['R', 'D']));
        if !waits || !read("children").trim().is_empty() {
            return Some(true);
        }
    }
    Some(false)
}

/// Lets what other threads are at land, for checking that something didn't happen: this long, or until each of them sleeps past it and none
/// sent anything. The timers' clock goes on by all of it either way.
pub fn land(within: Duration) {
    let start = Instant::now();
    let mut clock_there = FROZEN_AT.lock().unwrap().is_some();
    while start.elapsed() < within {
        if !all_asleep(within) {
            std::thread::sleep(Duration::from_millis(1));
            pump();
        } else if !pump() {
            if std::mem::replace(&mut clock_there, true) {
                return;
            }
            // Rounded up, as a sleep takes no less than it was asked for
            skip(within.saturating_sub(start.elapsed()) + Duration::from_millis(1));
        }
    }
    pump();
}

/// Whether every other thread was asleep at one moment and none wakes by itself within this time. False also where that can't be told.
pub fn all_asleep(within: Duration) -> bool {
    sleepers(within).is_some_and(|before| sleepers(within) == Some(before))
}

/// Every other thread and how often it has run, or None when one is at work or wakes too soon. The same answer twice means that none ran in between.
fn sleepers(within: Duration) -> Option<Vec<(std::ffi::OsString, String)>> {
    if !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        return None;
    }
    let this = std::fs::read_link("/proc/thread-self").ok()?;
    let mut all = Vec::new();
    for task in std::fs::read_dir("/proc/self/task").ok()? {
        let task = task.ok()?;
        if Some(task.file_name().as_os_str()) == this.file_name() {
            continue;
        }
        let read = |file: &str| std::fs::read_to_string(task.path().join(file)).ok();
        // Read before the rest, so a turn it has after this shows the second time
        let turns = read("schedstat").filter(|turns| !turns.ends_with(" 0\n"))?;
        let sleeps = read("stat")?.rsplit_once(") ")?.1.starts_with('S');
        if !sleeps || !read("children")?.trim().is_empty() || !waits_past(&read("syscall")?, within)? {
            return None;
        }
        all.push((task.file_name(), turns));
    }
    Some(all)
}

/// Whether a thread in this system call (its number, then what it was given) only waits for another thread, something to read or a clock that
/// is further off than `within`. A sleep doesn't say when it began, so its whole length counts: nobody can count on when it ends.
fn waits_past(call: &str, within: Duration) -> Option<bool> {
    const FUTEX: u64 = 202;
    const CLOCK_NANOSLEEP: u64 = 230;
    const ACCEPT4: u64 = 288;
    const EPOLL_WAIT: u64 = 232;
    const FUTEX_WAIT: u64 = 0;
    const FUTEX_WAIT_BITSET: u64 = 9;
    const FUTEX_PRIVATE: u64 = 128;
    let mut words = call.split_whitespace();
    // "running" is no number
    let number: u64 = words.next()?.parse().ok()?;
    let given: Vec<u64> = words.map(|word| u64::from_str_radix(word.trim_start_matches("0x"), 16).ok()).collect::<Option<_>>()?;
    let (time, from_boot) = match (number, given.get(..4)?) {
        (ACCEPT4, _) => return Some(true),
        // Milliseconds in an int, where below 0 is no limit
        (EPOLL_WAIT, [_, _, _, limit]) => return Some(u128::try_from(*limit as i32).map_or(true, |limit| limit > within.as_millis())),
        (FUTEX, [_, wait, _, 0]) if [FUTEX_WAIT, FUTEX_WAIT_BITSET].contains(&(wait & !FUTEX_PRIVATE)) => return Some(true),
        (FUTEX, [_, wait, _, limit]) if wait & !FUTEX_PRIVATE == FUTEX_WAIT_BITSET => (*limit, true),
        (CLOCK_NANOSLEEP, [_, 0, length, _]) => (*length, false),
        _ => return None,
    };
    let time = own_memory(time)?;
    Some(time.checked_sub(if from_boot { telescope_core::time::monotonic_ns() } else { 0 })? > within.as_nanos() as u64)
}

/// The time (seconds, then nanoseconds) another thread left at this address for its system call, in nanoseconds. Read through the system, since
/// that thread may be gone by now.
fn own_memory(address: u64) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut memory = std::fs::File::open("/proc/self/mem").ok()?;
    memory.seek(SeekFrom::Start(address)).ok()?;
    let mut time = [[0; 8]; 2];
    memory.read_exact(time.as_flattened_mut()).ok()?;
    let [seconds, rest] = time.map(u64::from_ne_bytes);
    seconds.checked_mul(1_000_000_000)?.checked_add(rest)
}

/// Stops real time from moving the clock until the guard is dropped, so a test can check a timer's edges exactly.
pub fn freeze_clock() -> FrozenClock {
    let now = Platform::duration_since_start(&Offscreen);
    *FROZEN_AT.lock().unwrap() = Some(now - Duration::from_millis(SKIPPED_MS.load(Ordering::SeqCst)));
    FrozenClock
}

pub struct FrozenClock;

impl Drop for FrozenClock {
    fn drop(&mut self) {
        let mut frozen = FROZEN_AT.lock().unwrap();
        *frozen = None;
    }
}

/// Moves the clock timers go by on, and runs the ones that came due.
pub fn skip(time: Duration) {
    SKIPPED_MS.fetch_add(time.as_millis() as u64, Ordering::SeqCst);
    pump();
}

/// Forgets what other threads sent that no pump ran, so a test doesn't get the last one's.
pub fn drop_jobs() {
    JOBS.lock().unwrap().clear();
}

/// Makes every window this thread creates from now on an offscreen one. Call before the first window; false when a
/// platform was already set.
pub fn install() -> bool {
    slint::platform::set_platform(Box::new(Offscreen)).is_ok()
}

/// RGBA pixels of a drawn window.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Picture {
    pub fn save_png(&self, path: &std::path::Path) -> Result<(), String> {
        let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut enc = png::Encoder::new(std::io::BufWriter::new(file), self.width, self.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&self.rgba).map_err(|e| e.to_string())
    }
}

/// A cleared buffer of `len` pixels. Zeroed memory is the same as `vec![default; len]`, which a test build fills one pixel at a time
fn blank(len: usize) -> Vec<PremultipliedRgbaColor> {
    bytemuck::zeroed_vec(len)
}

/// The pixels of a frame nobody looks at: they take no room, and blending over them is no work.
#[derive(Clone, Copy)]
struct Unseen;

impl TargetPixel for Unseen {
    fn blend(&mut self, _: PremultipliedRgbaColor) {}
    fn blend_slice(_: &mut [Self], _: PremultipliedRgbaColor) {}
    fn from_rgb(_: u8, _: u8, _: u8) -> Self {
        Unseen
    }
}

/// Draws a frame for what drawing does to the window (it is laid out, animations and changed handlers go on), not for its picture.
fn go_through(renderer: &SoftwareRenderer, width: u32, height: u32) {
    renderer.render(&mut vec![Unseen; (width * height) as usize], width as usize);
}

/// The pixels as RGBA bytes with full alpha
fn opaque(buffer: &[PremultipliedRgbaColor]) -> Vec<u8> {
    let mut rgba = bytemuck::cast_slice::<PremultipliedRgbaColor, u8>(buffer).to_vec();
    for px in rgba.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
    rgba
}

/// One frame of the most recently created window at the size it has, as the window would paint right after an event, with no
/// timers or changed handlers run first (draw lets them settle).
pub fn frame(width: f32, height: f32, scale: f32) -> Option<Picture> {
    let adapter = WINDOWS.with(|w| w.borrow().last().cloned())?;
    let (pw, ph) = ((width * scale).round() as u32, (height * scale).round() as u32);
    let mut buffer = blank((pw * ph) as usize);
    adapter.request_redraw();
    adapter.draw_if_needed(|r| {
        r.render(&mut buffer, pw as usize);
    });
    let rgba = opaque(&buffer);
    Some(Picture { width: pw, height: ph, rgba })
}

/// Draws `window` if it asked to be drawn again since it was last drawn (a property it paints changed, an animation ran), and
/// says whether it had. A window that has never been drawn asks once.
pub fn redraw(window: &slint::Window) -> bool {
    let Some(adapter) = WINDOWS.with(|w| w.borrow().iter().find(|a| std::ptr::eq(a.window(), window)).cloned()) else { return false };
    let size = adapter.size();
    adapter.draw_if_needed(|r| go_through(r, size.width, size.height))
}

/// One frame of `window` at the size and scale draw() gave it: None when nothing in it changed since the last one, unless `whole`.
pub fn repaint(window: &slint::Window, whole: bool) -> Option<Picture> {
    let adapter = WINDOWS.with(|w| w.borrow().iter().find(|a| std::ptr::eq(a.window(), window)).cloned())?;
    let size = adapter.size();
    if whole {
        adapter.request_redraw();
    }
    let mut rgba = None;
    adapter.draw_if_needed(|r| {
        let mut buffer = blank((size.width * size.height) as usize);
        r.render(&mut buffer, size.width as usize);
        rgba = Some(opaque(&buffer));
    });
    rgba.map(|rgba| Picture { width: size.width, height: size.height, rgba })
}

/// Paints what changed in `window` since the last call over `kept`, its picture then (empty the first time), as a window without a graphics
/// card is painted. The window can't go back to draw() after it.
pub fn repaint_over(window: &slint::Window, kept: &mut Vec<PremultipliedRgbaColor>) -> Option<Picture> {
    let adapter = WINDOWS.with(|w| w.borrow().iter().find(|a| std::ptr::eq(a.window(), window)).cloned())?;
    let size = adapter.size();
    kept.resize((size.width * size.height) as usize, PremultipliedRgbaColor::default());
    adapter.draw_if_needed(|r| {
        r.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
        r.render(kept, size.width as usize);
    });
    Some(Picture { width: size.width, height: size.height, rgba: opaque(kept) })
}

/// Draws `window` (the most recently created one if it isn't one of this platform's) at width x height logical pixels and scale.
pub fn draw(window: &slint::Window, width: f32, height: f32, scale: f32) -> Option<Picture> {
    let adapter = WINDOWS.with(|w| w.borrow().iter().find(|a| std::ptr::eq(a.window(), window)).or(w.borrow().last()).cloned())?;
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
    let (pw, ph) = ((width * scale).round() as u32, (height * scale).round() as u32);
    window.set_size(slint::PhysicalSize::new(pw, ph));
    // Let timers and changed handlers run before drawing (the column scrollbars settle through one)
    for _ in 0..3 {
        slint::platform::update_timers_and_animations();
        if ONLY_LAID_OUT.get() {
            continue;
        }
        adapter.request_redraw();
        adapter.draw_if_needed(|r| go_through(r, pw, ph));
    }
    if ONLY_LAID_OUT.get() {
        return Some(Picture { width: pw, height: ph, rgba: vec![0; (pw * ph * 4) as usize] });
    }
    let mut buffer = blank((pw * ph) as usize);
    adapter.request_redraw();
    adapter.draw_if_needed(|r| {
        r.render(&mut buffer, pw as usize);
    });
    let rgba = opaque(&buffer);
    Some(Picture { width: pw, height: ph, rgba })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Elsewhere it's a plain wait for the whole time
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn what_a_thread_is_at_has_landed() {
        use std::sync::mpsc;
        /// Tells the event loop, and gives whether it did.
        fn teller(before: impl FnOnce() + Send + 'static) -> &'static std::sync::atomic::AtomicBool {
            let told: &'static std::sync::atomic::AtomicBool = Box::leak(Box::default());
            std::thread::spawn(move || {
                before();
                Proxy.invoke_from_event_loop(Box::new(|| told.store(true, Ordering::SeqCst))).unwrap();
            });
            told
        }
        install();
        for _ in 0..20 {
            // It works, wakes a second one that works too, or looks at a clock
            let busy = || { let end = Instant::now() + Duration::from_millis(4); while Instant::now() < end {} };
            let (wake, woken) = mpsc::channel::<()>();
            let second = teller(move || { woken.recv().unwrap(); busy(); });
            let first = teller(move || { busy(); wake.send(()).unwrap(); });
            // After the other two are done
            let timed = teller(|| std::thread::sleep(Duration::from_millis(14)));
            land(Duration::from_secs(10));
            assert!(first.load(Ordering::SeqCst) && second.load(Ordering::SeqCst) && timed.load(Ordering::SeqCst));
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn only_a_thread_that_sleeps_past_the_time_isnt_waited_for() {
        std::thread::spawn(|| std::thread::sleep(Duration::from_secs(600)));
        // Not at once: it has to get there, and other tests may be at work
        let end = Instant::now() + Duration::from_secs(20);
        while !all_asleep(Duration::from_millis(15)) {
            assert!(Instant::now() < end, "a long sleep counts as work");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(!all_asleep(Duration::from_secs(601)), "it wakes within that");
    }

    #[test]
    fn timers_get_as_far_whether_threads_sleep_or_not() {
        install();
        let due = Rc::new(std::cell::Cell::new(false));
        let then = due.clone();
        slint::Timer::single_shot(Duration::from_millis(15), move || then.set(true));
        land(Duration::from_millis(15));
        assert!(due.get());
    }
}
