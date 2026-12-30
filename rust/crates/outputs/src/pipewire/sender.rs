//! A PipeWire video source for pictures Telescope makes: BGRA at the picture's size, plain shared-memory buffers the stream allocates, and a driving stream that runs a cycle
//! each time a picture is handed over (what a producer does when it has a frame). Programs that read PipeWire video, OBS among them, list it as a camera.

use super::ffi::{PwBuffer, SPA_DATA_MEM_FD};
use super::pod::{self, Choice, ObjectPod, Pod, Prop, Scalar, Value};
use super::{Connection, Stream, StreamConfig, StreamHandler, StreamRef, StreamState, VideoFormat, PW_DIRECTION_OUTPUT, PW_STREAM_FLAG_DRIVER, SPA_ID_INVALID};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use telescope_core::image::{fit_box, resize_linear_into};
use telescope_core::media::Leave;

const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 4;
/// What the name of every video node Telescope makes starts with, so none of them is ever taken as a source.
pub const OWN_NODE: &str = "telescope-";

/// The picture the next cycle puts in a buffer, and its size.
struct Latest {
    streaming: AtomicBool,
    /// Why the stream is in an error state, until it leaves it.
    error: Mutex<Option<String>>,
    width: AtomicU32,
    height: AtomicU32,
    /// The size the stream has settled on with whoever reads it, 0 x 0 while it negotiates.
    ready_width: AtomicU32,
    ready_height: AtomicU32,
    /// The last size a reader settled on, kept on offer after a resize for one that won't change (OBS).
    agreed: Mutex<Option<(u32, u32)>>,
    /// Shared so a cycle copies it outside the lock, and the sender can swap in the next picture meanwhile. With it, whether it may still leave.
    picture: Mutex<(Arc<Vec<u8>>, Option<Leave>)>,
}

impl Latest {
    fn on_state(&self, state: StreamState, error: Option<String>) {
        self.streaming.store(state == StreamState::Streaming, Ordering::SeqCst);
        let why = (state == StreamState::Error).then(|| error.unwrap_or_else(|| "unknown error".into()));
        *self.error.lock().unwrap_or_else(|e| e.into_inner()) = why;
    }

    fn failure(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn size(&self) -> (u32, u32) {
        (self.width.load(Ordering::SeqCst), self.height.load(Ordering::SeqCst))
    }

    /// The size buffers are filled at, if the stream has one.
    fn ready(&self) -> Option<(u32, u32)> {
        Some((self.ready_width.load(Ordering::SeqCst), self.ready_height.load(Ordering::SeqCst))).filter(|size| *size != (0, 0))
    }

    /// The formats to offer: the picture's size first, so a reader that can follows it, then the one a reader last had.
    /// That one is written as a range from itself to itself: it negotiates the same, and programs listing a camera's sizes (OBS, Firefox) skip ranges.
    fn offers(&self) -> Vec<Pod> {
        let size = self.size();
        let mut offers = Vec::from(formats(size.0, size.1));
        if let Some((w, h)) = self.agreed.lock().unwrap_or_else(|e| e.into_inner()).filter(|old| *old != size) {
            let only = Scalar::Rect(w, h);
            offers.push(enum_format(Value::Choice(Choice::Range, vec![only; 3]), any_rate()));
        }
        offers
    }
}

/// The formats offered for the picture's size: any frame rate from a range, then the usual two as a list, which OBS's camera source needs (it reads no format from a range).
fn formats(width: u32, height: u32) -> [Pod; 2] {
    let size = Value::One(Scalar::Rect(width, height));
    let list = Value::Choice(Choice::Enum, vec![Scalar::Frac(30, 1), Scalar::Frac(30, 1), Scalar::Frac(60, 1)]);
    [enum_format(size.clone(), any_rate()), enum_format(size, list)]
}

fn any_rate() -> Value {
    Value::Choice(Choice::Range, vec![Scalar::Frac(30, 1), Scalar::Frac(1, 1), Scalar::Frac(1000, 1)])
}

fn enum_format(size: Value, framerate: Value) -> Pod {
    let props = [
        Prop { key: pod::FORMAT_MEDIA_TYPE, flags: 0, value: Value::One(Scalar::Id(pod::MEDIA_TYPE_VIDEO)) },
        Prop { key: pod::FORMAT_MEDIA_SUBTYPE, flags: 0, value: Value::One(Scalar::Id(pod::MEDIA_SUBTYPE_RAW)) },
        Prop { key: pod::FORMAT_VIDEO_SIZE, flags: 0, value: size },
        Prop { key: pod::FORMAT_VIDEO_FRAMERATE, flags: 0, value: framerate },
        Prop { key: pod::FORMAT_VIDEO_FORMAT, flags: 0, value: Value::One(Scalar::Id(VideoFormat::Bgra.spa_id())) },
    ];
    Pod::object(pod::OBJECT_FORMAT, pod::PARAM_ENUM_FORMAT, &props)
}

fn buffers(width: u32, height: u32) -> Pod {
    let int = |v: i32| Value::One(Scalar::Int(v));
    let props = [
        Prop { key: pod::BUFFERS_BUFFERS, flags: 0, value: Value::Choice(Choice::Range, vec![Scalar::Int(4), Scalar::Int(2), Scalar::Int(8)]) },
        Prop { key: pod::BUFFERS_BLOCKS, flags: 0, value: int(1) },
        Prop { key: pod::BUFFERS_DATA_TYPE, flags: 0, value: Value::Choice(Choice::Flags, vec![Scalar::Int(1 << SPA_DATA_MEM_FD)]) },
        Prop { key: pod::BUFFERS_SIZE, flags: 0, value: int((width * height * 4) as i32) },
        Prop { key: pod::BUFFERS_STRIDE, flags: 0, value: int((width * 4) as i32) },
        Prop { key: pod::BUFFERS_ALIGN, flags: 0, value: int(16) },
    ];
    Pod::object(pod::OBJECT_PARAM_BUFFERS, pod::PARAM_BUFFERS, &props)
}

struct Producer {
    latest: Arc<Latest>,
    /// The picture fitted to a reader's own size.
    fitted: Vec<u8>,
}

impl StreamHandler for Producer {
    fn state_changed(&mut self, _stream: &StreamRef, state: StreamState, error: Option<String>) {
        self.latest.on_state(state, error);
    }

    fn param_changed(&mut self, stream: &StreamRef, id: u32, format: Option<ObjectPod>) {
        if id != pod::PARAM_FORMAT {
            return;
        }
        if let Some(format) = format {
            // The size this format was agreed for, which a resize since may already have left behind
            let (w, h) = format_size(&format).unwrap_or_else(|| self.latest.size());
            stream.update_params(&[buffers(w, h)]);
            self.latest.ready_width.store(w, Ordering::SeqCst);
            self.latest.ready_height.store(h, Ordering::SeqCst);
            *self.latest.agreed.lock().unwrap_or_else(|e| e.into_inner()) = Some((w, h));
        } else {
            self.latest.ready_width.store(0, Ordering::SeqCst);
            self.latest.ready_height.store(0, Ordering::SeqCst);
        }
    }

    fn process(&mut self, stream: &StreamRef) {
        let Some(ready) = self.latest.ready() else { return };
        // A picture of another size, or none yet after a resize, would leave a short or mismatched buffer
        let (bytes, leave) = self.latest.picture.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let size = self.latest.size();
        if bytes.len() != size.0 as usize * size.1 as usize * 4 {
            return;
        }
        // A reader that fell behind would get the one before now, which can be from before a stop and not hidden, and this one only with the next
        stream.flush();
        let picture = if size == ready {
            &bytes[..]
        } else {
            fit(&bytes, size, ready, &mut self.fitted);
            &self.fitted[..]
        };
        // This cycle can come a while after the sender's own look, and once something began hiding nothing takes the place of what was flushed
        Leave::let_out(leave.as_ref(), || {
            let buffer = stream.dequeue();
            if buffer.is_null() {
                return;
            }
            // SAFETY: the buffer was just dequeued from this stream
            unsafe { fill(buffer, ready, picture) };
            // SAFETY: the buffer was dequeued from this stream and is queued once here
            unsafe { stream.queue(buffer) };
        });
    }

    fn add_buffer(&mut self, _stream: &StreamRef, _buffer: *mut PwBuffer) {}
}

/// The size a negotiated format carries, which PipeWire may hand back wrapped as a choice of one.
fn format_size(format: &ObjectPod) -> Option<(u32, u32)> {
    match format.prop(pod::FORMAT_VIDEO_SIZE)?.value.default_value()? {
        Scalar::Rect(w, h) => Some((w, h)),
        _ => None,
    }
}

/// The picture inside a frame of another size, its shape kept, black bars round it.
fn fit(bgra: &[u8], (w, h): (u32, u32), (width, height): (u32, u32), out: &mut Vec<u8>) {
    out.resize(width as usize * height as usize * 4, 0);
    out.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);
    let (x, y, inner_w, inner_h) = fit_box(w, h, width, height);
    resize_linear_into(bgra, w as usize, h as usize, 4, out, width as usize * 4, (x as usize, y as usize, inner_w as usize, inner_h as usize));
}

/// Writes a picture of this size into a buffer's memory, as much of it as the buffer holds.
///
/// # Safety
/// `buffer` is a live pw_buffer whose pointers are null or valid for what their sizes say.
unsafe fn fill(buffer: *mut PwBuffer, (width, height): (u32, u32), bytes: &[u8]) {
    let stride = width as usize * 4;
    let wanted = stride * height as usize;
    // SAFETY: the buffer is the stream's own, valid until it is queued
    let Some(data) = (unsafe { super::ffi::first_data(buffer) }) else { return };
    // SAFETY: first_data gave a data entry of that buffer
    let data = unsafe { data.read() };
    if data.data.is_null() || data.chunk.is_null() {
        return;
    }
    let n = (data.maxsize as usize).min(wanted).min(bytes.len());
    // The memory and the chunk are shared with the reader, so both are written through pointers
    // SAFETY: data is mapped (MAP_BUFFERS) for maxsize bytes, and the chunk is the buffer's own
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data.data.cast::<u8>(), n);
        (&raw mut (*data.chunk).offset).write_volatile(0);
        (&raw mut (*data.chunk).size).write_volatile(n as u32);
        (&raw mut (*data.chunk).stride).write_volatile(stride as i32);
    }
}

/// A video source in PipeWire's graph, gone when dropped.
pub struct VideoSender {
    connection: Arc<Connection>,
    stream: Stream,
    latest: Arc<Latest>,
}

impl VideoSender {
    /// A source called `description` for BGRA pictures of this size.
    pub fn open(connection: &Arc<Connection>, description: &str, width: u32, height: u32) -> Result<VideoSender, String> {
        VideoSender::open_as(connection, description, description, width, height)
    }

    /// The same with a node made from `key` ("telescope-" and the sanitised key), which programs remember the source by whatever it's called.
    pub fn open_as(connection: &Arc<Connection>, key: &str, description: &str, width: u32, height: u32) -> Result<VideoSender, String> {
        let readable: String = key.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
        // Names that differ only in letters a node name can't hold (accents, other scripts) still get different nodes
        let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        let node = format!("{OWN_NODE}{readable}-{:08x}", hash >> 32);
        let props = [("media.class", "Video/Source"), ("node.name", node.as_str()), ("node.description", description), ("media.role", "Camera")];
        let latest = Arc::new(Latest { streaming: AtomicBool::new(false), error: Mutex::new(None), width: AtomicU32::new(width), height: AtomicU32::new(height), ready_width: AtomicU32::new(0), ready_height: AtomicU32::new(0), agreed: Mutex::new(None), picture: Mutex::default() });
        let config = StreamConfig { name: description, props: &props, direction: PW_DIRECTION_OUTPUT, target: SPA_ID_INVALID, flags: PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_MAP_BUFFERS };
        let stream = Stream::connect(connection, &config, &latest.offers(), Box::new(Producer { latest: latest.clone(), fitted: Vec::new() }))?;
        Ok(VideoSender { connection: connection.clone(), stream, latest })
    }

    /// Calls the source something else where it is: its node and whoever reads it stay.
    pub fn rename(&self, description: &str) {
        self.stream.locked(|stream| stream.update_properties(&[("node.description", description), ("media.name", description)]));
    }

    /// Whether a reader is ready for pictures, or a send needs to report a lost connection or a failed stream.
    pub fn wants_frame(&self) -> bool {
        self.latest.streaming.load(Ordering::SeqCst) || self.connection.is_dead() || self.latest.failure().is_some()
    }

    /// Whether a reader takes pictures now.
    pub fn is_streaming(&self) -> bool {
        self.latest.streaming.load(Ordering::SeqCst)
    }

    /// Why this source no longer works.
    pub fn problem(&self) -> Option<String> {
        if self.connection.is_dead() {
            return Some("PipeWire went away".into());
        }
        self.latest.failure().map(|why| format!("the PipeWire stream failed: {why}"))
    }

    /// Offers the same source at another size, so the node and its id stay. A reader that won't follow gets the picture fitted into its own.
    pub fn resize(&self, width: u32, height: u32) {
        // All under the loop lock, so a cycle never sees the new size with the old picture
        self.stream.locked(|stream| {
            let latest = &self.latest;
            latest.width.store(width, Ordering::SeqCst);
            latest.height.store(height, Ordering::SeqCst);
            *latest.picture.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
            stream.update_params(&latest.offers());
        });
    }

    /// The next picture, `width * height * 4` bytes: it goes out on the cycle this starts.
    pub fn send(&self, bgra: &[u8]) -> Result<(), String> {
        self.check(bgra.len())?;
        self.put(bgra.to_vec(), None);
        Ok(())
    }

    /// send, taking the picture's buffer; what comes back in its place is the buffer of an earlier picture no cycle is still copying, or an empty one. The cycle asks `leave` right before the picture goes.
    pub fn send_buffer(&self, bgra: &mut Vec<u8>, leave: Option<&Leave>) -> Result<(), String> {
        self.check(bgra.len())?;
        let old = self.put(std::mem::take(bgra), leave.cloned());
        *bgra = Arc::try_unwrap(old).unwrap_or_default();
        Ok(())
    }

    fn check(&self, len: usize) -> Result<(), String> {
        if let Some(why) = self.problem() {
            return Err(why);
        }
        let (width, height) = self.latest.size();
        let wanted = width as usize * height as usize * 4;
        if len != wanted {
            return Err(format!("a picture of {len} bytes for a sender of {wanted}"));
        }
        Ok(())
    }

    fn put(&self, bgra: Vec<u8>, leave: Option<Leave>) -> Arc<Vec<u8>> {
        let (old, _) = std::mem::replace(&mut *self.latest.picture.lock().unwrap_or_else(|e| e.into_inner()), (Arc::new(bgra), leave));
        self.stream.trigger_process();
        old
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn latest() -> Latest {
        Latest { streaming: AtomicBool::new(false), error: Mutex::new(None), width: AtomicU32::new(4), height: AtomicU32::new(4), ready_width: AtomicU32::new(0), ready_height: AtomicU32::new(0), agreed: Mutex::new(None), picture: Mutex::default() }
    }

    #[test]
    fn a_stream_error_is_kept_until_the_stream_leaves_it() {
        let l = latest();
        l.on_state(StreamState::Streaming, None);
        assert_eq!(l.failure(), None);
        l.on_state(StreamState::Error, Some("no memory".into()));
        assert_eq!(l.failure().as_deref(), Some("no memory"));
        assert!(!l.streaming.load(Ordering::SeqCst));
        l.on_state(StreamState::Error, None);
        assert!(l.failure().is_some());
        l.on_state(StreamState::Paused, None);
        assert_eq!(l.failure(), None);
    }

    #[test]
    fn a_negotiated_format_says_which_size_it_was_agreed_for() {
        for offered in formats(1280, 720) {
            let format = ObjectPod::parse(&offered.bytes()).unwrap();
            assert_eq!(format_size(&format), Some((1280, 720)));
        }
        // As PipeWire hands an agreed format back
        let size = Prop { key: pod::FORMAT_VIDEO_SIZE, flags: 0, value: Value::Choice(Choice::None, vec![Scalar::Rect(640, 360)]) };
        let agreed = Pod::object(pod::OBJECT_FORMAT, pod::PARAM_FORMAT, &[size]);
        assert_eq!(format_size(&ObjectPod::parse(&agreed.bytes()).unwrap()), Some((640, 360)));
    }

    #[test]
    fn the_size_a_reader_agreed_to_stays_on_offer_after_a_resize_but_not_on_lists() {
        let l = latest();
        let sizes = |l: &Latest| l.offers().iter().map(|p| ObjectPod::parse(&p.bytes()).unwrap().prop(pod::FORMAT_VIDEO_SIZE).unwrap().value.clone()).collect::<Vec<_>>();
        let own = |w, h| Value::One(Scalar::Rect(w, h));
        assert_eq!(sizes(&l), [own(4, 4), own(4, 4)]);
        *l.agreed.lock().unwrap() = Some((4, 4));
        assert_eq!(sizes(&l), [own(4, 4), own(4, 4)]);
        l.width.store(8, Ordering::SeqCst);
        assert_eq!(sizes(&l), [own(8, 4), own(8, 4), Value::Choice(Choice::Range, vec![Scalar::Rect(4, 4); 3])]);
    }

    #[test]
    fn a_picture_of_another_shape_is_fitted_between_black_bars() {
        let mut out = Vec::new();
        fit(&[9; 2 * 4 * 4], (2, 4), (4, 2), &mut out);
        let black = [0, 0, 0, 255];
        for row in out.as_chunks::<16>().0 {
            assert_eq!(row[..], [black, [9; 4], black, black].concat());
        }
    }

    #[test]
    fn a_buffer_with_no_memory_in_it_is_left_alone() {
        let mut spa = super::super::ffi::SpaBuffer { n_metas: 0, n_datas: 0, metas: std::ptr::null_mut(), datas: std::ptr::null_mut() };
        let mut buffer = PwBuffer { buffer: &raw mut spa, user_data: std::ptr::null_mut(), size: 0, requested: 0 };
        // SAFETY: both structs live across the call and hold no memory
        unsafe { fill(&raw mut buffer, (4, 4), &[0; 64]) };
    }
}
