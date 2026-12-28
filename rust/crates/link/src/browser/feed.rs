//! What one browser sends, a feed per browser (BrowserHub), and the two ends the
//! stream reads them from: the video as a VideoFeed and the mic as an AudioFeed.
//!
//! Python kept only the newest decoded frame, since aiortc had decoded it already. Here the frames are still encoded
//! and an H.264 frame can't be skipped without breaking the ones after it, so they queue in order; a reader that falls
//! too far behind drops the queue and waits for the next keyframe, which the connection is asked for. Each frame carries
//! the time the sender's own timestamps give it (Firefox sends in bursts); the reader shows it then, after decoding it.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, AudioPacket};
use telescope_core::i18n::{tr, Fields};
use telescope_core::media::{Codec, FeedEnd, FeedStopper, Packet, VideoFeed};
use telescope_core::pace::EvenTiming;

/// A page that sends no id of its own (an older one).
pub const DEFAULT_ID: &str = "default";
/// A frame that has waited this long for the stream (the reader's own queue behind it drops what's stale on the same budget): it fell behind.
const MAX_AGE_NS: u64 = 600_000_000;
/// A second of mic at most, so a stalled reader can't build up delay.
const MAX_AUDIO_BYTES: usize = 48_000 * 2;
/// How long the video waits for a browser to be there, and for its next frame before the stream reconnects.
pub const OPEN_WAIT: Duration = Duration::from_secs(1);
pub const FRAME_WAIT: Duration = Duration::from_secs(3);

/// What the page says it sends: its size and rate, and what holds it back ("cpu", "bandwidth" or "").
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sent {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub limit: String,
}

/// What the page is on, in the browser's own words.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Device {
    pub browser: String,
    pub system: String,
    /// The phone's model, which only Chrome and its relatives tell.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
}

impl Device {
    /// The model when it's a name people know ("Slab 4") and not a code ("SM-A000B").
    fn known_model(&self) -> Option<&str> {
        Some(self.model.as_str()).filter(|m| m.contains(|c: char| c.is_lowercase()) && m.chars().filter(|c| c.is_alphabetic()).count() >= 3)
    }

    /// "Firefox on Android", or "Chrome on Slab 4" where the model is known. "" for a page that says nothing.
    pub fn shown(&self) -> String {
        match (self.browser.as_str(), self.known_model().unwrap_or(&self.system)) {
            ("", "") => String::new(),
            ("", system) => tr("Browser on {system}").field("system", system),
            (browser, "") => browser.to_string(),
            (browser, system) => tr("{browser} on {system}").field("browser", browser).field("system", system),
        }
    }

    /// What tells it from another device with the same browser: a model that isn't in the name already.
    pub fn hints(&self) -> Vec<String> {
        if self.known_model().is_some() || self.model.is_empty() { Vec::new() } else { vec![self.model.clone()] }
    }
}

/// One encoded frame, in the order it came.
#[derive(Clone, Debug)]
pub struct Frame {
    pub seq: u64,
    pub codec: Codec,
    pub data: Vec<u8>,
    /// When the sender made it, on the sender's clock.
    pub made_ns: u64,
    /// When it got here.
    pub arrived_ns: u64,
}

/// Whether the stream can start decoding at this frame.
pub fn is_keyframe(codec: Codec, data: &[u8]) -> bool {
    match codec {
        Codec::H264 => telescope_core::h264::has_idr_or_sps(data),
        // The frame tag's first bit is 0 on a keyframe
        Codec::Vp8 => data.first().is_some_and(|b| b & 1 == 0),
        _ => true,
    }
}

#[derive(Default)]
struct State {
    gen: u64,
    connected: bool,
    frames: VecDeque<Frame>,
    frame_seq: u64,
    /// Dropped frames for falling behind: the next one taken is a keyframe.
    resync: bool,
    frame_bytes: u64,
    device: Device,
    mic_error: String,
    codec: String,
    rtc_error: String,
    sent: Sent,
    audio: Vec<Arc<AudioQueue>>,
    /// The stream that reads the video, counted. One that was stopped is still in its last wait when the next one opens.
    reader: u64,
    settings: (u32, u32, u32),
    settings_seq: u64,
    camera: String,
    /// Somebody tapped Start on the page for this connection. False for one the page made again by itself.
    tapped: bool,
    /// Its stream was stopped, and it stays that way until somebody starts it.
    stopped: bool,
}

/// Frames and audio from whichever browser is connected; thread-safe. A connection is a generation: a newer one takes
/// over, and the frames of an older one are never handed out after it.
pub struct BrowserFeed {
    state: Mutex<State>,
    changed: Condvar,
    /// The stream lost its place: the connection asks the browser for a keyframe.
    keyframe: AtomicBool,
    /// A stream is on it, which keeps its virtual camera while the browser is away.
    held: AtomicBool,
}

impl Default for BrowserFeed {
    fn default() -> Self {
        BrowserFeed::new()
    }
}

impl BrowserFeed {
    pub fn new() -> BrowserFeed {
        let state = State { settings: (1280, 720, 30), ..State::default() };
        BrowserFeed { state: Mutex::new(state), changed: Condvar::new(), keyframe: AtomicBool::new(false), held: AtomicBool::new(false) }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // The server's side

    pub fn connect(&self) -> u64 {
        let mut s = self.lock();
        s.gen += 1;
        s.connected = true;
        s.frames.clear();
        s.resync = false;
        s.device = Device::default();
        s.mic_error.clear();
        s.tapped = false;
        s.codec.clear();
        s.rtc_error.clear();
        s.sent = Sent::default();
        self.changed.notify_all();
        s.gen
    }

    pub fn disconnect(&self, gen: u64) {
        let mut s = self.lock();
        if gen != s.gen {
            return;
        }
        s.connected = false;
        s.gen += 1; // what that connection still delivers is dropped from here on
        s.frames.clear();
        self.changed.notify_all();
    }

    pub fn current(&self, gen: u64) -> bool {
        self.lock().gen == gen
    }

    pub fn put_video(&self, gen: u64, codec: Codec, data: Vec<u8>, frame_bytes: u64, made_ns: u64) {
        self.put_video_at(gen, codec, data, frame_bytes, made_ns, telescope_core::time::monotonic_ns());
    }

    /// put_video, for a frame that arrived at arrived_ns on the monotonic clock.
    pub(super) fn put_video_at(&self, gen: u64, codec: Codec, data: Vec<u8>, frame_bytes: u64, made_ns: u64, arrived_ns: u64) {
        let mut s = self.lock();
        if gen != s.gen {
            return;
        }
        if s.resync && !is_keyframe(codec, &data) {
            self.keyframe.store(true, Ordering::SeqCst);
            return;
        }
        s.resync = false;
        if s.frames.front().is_some_and(|oldest| arrived_ns.saturating_sub(oldest.arrived_ns) > MAX_AGE_NS) {
            // Fell behind: start again at the next keyframe instead of building up delay
            s.frames.clear();
            s.resync = !is_keyframe(codec, &data);
            self.keyframe.store(true, Ordering::SeqCst);
            if s.resync {
                return;
            }
        }
        s.frame_seq += 1;
        let seq = s.frame_seq;
        s.frames.push_back(Frame { seq, codec, data, made_ns, arrived_ns });
        if frame_bytes > 0 {
            s.frame_bytes = frame_bytes;
        }
        self.changed.notify_all();
    }

    pub fn put_audio(&self, gen: u64, pcm: &[u8]) {
        let streams = {
            let s = self.lock();
            if gen != s.gen {
                return;
            }
            s.audio.clone()
        };
        for stream in streams {
            stream.push(pcm);
        }
    }

    /// The browser sends another codec than it did, so the next open is for that one and needs a keyframe.
    fn note_switch(&self, gen: u64, codec: Codec) {
        let mut s = self.lock();
        if gen == s.gen {
            s.codec = if codec == Codec::Vp8 { "VP8" } else { "H264" }.into();
            self.ask_keyframe();
        }
    }

    /// A keyframe, soon: the stream lost its place.
    pub fn ask_keyframe(&self) {
        self.keyframe.store(true, Ordering::SeqCst);
    }

    /// Whether the stream asked for a keyframe since this was last asked.
    pub fn take_keyframe_wish(&self) -> bool {
        self.keyframe.swap(false, Ordering::SeqCst)
    }

    pub fn note_hello(&self, gen: u64, device: Device, mic_error: &str) {
        let mut s = self.lock();
        if gen == s.gen {
            (s.device, s.mic_error) = (device, mic_error.into());
        }
    }

    pub fn note_tapped(&self, gen: u64) {
        let mut s = self.lock();
        s.tapped |= gen == s.gen;
    }

    pub fn note_rtc(&self, gen: u64, codec: &str, error: &str) {
        let mut s = self.lock();
        if gen == s.gen {
            (s.codec, s.rtc_error) = (codec.into(), error.into());
            self.changed.notify_all();
        }
    }

    pub fn note_sent(&self, gen: u64, sent: Sent) {
        let mut s = self.lock();
        if gen == s.gen {
            s.sent = sent;
        }
    }

    /// (change counter, what the page should capture), sent to the page when the counter moves.
    pub fn page_config(&self) -> (u64, Value) {
        let s = self.lock();
        let (width, height, fps) = s.settings;
        let mut cfg = json!({"width": width, "height": height, "fps": fps, "audio": !s.audio.is_empty(),
                             "max_kbps": super::rtc::max_kbps_for(width, height, fps)});
        if !s.camera.is_empty() {
            cfg["camera"] = json!(s.camera);
        }
        if s.stopped {
            cfg["stopped"] = json!(true);
        }
        (s.settings_seq, cfg)
    }

    /// The most the page may send at the size and rate it's asked for.
    pub fn max_kbps(&self) -> u32 {
        let (w, h, fps) = self.lock().settings;
        super::rtc::max_kbps_for(w, h, fps)
    }

    // The desktop's side

    pub fn set_held(&self, held: bool) {
        self.held.store(held, Ordering::SeqCst);
    }

    /// Whether a stream is on it, connected or not.
    pub fn held(&self) -> bool {
        self.held.load(Ordering::SeqCst)
    }

    pub fn connected(&self) -> bool {
        self.lock().connected
    }

    /// Moves on each time a browser connects to it.
    pub fn generation(&self) -> u64 {
        self.lock().gen
    }

    pub fn device(&self) -> Device {
        self.lock().device.clone()
    }

    pub fn mic_error(&self) -> String {
        self.lock().mic_error.clone()
    }

    pub fn codec(&self) -> String {
        self.lock().codec.clone()
    }

    pub fn rtc_error(&self) -> String {
        self.lock().rtc_error.clone()
    }

    pub fn sent(&self) -> Sent {
        self.lock().sent.clone()
    }

    pub fn frame_bytes(&self) -> u64 {
        self.lock().frame_bytes
    }

    pub fn set_capture(&self, width: u32, height: u32, fps: u32) {
        let mut s = self.lock();
        s.settings = (width, height, fps);
        s.settings_seq += 1;
    }

    /// The virtual camera this browser streams to ("" for none); its page shows it.
    pub fn set_camera(&self, name: &str) {
        let mut s = self.lock();
        if s.camera != name {
            s.camera = name.into();
            s.settings_seq += 1;
        }
    }

    /// Its page says that it's stopped, and connects without going live.
    pub fn set_stopped(&self, stopped: bool) {
        let mut s = self.lock();
        if s.stopped != stopped {
            s.stopped = stopped;
            s.settings_seq += 1;
        }
    }

    pub fn stopped(&self) -> bool {
        self.lock().stopped
    }

    /// Whether Start was tapped on the page since this was last asked.
    pub fn take_tapped(&self) -> bool {
        std::mem::take(&mut self.lock().tapped)
    }

    /// The connected browser's generation, waiting up to timeout for one; None if nothing connected.
    pub fn wait_connected(&self, timeout: Duration) -> Option<u64> {
        let deadline = Instant::now() + timeout;
        let mut s = self.lock();
        while !s.connected {
            let left = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
            s = self.changed.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        Some(s.gen)
    }

    /// The codec connection gen's video comes in, once its offer is answered; None if it goes or isn't answered in time.
    pub fn wait_codec(&self, gen: u64, timeout: Duration) -> Option<Codec> {
        let deadline = Instant::now() + timeout;
        let mut s = self.lock();
        loop {
            if s.gen != gen || !s.connected || !s.rtc_error.is_empty() {
                return None;
            }
            match s.codec.as_str() {
                "H264" => return Some(Codec::H264),
                "VP8" => return Some(Codec::Vp8),
                _ => {}
            }
            let left = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
            s = self.changed.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// A stream begins to read connection gen, from its newest keyframe here or else the next: the browser only sends one when asked.
    fn begin(&self, gen: u64) -> u64 {
        let mut s = self.lock();
        s.reader += 1;
        if gen == s.gen {
            match s.frames.iter().rposition(|f| is_keyframe(f.codec, &f.data)) {
                Some(key) => drop(s.frames.drain(..key)),
                None => {
                    s.frames.clear();
                    s.resync = true;
                }
            }
        }
        self.changed.notify_all();
        s.reader
    }

    fn reads(&self, reader: u64) -> bool {
        self.lock().reader == reader
    }

    /// The next frame from connection gen, waiting up to timeout; None once it's gone or quiet.
    pub fn next_frame(&self, gen: u64, timeout: Duration) -> Option<Frame> {
        let reader = self.lock().reader;
        self.frame_for(reader, gen, timeout)
    }

    /// next_frame for one reader: None as well once another has begun.
    fn frame_for(&self, reader: u64, gen: u64, timeout: Duration) -> Option<Frame> {
        let deadline = Instant::now() + timeout;
        let mut s = self.lock();
        loop {
            if s.gen != gen || !s.connected || s.reader != reader {
                return None;
            }
            if let Some(frame) = s.frames.pop_front() {
                return Some(frame);
            }
            let left = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
            s = self.changed.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// The browser's mic for the virtual microphone. It outlives the browser reconnecting (silence meanwhile); only
    /// dropping it ends it. Refused, with the browser's reason, while the connected browser has no mic.
    pub fn open_audio(self: &Arc<Self>) -> Result<BrowserAudio, String> {
        let mut s = self.lock();
        if s.connected && !s.mic_error.is_empty() {
            return Err(s.mic_error.clone());
        }
        let queue = Arc::new(AudioQueue::default());
        s.audio.push(queue.clone());
        s.settings_seq += 1; // the page starts sending audio
        Ok(BrowserAudio { queue, feed: self.clone() })
    }

    fn drop_audio(&self, queue: &Arc<AudioQueue>) {
        let mut s = self.lock();
        if let Some(i) = s.audio.iter().position(|q| Arc::ptr_eq(q, queue)) {
            s.audio.remove(i);
            s.settings_seq += 1;
        }
    }
}

/// A feed per browser, by the id its page keeps; thread-safe. can_join(id) decides whether a browser that isn't known
/// yet gets one (false: every camera is taken). Given a feed, every browser shares it.
pub struct BrowserHub {
    can_join: Box<dyn Fn(&str) -> bool + Send + Sync>,
    single: Option<Arc<BrowserFeed>>,
    /// In the order they joined.
    feeds: Mutex<Vec<(String, Arc<BrowserFeed>)>>,
    capture: Mutex<(u32, u32, u32)>,
}

impl BrowserHub {
    pub fn new(can_join: impl Fn(&str) -> bool + Send + Sync + 'static) -> BrowserHub {
        BrowserHub { can_join: Box::new(can_join), single: None, feeds: Mutex::default(), capture: Mutex::new((1280, 720, 30)) }
    }

    /// Every browser into this one feed.
    pub fn single(feed: Arc<BrowserFeed>) -> BrowserHub {
        BrowserHub { single: Some(feed), ..BrowserHub::new(|_| true) }
    }

    fn feeds_lock(&self) -> MutexGuard<'_, Vec<(String, Arc<BrowserFeed>)>> {
        self.feeds.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn join(&self, bid: &str) -> Option<Arc<BrowserFeed>> {
        self.join_with(bid, false).map(|(feed, _)| feed)
    }

    /// join() and the feed's connect() as one step: a refresh of the list in between would see a feed nobody is on and drop it.
    pub fn join_connect(&self, bid: &str) -> Option<(Arc<BrowserFeed>, u64)> {
        self.join_with(bid, true).and_then(|(feed, gen)| Some((feed, gen?)))
    }

    fn join_with(&self, bid: &str, connect: bool) -> Option<(Arc<BrowserFeed>, Option<u64>)> {
        if let Some(feed) = &self.single {
            return Some((feed.clone(), connect.then(|| feed.connect())));
        }
        // A camera a stream is on, or one taking over its own connection, has its place already, and a stopped one takes none
        if !self.feed(bid).is_some_and(|f| f.held() || f.connected() || f.stopped()) && !(self.can_join)(bid) {
            return None;
        }
        let mut feeds = self.feeds_lock();
        let feed = match feeds.iter().find(|(id, _)| id == bid) {
            Some((_, feed)) => feed.clone(),
            None => {
                let feed = Arc::new(self.new_feed());
                feeds.push((bid.into(), feed.clone()));
                feed
            }
        };
        // Still under the lock: drop_feed takes it too, and keeps a feed that's connected
        let gen = connect.then(|| feed.connect());
        Some((feed, gen))
    }

    pub fn feed(&self, bid: &str) -> Option<Arc<BrowserFeed>> {
        if let Some(feed) = &self.single {
            return Some(feed.clone());
        }
        self.feeds_lock().iter().find(|(id, _)| id == bid).map(|(_, f)| f.clone())
    }

    /// Every browser that connected since the server started (or was dropped), in the order they came.
    pub fn feeds(&self) -> Vec<(String, Arc<BrowserFeed>)> {
        if let Some(feed) = &self.single {
            return vec![(DEFAULT_ID.into(), feed.clone())];
        }
        self.feeds_lock().clone()
    }

    /// The feed for bid, made now if there is none: a saved camera has one before anything connects to it.
    pub fn ensure(&self, bid: &str) -> Arc<BrowserFeed> {
        if let Some(feed) = &self.single {
            return feed.clone();
        }
        let mut feeds = self.feeds_lock();
        match feeds.iter().find(|(id, _)| id == bid) {
            Some((_, feed)) => feed.clone(),
            None => {
                let feed = Arc::new(self.new_feed());
                feeds.push((bid.into(), feed.clone()));
                feed
            }
        }
    }

    /// Forget a camera that was removed, connected or not.
    pub fn remove(&self, bid: &str) {
        self.feeds_lock().retain(|(id, _)| id != bid);
    }

    fn new_feed(&self) -> BrowserFeed {
        let feed = BrowserFeed::new();
        let (w, h, fps) = *self.capture.lock().unwrap_or_else(|e| e.into_inner());
        feed.set_capture(w, h, fps);
        feed
    }

    /// Forget a browser that left, so it needs room to join again.
    pub fn drop_feed(&self, bid: &str) {
        self.feeds_lock().retain(|(id, feed)| id != bid || feed.connected());
    }

    pub fn set_capture(&self, width: u32, height: u32, fps: u32) {
        *self.capture.lock().unwrap_or_else(|e| e.into_inner()) = (width, height, fps);
        for (_, feed) in self.feeds() {
            feed.set_capture(width, height, fps);
        }
    }
}

/// The mic's samples between the connection and the reader.
#[derive(Default)]
struct AudioQueue {
    buf: Mutex<(Vec<u8>, bool)>,
    more: Condvar,
}

impl AudioQueue {
    fn push(&self, data: &[u8]) {
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.0.extend_from_slice(data);
        if b.0.len() > MAX_AUDIO_BYTES {
            let drop = b.0.len() - MAX_AUDIO_BYTES;
            b.0.drain(..drop - drop % 2);
        }
        self.more.notify_all();
    }

    fn close(&self) {
        let mut b = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        b.1 = true;
        self.more.notify_all();
    }
}

struct AudioStopper(Arc<AudioQueue>);

impl FeedStopper for AudioStopper {
    fn stop(&self) {
        self.0.close();
    }
}

/// The browser's mic as the audio worker reads it (BrowserAudioStream).
pub struct BrowserAudio {
    queue: Arc<AudioQueue>,
    feed: Arc<BrowserFeed>,
}

impl BrowserAudio {
    /// Up to n bytes as soon as there are any (read1); empty once it's closed.
    pub fn read_some(&self, n: usize) -> Vec<u8> {
        let mut b = self.queue.buf.lock().unwrap_or_else(|e| e.into_inner());
        while b.0.is_empty() && !b.1 {
            b = self.queue.more.wait_timeout(b, Duration::from_millis(500)).unwrap_or_else(|e| e.into_inner()).0;
        }
        if b.1 {
            return Vec::new();
        }
        let n = n.min(b.0.len());
        b.0.drain(..n).collect()
    }

    pub fn close(&self) {
        self.queue.close();
    }
}

impl AudioFeed for BrowserAudio {
    fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
        let data = self.read_some(4096);
        if data.is_empty() {
            return Err(FeedEnd::Stopped);
        }
        Ok(AudioPacket { data, time_ns: telescope_core::time::monotonic_ns(), at: None })
    }

    fn stopper(&self) -> Option<Box<dyn FeedStopper>> {
        Some(Box::new(AudioStopper(self.queue.clone())))
    }
}

impl Drop for BrowserAudio {
    fn drop(&mut self) {
        self.close();
        self.feed.drop_audio(&self.queue);
    }
}

/// The video as the stream reads it (BrowserReader): open waits for a browser and its answered offer, then frames
/// come off the feed in order until the browser goes or goes quiet. A frame comes out as soon as it's there; the time
/// the sender's timestamps give it goes to the reader (show_at_ns), which waits for it after decoding.
pub struct BrowserVideo {
    feed: Arc<BrowserFeed>,
    gen: u64,
    reader: u64,
    codec: Codec,
    stopped: Arc<AtomicBool>,
    pace: EvenTiming,
    told: bool,
    /// When the frame read last should be shown.
    show_at: Option<u64>,
}

impl BrowserVideo {
    /// None when no browser is there within OPEN_WAIT, or its offer isn't answered within the answer's own wait.
    pub fn open(feed: Arc<BrowserFeed>) -> Option<(Codec, BrowserVideo)> {
        let gen = feed.wait_connected(OPEN_WAIT)?;
        let codec = feed.wait_codec(gen, super::rtc::ANSWER_TIMEOUT)?;
        let reader = feed.begin(gen);
        Some((codec, BrowserVideo { feed, gen, reader, codec, stopped: Arc::default(), pace: EvenTiming::new(), told: false, show_at: None }))
    }
}

struct Stopper(Arc<AtomicBool>);

impl FeedStopper for Stopper {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl VideoFeed for BrowserVideo {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        let deadline = Instant::now() + FRAME_WAIT;
        loop {
            if self.stopped.load(Ordering::SeqCst) || !self.feed.reads(self.reader) {
                return Err(FeedEnd::Stopped);
            }
            // In short waits, so a stop is noticed soon
            if let Some(frame) = self.feed.frame_for(self.reader, self.gen, Duration::from_millis(200)) {
                // A browser may change codec mid-stream. This decoder can't take it, so the feed ends and opens again
                if frame.codec != self.codec {
                    self.feed.note_switch(self.gen, frame.codec);
                    return Err(FeedEnd::Closed);
                }
                self.show_at = Some(self.pace.due(frame.made_ns, frame.arrived_ns));
                if self.pace.hold_ns() > 0 && !std::mem::replace(&mut self.told, true) {
                    log::info!("Browser camera: frames come in bursts, holding them back a little to even them out");
                }
                return Ok(Packet { data: frame.data, time_ns: frame.arrived_ns });
            }
            if !self.feed.current(self.gen) || !self.feed.connected() || Instant::now() >= deadline {
                return Err(FeedEnd::Closed);
            }
        }
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stopper(self.stopped.clone()))
    }

    fn decoded(&mut self) {}

    fn is_keyframe(&self, data: &[u8]) -> bool {
        is_keyframe(self.codec, data)
    }

    fn request_keyframe(&mut self) -> bool {
        self.feed.ask_keyframe();
        true
    }

    fn show_at_ns(&mut self) -> Option<u64> {
        self.show_at.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_a_silent_mic_wakes_its_reader_and_unregisters_it() {
        let feed = Arc::new(BrowserFeed::new());
        let mut mic = feed.open_audio().unwrap();
        assert_eq!(feed.page_config().1["audio"], true);
        let stopper = mic.stopper().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let read = mic.read();
            drop(mic);
            let _ = tx.send(matches!(read, Err(FeedEnd::Stopped)));
        });
        std::thread::sleep(Duration::from_millis(50));
        stopper.stop();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)), Ok(true));
        assert_eq!(feed.page_config().1["audio"], false);
    }

    const MS: u64 = 1_000_000;

    fn h264(key: bool, n: u8) -> Vec<u8> {
        vec![0, 0, 0, 1, if key { 0x65 } else { 0x41 }, n]
    }

    #[test]
    fn frames_that_waited_too_long_are_dropped_up_to_a_keyframe_which_is_asked_for() {
        let feed = BrowserFeed::new();
        let gen = feed.connect();
        feed.put_video_at(gen, Codec::H264, h264(true, 0), 0, 0, 0);
        feed.put_video_at(gen, Codec::H264, h264(false, 1), 0, 0, 500 * MS);
        // Half a second behind is still within the budget
        assert!(!feed.take_keyframe_wish());
        feed.put_video_at(gen, Codec::H264, h264(false, 2), 0, 0, 700 * MS);
        assert!(feed.take_keyframe_wish());
        assert!(feed.next_frame(gen, Duration::from_millis(10)).is_none());
        feed.put_video_at(gen, Codec::H264, h264(false, 3), 0, 0, 710 * MS);
        feed.put_video_at(gen, Codec::H264, h264(true, 4), 0, 0, 720 * MS);
        assert_eq!(feed.next_frame(gen, Duration::from_millis(10)).unwrap().data, h264(true, 4));
    }

    #[test]
    fn a_frame_comes_out_at_once_and_the_time_to_show_it_goes_to_the_reader() {
        let feed = Arc::new(BrowserFeed::new());
        let gen = feed.connect();
        feed.note_rtc(gen, "H264", "");
        let (_, mut video) = BrowserVideo::open(feed.clone()).unwrap();
        let later = telescope_core::time::monotonic_ns() + 5_000_000_000;
        feed.put_video_at(gen, Codec::H264, h264(true, 0), 0, 0, later);
        let began = Instant::now();
        assert!(video.read().is_ok());
        assert!(began.elapsed() < Duration::from_secs(1), "{:?}", began.elapsed());
        assert_eq!(video.show_at_ns(), Some(later));
        assert_eq!(video.show_at_ns(), None);
    }

    #[test]
    fn the_reader_can_tell_keyframes_and_ask_for_one() {
        let feed = Arc::new(BrowserFeed::new());
        let gen = feed.connect();
        feed.note_rtc(gen, "VP8", "");
        let (codec, mut video) = BrowserVideo::open(feed.clone()).unwrap();
        assert_eq!(codec, Codec::Vp8);
        assert!(video.is_keyframe(&[0x10, 0, 0]) && !video.is_keyframe(&[0x11, 0, 0]));
        assert!(!feed.take_keyframe_wish());
        assert!(video.request_keyframe());
        assert!(feed.take_keyframe_wish());
        // The browser changes codec mid-stream: the feed ends, and the next one is for the new codec
        feed.put_video(gen, Codec::H264, h264(true, 0), 0, 0);
        assert_eq!(video.read().unwrap_err(), FeedEnd::Closed);
        assert_eq!(BrowserVideo::open(feed.clone()).unwrap().0, Codec::H264);
        assert!(feed.take_keyframe_wish());
    }

    /// A stream on the feed of a browser that has sent a keyframe and the frame after it, both of them read.
    fn read_on(feed: &Arc<BrowserFeed>) -> (u64, BrowserVideo) {
        let gen = feed.connect();
        feed.note_rtc(gen, "H264", "");
        let (_, mut video) = BrowserVideo::open(feed.clone()).unwrap();
        for n in 0..2 {
            feed.put_video(gen, Codec::H264, h264(n == 0, n), 0, 0);
            assert_eq!(video.read().unwrap().data, h264(n == 0, n));
        }
        (gen, video)
    }

    #[test]
    fn a_stream_started_again_right_after_a_stop_begins_with_a_keyframe_it_asks_for() {
        let feed = Arc::new(BrowserFeed::new());
        let (gen, before) = read_on(&feed);
        before.stopper().stop();
        feed.put_video(gen, Codec::H264, h264(false, 2), 0, 0);
        let (_, mut video) = BrowserVideo::open(feed.clone()).unwrap();
        feed.put_video(gen, Codec::H264, h264(false, 3), 0, 0);
        assert!(feed.take_keyframe_wish());
        feed.put_video(gen, Codec::H264, h264(true, 4), 0, 0);
        assert_eq!(video.read().unwrap().data, h264(true, 4));
        // With a keyframe that's here already nothing has to be asked for
        for n in 5..8 {
            feed.put_video(gen, Codec::H264, h264(n == 6, n), 0, 0);
        }
        let (_, mut video) = BrowserVideo::open(feed.clone()).unwrap();
        assert_eq!(video.read().unwrap().data, h264(true, 6));
        assert!(!feed.take_keyframe_wish());
    }

    #[test]
    fn a_stream_that_was_stopped_takes_no_frame_from_the_next_one() {
        let feed = Arc::new(BrowserFeed::new());
        let (gen, mut before) = read_on(&feed);
        // It's in the wait for its next frame when it's stopped
        let last = std::thread::spawn(move || before.read());
        std::thread::sleep(Duration::from_millis(50));
        let (_, mut video) = BrowserVideo::open(feed.clone()).unwrap();
        feed.put_video(gen, Codec::H264, h264(true, 2), 0, 0);
        assert_eq!(last.join().unwrap().unwrap_err(), FeedEnd::Stopped);
        assert_eq!(video.read().unwrap().data, h264(true, 2));
    }

    #[test]
    fn nothing_from_a_connection_that_was_cut_off_gets_in() {
        let feed = BrowserFeed::new();
        let gen = feed.connect();
        feed.disconnect(gen);
        assert!(!feed.current(gen));
        feed.put_video_at(gen, Codec::H264, h264(true, 0), 0, 0, 0);
        assert!(feed.lock().frames.is_empty());
    }

    #[test]
    fn a_feed_that_was_just_joined_is_never_dropped_before_it_connects() {
        let hub = Arc::new(BrowserHub::new(|_| true));
        let stop = Arc::new(AtomicBool::new(false));
        // The desktop refreshing its camera list: it drops feeds nobody is on
        let refresher = {
            let (hub, stop) = (hub.clone(), stop.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    hub.drop_feed("browser-aaaaaaaa");
                }
            })
        };
        for _ in 0..20_000 {
            let (feed, gen) = hub.join_connect("browser-aaaaaaaa").unwrap();
            let listed = hub.feed("browser-aaaaaaaa");
            assert!(listed.is_some_and(|f| Arc::ptr_eq(&f, &feed)), "the connected browser's feed is the one the desktop lists");
            feed.disconnect(gen);
        }
        stop.store(true, Ordering::SeqCst);
        refresher.join().unwrap();
    }
}
