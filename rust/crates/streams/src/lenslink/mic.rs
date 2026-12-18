//! The phone's microphone for the Microphone card. LensLink sends it as SCREEN_AUDIO packets (48 kHz stereo s16le) on the video
//! connection while "Send phone mic to OBS" is on, so the video feed hands them over here and the audio worker reads them from here.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, AudioPacket, SourceAudio};
use telescope_core::i18n::tr;
use telescope_core::media::{FeedEnd, FeedStopper};

/// How long the phone's audio may be missing before there's nothing to play.
const SILENCE: Duration = Duration::from_secs(3);
/// Bytes of mono audio in a millisecond.
const MS: usize = 96;
// The audio worker's buffer is made for small packets, so whatever the phone sends at once is handed on in pieces this long, at
// the speed it plays (a touch faster, so it can't pile up). Behind by more than LAG, the worker gets it all and catches up.
const SLICE: usize = 10 * MS;
const LAG: usize = 300 * MS;
/// The most kept for a worker that isn't reading; the oldest goes first.
const KEPT: usize = 600 * MS;

pub(super) struct Mic {
    usb: bool,
    /// The audio worker that's listening.
    listener: Mutex<Option<Arc<Listener>>>,
    /// Video connections that are showing a picture.
    connections: AtomicUsize,
    silence: Duration,
}

#[derive(Default)]
struct Listener {
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Default)]
struct Queue {
    mono: VecDeque<u8>,
    stopped: bool,
    replaced: bool,
}

impl Listener {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut Queue)) {
        change(&mut self.queue());
        self.changed.notify_all();
    }

    /// The queue once it has audio, or has waited `silence` for some or been told to end.
    fn wait(&self, silence: Duration) -> MutexGuard<'_, Queue> {
        self.changed
            .wait_timeout_while(self.queue(), silence, |queue| queue.mono.is_empty() && !queue.stopped && !queue.replaced)
            .unwrap_or_else(|e| e.into_inner())
            .0
    }
}

/// Counts a video connection for as long as it lives.
pub(super) struct Connected(Arc<Mic>);

impl Drop for Connected {
    fn drop(&mut self) {
        self.0.connections.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Mic {
    pub(super) fn new(usb: bool) -> Self {
        Self::with_silence(usb, SILENCE)
    }

    pub(super) fn with_silence(usb: bool, silence: Duration) -> Self {
        Self { usb, listener: Mutex::default(), connections: AtomicUsize::new(0), silence }
    }

    pub(super) fn connected(self: &Arc<Self>) -> Connected {
        self.connections.fetch_add(1, Ordering::SeqCst);
        Connected(self.clone())
    }

    #[cfg(test)]
    pub(super) fn queued(&self) -> usize {
        self.listener().as_ref().map_or(0, |listener| listener.queue().mono.len())
    }

    fn listener(&self) -> MutexGuard<'_, Option<Arc<Listener>>> {
        self.listener.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// One SCREEN_AUDIO payload, mixed down to the mono the virtual microphone takes. Dropped when nobody listens.
    pub(super) fn push(&self, stereo: &[u8]) {
        let Some(listener) = self.listener().clone() else { return };
        listener.change(|queue| {
            for frame in stereo.as_chunks::<4>().0 {
                let left = i32::from(i16::from_le_bytes([frame[0], frame[1]]));
                let right = i32::from(i16::from_le_bytes([frame[2], frame[3]]));
                queue.mono.extend((((left + right) / 2) as i16).to_le_bytes());
            }
            let extra = queue.mono.len().saturating_sub(KEPT);
            queue.mono.drain(..extra);
        });
    }

    /// Listens once audio is coming; the error says what to do on the phone when none does. Replaces the last listener.
    pub(super) fn listen(self: &Arc<Self>) -> Result<Box<dyn AudioFeed>, String> {
        let listener = Arc::new(Listener::default());
        if let Some(last) = self.listener().replace(listener.clone()) {
            last.change(|queue| queue.replaced = true);
        }
        let silent = listener.wait(self.silence).mono.is_empty();
        let feed = MicFeed { mic: self.clone(), listener, due: Instant::now() };
        if !silent {
            Ok(Box::new(feed))
        } else if self.connections.load(Ordering::SeqCst) == 0 {
            Err(tr("Start the camera in LensLink"))
        } else {
            Err(tr("Turn on Send phone mic to OBS in LensLink"))
        }
    }
}

/// What the Microphone plugin reads the phone's mic through.
pub(super) struct Mics(pub(super) Arc<Mic>);

impl SourceAudio for Mics {
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.has(source_id).then(|| self.0.listen())
    }

    fn has(&self, source_id: &str) -> bool {
        source_id == super::SOURCE_ID
    }

    fn key(&self, _source_id: &str) -> String {
        // The host is what the audio worker picks its buffer by: USB arrives more evenly
        if self.0.usb { "lenslink://127.0.0.1/audio" } else { "lenslink://wifi/audio" }.into()
    }
}

struct MicFeed {
    mic: Arc<Mic>,
    listener: Arc<Listener>,
    /// When the next piece is to be handed on.
    due: Instant,
}

struct Stopper(Arc<Listener>);

impl FeedStopper for Stopper {
    fn stop(&self) {
        self.0.change(|queue| queue.stopped = true);
    }
}

impl AudioFeed for MicFeed {
    fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
        thread::sleep(self.due.saturating_duration_since(Instant::now()));
        let mut queue = self.listener.wait(self.mic.silence);
        if queue.stopped {
            return Err(FeedEnd::Stopped);
        }
        if queue.mono.is_empty() {
            return Err(FeedEnd::Closed);
        }
        let behind = queue.mono.len() > LAG;
        let count = queue.mono.len().min(SLICE);
        let data: Vec<u8> = queue.mono.drain(..count).collect();
        let plays = Duration::from_micros((data.len() * 1000 / MS) as u64);
        let now = Instant::now();
        self.due = if behind { now } else { self.due.max(now) + plays * 98 / 100 };
        Ok(AudioPacket { data, time_ns: telescope_core::time::monotonic_ns() })
    }

    fn stopper(&self) -> Option<Box<dyn FeedStopper>> {
        Some(Box::new(Stopper(self.listener.clone())))
    }
}

impl Drop for MicFeed {
    fn drop(&mut self) {
        let mut listener = self.mic.listener();
        if listener.as_ref().is_some_and(|current| Arc::ptr_eq(current, &self.listener)) {
            *listener = None;
        }
    }
}
