//! The phone's microphone for the Microphone card. LensLink sends it as SCREEN_AUDIO packets (48 kHz stereo s16le) on the video
//! connection while "Send phone mic to OBS" is on, so the video feed hands them over here and the audio worker reads them from here.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, AudioPacket, SourceAudio};
use telescope_core::i18n::tr;
use telescope_core::media::{FeedEnd, FeedStopper, OpenStop};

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
    /// Video connections made so far, which numbers them.
    made: AtomicU64,
    /// Video connections that are showing a picture.
    shown: AtomicUsize,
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
    /// The video connection the audio came from.
    from: u64,
    /// That connection is gone and the next audio is another's.
    restarted: bool,
    stopped: bool,
    replaced: bool,
}

impl Listener {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drops what the connection before this audio queued.
    fn restart(queue: &mut Queue) {
        queue.mono.clear();
        queue.restarted = true;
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

/// One video connection's hold on the mic: the audio it pushes is dropped when it ends.
pub(super) struct Connection {
    mic: Arc<Mic>,
    number: u64,
    /// It has a picture, so what's missing is the phone's mic and not the camera.
    shown: bool,
    ended: bool,
}

impl Connection {
    pub(super) fn shown(&mut self) {
        if !std::mem::replace(&mut self.shown, true) {
            self.mic.shown.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// One SCREEN_AUDIO payload, mixed down to the mono the virtual microphone takes. Dropped when nobody listens.
    pub(super) fn push(&self, stereo: &[u8]) {
        if self.ended {
            return;
        }
        let Some(listener) = self.mic.listener().clone() else { return };
        listener.change(|queue| {
            if queue.from != self.number {
                // Nothing to restart before the first audio
                if queue.from != 0 {
                    Listener::restart(queue);
                }
                queue.from = self.number;
            }
            for frame in stereo.as_chunks::<4>().0 {
                let left = i32::from(i16::from_le_bytes([frame[0], frame[1]]));
                let right = i32::from(i16::from_le_bytes([frame[2], frame[3]]));
                queue.mono.extend((((left + right) / 2) as i16).to_le_bytes());
            }
            let extra = queue.mono.len().saturating_sub(KEPT);
            queue.mono.drain(..extra);
        });
    }

    pub(super) fn end(&mut self) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        if self.shown {
            self.mic.shown.fetch_sub(1, Ordering::SeqCst);
        }
        if let Some(listener) = self.mic.listener().clone() {
            listener.change(|queue| {
                if queue.from == self.number {
                    Listener::restart(queue);
                }
            });
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.end();
    }
}

impl Mic {
    pub(super) fn new(usb: bool) -> Self {
        Self::with_silence(usb, SILENCE)
    }

    pub(super) fn with_silence(usb: bool, silence: Duration) -> Self {
        Self { usb, listener: Mutex::default(), made: AtomicU64::new(0), shown: AtomicUsize::new(0), silence }
    }

    pub(super) fn connection(self: &Arc<Self>) -> Connection {
        let number = self.made.fetch_add(1, Ordering::SeqCst) + 1;
        Connection { mic: self.clone(), number, shown: false, ended: false }
    }

    fn listener(&self) -> MutexGuard<'_, Option<Arc<Listener>>> {
        self.listener.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub(super) fn listened(&self) -> bool {
        self.listener().is_some()
    }

    #[cfg(test)]
    pub(super) fn queued(&self) -> usize {
        self.listener().as_ref().map_or(0, |listener| listener.queue().mono.len())
    }

    /// Listens once audio is coming; the error says what to do on the phone when none does. Replaces the last listener.
    pub(super) fn listen(self: &Arc<Self>, stop: &OpenStop) -> Result<Box<dyn AudioFeed>, String> {
        let listener = Arc::new(Listener::default());
        if let Some(last) = self.listener().replace(listener.clone()) {
            last.change(|queue| queue.replaced = true);
        }
        let waiting = listener.clone();
        stop.watch(move || waiting.change(|queue| queue.stopped = true));
        let silent = listener.wait(self.silence).mono.is_empty();
        let feed = MicFeed { mic: self.clone(), listener, due: Instant::now(), restarted: false };
        if !silent {
            Ok(Box::new(feed))
        } else if self.shown.load(Ordering::SeqCst) == 0 {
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
        self.open_stoppable(source_id, &OpenStop::default())
    }

    fn open_stoppable(&self, source_id: &str, stop: &OpenStop) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.has(source_id).then(|| self.0.listen(stop))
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
    /// When the next piece is to be handed on: a piece's length after the last was due, however late that one was taken.
    due: Instant,
    restarted: bool,
}

struct Stopper(Arc<Listener>);

impl FeedStopper for Stopper {
    fn stop(&self) {
        self.0.change(|queue| queue.stopped = true);
    }
}

impl AudioFeed for MicFeed {
    fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
        let listener = &self.listener;
        // Until the piece is due, unless told to end
        let early = self.due.saturating_duration_since(Instant::now());
        let queue = listener
            .changed
            .wait_timeout_while(listener.queue(), early, |queue| !queue.stopped && !(queue.replaced && queue.mono.is_empty()))
            .unwrap_or_else(|e| e.into_inner())
            .0;
        // Nothing there by its time: a gap, after which the pacing starts over
        let gap = queue.mono.is_empty();
        drop(queue);
        let mut queue = listener.wait(self.mic.silence);
        if queue.stopped {
            return Err(FeedEnd::Stopped);
        }
        if queue.mono.is_empty() {
            return Err(FeedEnd::Closed);
        }
        let restarted = std::mem::take(&mut queue.restarted);
        let behind = queue.mono.len() > LAG;
        let count = queue.mono.len().min(SLICE);
        let data: Vec<u8> = queue.mono.drain(..count).collect();
        drop(queue);
        self.restarted = restarted;
        // A touch faster than it plays, so a phone whose clock runs fast can't pile it up
        let plays = Duration::from_micros((data.len() * 1000 / MS) as u64) * 98 / 100;
        if gap || behind || restarted {
            self.due = Instant::now();
        }
        if !behind {
            self.due += plays;
        }
        Ok(AudioPacket { data, time_ns: telescope_core::time::monotonic_ns() })
    }

    fn stopper(&self) -> Option<Box<dyn FeedStopper>> {
        Some(Box::new(Stopper(self.listener.clone())))
    }

    fn restarted(&mut self) -> bool {
        std::mem::take(&mut self.restarted)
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
