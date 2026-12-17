//! A clock shared by every crate, so frame and packet times compare.

/// The local date and time as 20261107_153012, for naming a file after the moment it was made.
pub fn local_stamp() -> String {
    chrono::Local::now().format("%Y%m%d_%H%M%S").to_string()
}

/// The local time as 15:30:12, for a line of a log people read.
pub fn local_clock() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

/// Monotonic nanoseconds since boot: the clock Python's time.monotonic() reads, for timing across processes.
pub fn monotonic_ns() -> u64 {
    #[cfg(unix)]
    {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: ts is a valid out-pointer
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
    }
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn QueryPerformanceCounter(count: *mut i64) -> i32;
            fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
        }
        let (mut count, mut frequency) = (0i64, 0i64);
        // SAFETY: both are valid out-pointers, and neither call can fail since Windows XP
        unsafe {
            QueryPerformanceCounter(&mut count);
            QueryPerformanceFrequency(&mut frequency);
        }
        (count as u128 * 1_000_000_000 / frequency.max(1) as u128) as u64
    }
    #[cfg(not(any(unix, windows)))]
    {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
}

/// One line per new frame the virtual camera got, for rust/tools/stress: its number, when its packet arrived, when it was ready, when it went out
/// and when the phone captured it on this computer's clock (0 when unknown).
/// TELESCOPE_STRESS_LOG names the file; without it there's nothing here to pay for but a None to check.
pub struct DeliveryLog(std::fs::File);

impl DeliveryLog {
    pub fn from_env() -> Option<Self> {
        let path = std::env::var_os("TELESCOPE_STRESS_LOG").filter(|p| !p.is_empty())?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(Self)
    }

    pub fn delivered(&mut self, number: u64, arrived_ns: u64, ready_ns: u64, capture_ns: Option<u64>) {
        use std::io::Write;
        let _ = writeln!(self.0, "{number} {arrived_ns} {ready_ns} {} {}", monotonic_ns(), capture_ns.unwrap_or(0));
    }
}

/// A stage of a frame took from began_ns until now: it goes to perf's summary, and to the TELESCOPE_STRESS_TRACE file (stage, began, ended) when that's set.
pub fn span(stage: &'static str, began_ns: u64) {
    static FILE: std::sync::OnceLock<Option<std::fs::File>> = std::sync::OnceLock::new();
    let ended = monotonic_ns();
    crate::perf::record(stage, ended.saturating_sub(began_ns));
    let file = FILE.get_or_init(|| {
        let path = std::env::var_os("TELESCOPE_STRESS_TRACE").filter(|p| !p.is_empty())?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok()
    });
    if let Some(mut file) = file.as_ref() {
        use std::io::Write;
        let _ = file.write_all(format!("{stage} {began_ns} {ended}\n").as_bytes());
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    #[test]
    fn delivery_log_writes_a_line_per_frame() {
        let path = std::env::temp_dir().join(format!("telescope-delivery-{}", std::process::id()));
        let mut log = DeliveryLog(std::fs::File::create(&path).unwrap());
        let before = monotonic_ns();
        log.delivered(7, 123, 456, Some(9));
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let fields: Vec<u64> = text.split_whitespace().map(|f| f.parse().unwrap()).collect();
        assert_eq!(fields[..3], [7, 123, 456]);
        assert!(fields[3] >= before);
        assert_eq!(fields[4], 9);
    }
}
