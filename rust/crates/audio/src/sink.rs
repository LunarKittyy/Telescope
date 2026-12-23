//! Where the microphone's sound goes besides PipeWire: the pipe source's FIFO on PulseAudio, or VB-Cable's playback end on Windows.

#[cfg(unix)]
pub use fifo::FifoSink;
#[cfg(windows)]
pub use windows::{output_devices, CableMic};

#[cfg(unix)]
mod fifo {
    use crate::jitter::{monotonic, RATE};
    use crate::worker::MicSink;
    use std::fs::File;
    use std::io::{self, Write};
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
    use std::path::Path;
    use std::time::{Duration, Instant};

    /// About 40 ms; Linux won't go below a page.
    pub const PIPE_BYTES: i32 = 4096;
    /// A pipe that stays full this long has no reader (nothing uses the mic): drop the chunk.
    pub const STALL: Duration = Duration::from_millis(200);
    #[cfg(target_os = "linux")]
    const F_SETPIPE_SZ: libc::c_int = 1031;

    /// The virtual mic's FIFO. The pipe source reads whatever arrives, so this paces itself to real time, and the pipe
    /// is shrunk to one page so a stalled reader can't queue up delay.
    pub struct FifoSink {
        pipe: File,
        clock: Box<dyn FnMut() -> f64 + Send>,
        sleep: Box<dyn FnMut(f64) + Send>,
        due: Option<f64>,
        pub stall: Duration,
    }

    impl FifoSink {
        pub fn open(path: &Path) -> io::Result<FifoSink> {
            FifoSink::with_fd(open_fifo(path)?.into(), Box::new(monotonic), Box::new(|s| std::thread::sleep(Duration::from_secs_f64(s))))
        }

        /// Takes over fd (it's closed with the sink) and makes it non-blocking, so a pipe nobody reads can't hold up
        /// stopping.
        pub fn with_fd(fd: OwnedFd, clock: Box<dyn FnMut() -> f64 + Send>, sleep: Box<dyn FnMut(f64) + Send>) -> io::Result<FifoSink> {
            // SAFETY: fd is open for this call and F_GETFL takes no argument
            let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
            // SAFETY: fd is open for this call and F_SETFL takes an integer
            if flags < 0 || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(FifoSink { pipe: fd.into(), clock, sleep, due: None, stall: STALL })
        }

        pub fn write_bytes(&mut self, data: &[u8]) -> io::Result<()> {
            let now = (self.clock)();
            match self.due {
                Some(due) if now - due <= 0.05 => {
                    if due > now {
                        (self.sleep)(due - now);
                    }
                }
                _ => self.due = Some(now), // first write, or so far behind that catching up would only burst
            }
            // Chunks are under PIPE_BUF, so each write goes in whole or not at all and samples never split
            let mut give_up: Option<Instant> = None;
            while let Err(e) = self.pipe.write(data) {
                if e.kind() != io::ErrorKind::WouldBlock {
                    if e.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    return Err(e);
                }
                let until = *give_up.get_or_insert_with(|| Instant::now() + self.stall);
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                let mut pfd = libc::pollfd { fd: self.pipe.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
                // A negative timeout would wait for ever
                let wait = libc::c_int::try_from(left.as_millis()).unwrap_or(libc::c_int::MAX).max(1);
                // SAFETY: the count of one matches the one pollfd
                let ready = unsafe { libc::poll(&mut pfd, 1, wait) };
                if ready == 0 || (ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted) {
                    break;
                }
            }
            self.due = Some(self.due.unwrap_or(now) + data.len() as f64 / (RATE * 2) as f64);
            Ok(())
        }
    }

    impl MicSink for FifoSink {
        fn write(&mut self, samples: &[i16]) -> io::Result<()> {
            let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            self.write_bytes(&bytes)
        }
    }

    /// Non-blocking open fails at once if nothing holds the read end, instead of hanging. Only the sound server's pipe,
    /// made by this user: never a file someone left there to have audio written into.
    fn open_fifo(path: &Path) -> io::Result<File> {
        let pipe = std::fs::OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path)?;
        let found = pipe.metadata()?;
        // SAFETY: getuid has no failure mode
        if !found.file_type().is_fifo() || found.uid() != unsafe { libc::getuid() } {
            return Err(io::Error::other(format!("{} isn't the microphone's pipe", path.display())));
        }
        #[cfg(target_os = "linux")]
        // SAFETY: pipe is open and F_SETPIPE_SZ takes an integer; failing is fine
        unsafe {
            libc::fcntl(pipe.as_raw_fd(), F_SETPIPE_SZ, PIPE_BYTES);
        }
        Ok(pipe)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::{PipeReader, Read};
        use std::os::unix::ffi::OsStrExt;
        use std::sync::{Arc, Mutex};

        fn pipe() -> (PipeReader, OwnedFd) {
            let (read_end, write_end) = std::io::pipe().unwrap();
            (read_end, write_end.into())
        }

        /// What's in the pipe now.
        fn read_all(pipe: &mut PipeReader) -> Vec<u8> {
            let mut buf = vec![0u8; 1 << 20];
            let n = pipe.read(&mut buf).unwrap();
            buf.truncate(n);
            buf
        }

        fn scratch(name: &str) -> std::path::PathBuf {
            let d = std::env::temp_dir().join(format!("telescope-fifo-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            d
        }

        #[test]
        fn fifo_sink_writes_everything_at_real_time_pace() {
            let (mut read_end, write_end) = pipe();
            let clock = Arc::new(Mutex::new(100.0f64));
            let sleeps = Arc::new(Mutex::new(Vec::<f64>::new()));
            let (c1, c2, s2) = (clock.clone(), clock.clone(), sleeps.clone());
            let mut sink = FifoSink::with_fd(write_end, Box::new(move || *c1.lock().unwrap()), Box::new(move |s| {
                s2.lock().unwrap().push((s * 10_000.0).round() / 10_000.0);
                *c2.lock().unwrap() += s;
            }))
            .unwrap();
            let ten_ms = vec![0u8; 960];
            for _ in 0..3 {
                sink.write_bytes(&ten_ms).unwrap();
            }
            assert_eq!(read_all(&mut read_end), [ten_ms.clone(), ten_ms.clone(), ten_ms.clone()].concat());
            assert_eq!(*sleeps.lock().unwrap(), vec![0.01, 0.01]); // the first write goes at once, then one every 10 ms
            *clock.lock().unwrap() += 1.0; // a long stall: start over rather than burst to catch up
            sink.write_bytes(&ten_ms).unwrap();
            assert_eq!(*sleeps.lock().unwrap(), vec![0.01, 0.01]);
        }

        #[test]
        fn fifo_sink_fails_fast_when_the_source_is_gone() {
            let dir = scratch("gone");
            assert!(FifoSink::open(&dir.join("missing")).is_err());
            let path = dir.join("f"); // a FIFO nobody reads: the open must fail rather than hang
            let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: a valid C string
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
            assert!(FifoSink::open(&path).is_err());
        }

        #[test]
        fn fifo_sink_refuses_a_file_or_a_link_in_place_of_the_pipe() {
            let dir = scratch("refuse");
            let target = dir.join("precious.txt");
            std::fs::write(&target, "keep me").unwrap();
            assert!(FifoSink::open(&target).is_err());
            let link = dir.join("mic.fifo");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(FifoSink::open(&link).is_err());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep me");
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn fifo_sink_drops_audio_nobody_reads_instead_of_blocking() {
            let (mut read_end, write_end) = pipe();
            // SAFETY: write_end is open and F_SETPIPE_SZ takes an integer
            assert!(unsafe { libc::fcntl(write_end.as_raw_fd(), F_SETPIPE_SZ, PIPE_BYTES) } > 0);
            let mut sink = FifoSink::with_fd(write_end, Box::new(monotonic), Box::new(|s| std::thread::sleep(Duration::from_secs_f64(s)))).unwrap();
            sink.stall = Duration::from_millis(20);
            let started = Instant::now();
            for _ in 0..20 {
                // five times what the pipe holds
                sink.write_bytes(&[0u8; 960]).unwrap();
            }
            assert!(started.elapsed() < Duration::from_secs(2));
            assert_eq!(read_all(&mut read_end).len() % 960, 0); // what went in went in whole
        }
    }
}

/// What the output's callback and the microphone share (the Windows output, and tests on any system).
#[cfg(any(windows, test))]
mod asked {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use telescope_core::audio::FillMic;

    /// An output that asks for nothing for this long is dead (a restarted audio service stops calling back).
    pub const DEAD: Duration = Duration::from_secs(5);

    pub struct Shared {
        fill: Mutex<Option<FillMic>>,
        failed: AtomicBool,
        asked: Mutex<Instant>,
    }

    impl Default for Shared {
        fn default() -> Shared {
            Shared { fill: Mutex::new(None), failed: AtomicBool::new(false), asked: Mutex::new(Instant::now()) }
        }
    }

    impl Shared {
        /// The output reported an error.
        pub fn fail(&self) {
            self.failed.store(true, Ordering::SeqCst);
        }

        pub fn alive(&self, dead: Duration) -> bool {
            !self.failed.load(Ordering::SeqCst) && self.asked.lock().unwrap_or_else(|e| e.into_inner()).elapsed() < dead
        }

        pub fn fill_from(&self, fill: Option<FillMic>) {
            let before = std::mem::replace(&mut *self.fill.lock().unwrap_or_else(|e| e.into_inner()), fill);
            drop(before); // outside the lock: it may take a while to let go of what it holds
        }

        /// The callback: each mono sample to every channel, silence while nothing fills it. mono is kept between calls.
        pub fn fill<T: Copy>(&self, out: &mut [T], channels: usize, mono: &mut Vec<i16>, convert: impl Fn(i16) -> T) {
            *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
            let channels = channels.max(1);
            mono.clear();
            mono.resize(out.len().div_ceil(channels), 0);
            if let Some(fill) = self.fill.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                fill(mono);
            }
            for (frame, v) in out.chunks_mut(channels).zip(mono.iter()) {
                frame.fill(convert(*v));
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_output_plays_each_sample_on_every_channel_and_silence_without_a_microphone() {
            let shared = Shared::default();
            let (mut out, mut mono, mut next) = ([9i16; 8], Vec::new(), 0);
            shared.fill(&mut out, 2, &mut mono, |s| s);
            assert_eq!(out, [0; 8]);
            shared.fill_from(Some(Box::new(move |out| out.iter_mut().for_each(|s| { next += 1; *s = next; }))));
            shared.fill(&mut out, 2, &mut mono, |s| s);
            assert_eq!(out, [1, 1, 2, 2, 3, 3, 4, 4]);
        }

        #[test]
        fn an_output_that_failed_or_stopped_asking_is_gone() {
            let shared = Shared::default();
            assert!(shared.alive(DEAD));
            std::thread::sleep(Duration::from_millis(5));
            assert!(!shared.alive(Duration::from_millis(1)));
            shared.fill(&mut [0i16; 2], 1, &mut Vec::new(), |s| s);
            assert!(shared.alive(DEAD));
            shared.fail();
            assert!(!shared.alive(DEAD));
        }
    }
}

#[cfg(windows)]
mod windows {
    use super::asked::{Shared, DEAD};
    use crate::jitter::RATE;
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::{Arc, Mutex};
    use telescope_core::audio::{FillMic, MicDevice};

    /// Every output device with how many channels it plays, for find_vb_cable.
    pub fn output_devices() -> Vec<(String, u32)> {
        let Ok(devices) = cpal::default_host().output_devices() else { return Vec::new() };
        devices
            .map(|d| {
                let name = d.description().map(|desc| desc.name().to_string()).unwrap_or_default();
                let channels = d.supported_output_configs().map(|c| c.map(|r| r.channels() as u32).max().unwrap_or(0)).unwrap_or(0);
                (name, channels)
            })
            .collect()
    }

    /// VB-Cable's playback end through the system's sound output (WASAPI), which asks for its sound.
    pub struct CableMic {
        shared: Arc<Shared>,
        _stream: Mutex<cpal::Stream>,
    }

    impl CableMic {
        /// Opens VB-Cable's playback end, found by name in one list of the outputs; no other output stands in.
        pub fn open() -> Result<CableMic, String> {
            let listed = cpal::default_host().output_devices().map_err(|e| e.to_string())?.map(|d| {
                let name = d.description().map(|desc| desc.name().to_string()).unwrap_or_default();
                let channels = d.supported_output_configs().map(|c| c.map(|r| r.channels() as u32).max().unwrap_or(0)).unwrap_or(0);
                (name, channels, d)
            });
            let device = crate::virtual_mic::pick_vb_cable(listed.collect()).ok_or_else(|| "VB-Cable isn't there".to_string())?;
            let shared = Arc::new(Shared::default());
            let default = device.default_output_config().map_err(|e| e.to_string())?;
            let channels = default.channels() as usize;
            let config = cpal::StreamConfig { channels: default.channels(), sample_rate: RATE as u32, buffer_size: cpal::BufferSize::Default };
            let (q, failed, mut mono) = (shared.clone(), shared.clone(), Vec::new());
            // A stream that errored (the audio service restarted, the device went) stops calling back
            let err = move |e: cpal::Error| {
                log::warn!("Microphone output: {e}");
                failed.fail();
            };
            let stream = match default.sample_format() {
                cpal::SampleFormat::I16 => device.build_output_stream(config, move |out: &mut [i16], _: &cpal::OutputCallbackInfo| {
                    q.fill(out, channels, &mut mono, |s| s);
                }, err, None),
                _ => device.build_output_stream(config, move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    q.fill(out, channels, &mut mono, |s| f32::from(s) / 32768.0);
                }, err, None),
            }
            .map_err(|e| e.to_string())?;
            stream.play().map_err(|e| e.to_string())?;
            Ok(CableMic { shared, _stream: Mutex::new(stream) })
        }
    }

    impl MicDevice for CableMic {
        fn fill_from(&self, fill: Option<FillMic>) {
            self.shared.fill_from(fill);
        }

        fn alive(&self) -> bool {
            self.shared.alive(DEAD)
        }
    }
}
