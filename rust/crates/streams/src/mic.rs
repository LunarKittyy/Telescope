//! Sound that arrives on a source's video connection, for the Microphone card. The video feed hands it over here and the audio worker
//! reads it from here.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, AudioPacket, MicOf, SourceAudio};
use telescope_core::i18n::{tr, Fields};
use telescope_core::media::{FeedEnd, FeedStopper, OpenStop};

/// How long the audio may be missing before there's nothing to play.
const SILENCE: Duration = Duration::from_secs(3);
/// Bytes of mono audio in a millisecond.
const MS: usize = 96;
// The audio worker's buffer is made for small packets, so whatever arrives at once is handed on in pieces this long, at
// the speed it plays (a touch faster, so it can't pile up). Behind by more than LAG, the worker gets it all and catches up.
const SLICE: usize = 10 * MS;
const LAG: usize = 300 * MS;
/// The most kept for a worker that isn't reading; the oldest goes first.
const KEPT: usize = 600 * MS;

/// What differs between the sources whose sound comes this way.
pub(crate) struct Kind {
    /// What the audio worker goes by. The host is what it picks its buffer by: USB arrives more evenly.
    pub key: &'static str,
    pub mic_of: MicOf,
    /// It only has a mic once sound arrived; otherwise it always has one.
    pub once_heard: bool,
    /// What to do when no audio comes, by whether there's a picture.
    pub silent: fn(bool) -> String,
}

pub(crate) struct Mic {
    kind: &'static Kind,
    /// Sound has arrived.
    heard: AtomicBool,
    /// The format it arrives in when that can't be played.
    unplayable: Mutex<Option<String>>,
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
pub(crate) struct Connection {
    mic: Arc<Mic>,
    number: u64,
    /// It has a picture, so what's missing is the mic and not the camera.
    shown: bool,
    ended: bool,
}

impl Connection {
    pub(crate) fn shown(&mut self) {
        if !std::mem::replace(&mut self.shown, true) {
            self.mic.shown.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Notes that sound arrives, and the format when it's one that can't be played; true the first time for this source.
    pub(crate) fn heard(&self, unplayable: Option<String>) -> bool {
        *self.mic.unplayable() = unplayable;
        !self.mic.heard.swap(true, Ordering::SeqCst)
    }

    /// Whether anyone listens.
    pub(crate) fn listened(&self) -> bool {
        self.mic.listener().is_some()
    }

    /// 48 kHz stereo s16le, mixed down to the mono the virtual microphone takes.
    pub(crate) fn push_stereo(&self, stereo: &[u8]) {
        self.add(|mono| {
            for frame in stereo.as_chunks::<4>().0 {
                let left = i32::from(i16::from_le_bytes([frame[0], frame[1]]));
                let right = i32::from(i16::from_le_bytes([frame[2], frame[3]]));
                mono.extend((((left + right) / 2) as i16).to_le_bytes());
            }
        });
    }

    /// 48 kHz mono s16le.
    pub(crate) fn push_mono(&self, pcm: &[u8]) {
        self.add(|mono| mono.extend(pcm));
    }

    /// Queues what `fill` adds, dropped when nobody listens.
    fn add(&self, fill: impl FnOnce(&mut VecDeque<u8>)) {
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
            fill(&mut queue.mono);
            let extra = queue.mono.len().saturating_sub(KEPT);
            queue.mono.drain(..extra);
        });
    }

    pub(crate) fn end(&mut self) {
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
    pub(crate) fn new(kind: &'static Kind) -> Self {
        Self::with_silence(kind, SILENCE)
    }

    pub(crate) fn with_silence(kind: &'static Kind, silence: Duration) -> Self {
        Self { kind, heard: AtomicBool::new(false), unplayable: Mutex::default(), listener: Mutex::default(), made: AtomicU64::new(0), shown: AtomicUsize::new(0), silence }
    }

    pub(crate) fn connection(self: &Arc<Self>) -> Connection {
        let number = self.made.fetch_add(1, Ordering::SeqCst) + 1;
        Connection { mic: self.clone(), number, shown: false, ended: false }
    }

    fn listener(&self) -> MutexGuard<'_, Option<Arc<Listener>>> {
        self.listener.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn unplayable(&self) -> MutexGuard<'_, Option<String>> {
        self.unplayable.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub(crate) fn listened(&self) -> bool {
        self.listener().is_some()
    }

    #[cfg(test)]
    pub(crate) fn queued(&self) -> usize {
        self.listener().as_ref().map_or(0, |listener| listener.queue().mono.len())
    }

    /// Listens once audio is coming; the error says what to do when none does. Replaces the last listener.
    pub(crate) fn listen(self: &Arc<Self>, stop: &OpenStop) -> Result<Box<dyn AudioFeed>, String> {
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
        } else if let Some(codec) = self.unplayable().as_ref() {
            Err(tr("Telescope can't play this stream's sound ({codec}).").field("codec", codec))
        } else {
            Err((self.kind.silent)(self.shown.load(Ordering::SeqCst) > 0))
        }
    }
}

/// The mics of a plugin's sources by source id, for the Microphone plugin.
#[derive(Clone, Default)]
pub(crate) struct Mics(Arc<Mutex<BTreeMap<String, Arc<Mic>>>>);

impl Mics {
    fn all(&self) -> MutexGuard<'_, BTreeMap<String, Arc<Mic>>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The source's mic, made the first time it's asked for.
    pub(crate) fn of(&self, source_id: &str, kind: &'static Kind) -> Arc<Mic> {
        self.all().entry(source_id.to_string()).or_insert_with(|| Arc::new(Mic::new(kind))).clone()
    }

    #[cfg(test)]
    pub(crate) fn with(source_id: &str, mic: Arc<Mic>) -> Mics {
        Mics(Arc::new(Mutex::new([(source_id.to_string(), mic)].into())))
    }

    pub(crate) fn remove(&self, source_id: &str) {
        self.all().remove(source_id);
    }

    /// The source's mic, if it has one as far as is known.
    fn get(&self, source_id: &str) -> Option<Arc<Mic>> {
        self.all().get(source_id).filter(|mic| !mic.kind.once_heard || mic.heard.load(Ordering::SeqCst)).cloned()
    }
}

impl SourceAudio for Mics {
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.open_stoppable(source_id, &OpenStop::default())
    }

    fn open_stoppable(&self, source_id: &str, stop: &OpenStop) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.get(source_id).map(|mic| mic.listen(stop))
    }

    fn has(&self, source_id: &str) -> bool {
        self.get(source_id).is_some()
    }

    fn mic_of(&self, source_id: &str) -> Option<MicOf> {
        self.get(source_id).map(|mic| mic.kind.mic_of)
    }

    fn key(&self, source_id: &str) -> String {
        self.get(source_id).map_or_else(String::new, |mic| mic.kind.key.into())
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
        // A touch faster than it plays, so a sender whose clock runs fast can't pile it up
        let plays = Duration::from_micros((data.len() * 1000 / MS) as u64) * 98 / 100;
        if gap || behind || restarted {
            self.due = Instant::now();
        }
        if !behind {
            self.due += plays;
        }
        Ok(AudioPacket { data, time_ns: telescope_core::time::monotonic_ns(), at: None })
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
