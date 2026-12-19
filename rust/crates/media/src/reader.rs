//! Reading frames off a feed (H264Reader.read): the newest frame decoded from the next data that has any, with the
//! bytes and frames behind it for the stream's throughput and "keeping up" readouts.
//!
//! The feed is read on a thread of its own (the feed-reader thread), so a decoder that stalls for a moment (a card waiting behind a game's graphics work) doesn't
//! stop the reading. The phone would see its connection stop taking data, take that for a bad link and cut the bitrate to the minimum.
//! What was read waits in a queue shared with the stream's thread, which decodes it in order; neither thread waits on the other except to hand over.
//!
//! Two limits keep that queue from turning a slow decoder into seconds of delay. Both only ever drop whole packets up to a keyframe, so what the
//! decoder is given next always decodes cleanly:
//! - age: once the oldest packet has waited STALE_AFTER, everything before the newest keyframe in the queue is dropped (by whichever thread notices
//!   first). With no keyframe in the queue the feed is asked for one (about once a second, then less often while it stays unanswered) and the queue
//!   carries on as it was until it comes. Nothing is dropped before the first picture is out (the stream's setup may be what's waiting), nor from a
//!   feed whose packets are slices of a byte stream (packetized).
//! - size: a queue holding MAX_QUEUED_BYTES makes the feed-reader thread stop reading until it drains, as the connection pushing back, unless the
//!   feed took a keyframe request, which gets room to wait for the keyframe.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::frame::Frame;
use telescope_core::media::{Arrived, Decoder, FeedEnd, FeedStopper, FrameReader, Packet, ReadFrame, VideoFeed};
use telescope_core::stats::DropReason;

/// Data with no finished frame after this much isn't a stream the phone sent; stop instead of buffering on.
pub const MAX_BYTES_WITHOUT_FRAME: u64 = 32 * 1024 * 1024;

/// How long a packet may wait for the decoder before the backlog is dropped up to a keyframe. It rides out a stall of half a second, and the phone's
/// own budgets (a second over TCP, 300 ms over UDP) only act when its link is slow, so the two don't compete.
const STALE_AFTER: Duration = Duration::from_millis(600);

/// How much read data waits for the decoder before the reading stops too and the connection pushes back: about 2 s of a fast stream, enough to ride out a stall without a slow decoder piling up seconds of delay.
const MAX_QUEUED_BYTES: u64 = 4 * 1024 * 1024;

/// The same once the feed has been asked for a keyframe, which is on its way and has to be read to be of any use.
const MAX_QUEUED_BYTES_ASKED: u64 = 16 * 1024 * 1024;

/// How often a feed is asked for a keyframe while the queue is stale and holds none, and how far that backs off while the asks go unanswered (a
/// phone on intra refresh has no IDR to give).
const KEY_ASK_EVERY: Duration = Duration::from_secs(1);
const KEY_ASK_BACKOFF: Duration = Duration::from_secs(5);

/// The longest a decoded picture waits to be shown, whatever the feed says.
const MAX_HOLD: Duration = Duration::from_millis(250);

struct Queued {
    packet: Packet,
    /// When the feed-reader thread had it.
    at: Instant,
    key: bool,
    /// When the feed would like it shown (monotonic nanoseconds).
    show_at_ns: Option<u64>,
}

#[derive(Default)]
struct Queue {
    packets: VecDeque<Queued>,
    bytes: u64,
    /// How the feed ended, once the packets before it are gone.
    end: Option<FeedEnd>,
    /// Packets and bytes dropped for age that the stream's thread hasn't counted yet.
    dropped: u32,
    dropped_bytes: u64,
    /// The queue is stale and has no keyframe to go to: the feed-reader thread asks for one.
    want_key: bool,
    /// A picture has come out of the decoder, so what's queued is no longer what its setup waits for (a TCP phone sends its SPS and PPS once).
    shown: bool,
}

impl Queue {
    fn push(&mut self, q: Queued) {
        self.bytes += q.packet.data.len() as u64;
        self.packets.push_back(q);
    }

    /// Drops what has waited too long, up to the newest keyframe behind it (a keyframe in front has nothing to drop up to).
    fn trim(&mut self, now: Instant, stale_after: Duration) {
        let Some(oldest) = self.packets.front() else { return };
        if !self.shown || now.saturating_duration_since(oldest.at) < stale_after {
            return;
        }
        let Some(key) = self.packets.iter().rposition(|q| q.key).filter(|&i| i > 0) else {
            self.want_key = true;
            return;
        };
        let bytes: usize = self.packets.drain(..key).map(|q| q.packet.data.len()).sum();
        self.bytes -= bytes as u64;
        self.dropped += key as u32;
        self.dropped_bytes += bytes as u64;
        // A packet counts as a frame, which a chunk of TCP's byte stream only roughly is
        telescope_core::stats::note_drop(DropReason::Paced, key as u64);
    }
}

/// What the two threads hand over through.
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    /// Notified when the queue has been read from, for the feed-reader thread waiting for room.
    room: Condvar,
    stale_after: Duration,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Ends the queue when the feed-reader thread does, however it does (or never starts).
struct Ender(Arc<Shared>);

impl Drop for Ender {
    fn drop(&mut self) {
        self.0.lock().end.get_or_insert(FeedEnd::Closed);
        self.0.ready.notify_all();
    }
}

pub struct Reader {
    shared: Arc<Shared>,
    /// Pictures decoded that the feed hasn't been told of yet (it's read on the other thread).
    decoded: Arc<AtomicU32>,
    /// The feed's own flag for a picture decoded, which reaches it while it's blocked reading.
    decoded_flag: Option<Arc<AtomicBool>>,
    /// The feed's count of frames it skipped, which still arrived.
    skipped: Option<Arc<AtomicU32>>,
    stop: Arc<dyn FeedStopper>,
    /// Set when the Reader is dropped, which the feed-reader thread can't see while the queue is full and it isn't sending.
    gone: Arc<AtomicBool>,
    halt: Arc<Halt>,
    decoder: Box<dyn Decoder>,
    max_bytes: u64,
    pending_bytes: u64,
    pending_frames: u32,
    /// A picture has been returned (Queue::shown).
    shown: bool,
}

/// Ends the feed's blocked read and the wait for a picture's time, for however many copies of it are asked for.
struct Stop(Arc<dyn FeedStopper>, Arc<Halt>);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.1.set();
        self.0.stop();
    }
}

/// Set by a stop, which ends a hold in progress.
#[derive(Default)]
struct Halt {
    stopped: Mutex<bool>,
    changed: Condvar,
}

impl Halt {
    fn set(&self) {
        *self.stopped.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.changed.notify_all();
    }

    /// Waits this long, or until a stop: true when stopped.
    fn wait(&self, time: Duration) -> bool {
        let stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        *self.changed.wait_timeout_while(stopped, time, |stopped| !*stopped).unwrap_or_else(|e| e.into_inner()).0
    }
}

impl Reader {
    pub fn new(feed: Box<dyn VideoFeed>, decoder: Box<dyn Decoder>) -> Reader {
        Reader::with_budget(feed, decoder, STALE_AFTER)
    }

    fn with_budget(mut feed: Box<dyn VideoFeed>, decoder: Box<dyn Decoder>, stale_after: Duration) -> Reader {
        let stop: Arc<dyn FeedStopper> = Arc::from(feed.stopper());
        let decoded_flag = feed.decoded_flag();
        let skipped = feed.skipped_frames();
        let shared = Arc::new(Shared { queue: Mutex::default(), ready: Condvar::new(), room: Condvar::new(), stale_after });
        let decoded = Arc::new(AtomicU32::new(0));
        let (sh, d) = (shared.clone(), decoded.clone());
        let gone = Arc::new(AtomicBool::new(false));
        let g = gone.clone();
        // What the feed drops on its own thread (UDP giving up on a frame) counts for the stream that opened it
        let counting = telescope_core::stats::current();
        // Made here, so a thread that can't start still ends the queue when its closure is dropped
        let ends = Ender(shared.clone());
        let spawned = std::thread::Builder::new().name("feed-reader".into()).spawn(move || {
            let _ends = ends;
            let _counting = counting.as_ref().map(telescope_core::stats::bind);
            let _priority = telescope_core::system::prioritise_thread("frame receive");
            let (mut last_ask, mut can_ask, mut ask_every) = (None::<Instant>, false, KEY_ASK_EVERY);
            loop {
                for _ in 0..d.swap(0, Ordering::Relaxed) {
                    feed.decoded();
                }
                if g.load(Ordering::Relaxed) {
                    return;
                }
                let limit = if can_ask { MAX_QUEUED_BYTES_ASKED } else { MAX_QUEUED_BYTES };
                let (full, ask) = {
                    let mut q = sh.lock();
                    q.trim(Instant::now(), sh.stale_after);
                    (q.bytes > limit, std::mem::take(&mut q.want_key))
                };
                if ask && last_ask.is_none_or(|t| t.elapsed() >= ask_every) {
                    last_ask = Some(Instant::now());
                    can_ask = feed.request_keyframe();
                    // An ask that goes unanswered is made less often
                    ask_every = (ask_every * 2).min(KEY_ASK_BACKOFF);
                }
                if full {
                    // Woken by the decoder side reading; the timeout is for the checks above (a keyframe ask, the Reader dropped)
                    let _ = sh.room.wait_timeout_while(sh.lock(), Duration::from_millis(50), |q| q.bytes > limit);
                    continue;
                }
                let read = feed.read();
                match read {
                    Ok(packet) => {
                        // Slices of a byte stream have no keyframes to land on: cut anywhere, they cut a picture in half
                        let key = feed.packetized() && feed.is_keyframe(&packet.data);
                        let show_at_ns = feed.show_at_ns();
                        if key {
                            // The one it asked for (or the phone's own) is here: no more room to wait for it, and asks start over
                            (can_ask, ask_every) = (false, KEY_ASK_EVERY);
                        }
                        let mut q = sh.lock();
                        q.push(Queued { packet, at: Instant::now(), key, show_at_ns });
                        q.trim(Instant::now(), sh.stale_after);
                        drop(q);
                        sh.ready.notify_one();
                    }
                    Err(end) => {
                        sh.lock().end = Some(end);
                        sh.ready.notify_all();
                        return;
                    }
                }
            }
        });
        if let Err(e) = spawned {
            log::error!("Couldn't start the thread that reads the stream: {e}");
        }
        Reader { shared, decoded, decoded_flag, skipped, stop, gone, halt: Arc::default(), decoder, max_bytes: MAX_BYTES_WITHOUT_FRAME, pending_bytes: 0, pending_frames: 0, shown: false }
    }

    /// The next packet read, waiting for one; the end of the feed once the thread has gone.
    fn next(&mut self) -> Result<Queued, FeedEnd> {
        let mut q = self.shared.lock();
        loop {
            q.trim(Instant::now(), self.shared.stale_after);
            self.pending_frames += std::mem::take(&mut q.dropped);
            self.pending_bytes += std::mem::take(&mut q.dropped_bytes);
            if let Some(next) = q.packets.pop_front() {
                q.bytes -= next.packet.data.len() as u64;
                self.shared.room.notify_one();
                return Ok(next);
            }
            if let Some(end) = &q.end {
                return Err(end.clone());
            }
            q = self.shared.ready.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::Relaxed);
        self.shared.room.notify_all();
    }
}

impl Reader {
    /// Reads and decodes until a packet makes a picture. unseen: nobody looks at the stream, so the decoder hands no picture out and
    /// none is waited for; the picture made is still counted and still tells the feed one was decoded.
    fn read_with(&mut self, unseen: bool) -> Result<(Option<Frame>, u64, u32), FeedEnd> {
        loop {
            let Queued { packet, show_at_ns, .. } = self.next()?;
            self.pending_bytes += packet.data.len() as u64;
            if self.pending_bytes > self.max_bytes {
                return Err(FeedEnd::Error("data that never makes a frame".into()));
            }
            let decoded = if unseen { self.decoder.decode_unseen(&packet) } else { self.decoder.decode(&packet) };
            self.pending_frames += decoded.count;
            let finished = decoded.count.max(decoded.newest.is_some() as u32);
            telescope_core::stats::note_decoded(finished as u64);
            // A burst shows only its newest frame, to stay live
            if decoded.newest.is_some() && finished > 1 {
                telescope_core::stats::note_drop(DropReason::Paced, finished as u64 - 1);
            }
            if let Some(skipped) = &self.skipped {
                let skipped = skipped.swap(0, Ordering::Relaxed);
                self.pending_frames += skipped;
                telescope_core::stats::note_drop(DropReason::WaitingForKeyframe, skipped as u64);
            }
            if decoded.newest.is_some() || (unseen && finished > 0) {
                if !self.shown {
                    self.shown = true;
                    self.shared.lock().shown = true;
                }
                match &self.decoded_flag {
                    Some(flag) => flag.store(true, Ordering::SeqCst),
                    None => {
                        self.decoded.fetch_add(1, Ordering::Relaxed);
                    }
                }
                // Decoded already, so the wait for the time the feed wants it shown (a browser's bursts evened out) hides behind the decoding
                if let (Some(at), false) = (show_at_ns, unseen) {
                    let left = at.saturating_sub(telescope_core::time::monotonic_ns());
                    if self.halt.wait(Duration::from_nanos(left).min(MAX_HOLD)) {
                        return Err(FeedEnd::Stopped);
                    }
                }
                let bytes = std::mem::take(&mut self.pending_bytes);
                // Frames that arrived for it, the ones skipped to keep up included
                let count = std::mem::take(&mut self.pending_frames);
                return Ok((decoded.newest, bytes, count));
            }
        }
    }
}

impl FrameReader for Reader {
    fn read(&mut self) -> Result<ReadFrame, FeedEnd> {
        loop {
            if let (Some(frame), bytes, count) = self.read_with(false)? {
                return Ok(ReadFrame { frame, bytes, count });
            }
        }
    }

    fn read_unseen(&mut self) -> Result<Arrived, FeedEnd> {
        self.read_with(true).map(|(_, bytes, count)| Arrived { bytes, count })
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stop(self.stop.clone(), self.halt.clone()))
    }

    fn hardware(&self) -> bool {
        self.decoder.hardware()
    }
}

#[cfg(all(test, ffmpeg))]
mod tests {
    use super::*;
    use crate::h264::H264;
    use crate::testenc;
    use telescope_core::media::Packet;

    struct Chunks(Vec<Vec<u8>>);

    struct NoStop;

    impl FeedStopper for NoStop {
        fn stop(&self) {}
    }

    impl VideoFeed for Chunks {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            if self.0.is_empty() {
                return Err(FeedEnd::Closed);
            }
            Ok(Packet { data: self.0.remove(0), time_ns: 0 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(NoStop)
        }
    }

    /// A peer that keeps sending bytes that never make a frame.
    struct Endless;

    impl VideoFeed for Endless {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            Ok(Packet { data: vec![0; 64 * 1024], time_ns: 0 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(NoStop)
        }
    }

    #[test]
    fn reads_frames_and_unseen_frames_then_reports_end() {
        let Some(packets) = testenc::h264(&[30, 90, 150, 210], 64, 48, 5) else { return };
        let total: usize = packets.iter().map(Vec::len).sum();
        let mut r = Reader::new(Box::new(Chunks(packets)), Box::new(H264::new(false, None).unwrap()));
        let (mut frames, mut bytes) = (0, 0);
        loop {
            match r.read() {
                Ok(f) => {
                    assert_eq!((f.frame.width, f.frame.height), (64, 48));
                    frames += 1;
                    bytes += f.bytes;
                }
                Err(end) => {
                    assert_eq!(end, FeedEnd::Closed);
                    break;
                }
            }
        }
        assert!(frames > 0 && bytes > 0 && bytes as usize <= total);

        // Unseen reads count frames while advancing the decoder to the next visible picture
        let Some(packets) = testenc::h264(&[30, 90, 150, 210], 64, 48, 100) else { return };
        let mut r = Reader::new(Box::new(Chunks(packets)), Box::new(H264::new(false, None).unwrap()));
        assert_eq!(r.read().unwrap().count, 1);
        for _ in 0..2 {
            let arrived = r.read_unseen().unwrap();
            assert!(arrived.count == 1 && arrived.bytes > 0, "{arrived:?}");
        }
        let f = r.read().unwrap();
        let y = &f.frame.data[..64 * 48];
        let mean = y.iter().map(|&v| v as f64).sum::<f64>() / y.len() as f64;
        assert!((mean - (16.0 + 210.0 * 219.0 / 255.0)).abs() <= 8.0, "{mean}");
    }

    #[test]
    fn a_burst_shows_its_newest_frame_but_counts_every_frame_that_arrived() {
        // Frames that come in together are all decoded; only the newest is shown, to stay live, but each counts as
        // arrived, or the stream would look like it's falling behind
        let Some(packets) = testenc::h264(&[30, 60, 90, 120, 150, 180], 64, 48, 5) else { return };
        let mut r = Reader::new(Box::new(Chunks(vec![packets[..3].concat(), packets[3..].concat()])), Box::new(H264::new(false, None).unwrap()));
        let (mut shown, mut arrived) = (0, 0);
        while let Ok(f) = r.read() {
            shown += 1;
            arrived += f.count;
        }
        assert!(arrived == 6 && shown < arrived);
    }

    #[test]
    fn data_that_never_makes_a_frame_ends_the_stream() {
        let mut r = Reader::new(Box::new(Endless), Box::new(H264::new(false, None).unwrap()));
        r.max_bytes = 1024 * 1024;
        assert!(matches!(r.read(), Err(FeedEnd::Error(_))));
    }
}

#[cfg(test)]
mod stall_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use telescope_core::media::Decoded;

    struct NoStop;

    impl FeedStopper for NoStop {
        fn stop(&self) {}
    }

    /// Hands out small packets, counting the reads, until it has given `limit`.
    struct Counting {
        reads: Arc<AtomicUsize>,
        limit: usize,
    }

    impl VideoFeed for Counting {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            if self.reads.fetch_add(1, Ordering::SeqCst) >= self.limit {
                return Err(FeedEnd::Closed);
            }
            Ok(Packet { data: vec![1; 100], time_ns: 0 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(NoStop)
        }
    }

    /// A decoder stalled on the graphics card for its first packet, noting how much of the feed was read when it came out of it.
    struct Stalled {
        reads: Arc<AtomicUsize>,
        read_by_then: Arc<AtomicUsize>,
        stalled: bool,
    }

    impl Decoder for Stalled {
        fn decode(&mut self, _packet: &Packet) -> Decoded {
            if !self.stalled {
                self.stalled = true;
                std::thread::sleep(Duration::from_millis(300));
                self.read_by_then.store(self.reads.load(Ordering::SeqCst), Ordering::SeqCst);
            }
            Decoded { newest: None, count: 0 }
        }
        fn hardware(&self) -> bool {
            true
        }
    }

    #[test]
    fn the_feed_keeps_being_read_while_the_decoder_stalls() {
        let reads = Arc::new(AtomicUsize::new(0));
        let read_by_then = Arc::new(AtomicUsize::new(0));
        let decoder = Stalled { reads: reads.clone(), read_by_then: read_by_then.clone(), stalled: false };
        let mut r = Reader::new(Box::new(Counting { reads, limit: 20 }), Box::new(decoder));
        assert!(matches!(r.read(), Err(FeedEnd::Closed)));
        // Without the thread, only the one packet would have been read by the time the decoder was out of its stall
        assert!(read_by_then.load(Ordering::SeqCst) > 20, "{}", read_by_then.load(Ordering::SeqCst));
    }

    /// A feed with more data than the queue holds that notes when it is dropped, which is when the connection closes.
    struct Flood(Arc<AtomicBool>);

    impl Drop for Flood {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl VideoFeed for Flood {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            Ok(Packet { data: vec![0; 1024 * 1024], time_ns: 0 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(NoStop)
        }
    }

    #[test]
    fn dropping_the_reader_with_a_full_queue_lets_go_of_the_feed() {
        let closed = Arc::new(AtomicBool::new(false));
        let r = Reader::new(Box::new(Flood(closed.clone())), Box::new(Stalled { reads: Arc::default(), read_by_then: Arc::default(), stalled: true }));
        // Long enough for the queue to fill and the thread to start waiting on it
        std::thread::sleep(Duration::from_millis(200));
        drop(r);
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while !closed.load(Ordering::SeqCst) && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(closed.load(Ordering::SeqCst), "the feed-reader thread kept the feed open");
    }
}

#[cfg(test)]
mod age_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;
    use telescope_core::frame::{Frame, PixelFormat};
    use telescope_core::media::Decoded;

    struct NoStop;

    impl FeedStopper for NoStop {
        fn stop(&self) {}
    }

    /// A packet whose sixth byte says which it is; an IDR slice when it's a keyframe.
    fn packet(id: u8, key: bool) -> Packet {
        Packet { data: vec![0, 0, 0, 1, if key { 0x65 } else { 0x41 }, id, 0, 0], time_ns: 0 }
    }

    /// Hands out its packets at once, then (while `then` has any) one every `gap`; a keyframe asked for comes next, with the end after it.
    struct Scripted {
        now: Vec<Packet>,
        then: Vec<Packet>,
        gap: Duration,
        asked: Arc<AtomicUsize>,
        key_wanted: bool,
        ended: bool,
        show_first_at: Option<u64>,
        show: Option<u64>,
    }

    impl Scripted {
        fn new(now: Vec<Packet>, then: Vec<Packet>, gap: Duration) -> (Scripted, Arc<AtomicUsize>) {
            let asked = Arc::new(AtomicUsize::new(0));
            (Scripted { now, then, gap, asked: asked.clone(), key_wanted: false, ended: false, show_first_at: None, show: None }, asked)
        }
    }

    impl VideoFeed for Scripted {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            if self.ended {
                return Err(FeedEnd::Closed);
            }
            if !self.now.is_empty() {
                self.show = self.show_first_at.take();
                return Ok(self.now.remove(0));
            }
            if std::mem::take(&mut self.key_wanted) {
                self.ended = true;
                return Ok(packet(99, true));
            }
            if self.then.is_empty() {
                return Err(FeedEnd::Closed);
            }
            std::thread::sleep(self.gap);
            Ok(self.then.remove(0))
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(NoStop)
        }
        fn request_keyframe(&mut self) -> bool {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.key_wanted = true;
            true
        }
        fn show_at_ns(&mut self) -> Option<u64> {
            self.show.take()
        }
    }

    #[test]
    fn a_stop_ends_the_wait_for_a_pictures_time() {
        let (mut feed, _) = Scripted::new(vec![packet(0, true)], vec![], Duration::ZERO);
        feed.show_first_at = Some(u64::MAX);
        let (decoder, _) = logging(Duration::ZERO);
        let mut reader = Reader::new(Box::new(feed), Box::new(decoder));
        let stop = reader.stopper();
        let stopping = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            stop.stop();
        });
        assert_eq!(reader.read().err(), Some(FeedEnd::Stopped));
        stopping.join().unwrap();
    }

    /// Notes which packets it was given and when, and sits on the `stall_at`th for `stall`. Packets numbered below `silent_until` give no picture.
    struct Logging {
        got: Arc<Mutex<Vec<(u8, Instant)>>>,
        stall: Duration,
        stall_at: usize,
        silent_until: u8,
    }

    impl Decoder for Logging {
        fn decode(&mut self, packet: &Packet) -> Decoded {
            let stalls = {
                let mut got = self.got.lock().unwrap();
                got.push((packet.data[5], Instant::now()));
                got.len() == self.stall_at
            };
            if stalls {
                std::thread::sleep(self.stall);
            }
            if packet.data[5] < self.silent_until {
                return Decoded { newest: None, count: 0 };
            }
            Decoded { newest: Some(Frame::new(2, 2, PixelFormat::I420, vec![0; 6])), count: 1 }
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    /// Stalls on its second packet, after the first has given a picture (what's queued is only dropped once the stream is showing).
    fn logging(stall: Duration) -> (Logging, Arc<Mutex<Vec<(u8, Instant)>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        (Logging { got: got.clone(), stall, stall_at: 2, silent_until: 0 }, got)
    }

    fn ids(got: &Mutex<Vec<(u8, Instant)>>) -> Vec<u8> {
        got.lock().unwrap().iter().map(|g| g.0).collect()
    }

    #[test]
    fn stale_backlog_dropping_and_keyframe_request() {
        // Stale backlog drops up to newest keyframe while counting bytes and frames
        let packets: Vec<Packet> = (0..7).map(|i| packet(i, i == 0 || i == 4)).collect();
        let total: u64 = packets.iter().map(|p| p.data.len() as u64).sum();
        let (feed, _) = Scripted::new(packets, vec![], Duration::ZERO);
        assert!(feed.is_keyframe(&[0, 0, 0, 1, 0x67, 1, 2]) && feed.is_keyframe(&[9, 0, 0, 1, 0x65, 1]));
        assert!(!feed.is_keyframe(&[0, 0, 0, 1, 0x41, 1, 2]));
        let (decoder, got) = logging(Duration::from_millis(400));
        let mut r = Reader::with_budget(Box::new(feed), Box::new(decoder), Duration::from_millis(150));
        let (mut bytes, mut count) = (0, 0);
        while let Ok(f) = r.read() {
            bytes += f.bytes;
            count += f.count;
        }
        assert_eq!(ids(&got), [0, 1, 4, 5, 6], "drops stale delta frames up to keyframe");
        assert_eq!((bytes, count), (total, 7));

        // Without a keyframe in the queue, keeps it and requests a keyframe from feed
        let first: Vec<Packet> = (0..3).map(|i| packet(i, i == 0)).collect();
        let later: Vec<Packet> = (3..30).map(|i| packet(i, false)).collect();
        let (feed, asked) = Scripted::new(first, later, Duration::from_millis(100));
        let (decoder, got) = logging(Duration::from_millis(500));
        let mut r = Reader::with_budget(Box::new(feed), Box::new(decoder), Duration::from_millis(150));
        while r.read().is_ok() {}
        assert_eq!(asked.load(Ordering::SeqCst), 1, "requested keyframe");
        assert_eq!(ids(&got), [0, 1, 99]);
    }

    #[test]
    fn backlog_preserved_before_first_picture_on_byte_streams_or_front_keyframe() {
        // Nothing dropped before first picture is out
        let packets: Vec<Packet> = (0..7).map(|i| packet(i, i == 0 || i == 4)).collect();
        let (feed, _) = Scripted::new(packets, vec![], Duration::ZERO);
        let (mut decoder, got) = logging(Duration::from_millis(400));
        (decoder.stall_at, decoder.silent_until) = (1, 4);
        let mut r = Reader::with_budget(Box::new(feed), Box::new(decoder), Duration::from_millis(150));
        while r.read().is_ok() {}
        assert_eq!(ids(&got), [0, 1, 2, 3, 4, 5, 6], "before first picture");

        // Unpacketized byte stream slices are never cut up
        struct Slices(Scripted);
        impl VideoFeed for Slices {
            fn read(&mut self) -> Result<Packet, FeedEnd> {
                self.0.read()
            }
            fn stopper(&self) -> Box<dyn FeedStopper> {
                Box::new(NoStop)
            }
            fn packetized(&self) -> bool {
                false
            }
        }
        let packets: Vec<Packet> = (0..7).map(|i| packet(i, i == 0 || i == 4)).collect();
        let (feed, _) = Scripted::new(packets, vec![], Duration::ZERO);
        let (decoder, got) = logging(Duration::from_millis(400));
        let mut r = Reader::with_budget(Box::new(Slices(feed)), Box::new(decoder), Duration::from_millis(150));
        while r.read().is_ok() {}
        assert_eq!(ids(&got), [0, 1, 2, 3, 4, 5, 6], "unpacketized byte stream");

        // Keyframe already at the front has nothing to drop up to
        let packets: Vec<Packet> = (0..5).map(|i| packet(i, i == 2)).collect();
        let (feed, _) = Scripted::new(packets, vec![], Duration::ZERO);
        let (decoder, got) = logging(Duration::from_millis(400));
        let mut r = Reader::with_budget(Box::new(feed), Box::new(decoder), Duration::from_millis(150));
        while r.read().is_ok() {}
        assert_eq!(ids(&got), [0, 1, 2, 3, 4], "keyframe in front");
    }

    #[test]
    fn a_picture_is_decoded_at_once_and_shown_when_the_feed_wants_it() {
        let (mut feed, _) = Scripted::new(vec![packet(0, true)], vec![], Duration::ZERO);
        let began = Instant::now();
        feed.show_first_at = Some(telescope_core::time::monotonic_ns() + 240_000_000);
        let (decoder, got) = logging(Duration::ZERO);
        let mut r = Reader::new(Box::new(feed), Box::new(decoder));
        assert!(r.read().is_ok());
        let shown = began.elapsed();
        let decoded_at = got.lock().unwrap()[0].1.duration_since(began);
        assert!(shown >= Duration::from_millis(230), "{shown:?}");
        assert!(decoded_at + Duration::from_millis(100) <= shown, "{decoded_at:?} then {shown:?}");
    }
}

