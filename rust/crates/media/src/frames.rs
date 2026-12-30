//! Frames from other streams (HostFrames): the newest picture of every running stream, for plugins that combine them.
//! The window says which streams run and plugins ask from any thread, often from inside another stream's frame steps.
//! A stream swaps in its newest frame whole and never changes it after, so handing one out shares it: no copy.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};
use telescope_core::clock::{ClockSync, PhoneClock};
use telescope_core::frame::{Frame, StreamFrame};
use telescope_core::host::FrameStore;
use telescope_core::media::{FrameSlot, OnTheWay, PipelineFrame, Sending, StreamFrames};
use telescope_core::time::monotonic_ns;

/// Every frame a stream sends out gets the next number, across all streams, so a number never comes round again.
static FRAME_NUMBERS: AtomicU64 = AtomicU64::new(1);

/// One stream's newest frames (StreamWorker's _published and _latest).
#[derive(Default)]
pub struct Slot {
    state: Mutex<SlotState>,
    changed: Condvar,
    /// How many of the newest published frames are kept, shared by every slot of one Frames: 0 keeps none.
    history: Arc<AtomicUsize>,
    /// The pipeline epoch shared by every slot of one Frames (FrameStore::pipeline_epoch): a past frame made under an older one isn't handed out.
    epoch: Arc<AtomicU64>,
    /// The epoch the last hiding on this stream began with.
    hidden_from: AtomicU64,
    /// When that was (monotonic ns).
    hidden_at: AtomicU64,
    /// What this stream's capture times were read against.
    clock: Mutex<Option<Arc<PhoneClock>>>,
    /// Until when (monotonic ns) something wants this stream's pictures in memory, renewed by every read of one (want_ram).
    ram_until: AtomicU64,
    resting: AtomicBool,
    /// The epoch the steps that hide last came in with (FrameSlot::leave_only_from).
    leaves_from: AtomicU64,
    hidings: Arc<Hidings>,
}

/// How often something began hiding in any stream (FrameStore::hidings), and the slots to wake then.
#[derive(Default)]
struct Hidings {
    count: AtomicU64,
    /// The slots made so far, also to trim when history shrinks.
    slots: Mutex<Vec<Weak<Slot>>>,
    /// The pictures of every stream on their way out (FrameSlot::sending).
    sending: OnTheWay,
}

/// The longest a hiding waits for pictures on their way out. A picture is out in a few milliseconds, Spout waits up to 67 for a program that reads.
const SENDING_WAIT: Duration = Duration::from_millis(100);

impl Hidings {
    /// Counts one and wakes whoever waits on a slot, so every layout made before is known to be outdated. A picture on its way out is out once this returns, unless its output hangs.
    fn began(&self) {
        // Counted first: an output that looks from here on sends nothing, and only those that looked before are waited for
        self.count.fetch_add(1, Ordering::SeqCst);
        let slots: Vec<_> = self.slots.lock().unwrap().iter().filter_map(Weak::upgrade).collect();
        for slot in slots {
            // Taken once, so a waiter that read the old count is asleep by now and hears this
            drop(slot.state.lock().unwrap());
            slot.changed.notify_all();
        }
        self.sending.wait(SENDING_WAIT);
    }
}

/// How long a layout waits for a stream whose turn to hide hasn't come before it blurs that stream itself.
const HIDDEN_WAIT: Duration = Duration::from_millis(150);

/// How long a layout waits for a picture on the card to be hidden before it shows the stream dark: a slow computer can take a good part of a second.
const WITHHELD_WAIT: Duration = Duration::from_secs(1);

/// How long a stream goes on landing its pictures before they go out once nothing has read one from memory.
const RAM_LEASE_NS: u64 = 1_000_000_000;

#[derive(Default)]
struct SlotState {
    published: Option<PipelineFrame>,
    latest: Option<PipelineFrame>,
    version: u64,
    /// The epoch the steps of `published` began under.
    entered: u64,
    /// What readers get in place of `published`, which is from before something began hiding, and since when.
    withheld: Option<(PipelineFrame, Instant)>,
    /// The last few published frames and the epoch each was published under, oldest first, held only while something asked for history (they're shared, not copies).
    past: VecDeque<(PipelineFrame, u64)>,
}

impl Slot {
    pub fn new() -> Arc<Slot> {
        Arc::new(Slot::default())
    }

    /// A slot that keeps as many past frames as `history` says, now and later.
    pub fn with_history(history: Arc<AtomicUsize>) -> Arc<Slot> {
        Arc::new(Slot { history, ..Slot::default() })
    }

    /// A slot that also shares the pipeline epoch of the Frames it belongs to.
    fn with_shared(history: Arc<AtomicUsize>, epoch: Arc<AtomicU64>, hidings: Arc<Hidings>) -> Arc<Slot> {
        Arc::new(Slot { history, epoch, hidings, ..Slot::default() })
    }

    /// Lets go of past frames beyond what history allows now, so asking for fewer (or none) frees them without waiting for the next frame.
    fn trim_history(&self) {
        let keep = self.history.load(Ordering::Relaxed);
        let mut st = self.state.lock().unwrap();
        while st.past.len() > keep {
            st.past.pop_front();
        }
    }

    /// How many past frames it holds right now.
    pub fn held(&self) -> usize {
        self.state.lock().unwrap().past.len()
    }
}

impl Slot {
    /// Numbers and keeps a frame; `entered` is the epoch its steps began under, None for the epoch now.
    fn put_out(&self, mut frame: PipelineFrame, entered: Option<u64>) -> u64 {
        let mut st = self.state.lock().unwrap();
        // Numbered under the lock, so a stream's numbers only go up in the order its frames come out
        let number = FRAME_NUMBERS.fetch_add(1, Ordering::SeqCst);
        frame.stamp(number, monotonic_ns());
        // read under the lock, so a bump that comes after is told from this frame
        let entered = entered.unwrap_or_else(|| self.epoch.load(Ordering::SeqCst));
        st.entered = entered;
        let keep = self.history.load(Ordering::Relaxed);
        if keep == 0 {
            st.past.clear();
        } else {
            st.past.push_back((frame.clone(), entered));
            while st.past.len() > keep {
                st.past.pop_front();
            }
        }
        st.withheld = None;
        st.published = Some(frame.clone());
        st.latest = Some(frame);
        st.version += 1;
        self.changed.notify_all();
        number
    }

    /// The one way a reader gets pixels out of this slot, with no lock held: already landed by the publisher when wanted, else landed here on the reader's own thread.
    fn in_memory(&self, picture: &PipelineFrame) -> Frame {
        self.want_ram();
        picture.land()
    }

    /// `replace`, and when `expected` is given only while the camera's frame still has those pixels, checked under the same lock.
    fn replace_when(&self, mut frame: Frame, number: u64, expected: Option<&Arc<Vec<u8>>>) -> bool {
        let mut st = self.state.lock().unwrap();
        if st.latest.is_none() || st.published.as_ref().map(|f| f.metadata().number) != Some(number) {
            return false;
        }
        if frame.outdated_layout(self.hidings()) {
            return false;
        }
        // A picture nobody landed has no pixels anyone could have taken, so it can't be the one `expected` came from
        if expected.is_some_and(|e| st.latest.as_ref().and_then(PipelineFrame::landed).is_none_or(|f| !Arc::ptr_eq(&f.data, e))) {
            return false;
        }
        // Still the frame that went out under this number, so a stream counting what it sends doesn't take it for a new one
        frame.number = number;
        st.latest = Some(frame.into());
        st.version += 1;
        self.changed.notify_all();
        true
    }
}

impl FrameSlot for Slot {
    fn publish_picture_at(&self, frame: PipelineFrame, epoch: u64) -> u64 {
        self.put_out(frame, Some(epoch))
    }

    fn latest_picture(&self) -> Option<(PipelineFrame, u64)> {
        let st = self.state.lock().unwrap();
        st.latest.clone().map(|f| (f, st.version))
    }

    fn publish(&self, frame: Frame) -> u64 {
        self.put_out(frame.into(), None)
    }

    fn publish_at(&self, frame: Frame, epoch: u64) -> u64 {
        self.put_out(frame.into(), Some(epoch))
    }

    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    fn published(&self) -> Option<Frame> {
        self.published_picture().map(|f| self.in_memory(&f))
    }

    fn published_picture(&self) -> Option<PipelineFrame> {
        let st = self.state.lock().unwrap();
        st.withheld.as_ref().map(|(dark, _)| dark).or(st.published.as_ref()).cloned()
    }

    fn withhold(&self, on: bool) {
        let mut st = self.state.lock().unwrap();
        st.withheld = st.published.as_ref().filter(|_| on).map(|f| {
            let f = f.metadata();
            let mut dark = Frame::dark(f.width, f.height, f.format);
            // A number of its own, or whoever keeps what it made of the clear one by number would show that
            dark.number = FRAME_NUMBERS.fetch_add(1, Ordering::SeqCst);
            (dark.into(), Instant::now())
        });
        self.changed.notify_all();
    }

    fn began_hiding(&self) {
        self.hidings.began();
    }

    fn sending(&self) -> Option<Sending<'_>> {
        Some(self.hidings.sending.enter())
    }

    fn wait_for_sending(&self) {
        self.hidings.sending.wait(SENDING_WAIT);
    }

    fn leave_only_from(&self, epoch: u64) {
        if self.leaves_from.fetch_max(epoch, Ordering::SeqCst) < epoch {
            self.wait_for_sending();
        }
    }

    fn leaves_from(&self) -> u64 {
        self.leaves_from.load(Ordering::SeqCst)
    }

    fn hidings(&self) -> u64 {
        self.hidings.count.load(Ordering::SeqCst)
    }

    fn wait_newer_or_hiding(&self, seen: u64, hidings: u64, timeout: Duration) -> bool {
        let st = self.state.lock().unwrap();
        self.changed.wait_timeout_while(st, timeout, |st| st.version <= seen && st.withheld.is_none() && self.hidings() == hidings).unwrap().0.version > seen
    }

    fn replace(&self, frame: Frame, number: u64) -> bool {
        self.replace_when(frame, number, None)
    }

    fn replace_if(&self, frame: Frame, number: u64, expected: &Arc<Vec<u8>>) -> bool {
        self.replace_when(frame, number, Some(expected))
    }

    fn latest(&self) -> Option<(Frame, u64)> {
        let (picture, version) = self.latest_picture()?;
        let withheld = self.state.lock().unwrap().withheld.as_ref().map(|(dark, _)| dark.clone());
        Some((self.in_memory(&withheld.unwrap_or(picture)), version))
    }

    fn ram_wanted(&self) -> bool {
        self.history.load(Ordering::Relaxed) > 0 || monotonic_ns() < self.ram_until.load(Ordering::Relaxed)
    }

    fn want_ram(&self) {
        self.ram_until.store(monotonic_ns() + RAM_LEASE_NS, Ordering::Relaxed);
    }

    fn set_resting(&self, resting: bool) {
        self.resting.store(resting, Ordering::Relaxed);
    }

    fn resting(&self) -> bool {
        self.resting.load(Ordering::Relaxed)
    }

    fn set_phone_clock(&self, clock: Option<Arc<PhoneClock>>) {
        *self.clock.lock().unwrap() = clock;
    }

    /// The phone clock, only while the stream's newest frame carries a capture time: a stream without the phone's stamps (MJPEG, H.264 with no
    /// SEI) has no capture times to be off by anything.
    fn phone_clock(&self) -> Option<Arc<PhoneClock>> {
        let stamped = self.state.lock().unwrap().published.as_ref().is_some_and(|f| f.metadata().capture_ns.is_some());
        stamped.then(|| self.clock.lock().unwrap().clone()).flatten()
    }

    fn forget_history(&self) {
        let mut st = self.state.lock().unwrap();
        // bumped before the frames go, so a lookup that races this one never sees an older one pass as current
        self.epoch.fetch_add(1, Ordering::SeqCst);
        st.past.clear();
    }

    fn hide_from(&self, epoch: u64) {
        self.hidden_at.store(monotonic_ns(), Ordering::SeqCst);
        self.hidden_from.store(epoch, Ordering::SeqCst);
    }

    fn owes_hiding(&self, entered: Option<u64>) -> bool {
        let from = self.hidden_from.load(Ordering::SeqCst);
        match entered {
            Some(entered) => entered < from,
            None => {
                let st = self.state.lock().unwrap();
                st.published.is_some() && st.entered < from
            }
        }
    }

    fn hidden_soon(&self) -> bool {
        let asked = Duration::from_nanos(monotonic_ns().saturating_sub(self.hidden_at.load(Ordering::SeqCst)));
        let withheld = self.state.lock().unwrap().withheld.as_ref().is_some_and(|(_, since)| since.elapsed() < WITHHELD_WAIT);
        withheld || asked < HIDDEN_WAIT && self.owes_hiding(None)
    }

    fn hiding_epoch(&self) -> u64 {
        self.hidden_from.load(Ordering::SeqCst)
    }

    fn hiding_done(&self, entered: u64) {
        let mut st = self.state.lock().unwrap();
        st.entered = st.entered.max(entered);
    }

    fn near(&self, capture_ns: u64) -> Option<Frame> {
        let st = self.state.lock().unwrap();
        let epoch = self.epoch.load(Ordering::SeqCst);
        // Newest first, so of two as near the newer one is the first and wins
        let frame = st.past.iter().rev().filter(|(_, e)| *e >= epoch).filter_map(|(f, _)| f.metadata().capture_ns.map(|c| (c.abs_diff(capture_ns), f))).min_by_key(|(gap, _)| *gap).map(|(_, f)| f.clone());
        drop(st);
        frame.map(|f| self.in_memory(&f))
    }

    fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap();
        while st.version <= seen {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            st = self.changed.wait_timeout(st, left).unwrap().0;
        }
        true
    }
}

type Streams = Arc<Vec<(String, String, Arc<dyn FrameSlot>)>>;

/// Which streams run, and their newest frames (frames.Frames).
#[derive(Default)]
pub struct Frames {
    // Replaced whole, so readers never see it half done
    streams: RwLock<Streams>,
    /// How many past frames each stream's slot keeps (StreamFrames::set_history).
    history: Arc<AtomicUsize>,
    hidings: Arc<Hidings>,
    /// Goes up whenever any stream's steps are handed out again (Slot::forget_history), for all of them at once.
    epoch: Arc<AtomicU64>,
}

impl Frames {
    pub fn new() -> Arc<Frames> {
        Arc::new(Frames::default())
    }

    fn streams(&self) -> Streams {
        self.streams.read().unwrap().clone()
    }
}

fn stream_frame(entry: &(String, String, Arc<dyn FrameSlot>)) -> Option<StreamFrame> {
    let (sid, name, slot) = entry;
    slot.published().map(|frame| StreamFrame { source_id: sid.clone(), name: name.clone(), frame })
}

impl FrameStore for Frames {
    fn stream_frames(&self) -> Vec<StreamFrame> {
        self.streams().iter().filter_map(stream_frame).collect()
    }

    fn stream_pictures(&self) -> Vec<(String, PipelineFrame)> {
        self.streams().iter().filter_map(|(id, _, slot)| Some((id.clone(), slot.published_picture()?))).collect()
    }

    fn resting(&self, source_id: &str) -> bool {
        self.streams().iter().any(|e| e.0 == source_id && e.2.resting())
    }

    fn hidings(&self) -> u64 {
        self.hidings.count.load(Ordering::SeqCst)
    }

    fn wait_for_hidden(&self, except: &str) {
        // Looked up each time, so nothing is waited for from a stream that stopped
        while self.streams().iter().any(|e| e.0 != except && e.2.hidden_soon()) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn stream_frame(&self, source_id: Option<&str>) -> Option<StreamFrame> {
        let sid = source_id.unwrap_or("");
        self.streams().iter().find(|e| e.0 == sid).and_then(stream_frame)
    }

    fn replace_frame(&self, source_id: Option<&str>, frame: Frame, number: u64) -> bool {
        let sid = source_id.unwrap_or("");
        self.streams().iter().find(|e| e.0 == sid).is_some_and(|e| e.2.replace(frame, number))
    }

    fn replace_frame_if(&self, source_id: Option<&str>, expected: &Arc<Vec<u8>>, frame: Frame, number: u64) -> bool {
        let sid = source_id.unwrap_or("");
        self.streams().iter().find(|e| e.0 == sid).is_some_and(|e| e.2.replace_if(frame, number, expected))
    }

    fn stream_frame_near(&self, source_id: Option<&str>, capture_ns: u64) -> Option<StreamFrame> {
        let sid = source_id.unwrap_or("");
        let streams = self.streams();
        let (sid, name, slot) = streams.iter().find(|e| e.0 == sid)?;
        slot.near(capture_ns).map(|frame| StreamFrame { source_id: sid.clone(), name: name.clone(), frame })
    }

    fn outgoing_frame(&self, source_id: Option<&str>) -> Option<StreamFrame> {
        let sid = source_id.unwrap_or("");
        let streams = self.streams();
        let (sid, name, slot) = streams.iter().find(|e| e.0 == sid)?;
        slot.latest().map(|(frame, _)| StreamFrame { source_id: sid.clone(), name: name.clone(), frame })
    }

    fn sending(&self) -> Option<Sending<'_>> {
        Some(self.hidings.sending.enter())
    }

    fn pipeline_epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    fn owes_hiding(&self, source_id: Option<&str>, entered: u64) -> bool {
        let sid = source_id.unwrap_or("");
        self.streams().iter().find(|e| e.0 == sid).is_some_and(|e| e.2.owes_hiding(Some(entered)))
    }

    fn streams_owing_hiding(&self) -> Vec<String> {
        self.streams().iter().filter(|e| e.2.owes_hiding(None)).map(|e| e.0.clone()).collect()
    }

    fn clock_sync(&self, source_id: Option<&str>) -> Option<ClockSync> {
        let sid = source_id.unwrap_or("");
        self.streams().iter().find(|e| e.0 == sid).and_then(|e| e.2.phone_clock()).and_then(|c| c.sync())
    }
}

impl StreamFrames for Frames {
    fn new_slot(&self) -> Arc<dyn FrameSlot> {
        let slot = Slot::with_shared(self.history.clone(), self.epoch.clone(), self.hidings.clone());
        let mut slots = self.hidings.slots.lock().unwrap();
        slots.retain(|w| w.strong_count() > 0);
        slots.push(Arc::downgrade(&slot));
        slot
    }

    fn set_history(&self, frames: usize) {
        self.history.store(frames, Ordering::Relaxed);
        let slots: Vec<_> = self.hidings.slots.lock().unwrap().iter().filter_map(Weak::upgrade).collect();
        for slot in slots {
            slot.trim_history();
        }
    }

    fn hiding_began(&self, source_id: Option<&str>) {
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        for (id, _, slot) in self.streams().iter() {
            if source_id.is_none_or(|s| s == id) {
                slot.hide_from(epoch);
            }
        }
        // Last, so a layout that is counted as made after this finds the streams marked
        self.hidings.began();
    }

    fn set_streams(&self, streams: Vec<(String, String, Arc<dyn FrameSlot>)>) {
        *self.streams.write().unwrap() = Arc::new(streams);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::frame::PixelFormat;

    fn frame(value: u8) -> Frame {
        Frame::new(4, 2, PixelFormat::I420, vec![value; PixelFormat::I420.size(4, 2)])
    }

    fn streams(list: &[(&str, &str, &Arc<Slot>)]) -> Vec<(String, String, Arc<dyn FrameSlot>)> {
        list.iter().map(|(s, n, slot)| (s.to_string(), n.to_string(), (*slot).clone() as Arc<dyn FrameSlot>)).collect()
    }

    /// A card picture that reads back through `read` and counts how often it did.
    struct Away {
        reads: Arc<std::sync::atomic::AtomicUsize>,
        landed: std::sync::OnceLock<Frame>,
        read: Box<dyn Fn() + Send + Sync>,
    }

    impl telescope_core::media::CardPicture for Away {
        fn land(&self) -> Frame {
            self.landed.get_or_init(|| {
                self.reads.fetch_add(1, Ordering::SeqCst);
                (self.read)();
                frame(5)
            }).clone()
        }
        fn landed(&self) -> Option<Frame> {
            self.landed.get().cloned()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn away(reads: &Arc<std::sync::atomic::AtomicUsize>, read: impl Fn() + Send + Sync + 'static) -> PipelineFrame {
        PipelineFrame::new(frame(0), Some(Arc::new(Away { reads: reads.clone(), landed: Default::default(), read: Box::new(read) })))
    }

    #[test]
    fn readers_land_a_picture_with_no_lock_held_and_ask_for_pictures_in_memory_from_then_on() {
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let slot = Slot::new();
        assert!(!slot.ram_wanted(), "nothing reads pixels yet, so pictures may stay on the card");
        // The readback asks the slot for what a reader of its lock would need: a readback made under the lock would never get an answer
        let probe = {
            let slot = slot.clone();
            move || {
                let slot = slot.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || tx.send(slot.latest_picture().is_some()).unwrap());
                assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(true), "the slot was locked during a readback");
            }
        };
        slot.publish_picture_at(away(&reads, probe.clone()), slot.epoch());
        assert_eq!(reads.load(Ordering::SeqCst), 0, "publishing a picture doesn't read it back");
        assert_eq!(slot.latest().unwrap().0.data[0], 5);
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert!(slot.ram_wanted(), "a reader of pixels makes the stream land its pictures from now on");
        slot.publish_picture_at(away(&reads, probe.clone()), slot.epoch());
        assert_eq!(slot.published().unwrap().data[0], 5);
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        // History readers find every picture in memory, so a stream that keeps history always lands before it publishes
        assert!(Slot::with_history(Arc::new(AtomicUsize::new(3))).ram_wanted());
    }

    #[test]
    fn slots_keep_card_pictures_until_a_ram_reader_asks_and_replacements_drop_them() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use crate::transfers::measurement::measure;
        use telescope_core::frame::{FrameStage, FrameStep, ShaderStep};
        use telescope_core::media::{FramePipeline, StagedStep};
        let Some(_) = crate::gpu::Gpu::shared() else { return eprintln!("no graphics card; skipped") };
        let mut pipeline = Pipeline::new();
        pipeline.set_steps(vec![StagedStep {
            owner: "test".into(), stage: FrameStage::Effects,
            step: FrameStep::Shader(ShaderStep { wgsl: "fn effect(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(1.0 - sample(uv).rgb, 1.0); }".into(), uniforms: serde_json::json!({}), textures: vec![], keeps_geometry: true }),
        }]);
        let slot = Slot::new();
        let ((number, picture), costs) = measure(|| {
            let picture = pipeline.process_picture(frame(100), &NoContext);
            let number = slot.publish_picture_at(picture, slot.epoch());
            (number, slot.latest_picture().unwrap().0)
        });
        assert_eq!(costs.down, 0);
        assert!(picture.picture().is_some());
        let ((published, latest), costs) = measure(|| (slot.published().unwrap(), slot.latest().unwrap().0));
        assert_eq!(costs.down, 1);
        assert!(Arc::ptr_eq(&published.data, &latest.data));
        assert_eq!(published.number, number);
        assert!(slot.replace_if(frame(9), number, &latest.data));
        assert!(slot.latest_picture().unwrap().0.picture().is_none());
        assert_eq!(slot.latest().unwrap().0.data[0], 9);
    }

    #[test]
    fn a_published_frame_carries_a_number_and_when_it_was_made() {
        let (a, b) = (Slot::new(), Slot::new());
        let before = monotonic_ns();
        a.publish(frame(1));
        b.publish(frame(2));
        a.publish(frame(3));
        let frames = Frames::default();
        frames.set_streams(streams(&[("a", "Phone A", &a), ("b", "Phone B", &b)]));
        let got = frames.stream_frames();
        let (fa, fb) = (&got[0], &got[1]);
        assert_eq!((fa.source_id.as_str(), fa.name.as_str(), fb.source_id.as_str()), ("a", "Phone A", "b"));
        // Numbered across every stream, in the order they came
        assert!(fa.frame.number > fb.frame.number);
        assert!(fa.frame.data[0] == 3 && before <= fa.frame.time_ns && fa.frame.time_ns <= monotonic_ns());
    }

    #[test]
    fn frames_are_handed_out_read_only_and_without_copying() {
        let slot = Slot::new();
        slot.publish(frame(7));
        let frames = Frames::default();
        frames.set_streams(streams(&[("a", "A", &slot)]));
        let mut shared = frames.stream_frame(Some("a")).unwrap();
        assert!(Arc::ptr_eq(&shared.frame.data, &slot.published().unwrap().data));
        // Yours to change, and the stream's is left alone
        shared.frame.data_mut()[0] = 1;
        assert_eq!(slot.published().unwrap().data[0], 7);
    }

    #[test]
    fn streams_without_a_picture_or_that_stopped_are_left_out() {
        let (sending, starting) = (Slot::new(), Slot::new());
        sending.publish(frame(1));
        let frames = Frames::default();
        frames.set_streams(streams(&[("a", "A", &sending), ("b", "B", &starting)]));
        assert_eq!(frames.stream_frames().iter().map(|f| f.source_id.as_str()).collect::<Vec<_>>(), ["a"]);
        assert!(frames.stream_frame(Some("b")).is_none() && frames.stream_frame(Some("nope")).is_none());
        frames.set_streams(streams(&[("b", "B", &starting)]));
        assert!(frames.stream_frames().is_empty() && frames.stream_frame(Some("a")).is_none());
    }

    #[test]
    fn a_dropped_stream_keeps_its_last_frame_which_only_gets_older() {
        let slot = Slot::new();
        slot.publish(frame(1));
        let frames = Frames::default();
        frames.set_streams(streams(&[("a", "A", &slot)]));
        let seen = frames.stream_frame(Some("a")).unwrap();
        assert_eq!(seen.age(seen.frame.time_ns + 5_000_000_000), 5_000_000_000);
        assert_eq!(frames.stream_frame(Some("a")).unwrap().frame.number, seen.frame.number);
        assert_eq!(frames.stream_frame(Some("a")).unwrap().frame.time_ns, seen.frame.time_ns, "reading it again doesn't freshen it");
    }

    #[test]
    fn forgetting_history_leaves_nothing_for_near_to_hand_back() {
        let slot = Slot::with_history(Arc::new(AtomicUsize::new(4)));
        for ms in [100u64, 133] {
            let mut f = frame(1);
            f.capture_ns = Some(ms * 1_000_000);
            slot.publish(f);
        }
        assert_eq!(slot.near(100_000_000).and_then(|f| f.capture_ns), Some(100_000_000));
        slot.forget_history();
        assert!(slot.near(100_000_000).is_none(), "a frame from before the steps changed isn't handed out");
        assert!(slot.published().is_some(), "the newest frame is still the stream's");
    }

    #[test]
    fn a_picture_whose_steps_began_before_a_hiding_owes_it_until_the_next_one() {
        let frames = Frames::default();
        let (a, b) = (frames.new_slot(), frames.new_slot());
        frames.set_streams(vec![("a".into(), "A".into(), a.clone()), ("b".into(), "B".into(), b.clone())]);
        let owes = |id: &str| frames.streams_owing_hiding().iter().any(|s| s == id);
        for slot in [&a, &b] {
            slot.publish(frame(1));
        }
        assert!(!owes("a") && !owes("b"));
        let entered = a.epoch();
        frames.hiding_began(Some("a"));
        assert!(owes("a") && !owes("b"), "only the stream that hides something");
        a.publish_at(frame(2), entered);
        assert!(owes("a"), "its steps were under way already");
        a.publish_at(frame(3), a.epoch());
        assert!(!owes("a"));
        frames.hiding_began(None);
        assert!(owes("a") && owes("b"));
        b.hiding_done(b.epoch());
        assert!(owes("a") && !owes("b"), "nothing to hide on it");
        assert!(!frames.owes_hiding(Some("a"), a.epoch()), "a frame on its way through the steps now");
    }

    #[test]
    fn a_frame_is_told_by_the_epoch_it_was_made_under_not_the_one_it_comes_out_in() {
        let frames = Frames::new();
        frames.set_history(4);
        let (a, b) = (frames.new_slot(), frames.new_slot());
        frames.set_streams(vec![("a".into(), "A".into(), a.clone()), ("b".into(), "B".into(), b.clone())]);
        // a's steps began on this frame, then b's steps were handed out, then a's frame came out
        let entered = a.epoch();
        b.forget_history();
        a.publish_at(taken_at(1, Some(100)), entered);
        assert!(frames.stream_frame_near(Some("a"), 100).is_none(), "made before the change, so it isn't handed out");
        a.publish_at(taken_at(2, Some(133)), a.epoch());
        assert_eq!(frames.stream_frame_near(Some("a"), 100).map(|f| f.frame.data[0]), Some(2));
    }

    #[test]
    fn replace_if_only_replaces_the_picture_it_was_told_about() {
        let slot = Slot::new();
        let number = slot.publish(frame(1));
        let (shown, _) = slot.latest().unwrap();
        // another plugin put its own picture out in place of it
        assert!(slot.replace(frame(2), number));
        assert!(!slot.replace_if(frame(3), number, &shown.data), "it isn't the one that was meant");
        assert_eq!(slot.latest().unwrap().0.data[0], 2);
        let (now, _) = slot.latest().unwrap();
        assert!(slot.replace_if(frame(4), number, &now.data));
        assert_eq!(slot.latest().unwrap().0.data[0], 4);
    }

    #[test]
    fn a_change_of_steps_on_any_stream_hides_every_streams_older_history() {
        let frames = Frames::new();
        frames.set_history(4);
        let (a, b) = (frames.new_slot(), frames.new_slot());
        frames.set_streams(vec![("a".into(), "A".into(), a.clone()), ("b".into(), "B".into(), b.clone())]);
        for (slot, base) in [(&a, 100u64), (&b, 200)] {
            slot.publish(taken_at(1, Some(base)));
            slot.publish(taken_at(2, Some(base + 33)));
        }
        let epoch = frames.pipeline_epoch();
        assert_eq!(frames.stream_frame_near(Some("a"), 100).map(|f| f.frame.data[0]), Some(1));
        assert_eq!(frames.stream_frame_near(Some("b"), 200).map(|f| f.frame.data[0]), Some(1));
        // Only B's steps are handed out again, but A may blur too (a flag they share), so A's clear history can't stay
        b.forget_history();
        assert!(frames.pipeline_epoch() > epoch);
        assert!(frames.stream_frame_near(Some("a"), 100).is_none() && frames.stream_frame_near(Some("a"), 133).is_none());
        assert!(frames.stream_frame_near(Some("b"), 200).is_none());
        assert_eq!(frames.stream_frame(Some("a")).unwrap().frame.data[0], 2, "the newest frame is still there to fall back to");
        // Frames published after it are of the new epoch and come back, next to none of the old ones
        a.publish(taken_at(3, Some(166)));
        assert_eq!(frames.stream_frame_near(Some("a"), 100).map(|f| f.frame.data[0]), Some(3), "never one of the older ones, even if they were nearer");
        assert!(frames.stream_frame_near(Some("b"), 200).is_none());
    }

    #[test]
    fn what_goes_out_is_the_replaced_frame_when_there_is_one() {
        let slot = Slot::new();
        let frames = Frames::default();
        frames.set_streams(streams(&[("", "Main", &slot)]));
        assert!(frames.outgoing_frame(None).is_none());
        let n = slot.publish(frame(1));
        assert_eq!(frames.outgoing_frame(None).map(|f| (f.frame.data[0], f.frame.number)), Some((1, n)));
        assert!(frames.replace_frame(None, frame(9), n));
        assert_eq!(frames.outgoing_frame(None).map(|f| (f.frame.data[0], f.frame.number)), Some((9, n)), "the replacement, under the number it replaced");
        assert_eq!(frames.stream_frame(None).unwrap().frame.data[0], 1, "the stream's own frame is what plugins read");
    }

    #[test]
    fn a_replaced_frame_goes_out_until_a_newer_one_comes() {
        let slot = Slot::new();
        let frames = Frames::default();
        frames.set_streams(streams(&[("", "Main", &slot)]));
        assert!(!frames.replace_frame(None, frame(9), 1));
        let n = slot.publish(frame(1));
        let (_, version) = slot.latest().unwrap();
        assert!(!frames.replace_frame(None, frame(9), n + 1));
        assert!(frames.replace_frame(None, frame(9), n));
        assert!(slot.wait_newer(version, Duration::ZERO));
        assert_eq!(slot.latest().unwrap().0.data[0], 9);
        assert_eq!(slot.latest().unwrap().0.number, n, "the replacement keeps the number it replaced, so it isn't counted as a new frame");
        // The stream's own frame stays what plugins read
        assert_eq!(slot.published().unwrap().data[0], 1);
        slot.publish(frame(2));
        assert!(!frames.replace_frame(None, frame(9), n));
    }

    #[test]
    fn waiting_wakes_on_a_new_frame_from_another_thread() {
        let slot = Slot::new();
        let s = slot.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            s.publish(frame(1));
        });
        assert!(slot.wait_newer(0, Duration::from_secs(5)));
        t.join().unwrap();
        assert!(!slot.wait_newer(1, Duration::from_millis(10)));
    }

    fn taken_at(value: u8, capture_ns: Option<u64>) -> Frame {
        let mut f = frame(value);
        f.capture_ns = capture_ns;
        f
    }

    /// A Frames with one stream "a" in a slot that keeps `history` frames.
    fn one_stream(history: usize) -> (Arc<Frames>, Arc<dyn FrameSlot>) {
        let frames = Frames::new();
        frames.set_history(history);
        let slot = frames.new_slot();
        frames.set_streams(vec![("a".into(), "Phone A".into(), slot.clone())]);
        (frames, slot)
    }

    #[test]
    fn the_capture_time_survives_publishing_and_replacing() {
        let slot = Slot::new();
        let n = slot.publish(taken_at(1, Some(1_234)));
        assert_eq!(slot.published().unwrap().capture_ns, Some(1_234));
        assert_eq!(slot.latest().unwrap().0.capture_ns, Some(1_234));
        // A replacement made from that frame carries its own, as a step that builds a new picture hands on
        assert!(slot.replace(taken_at(2, Some(1_234)), n));
        assert_eq!(slot.latest().unwrap().0.capture_ns, Some(1_234));
        assert_eq!(slot.published().unwrap().capture_ns, Some(1_234));
    }

    #[test]
    fn the_frame_nearest_a_capture_time_comes_from_the_history() {
        let (frames, slot) = one_stream(6);
        for (value, at) in [(1, 1_000), (2, 1_034), (3, 1_066), (4, 1_100)] {
            slot.publish(taken_at(value, Some(at)));
        }
        let near = |at: u64| frames.stream_frame_near(Some("a"), at).map(|f| (f.frame.data[0], f.source_id, f.name));
        assert_eq!(near(1_040), Some((2, "a".into(), "Phone A".into())));
        assert_eq!(near(1_060).map(|f| f.0), Some(3));
        assert_eq!(near(0).map(|f| f.0), Some(1), "before all of them it's the first");
        assert_eq!(near(9_999).map(|f| f.0), Some(4), "after all of them it's the newest");
        // Right between two, the newer
        assert_eq!(near(1_049).map(|f| f.0), Some(2));
        assert_eq!(near(1_050).map(|f| f.0), Some(3));
        assert!(frames.stream_frame_near(Some("nobody"), 1_000).is_none());
    }

    #[test]
    fn it_looks_at_capture_times_not_when_frames_were_published() {
        let (frames, slot) = one_stream(6);
        // Published in this order, taken in another
        slot.publish(taken_at(1, Some(5_000)));
        slot.publish(taken_at(2, Some(1_000)));
        slot.publish(taken_at(3, None));
        assert_eq!(frames.stream_frame_near(Some("a"), 1_100).map(|f| f.frame.data[0]), Some(2));
        assert_eq!(frames.stream_frame_near(Some("a"), 4_000).map(|f| f.frame.data[0]), Some(1));
    }

    #[test]
    fn a_stream_with_no_capture_times_has_nothing_near() {
        let (frames, slot) = one_stream(6);
        slot.publish(taken_at(1, None));
        slot.publish(taken_at(2, None));
        assert!(frames.stream_frame_near(Some("a"), 1_000).is_none());
    }

    #[test]
    fn the_history_holds_as_many_frames_as_asked_and_no_more() {
        let frames = Frames::new();
        frames.set_history(3);
        let slot = Slot::with_history(frames.history.clone());
        for i in 0..10u8 {
            slot.publish(taken_at(i, Some(u64::from(i) * 100)));
        }
        assert_eq!(slot.held(), 3);
        assert_eq!(slot.near(0).unwrap().data[0], 7, "the oldest kept is the 8th");
        // Asking for fewer takes effect with the next frame, and asking for none empties it
        frames.set_history(1);
        slot.publish(taken_at(10, Some(1_000)));
        assert_eq!(slot.held(), 1);
        frames.set_history(0);
        slot.publish(taken_at(11, Some(1_100)));
        assert_eq!(slot.held(), 0);
        assert!(slot.near(1_100).is_none());
    }

    #[test]
    fn a_stream_whose_hidden_picture_isnt_made_yet_is_dark_to_everyone_and_a_layout_waits_for_it() {
        let (frames, slot) = one_stream(0);
        slot.publish(frame(200));
        let clear = slot.published().unwrap();
        slot.withhold(true);
        let dark = slot.published().unwrap();
        assert!(dark.data[..8].iter().all(|y| *y == 16) && dark.number != clear.number, "with a number of its own, so nothing made of the clear one stands in for it");
        assert_eq!(frames.stream_pictures()[0].1.land().data, dark.data);
        let began = Instant::now();
        frames.wait_for_hidden(&frames.stream_frames()[0].source_id);
        assert!(began.elapsed() < HIDDEN_WAIT / 2, "a stream doesn't wait for itself");
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                slot.publish(frame(60));
            });
            frames.wait_for_hidden("another");
            assert_eq!(slot.published().unwrap().data[0], 60, "the hidden picture is there when the wait ends");
        });
        slot.withhold(true);
        let began = Instant::now();
        frames.wait_for_hidden("another");
        assert!(began.elapsed() >= WITHHELD_WAIT, "one that takes long is shown dark");
        slot.withhold(true);
        let began = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                frames.set_streams(Vec::new());
            });
            frames.wait_for_hidden("another");
        });
        assert!(began.elapsed() < WITHHELD_WAIT / 2, "a stream that stopped isn't waited for");
        slot.withhold(false);
        assert_eq!(slot.published().unwrap().data[0], 60, "nothing was hidden after all");
    }

    #[test]
    fn a_hiding_asked_for_outdates_every_layout_at_once_and_the_next_one_waits_for_the_stream() {
        let (frames, slot) = one_stream(0);
        frames.hiding_began(Some("a"));
        let began = Instant::now();
        frames.wait_for_hidden("another");
        assert!(began.elapsed() < HIDDEN_WAIT / 2, "a stream with no picture has none to wait for");
        slot.publish(frame(200));
        let mut layout = frame(2);
        layout.set_layout_at(Some(frames.hidings()));
        assert!(!layout.outdated_layout(frames.hidings()));
        frames.hiding_began(Some("a"));
        assert!(layout.outdated_layout(frames.hidings()), "also one the card is still working on");
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(20));
                slot.publish(frame(60));
            });
            frames.wait_for_hidden("another");
            assert_eq!(slot.published().unwrap().data[0], 60, "the hidden picture is there when the wait ends");
        });
        frames.hiding_began(None);
        let began = Instant::now();
        frames.wait_for_hidden("a");
        assert!(began.elapsed() < HIDDEN_WAIT / 2, "a stream doesn't wait for itself");
        frames.wait_for_hidden("another");
        assert!(began.elapsed() >= HIDDEN_WAIT / 2 && began.elapsed() < HIDDEN_WAIT * 3, "it doesn't wait for good");
        assert_eq!(frames.streams_owing_hiding(), ["a"], "and whoever draws it knows");
    }

    #[test]
    fn hiding_waits_for_a_picture_on_its_way_out_but_not_for_an_output_that_hangs() {
        let (frames, slot) = one_stream(0);
        for begins in [&(|| frames.hiding_began(Some("a"))) as &dyn Fn(), &|| slot.leave_only_from(slot.epoch() + 1)] {
            let out = AtomicBool::new(false);
            let (looked, looks) = std::sync::mpsc::channel();
            std::thread::scope(|s| {
                let (slot, out) = (&slot, &out);
                s.spawn(move || {
                    let _sending = slot.sending();
                    looked.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(30));
                    out.store(true, Ordering::SeqCst);
                });
                looks.recv().unwrap();
                begins();
                assert!(out.load(Ordering::SeqCst), "it was still on its way");
            });
        }
        let _hangs = slot.sending();
        let began = Instant::now();
        frames.hiding_began(Some("a"));
        assert!(began.elapsed() >= SENDING_WAIT && began.elapsed() < SENDING_WAIT * 5, "{:?}", began.elapsed());
        let again = Instant::now();
        frames.hiding_began(Some("a"));
        assert!(again.elapsed() < SENDING_WAIT / 2, "it's waited for once");
    }

    #[test]
    fn a_layout_from_before_a_hiding_is_told_from_one_after_and_wakes_who_waits() {
        let (frames, slot) = one_stream(0);
        let number = slot.publish(frame(1));
        let laid = |hidings| {
            let mut f = frame(2);
            f.set_layout_at(Some(hidings));
            f
        };
        let before = laid(frames.hidings());
        // A stream that is a layout itself only withholds its picture
        let ways: [fn(&dyn FrameSlot); 2] = [|slot| slot.withhold(true), |slot| slot.began_hiding()];
        for begins in ways {
            slot.withhold(false);
            std::thread::scope(|s| {
                let waits = s.spawn(|| {
                    let (_, seen) = slot.latest_picture().unwrap();
                    let began = Instant::now();
                    assert!(!slot.wait_newer_or_hiding(seen, 0, Duration::from_secs(20)), "no newer picture");
                    began.elapsed()
                });
                std::thread::sleep(Duration::from_millis(30));
                begins(&*slot);
                assert!(waits.join().unwrap() < Duration::from_secs(10));
            });
        }
        assert!(before.outdated_layout(frames.hidings()) && !frame(1).outdated_layout(frames.hidings()));
        assert!(!slot.replace(before, number), "it doesn't go out any more");
        assert!(slot.replace(laid(frames.hidings()), number));
    }

    #[test]
    fn asking_for_no_history_frees_what_was_held_at_once() {
        let (frames, slot) = one_stream(4);
        for i in 0..4u8 {
            slot.publish(taken_at(i, Some(u64::from(i))));
        }
        let held = frames.hidings.slots.lock().unwrap()[0].upgrade().unwrap();
        assert_eq!(held.held(), 4);
        frames.set_history(0);
        assert_eq!(held.held(), 0, "no publish needed");
    }

    #[test]
    fn no_history_is_kept_when_nobody_asked() {
        let (frames, slot) = one_stream(0);
        let first = taken_at(1, Some(1_000));
        let watch = Arc::downgrade(&first.data);
        slot.publish(first);
        for i in 2..6u8 {
            slot.publish(taken_at(i, Some(u64::from(i) * 1_000)));
        }
        // Only the newest is held: the first one's pixels are gone, and a lookup has nothing to find
        assert!(watch.upgrade().is_none(), "an older frame is still held");
        assert!(frames.stream_frame_near(Some("a"), 1_000).is_none());
        assert_eq!(frames.stream_frame(Some("a")).unwrap().frame.data[0], 5);
    }

    #[test]
    fn the_replaced_picture_for_the_camera_is_not_what_the_history_holds() {
        let (frames, slot) = one_stream(4);
        let n = slot.publish(taken_at(1, Some(1_000)));
        assert!(slot.replace(taken_at(9, Some(1_000)), n));
        assert_eq!(frames.stream_frame_near(Some("a"), 1_000).unwrap().frame.data[0], 1, "the stream's own frame");
    }

    #[test]
    fn a_streams_sync_error_comes_from_its_phone_clock() {
        let (frames, slot) = one_stream(0);
        assert_eq!(frames.clock_sync(Some("a")), None, "no clock yet");
        let clock = Arc::new(PhoneClock::default());
        slot.set_phone_clock(Some(clock.clone()));
        assert_eq!(frames.clock_sync(Some("a")), None, "no round trip yet");
        clock.set(telescope_core::clock::ClockOffset { boot_ns: Some(5), mono_ns: None, error_ns: 1_500_000 });
        assert_eq!(frames.clock_sync(Some("a")), None, "no frame with a capture time yet");
        slot.publish(taken_at(1, None));
        assert_eq!(frames.clock_sync(Some("a")), None, "frames without a capture time");
        slot.publish(taken_at(2, Some(10)));
        assert_eq!(frames.clock_sync(Some("a")), Some(telescope_core::clock::ClockSync { error_ns: 1_500_000 }));
        assert_eq!(frames.clock_sync(Some("b")), None);
        slot.set_phone_clock(None);
        assert_eq!(frames.clock_sync(Some("a")), None, "a stream with no phone clock says nothing");
    }

    #[test]
    fn reading_while_streams_publish_and_come_and_go_never_sees_a_torn_frame() {
        let slots: Vec<Arc<Slot>> = (0..3).map(|_| Slot::new()).collect();
        let frames = Frames::new();
        let all = |n: usize| slots[..n].iter().enumerate().map(|(i, s)| (i.to_string(), i.to_string(), s.clone() as Arc<dyn FrameSlot>)).collect::<Vec<_>>();
        frames.set_streams(all(3));
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for (i, slot) in slots.iter().enumerate() {
            let (slot, stop) = (slot.clone(), stop.clone());
            threads.push(std::thread::spawn(move || {
                let mut seq = 0u32;
                while !stop.load(Ordering::SeqCst) {
                    seq += 1;
                    slot.publish(Frame::new(8, 8, PixelFormat::I420, vec![(i as u32 * 50 + seq) as u8; PixelFormat::I420.size(8, 8)]));
                }
                Vec::new()
            }));
        }
        for _ in 0..2 {
            let (frames, stop) = (frames.clone(), stop.clone());
            threads.push(std::thread::spawn(move || {
                let mut problems = Vec::new();
                let mut numbers = std::collections::HashMap::new();
                let mut seen = std::collections::BTreeSet::new();
                while !stop.load(Ordering::SeqCst) {
                    for sf in frames.stream_frames() {
                        if !sf.frame.data.iter().all(|&v| v == sf.frame.data[0]) {
                            problems.push("a frame changed while it was being read");
                        }
                        let last = numbers.entry(sf.source_id.clone()).or_insert(0);
                        if sf.frame.number < *last {
                            problems.push("a stream's frame number went backwards");
                        }
                        *last = sf.frame.number;
                        seen.insert(sf.source_id.clone());
                    }
                }
                if seen.into_iter().eq(["0", "1", "2"]) {
                    problems
                } else {
                    vec!["a reader missed a stream"]
                }
            }));
        }
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut flip = 0;
        while Instant::now() < deadline {
            flip += 1;
            frames.set_streams(all(if flip % 2 == 1 { 3 } else { 1 }));
            std::thread::sleep(Duration::from_millis(1)); // a reader gets a look at each, however its thread is scheduled
        }
        stop.store(true, Ordering::SeqCst);
        let problems: Vec<_> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
        assert!(problems.is_empty(), "{problems:?}");
    }
}
