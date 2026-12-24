//! Reading a video node as packed frames: offering the 32-bit RGB formats, taking whichever buffer kind the producer
//! gives (shared memory, or a DMA-BUF it allocated in a layout the CPU can read) and copying the picture out row by row.

use super::connection::Connection;
use super::ffi::{self, PwBuffer, StreamState};
use super::pod::{self, Choice, ObjectPod, Pod, Prop, Scalar, Value};
use super::stream::{Stream, StreamConfig, StreamHandler, StreamRef, PW_DIRECTION_INPUT, PW_STREAM_FLAG_AUTOCONNECT};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// DRM_FORMAT_MOD_LINEAR: rows one after another, which is the only DMA-BUF layout the CPU can read.
const MODIFIER_LINEAR: i64 = 0;
/// How often a wait looks whether the node has gone.
const GONE_CHECK: Duration = Duration::from_millis(250);

/// The packed 32-bit pictures frames come as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoFormat {
    Bgra,
    Rgba,
    Bgrx,
    Rgbx,
}

impl VideoFormat {
    /// What gets asked for, in the order of preference.
    pub const ALL: [VideoFormat; 4] = [VideoFormat::Bgra, VideoFormat::Rgba, VideoFormat::Bgrx, VideoFormat::Rgbx];

    /// The name the byte order goes by: "BGRA", "RGBA", "BGRx" or "RGBx".
    pub fn fourcc(self) -> &'static str {
        match self {
            VideoFormat::Bgra => "BGRA",
            VideoFormat::Rgba => "RGBA",
            VideoFormat::Bgrx => "BGRx",
            VideoFormat::Rgbx => "RGBx",
        }
    }

    /// SPA's number for it (spa_video_format).
    pub fn spa_id(self) -> u32 {
        match self {
            VideoFormat::Rgbx => 7,
            VideoFormat::Bgrx => 8,
            VideoFormat::Rgba => 11,
            VideoFormat::Bgra => 12,
        }
    }

    pub fn from_spa_id(id: u32) -> Option<VideoFormat> {
        VideoFormat::ALL.into_iter().find(|f| f.spa_id() == id)
    }
}

/// One picture: `width * height * 4` bytes, rows packed with no padding.
#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub format: VideoFormat,
    pub data: Vec<u8>,
}

/// A buffer taken off the stream to be read later, with everything the read needs so it never touches the pw_buffer itself.
struct Parked {
    buffer: *mut PwBuffer,
    shot: Shot,
}

// SAFETY: the pointer is only handed back to the stream (with the loop locked), never read through
unsafe impl Send for Parked {}

/// What a buffer held when it was taken: where the picture is and how its rows lie.
struct Shot {
    negotiated: Negotiated,
    /// A descriptor of our own for the buffer's memory, so the copy outlives the stream letting go of the buffer.
    fd: OwnedFd,
    dma_buf: bool,
    map_offset: usize,
    max_size: usize,
    offset: usize,
    stride: usize,
}

/// The buffer a copy is reading: given back to the stream afterwards, unless the stream took it away in the meantime.
struct InFlight {
    buffer: *mut PwBuffer,
    removed: bool,
}

// SAFETY: as Parked
unsafe impl Send for InFlight {}

#[derive(Default)]
struct SlotState {
    /// The newest picture the loop thread has parked, not yet copied out.
    parked: Option<Parked>,
    /// The picture being copied right now on the reader's thread.
    in_flight: Option<InFlight>,
    /// A picture the loop thread had to copy itself (plain memory), ready to hand out.
    frame: Option<VideoFrame>,
    error: Option<String>,
}

#[derive(Default)]
struct Slot {
    state: Mutex<SlotState>,
    arrived: Condvar,
}

impl Slot {
    fn fail(&self, message: String) {
        if let Ok(mut state) = self.state.lock() {
            state.error.get_or_insert(message);
        }
        self.arrived.notify_all();
    }
}

/// What a settled format means for reading buffers.
#[derive(Clone, Copy)]
struct Negotiated {
    width: u32,
    height: u32,
    format: VideoFormat,
}

struct Handler {
    slot: Arc<Slot>,
    negotiated: Option<Negotiated>,
}

fn format_offer(format: VideoFormat, modifiers: bool, only: Option<(u32, u32)>) -> Pod {
    let mut props = vec![
        Prop { key: pod::FORMAT_MEDIA_TYPE, flags: 0, value: Value::One(Scalar::Id(pod::MEDIA_TYPE_VIDEO)) },
        Prop { key: pod::FORMAT_MEDIA_SUBTYPE, flags: 0, value: Value::One(Scalar::Id(pod::MEDIA_SUBTYPE_RAW)) },
        Prop { key: pod::FORMAT_VIDEO_FORMAT, flags: 0, value: Value::One(Scalar::Id(format.spa_id())) },
    ];
    if modifiers {
        // A producer that fixes the modifier itself (libfunnel does) wants the list not fixed here, and the list is linear only
        props.push(Prop { key: pod::FORMAT_VIDEO_MODIFIER, flags: pod::PROP_MANDATORY | pod::PROP_DONT_FIXATE, value: Value::Choice(Choice::Enum, vec![Scalar::Long(MODIFIER_LINEAR), Scalar::Long(MODIFIER_LINEAR)]) });
    }
    let any = Value::Choice(Choice::Range, vec![Scalar::Rect(1280, 720), Scalar::Rect(1, 1), Scalar::Rect(16384, 16384)]);
    props.push(Prop { key: pod::FORMAT_VIDEO_SIZE, flags: 0, value: only.map_or(any, |(w, h)| Value::One(Scalar::Rect(w, h))) });
    props.push(Prop { key: pod::FORMAT_VIDEO_FRAMERATE, flags: 0, value: Value::Choice(Choice::Range, vec![Scalar::Frac(30, 1), Scalar::Frac(0, 1), Scalar::Frac(1000, 1)]) });
    Pod::object(pod::OBJECT_FORMAT, pod::PARAM_ENUM_FORMAT, &props)
}

/// The formats offered: the DMA-BUF kind first, since a producer that can only share DMA-BUFs wants it, then plain memory.
fn format_offers(only: Option<(u32, u32)>) -> Vec<Pod> {
    [true, false].into_iter().flat_map(|modifiers| VideoFormat::ALL.map(|f| format_offer(f, modifiers, only))).collect()
}

/// Whether a format a node offers is one format_offers takes: raw pictures in a byte order that's read, in memory the CPU can read.
pub(super) fn reads(offered: &ObjectPod) -> bool {
    let has = |key: u32, wanted: &dyn Fn(Scalar) -> bool| offered.prop(key).is_none_or(|p| p.value.options().iter().any(|v| wanted(*v)));
    has(pod::FORMAT_MEDIA_TYPE, &|v| v == Scalar::Id(pod::MEDIA_TYPE_VIDEO))
        && has(pod::FORMAT_MEDIA_SUBTYPE, &|v| v == Scalar::Id(pod::MEDIA_SUBTYPE_RAW))
        && has(pod::FORMAT_VIDEO_FORMAT, &|v| matches!(v, Scalar::Id(id) if VideoFormat::from_spa_id(id).is_some()))
        && has(pod::FORMAT_VIDEO_MODIFIER, &|v| v == Scalar::Long(MODIFIER_LINEAR))
}

fn buffers_request(negotiated: Negotiated, dma_buf: bool) -> Pod {
    let int = |v: i32| Value::One(Scalar::Int(v));
    let flags = |mask: u32| Value::Choice(Choice::Flags, vec![Scalar::Int(mask as i32)]);
    let mut props = Vec::new();
    if dma_buf {
        // The producer allocates and says how, so only the kind is asked for
        props.push(Prop { key: pod::BUFFERS_DATA_TYPE, flags: 0, value: flags(1 << ffi::SPA_DATA_DMA_BUF) });
    } else {
        let stride = negotiated.width as i32 * 4;
        props.push(Prop { key: pod::BUFFERS_BUFFERS, flags: 0, value: Value::Choice(Choice::Range, vec![Scalar::Int(4), Scalar::Int(2), Scalar::Int(16)]) });
        props.push(Prop { key: pod::BUFFERS_BLOCKS, flags: 0, value: int(1) });
        props.push(Prop { key: pod::BUFFERS_SIZE, flags: 0, value: Value::Choice(Choice::Range, vec![Scalar::Int(stride * negotiated.height as i32), Scalar::Int(stride * negotiated.height as i32), Scalar::Int(i32::MAX)]) });
        props.push(Prop { key: pod::BUFFERS_STRIDE, flags: 0, value: Value::Choice(Choice::Range, vec![Scalar::Int(stride), Scalar::Int(0), Scalar::Int(i32::MAX)]) });
        props.push(Prop { key: pod::BUFFERS_ALIGN, flags: 0, value: int(16) });
        props.push(Prop { key: pod::BUFFERS_DATA_TYPE, flags: 0, value: flags((1 << ffi::SPA_DATA_MEM_PTR) | (1 << ffi::SPA_DATA_MEM_FD)) });
    }
    Pod::object(pod::OBJECT_PARAM_BUFFERS, pod::PARAM_BUFFERS, &props)
}

impl StreamHandler for Handler {
    fn state_changed(&mut self, _stream: &StreamRef, state: StreamState, error: Option<String>) {
        if state == StreamState::Error {
            self.slot.fail(error.unwrap_or_else(|| "the stream failed".into()));
        }
    }

    fn param_changed(&mut self, stream: &StreamRef, id: u32, format: Option<ObjectPod>) {
        if id != pod::PARAM_FORMAT {
            return;
        }
        let Some(format) = format else {
            self.negotiated = None;
            return;
        };
        let modifier = format.prop(pod::FORMAT_VIDEO_MODIFIER);
        // The producer is still picking a modifier from the list and sends the settled format next
        if modifier.is_some_and(|m| m.flags & pod::PROP_DONT_FIXATE != 0) {
            return;
        }
        let spa_format = format.prop(pod::FORMAT_VIDEO_FORMAT).and_then(|p| p.value.default_value());
        let size = format.prop(pod::FORMAT_VIDEO_SIZE).and_then(|p| p.value.default_value());
        let (Some(Scalar::Id(spa_format)), Some(Scalar::Rect(width, height))) = (spa_format, size) else {
            self.slot.fail("the producer's format has no size".into());
            return;
        };
        let Some(video_format) = VideoFormat::from_spa_id(spa_format) else {
            self.slot.fail(format!("the producer sends a pixel format that isn't read (SPA format {spa_format})"));
            return;
        };
        let dma_buf = modifier.is_some();
        if let Some(Scalar::Long(m)) = modifier.and_then(|m| m.value.default_value()) {
            if m != MODIFIER_LINEAR {
                self.slot.fail(format!("the producer shares pictures in a GPU-only layout (modifier {m:#x}), which can't be read on the CPU"));
                return;
            }
        }
        let negotiated = Negotiated { width, height, format: video_format };
        self.negotiated = Some(negotiated);
        stream.update_params(&[buffers_request(negotiated, dma_buf)]);
    }

    fn remove_buffer(&mut self, _stream: &StreamRef, buffer: *mut PwBuffer) {
        let Ok(mut state) = self.slot.state.lock() else { return };
        // A copy under way owns a descriptor of its own, so it can finish; it just must not give the buffer back
        if let Some(in_flight) = state.in_flight.as_mut().filter(|f| f.buffer == buffer && !f.removed) {
            in_flight.removed = true;
        } else if state.parked.as_ref().is_some_and(|p| p.buffer == buffer) {
            state.parked = None;
        }
    }

    fn process(&mut self, stream: &StreamRef) {
        // The newest buffer is the picture, any older one is given back unread
        let mut newest: *mut PwBuffer = std::ptr::null_mut();
        loop {
            let next = stream.dequeue();
            if next.is_null() {
                break;
            }
            if !newest.is_null() {
                // SAFETY: the buffer was dequeued from this stream and is queued once here
                unsafe { stream.queue(newest) };
            }
            newest = next;
        }
        if newest.is_null() {
            return;
        }
        let Some(negotiated) = self.negotiated else {
            // SAFETY: the buffer was dequeued from this stream and is queued once here
            unsafe { stream.queue(newest) };
            return;
        };
        // This runs with the loop locked, so nothing here may take long: the picture is only noted, and the reader's thread copies it
        // SAFETY: the buffer was dequeued from the stream and stays valid until it is queued again
        match unsafe { take_shot(newest, negotiated) } {
            Ok(Taken::Shot(shot)) => {
                let Ok(mut state) = self.slot.state.lock() else {
                    // SAFETY: the buffer was dequeued from this stream and is queued once here
                    unsafe { stream.queue(newest) };
                    return;
                };
                if let Some(older) = state.parked.replace(Parked { buffer: newest, shot }) {
                    // SAFETY: the buffer was dequeued from this stream and is queued once here
                    unsafe { stream.queue(older.buffer) };
                }
                drop(state);
                self.slot.arrived.notify_all();
            }
            Ok(Taken::Frame(frame)) => {
                // SAFETY: the buffer was dequeued from this stream and is queued once here
                unsafe { stream.queue(newest) };
                if let Ok(mut state) = self.slot.state.lock() {
                    state.frame = Some(frame);
                }
                self.slot.arrived.notify_all();
            }
            Ok(Taken::Nothing) => {
                // SAFETY: the buffer was dequeued from this stream and is queued once here
                unsafe { stream.queue(newest) };
            }
            Err(message) => {
                // SAFETY: the buffer was dequeued from this stream and is queued once here
                unsafe { stream.queue(newest) };
                self.slot.fail(message);
            }
        }
    }
}

enum Taken {
    /// A picture in memory a descriptor leads to, to be copied by the reader.
    Shot(Shot),
    /// A picture in the stream's own memory, which the stream may unmap once the buffer is given back, so it is copied right away.
    Frame(VideoFrame),
    /// The buffer carries no picture this time.
    Nothing,
}

/// Notes where the picture of a dequeued buffer is. Needs a valid dequeued pw_buffer.
unsafe fn take_shot(buffer: *mut PwBuffer, negotiated: Negotiated) -> Result<Taken, String> {
    // SAFETY: the caller hands a dequeued pw_buffer or null, which is turned away here
    let buffer = unsafe { buffer.as_ref() }.ok_or("a buffer is missing")?;
    // SAFETY: a dequeued pw_buffer points at its spa_buffer or holds null
    let spa = unsafe { buffer.buffer.as_ref() }.ok_or("a buffer has no data")?;
    if spa.n_datas == 0 {
        return Ok(Taken::Nothing);
    }
    // SAFETY: datas is null or holds n_datas entries
    let Some(data) = (unsafe { spa.datas.as_ref() }) else { return Ok(Taken::Nothing) };
    let Some(chunk) = std::ptr::NonNull::new(data.chunk) else { return Ok(Taken::Nothing) };
    // The chunk is in memory the producer also maps, so it is read once, by value
    // SAFETY: a non-null chunk is the buffer's own, readable until the buffer is queued again
    let chunk = unsafe { chunk.as_ptr().read_volatile() };
    // A chunk flagged corrupted (bit 0) or empty is no picture
    if chunk.size == 0 || chunk.flags & 1 != 0 {
        return Ok(Taken::Nothing);
    }
    let row = negotiated.width as usize * 4;
    let stride = if chunk.stride > 0 { chunk.stride as usize } else { row };
    let height = negotiated.height as usize;
    if height == 0 {
        return Ok(Taken::Nothing);
    }
    let offset = chunk.offset as usize;
    if row > stride || offset + stride * (height - 1) + row > data.maxsize as usize {
        return Err(format!("a buffer is too small for its picture ({} bytes for {}x{} at stride {})", data.maxsize, negotiated.width, negotiated.height, stride));
    }
    match data.kind {
        ffi::SPA_DATA_MEM_PTR => {
            if data.data.is_null() {
                return Ok(Taken::Nothing);
            }
            let mut packed = vec![0u8; row * height];
            for (y, out) in packed.chunks_exact_mut(row).enumerate() {
                // SAFETY: the bounds check above keeps every row inside the buffer's memory, and out is row bytes of our own
                unsafe { std::ptr::copy_nonoverlapping((data.data as *const u8).add(offset + y * stride), out.as_mut_ptr(), row) };
            }
            Ok(Taken::Frame(VideoFrame { width: negotiated.width, height: negotiated.height, format: negotiated.format, data: packed }))
        }
        ffi::SPA_DATA_MEM_FD | ffi::SPA_DATA_DMA_BUF => {
            let fd = dup_cloexec(data.fd as i32).map_err(|e| format!("a buffer's memory couldn't be held on to ({e})"))?;
            Ok(Taken::Shot(Shot {
                negotiated,
                fd,
                dma_buf: data.kind == ffi::SPA_DATA_DMA_BUF,
                map_offset: data.mapoffset as usize,
                max_size: data.maxsize as usize,
                offset,
                stride,
            }))
        }
        other => Err(format!("a buffer has memory of a kind that isn't read (type {other})")),
    }
}

/// A descriptor of our own for the same open file as `fd`, closed on exec so it can't leak into a child process while it's parked.
fn dup_cloexec(fd: i32) -> std::io::Result<OwnedFd> {
    // SAFETY: F_DUPFD_CLOEXEC only reads the descriptor number, and fails cleanly when it isn't open
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
    if copy < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a fresh descriptor nothing else owns
    Ok(unsafe { OwnedFd::from_raw_fd(copy) })
}

/// What reading a shot came to.
enum Copied {
    Frame(VideoFrame),
    /// The kernel wouldn't sync the DMA-BUF for a CPU read, so the picture can't be trusted and is dropped.
    Skipped(std::io::Error),
    /// The producer's GPU work on the picture hadn't finished when the wait ended, so it wasn't touched.
    Pending,
}

/// Waits for the producer's GPU work on a DMA-BUF shot, only until `until` or until `cancelled` says so. None when the copy can go ahead.
fn fence_gate(shot: &Shot, until: Instant, cancelled: &dyn Fn() -> bool) -> Option<Copied> {
    if !shot.dma_buf {
        return None;
    }
    match wait_for_fence(shot.fd.as_raw_fd(), until, cancelled) {
        Fence::Ready => None,
        Fence::Pending => Some(Copied::Pending),
        Fence::Failed(why) => Some(Copied::Skipped(std::io::Error::other(why))),
    }
}

/// Copies the picture a shot noted out into packed rows, on this thread. Takes no lock of the loop's, and waits for the producer's GPU work
/// only until `until` or until `cancelled` says so.
#[cfg(test)]
fn copy_shot(shot: &Shot, until: Instant, cancelled: &dyn Fn() -> bool) -> Result<Copied, String> {
    match fence_gate(shot, until, cancelled) {
        Some(early) => Ok(early),
        None => copy_memory(shot),
    }
}

/// The thread a DMA-BUF is mapped, synced and read on. The kernel may make the sync wait for the buffer to be moved, which nothing can
/// break off, so the reader thread only waits for the answer with a deadline and the worker is left to finish on its own.
struct CopyWorker {
    jobs: std::sync::mpsc::Sender<Shot>,
    results: std::sync::mpsc::Receiver<Result<Copied, String>>,
}

/// How many worker threads may be alive at once across all consumers, and how many of them one sender may hold. A worker stuck in the kernel
/// can't be stopped, so each one counts until its thread has really exited. A sender that keeps getting stuck, reconnects included, runs
/// into its own limit and leaves room for the others.
const MAX_WORKERS: usize = 4;
const MAX_PER_SENDER: usize = 2;
/// How long a read may take before the source is called stuck.
const STALL_AFTER: Duration = Duration::from_secs(2);

/// Who holds the places for worker threads.
struct Places {
    total: usize,
    per_owner: usize,
    held: Mutex<std::collections::HashMap<String, usize>>,
}

impl Places {
    fn new(total: usize, per_owner: usize) -> Arc<Places> {
        Arc::new(Places { total, per_owner, held: Mutex::new(std::collections::HashMap::new()) })
    }

    /// The places every consumer shares.
    fn shared() -> Arc<Places> {
        static SHARED: std::sync::OnceLock<Arc<Places>> = std::sync::OnceLock::new();
        SHARED.get_or_init(|| Places::new(MAX_WORKERS, MAX_PER_SENDER)).clone()
    }

    /// A place for `owner`, if the total and the owner's own share allow one.
    fn take(self: &Arc<Self>, owner: &str) -> Option<WorkerPlace> {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        let mine = held.get(owner).copied().unwrap_or(0);
        if mine >= self.per_owner || held.values().sum::<usize>() >= self.total {
            return None;
        }
        held.insert(owner.to_string(), mine + 1);
        Some(WorkerPlace { places: self.clone(), owner: owner.to_string() })
    }
}

/// One place, given back when the worker thread exits (or unwinds).
struct WorkerPlace {
    places: Arc<Places>,
    owner: String,
}

impl Drop for WorkerPlace {
    fn drop(&mut self) {
        let mut held = self.places.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = held.get_mut(&self.owner) {
            *n -= 1;
            if *n == 0 {
                held.remove(&self.owner);
            }
        }
    }
}

impl CopyWorker {
    fn start(owner: &str) -> std::io::Result<CopyWorker> {
        CopyWorker::start_with(&Places::shared(), owner, copy_mapped)
    }

    fn start_with(places: &Arc<Places>, owner: &str, copy: impl Fn(&Shot) -> Result<Copied, String> + Send + 'static) -> std::io::Result<CopyWorker> {
        let place = places.take(owner).ok_or_else(|| std::io::Error::other("too many reads of pictures are stuck"))?;
        let (jobs, job_rx) = std::sync::mpsc::channel::<Shot>();
        let (result_tx, results) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("pw-video-copy".into()).spawn(move || {
            let _place = place;
            // Ends once the consumer is dropped, as soon as the copy it may be stuck in lets go
            while let Ok(shot) = job_rx.recv() {
                if result_tx.send(copy(&shot)).is_err() {
                    break;
                }
            }
        })?;
        Ok(CopyWorker { jobs, results })
    }
}

/// Waits for the worker's answer until `until`, looking at `cancelled` between short slices. None when the deadline passed or the wait was
/// cancelled first, with the worker still at it.
fn await_result(results: &std::sync::mpsc::Receiver<Result<Copied, String>>, until: Instant, cancelled: &dyn Fn() -> bool) -> Option<Result<Copied, String>> {
    use std::sync::mpsc::RecvTimeoutError;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        match results.recv_timeout(left.min(FENCE_SLICE)) {
            Ok(result) => return Some(result),
            Err(RecvTimeoutError::Disconnected) => return Some(Err("the thread reading pictures ended".into())),
            Err(RecvTimeoutError::Timeout) if left.is_zero() || cancelled() => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// The buffer the worker is copying: given back when its answer has been taken.
struct Copying {
    buffer: *mut PwBuffer,
}

// SAFETY: as Parked
unsafe impl Send for Copying {}

/// Copies a shot's picture out of its memory: a DMA-BUF through a mapping, a memfd with pread.
#[cfg(test)]
fn copy_memory(shot: &Shot) -> Result<Copied, String> {
    if shot.dma_buf { copy_mapped(shot) } else { copy_read(shot) }
}

/// Reads a memfd shot with pread. A producer may shrink an unsealed memfd at any moment, and a mapping would then raise SIGBUS where pread
/// only comes up short.
fn copy_read(shot: &Shot) -> Result<Copied, String> {
    let Negotiated { width, height, format } = shot.negotiated;
    let row = width as usize * 4;
    let rows = height as usize;
    let span = rows.checked_sub(1).map_or(0, |last| shot.stride * last + row);
    let mut data = vec![0u8; span];
    let file = std::fs::File::from(shot.fd.try_clone().map_err(|e| format!("a buffer's memory couldn't be held on to ({e})"))?);
    std::os::unix::fs::FileExt::read_exact_at(&file, &mut data, (shot.map_offset + shot.offset) as u64).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => "a buffer's memory is smaller than it says".to_string(),
        _ => format!("a buffer couldn't be read ({e})"),
    })?;
    if shot.stride != row {
        for y in 1..rows {
            data.copy_within(y * shot.stride..y * shot.stride + row, y * row);
        }
        data.truncate(row * rows);
    }
    Ok(Copied::Frame(VideoFrame { width, height, format, data }))
}

/// Maps a DMA-BUF shot and copies its rows out, synced for the CPU around the read.
fn copy_mapped(shot: &Shot) -> Result<Copied, String> {
    let Negotiated { width, height, format } = shot.negotiated;
    let length = shot.map_offset + shot.max_size;
    let fd = shot.fd.as_raw_fd();
    // A read past the end of the memory kills the program, so a buffer that says it is bigger than it is gets refused
    // SAFETY: lseek only takes the descriptor's number
    let size = unsafe { libc::lseek(fd, 0, libc::SEEK_END) };
    if size < 0 || (size as u64) < length as u64 {
        return Err(format!("a buffer's memory is smaller than it says ({size} of {length} bytes)"));
    }
    // SAFETY: a read-only shared mapping of the shot's own descriptor, unmapped below
    let map = unsafe { libc::mmap(std::ptr::null_mut(), length, libc::PROT_READ, libc::MAP_SHARED, fd, 0) };
    if map == libc::MAP_FAILED {
        return Err(format!("a buffer couldn't be mapped ({})", std::io::Error::last_os_error()));
    }
    let copied = copy_rows(shot, map.cast::<u8>().wrapping_add(shot.map_offset), fd);
    // SAFETY: the mapping made above, with its length
    unsafe { libc::munmap(map, length) };
    Ok(match copied {
        Ok(data) => Copied::Frame(VideoFrame { width, height, format, data }),
        Err(why) => Copied::Skipped(why),
    })
}

/// Reads the shot's rows from the DMA-BUF mapping `base` points into, synced around the read, packed. Needs the whole shot to lie inside the mapping.
fn copy_rows(shot: &Shot, base: *const u8, fd: i32) -> std::io::Result<Vec<u8>> {
    let Negotiated { width, height, .. } = shot.negotiated;
    let row = width as usize * 4;
    dma_buf_sync(fd, SYNC_START)?;
    let mut packed = vec![0u8; row * height as usize];
    for (y, out) in packed.chunks_exact_mut(row).enumerate() {
        // SAFETY: take_shot checked that every row lies inside max_size, which the mapping covers, and out is row bytes long
        unsafe { copy_from_gpu(base.add(shot.offset + y * shot.stride), out) };
    }
    dma_buf_sync(fd, SYNC_END)?;
    Ok(packed)
}

/// Copies out.len() bytes from src, which may be GPU memory mapped write-combined, where plain loads crawl (about 50 MB/s from a
/// Radeon's VRAM); SSE4.1 streaming loads read it in full lines. Needs src to hold out.len() readable bytes.
unsafe fn copy_from_gpu(src: *const u8, out: &mut [u8]) {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("sse4.1") {
        // SAFETY: the CPU has SSE4.1 and the caller vouches for src
        unsafe { stream_copy(src, out) };
        return;
    }
    // SAFETY: the caller vouches for src
    unsafe { std::ptr::copy_nonoverlapping(src, out.as_mut_ptr(), out.len()) };
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse4.1")]
unsafe fn stream_copy(src: *const u8, out: &mut [u8]) {
    use std::arch::x86_64::{__m128i, _mm_storeu_si128, _mm_stream_load_si128};
    let len = out.len();
    let dst = out.as_mut_ptr();
    let head = src.align_offset(16).min(len);
    // SAFETY: all reads stay below src + len and writes below dst + len, and the streaming loads are 16-byte aligned past head
    unsafe {
        std::ptr::copy_nonoverlapping(src, dst, head);
        let mut i = head;
        while i + 64 <= len {
            let a = _mm_stream_load_si128(src.add(i) as *const __m128i);
            let b = _mm_stream_load_si128(src.add(i + 16) as *const __m128i);
            let c = _mm_stream_load_si128(src.add(i + 32) as *const __m128i);
            let d = _mm_stream_load_si128(src.add(i + 48) as *const __m128i);
            _mm_storeu_si128(dst.add(i) as *mut __m128i, a);
            _mm_storeu_si128(dst.add(i + 16) as *mut __m128i, b);
            _mm_storeu_si128(dst.add(i + 32) as *mut __m128i, c);
            _mm_storeu_si128(dst.add(i + 48) as *mut __m128i, d);
            i += 64;
        }
        while i + 16 <= len {
            _mm_storeu_si128(dst.add(i) as *mut __m128i, _mm_stream_load_si128(src.add(i) as *const __m128i));
            i += 16;
        }
        std::ptr::copy_nonoverlapping(src.add(i), dst.add(i), len - i);
    }
}

/// How long one poll for a fence lasts before the cancellation is looked at again.
const FENCE_SLICE: Duration = Duration::from_millis(20);

/// How waiting for the producer's GPU work came out.
#[derive(Debug, PartialEq)]
enum Fence {
    Ready,
    /// The deadline passed or the wait was cancelled first.
    Pending,
    /// The descriptor reported an error or a hang-up, or polling it failed.
    Failed(String),
}

/// Waits until the producer's pending writes to the DMA-BUF `fd` are done, so the sync that follows has no fence to block on. A sync_file
/// exported from the buffer is polled rather than the buffer itself: closing it drops the kernel's wait on the fence, where a poll of the
/// DMA-BUF keeps the buffer alive until the fence signals. Kernels before 5.20 can't export one, and the DMA-BUF is polled instead.
fn wait_for_fence(fd: i32, until: Instant, cancelled: &dyn Fn() -> bool) -> Fence {
    match export_sync_file(fd) {
        Ok(file) => poll_readable(file.as_raw_fd(), until, cancelled),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTTY | libc::EINVAL)) => poll_readable(fd, until, cancelled),
        Err(e) => Fence::Failed(format!("the fence couldn't be exported ({e})")),
    }
}

/// A sync_file that signals when the DMA-BUF's pending writes are done (DMA_BUF_IOCTL_EXPORT_SYNC_FILE with the read flag).
fn export_sync_file(fd: i32) -> std::io::Result<OwnedFd> {
    // _IOWR('b', 2, struct dma_buf_export_sync_file { __u32 flags; __s32 fd; })
    const DMA_BUF_IOCTL_EXPORT_SYNC_FILE: libc::c_ulong = 0xC008_6202;
    let mut request = [1i32, -1];
    retry_interrupted(|| {
        // SAFETY: the ioctl reads and writes the two 32-bit fields of the request; a descriptor that isn't a DMA-BUF just fails
        unsafe { libc::ioctl(fd, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, request.as_mut_ptr()) }
    })?;
    // SAFETY: the kernel put a new descriptor nothing else owns in the request
    Ok(unsafe { OwnedFd::from_raw_fd(request[1]) })
}

/// Runs a syscall again while it fails with EINTR, and gives its error otherwise.
fn retry_interrupted(mut call: impl FnMut() -> libc::c_int) -> std::io::Result<()> {
    loop {
        if call() >= 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Polls `fd` for readable in slices, each no longer than the time left, looking at the cancellation and the deadline between them.
fn poll_readable(fd: i32, until: Instant, cancelled: &dyn Fn() -> bool) -> Fence {
    loop {
        if cancelled() {
            return Fence::Pending;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Fence::Pending;
        }
        let mut poll = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let millis = left.min(FENCE_SLICE).as_millis().max(1) as libc::c_int;
        // SAFETY: one pollfd that lives through the call, with a timeout of at most the slice
        let got = unsafe { libc::poll(&mut poll, 1, millis) };
        if got < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Fence::Failed(format!("polling the fence failed ({error})"));
        }
        if got == 0 {
            continue;
        }
        if poll.revents & libc::POLLIN != 0 {
            // A signal that came while the wait was being cancelled doesn't count
            return if cancelled() { Fence::Pending } else { Fence::Ready };
        }
        return Fence::Failed(format!("the fence's descriptor failed (events {:#x})", poll.revents));
    }
}

/// DMA_BUF_IOCTL_SYNC's flags for a CPU read.
const SYNC_START: u64 = 1;
const SYNC_END: u64 = 1 | (1 << 2);

/// How often a sync is tried again when the kernel says to.
const SYNC_TRIES: u32 = 100;
/// How many pictures in a row may be dropped for want of a sync before the reader gives up on the producer.
const MAX_SKIPPED: u32 = 30;

/// Tells the kernel the CPU is about to read (or is done reading) a DMA-BUF, which also waits for the producer's pending writes. The
/// kernel may break the wait off (EINTR, EAGAIN), which means ask again.
fn dma_buf_sync(fd: i32, flags: u64) -> std::io::Result<()> {
    // _IOW('b', 0, struct dma_buf_sync)
    const DMA_BUF_IOCTL_SYNC: libc::c_ulong = 0x4008_6200;
    retrying(|| {
        // SAFETY: the ioctl takes a pointer to one u64 of flags, and a descriptor that isn't a DMA-BUF just fails
        if unsafe { libc::ioctl(fd, DMA_BUF_IOCTL_SYNC, &flags as *const u64) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    })
}

/// Runs `call` again while it fails with EINTR or EAGAIN, up to SYNC_TRIES times; any other error ends it.
fn retrying(mut call: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    let mut retries = 0;
    loop {
        match call() {
            Err(e) if retries < SYNC_TRIES && matches!(e.kind(), std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock) => {
                retries += 1;
                std::thread::yield_now();
            }
            result => return result,
        }
    }
}

/// A video node being read.
pub struct VideoConsumer {
    connection: Arc<Connection>,
    node: u32,
    watch_node: bool,
    slot: Arc<Slot>,
    stream: Stream,
    /// How many pictures in a row were dropped because the DMA-BUF couldn't be synced.
    skipped: u32,
    /// Set when the reader is asked to stop, so a wait for the producer ends.
    stop: Option<Arc<AtomicBool>>,
    /// The thread DMA-BUFs are read on, started with the first one.
    worker: Option<CopyWorker>,
    /// The buffer the worker holds, when a read of it outlasted a call of `next`.
    copying: Option<Copying>,
    /// Whose reads the worker's places are counted for: the sender, so a reconnect finds them still taken.
    owner: String,
    /// When the read the worker is stuck on began.
    copying_since: Instant,
    /// Whether the buffer given back last went back to the stream (false when the stream had taken it away).
    kept: std::cell::Cell<bool>,
}

impl VideoConsumer {
    /// Names the sender these pictures belong to, so the limit on stuck reads counts it across reconnects.
    pub fn set_owner(&mut self, owner: &str) {
        self.owner = owner.to_string();
    }

    /// Makes a wait for the producer's GPU work end once `stop` is set.
    pub fn set_stop(&mut self, stop: Arc<AtomicBool>) {
        self.stop = Some(stop);
    }

    /// Starts reading the video node `node` of `connection`. `client` names the stream in PipeWire's graph tools.
    pub fn open(connection: &Arc<Connection>, node: u32, client: &str) -> Result<VideoConsumer, String> {
        VideoConsumer::open_offering(connection, node, client, None)
    }

    /// open, taking pictures of one size only when `only` says it.
    pub(crate) fn open_offering(connection: &Arc<Connection>, node: u32, client: &str, only: Option<(u32, u32)>) -> Result<VideoConsumer, String> {
        let slot = Arc::new(Slot::default());
        let handler = Handler { slot: slot.clone(), negotiated: None };
        let props = [("media.type", "Video"), ("media.category", "Capture"), ("media.role", "Production"), ("media.class", "Stream/Input/Video"), ("node.dont-reconnect", "true")];
        let config = StreamConfig { name: client, props: &props, direction: PW_DIRECTION_INPUT, target: node, flags: PW_STREAM_FLAG_AUTOCONNECT };
        let stream = Stream::connect(connection, &config, &format_offers(only), Box::new(handler))?;
        Ok(VideoConsumer { connection: connection.clone(), node, watch_node: connection.node(node).is_some(), slot, stream, skipped: 0, stop: None, worker: None, copying: None, owner: format!("node {node}"), copying_since: Instant::now(), kept: std::cell::Cell::new(true) })
    }

    /// The next picture that arrives within `timeout`: Ok(None) when nothing came, Err once the node is gone or the stream failed.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<VideoFrame>, String> {
        let deadline = Instant::now() + timeout;
        let broke = || "the frame slot broke".to_string();
        let mut state = self.slot.state.lock().map_err(|_| broke())?;
        loop {
            if self.copying.is_some() && state.in_flight.as_ref().is_none_or(|f| f.removed) {
                // The stream took the buffer a stuck read holds away: that read is let go (its worker ends when the kernel lets it) and the new
                // pool is read by a worker of its own. This comes before any picture is handed out, so the stall ends with the old pool.
                self.copying = None;
                self.worker = None;
                state.in_flight = None;
            }
            if let Some(frame) = state.frame.take() {
                return Ok(Some(frame));
            }
            if self.copying.is_some() {
                if let Some(why) = self.lost(&state) {
                    return Err(why);
                }
            }
            if self.copying.is_some() || state.parked.is_some() {
                let parked = if self.copying.is_none() { state.parked.take() } else { None };
                if let Some(parked) = &parked {
                    state.in_flight = Some(InFlight { buffer: parked.buffer, removed: false });
                }
                drop(state);
                self.kept.set(true);
                let copied = match parked {
                    None => self.settle(deadline),
                    Some(parked) => match fence_gate(&parked.shot, deadline, &|| self.cancelled()) {
                        Some(early) => {
                            self.give_back(parked.buffer);
                            Some(Ok(early))
                        }
                        None if !parked.shot.dma_buf => {
                            let copied = copy_read(&parked.shot);
                            self.give_back(parked.buffer);
                            Some(copied)
                        }
                        None => match self.dispatch(parked) {
                            Ok(()) => self.settle(deadline),
                            Err(message) => Some(Err(message)),
                        },
                    },
                };
                let copied = copied.unwrap_or(Ok(Copied::Pending));
                state = self.slot.state.lock().map_err(|_| broke())?;
                // A picture that finished after the buffer was taken away, the reader was stopped or the stream failed is not published
                let stopping = self.stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst));
                // Whatever a read of a buffer the stream took away came to (a picture, a failed sync, a failed mapping) says nothing about the
                // stream, so it is dropped
                let dropped = !self.kept.get();
                let copied = match copied {
                    Ok(Copied::Pending) => Ok(Copied::Pending),
                    _ if dropped => Ok(Copied::Pending),
                    Ok(Copied::Frame(_)) if stopping || state.error.is_some() => Ok(Copied::Pending),
                    other => other,
                };
                match copied {
                    Ok(Copied::Frame(frame)) => {
                        self.skipped = 0;
                        return Ok(Some(frame));
                    }
                    Ok(Copied::Skipped(why)) => {
                        // This picture is dropped and the next one tried, unless it keeps happening
                        if self.skipped == 0 {
                            log::warn!("A DMA-BUF couldn't be synced for reading, so its picture was dropped: {why}");
                        }
                        self.skipped += 1;
                        if self.skipped >= MAX_SKIPPED {
                            state.error.get_or_insert(format!("the producer's pictures can't be read safely ({why})"));
                        }
                        continue;
                    }
                    // The producer's fence is still pending: the picture is dropped and the read is over, with no other buffer taken first
                    Ok(Copied::Pending) => {
                        if let Some(why) = self.lost(&state) {
                            return Err(why);
                        }
                        // A stuck read whose buffer was taken away is retired at the top of the loop, to read the new pool
                        let retired = self.copying.is_some() && state.in_flight.as_ref().is_none_or(|f| f.removed);
                        if (retired || dropped) && Instant::now() < deadline {
                            continue;
                        }
                        return Ok(None);
                    }
                    Err(message) => {
                        state.error.get_or_insert(message);
                        continue;
                    }
                }
            }
            if let Some(why) = self.lost(&state) {
                return Err(why);
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            state = self.slot.arrived.wait_timeout(state, (deadline - now).min(GONE_CHECK)).map_err(|_| broke())?.0;
        }
    }

    /// Whether a read of a picture has been stuck in the kernel for longer than a healthy one takes.
    pub fn stalled(&self) -> bool {
        self.copying.is_some() && self.copying_since.elapsed() >= STALL_AFTER
    }

    /// Why the reader can't go on: the stream failed, PipeWire went away or the sender's node is gone.
    fn lost(&self, state: &SlotState) -> Option<String> {
        if let Some(error) = state.error.clone() {
            return Some(error);
        }
        if self.connection.is_dead() {
            return Some("PipeWire went away".into());
        }
        if self.watch_node && self.connection.node(self.node).is_none() {
            return Some("the video source is gone".into());
        }
        None
    }

    /// Whether a wait for the producer should end now: the reader is stopping, PipeWire or the stream failed, or the buffer was taken away.
    fn cancelled(&self) -> bool {
        self.stop.as_ref().is_some_and(|s| s.load(Ordering::SeqCst))
            || self.connection.is_dead()
            || self.slot.state.lock().map_or(true, |s| s.error.is_some() || s.in_flight.as_ref().is_none_or(|f| f.removed))
    }

    /// Hands a DMA-BUF shot to the worker thread to be mapped, synced and read.
    fn dispatch(&mut self, parked: Parked) -> Result<(), String> {
        if self.worker.is_none() {
            match CopyWorker::start(&self.owner) {
                Ok(worker) => self.worker = Some(worker),
                Err(e) => {
                    self.give_back(parked.buffer);
                    return Err(format!("the thread reading pictures didn't start ({e})"));
                }
            }
        }
        let worker = self.worker.as_ref().expect("started above");
        if worker.jobs.send(parked.shot).is_err() {
            self.worker = None;
            self.give_back(parked.buffer);
            return Err("the thread reading pictures ended".into());
        }
        self.copying = Some(Copying { buffer: parked.buffer });
        self.copying_since = Instant::now();
        Ok(())
    }

    /// Waits for the worker's answer on the picture it holds and gives its buffer back once there is one. None when the deadline or a
    /// cancellation came first; the worker stays at it and the next call waits on the same read.
    fn settle(&mut self, until: Instant) -> Option<Result<Copied, String>> {
        let result = await_result(&self.worker.as_ref()?.results, until, &|| self.cancelled())?;
        if let Some(copying) = self.copying.take() {
            self.give_back(copying.buffer);
        }
        if matches!(&result, Err(m) if m.starts_with("the thread reading pictures ended")) {
            self.worker = None;
        }
        Some(result)
    }

    /// Hands the buffer that was just copied back to the stream, unless the stream has taken it away since.
    fn give_back(&self, buffer: *mut PwBuffer) {
        // The slot is looked at with the loop locked, so a buffer can't be removed between the look and the queueing
        self.stream.locked(|stream| {
            let removed = match self.slot.state.lock() {
                Ok(mut state) => state.in_flight.take().is_none_or(|f| f.removed),
                Err(_) => true,
            };
            self.kept.set(!removed);
            if !removed {
                // SAFETY: the buffer was dequeued from this stream and is queued once here
                unsafe { stream.queue(buffer) };
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind, Write};
    use std::os::fd::AsFd;

    fn memfd(name: &str, bytes: &[u8]) -> OwnedFd {
        let name = std::ffi::CString::new(name).unwrap();
        // SAFETY: a NUL-terminated name; the flags ask for a close-on-exec descriptor
        let raw = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
        assert!(raw >= 0, "memfd_create failed: {}", Error::last_os_error());
        // SAFETY: a fresh descriptor nothing else owns
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut file = std::fs::File::from(fd.as_fd().try_clone_to_owned().unwrap());
        file.write_all(bytes).unwrap();
        fd
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn pipe() -> (OwnedFd, OwnedFd) {
        let mut fds = [0; 2];
        // SAFETY: a two-int array for pipe2 to fill
        assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
        // SAFETY: fresh descriptors nothing else owns
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    }

    #[test]
    fn a_fence_that_never_signals_is_given_up_on_at_the_deadline() {
        // A pipe nothing writes to polls unreadable, like a DMA-BUF whose producer never signals its fence
        let (read, _write) = pipe();
        let start = Instant::now();
        assert_eq!(poll_readable(read.as_raw_fd(), start + Duration::from_millis(100), &|| false), Fence::Pending);
        assert!(start.elapsed() < Duration::from_secs(1), "the wait overran its deadline: {:?}", start.elapsed());
    }

    #[test]
    fn a_fence_wait_ends_when_cancelled() {
        let (read, _write) = pipe();
        let start = Instant::now();
        assert_eq!(poll_readable(read.as_raw_fd(), start + Duration::from_secs(30), &|| true), Fence::Pending);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_fence_descriptor_that_hangs_up_is_a_failure_not_a_signal() {
        let (read, write) = pipe();
        drop(write);
        assert!(matches!(poll_readable(read.as_raw_fd(), far(), &|| false), Fence::Failed(_)));
    }

    #[test]
    fn a_wait_is_cancelled_even_when_the_fence_signals_at_the_same_time() {
        let (read, write) = pipe();
        std::fs::File::from(write).write_all(&[1]).unwrap();
        assert_eq!(poll_readable(read.as_raw_fd(), far(), &|| true), Fence::Pending);
    }

    #[test]
    fn only_an_interrupted_syscall_is_tried_again() {
        let mut calls = 0;
        let result = retry_interrupted(|| {
            calls += 1;
            // SAFETY: errno is this thread's own, set for the test's fake syscall
            unsafe { *libc::__errno_location() = if calls < 3 { libc::EINTR } else { libc::EIO } };
            -1
        });
        assert_eq!((result.is_err(), calls), (true, 3));
    }

    /// A worker whose copy blocks until the test lets it go, like a sync waiting for the GPU to move a buffer.
    fn stuck_worker() -> (CopyWorker, std::sync::mpsc::Sender<()>) {
        stuck_worker_in(&Places::new(8, 8), "stuck")
    }

    fn stuck_worker_in(places: &Arc<Places>, owner: &str) -> (CopyWorker, std::sync::mpsc::Sender<()>) {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Mutex::new(wait);
        let worker = CopyWorker::start_with(places, owner, move |_| {
            let _ = wait.lock().unwrap().recv();
            Ok(Copied::Frame(VideoFrame { width: 1, height: 1, format: VideoFormat::Bgra, data: vec![0; 4] }))
        })
        .unwrap();
        (worker, release)
    }

    #[test]
    fn a_read_stuck_in_the_kernel_ends_the_wait_at_the_deadline_and_is_picked_up_after() {
        let (worker, release) = stuck_worker();
        let fd = memfd("telescope-stuck-test", &[0u8; 32]);
        worker.jobs.send(shot(fd, true)).unwrap();
        let start = Instant::now();
        assert!(await_result(&worker.results, start + Duration::from_millis(100), &|| false).is_none());
        assert!(start.elapsed() < Duration::from_secs(1), "the wait overran its deadline: {:?}", start.elapsed());
        release.send(()).unwrap();
        assert!(matches!(await_result(&worker.results, far(), &|| false), Some(Ok(Copied::Frame(_)))), "the finished read should be there for the next call");
    }

    #[test]
    fn a_wait_on_a_stuck_read_ends_when_cancelled() {
        let (worker, _release) = stuck_worker();
        worker.jobs.send(shot(memfd("telescope-cancel-test", &[0u8; 32]), true)).unwrap();
        let start = Instant::now();
        assert!(await_result(&worker.results, start + Duration::from_secs(30), &|| true).is_none());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn stuck_workers_are_capped_per_sender_and_overall_and_a_place_frees_when_the_thread_exits() {
        let places = Places::new(4, 2);
        let mut stuck: Vec<_> = (0..2).map(|_| stuck_worker_in(&places, "sender a")).collect();
        let refused = |owner: &str| CopyWorker::start_with(&places, owner, |_| Ok(Copied::Pending)).is_err();
        assert!(refused("sender a"), "a third worker of one sender should be refused");
        stuck.extend((0..2).map(|_| stuck_worker_in(&places, "sender b")));
        assert!(refused("sender c"), "all four places are taken");
        for (worker, release) in stuck {
            worker.jobs.send(shot(memfd("telescope-cap-test", &[0u8; 32]), true)).unwrap();
            // Dropped while stuck: the thread is still alive, so its place isn't free yet
            drop(worker);
            release.send(()).unwrap();
        }
        let start = Instant::now();
        while !places.held.lock().unwrap().is_empty() {
            assert!(start.elapsed() < Duration::from_secs(5), "the workers' places were never given back");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(CopyWorker::start_with(&places, "sender a", |_| Ok(Copied::Pending)).is_ok());
    }

    #[test]
    fn a_worker_that_ended_is_an_error_not_a_hang() {
        let worker = CopyWorker::start_with(&Places::new(4, 4), "x", |_| panic!("the copy broke")).unwrap();
        worker.jobs.send(shot(memfd("telescope-panic-test", &[0u8; 32]), true)).unwrap();
        let result = await_result(&worker.results, far(), &|| false);
        assert!(matches!(result, Some(Err(m)) if m.contains("ended")));
    }

    #[test]
    fn a_fence_that_signals_lets_the_read_go_ahead() {
        let (read, write) = pipe();
        let mut file = std::fs::File::from(write);
        file.write_all(&[1]).unwrap();
        assert_eq!(poll_readable(read.as_raw_fd(), far(), &|| false), Fence::Ready);
    }

    #[test]
    fn a_picture_behind_an_unsignalled_fence_is_left_untouched() {
        let (read, _write) = pipe();
        let start = Instant::now();
        let copied = copy_shot(&shot(read, true), start + Duration::from_millis(60), &|| false).unwrap();
        assert!(matches!(copied, Copied::Pending));
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    fn flags_of(fd: i32) -> i32 {
        // SAFETY: F_GETFD only reads the descriptor's flags
        unsafe { libc::fcntl(fd, libc::F_GETFD) }
    }

    fn shot(fd: OwnedFd, dma_buf: bool) -> Shot {
        Shot { negotiated: Negotiated { width: 4, height: 2, format: VideoFormat::Bgra }, fd, dma_buf, map_offset: 0, max_size: 32, offset: 0, stride: 16 }
    }

    #[test]
    fn a_held_descriptor_is_closed_on_exec_even_when_the_original_is_not() {
        // SAFETY: a plain /dev/null descriptor opened without close-on-exec, owned here
        let plain = unsafe { OwnedFd::from_raw_fd(libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY)) };
        assert_eq!(flags_of(plain.as_raw_fd()) & libc::FD_CLOEXEC, 0, "the test's original should lack close-on-exec");
        let held = dup_cloexec(plain.as_raw_fd()).unwrap();
        assert_ne!(held.as_raw_fd(), plain.as_raw_fd());
        assert_ne!(flags_of(held.as_raw_fd()) & libc::FD_CLOEXEC, 0, "a parked frame's descriptor must not leak into child processes");
        assert!(dup_cloexec(-1).is_err());
    }

    #[test]
    fn a_sync_the_kernel_breaks_off_is_asked_again() {
        for kind in [libc::EINTR, libc::EAGAIN] {
            let mut calls = 0;
            let result = retrying(|| {
                calls += 1;
                if calls < 3 { Err(Error::from_raw_os_error(kind)) } else { Ok(()) }
            });
            assert!(result.is_ok() && calls == 3, "errno {kind}: {result:?} after {calls} calls");
        }
    }

    #[test]
    fn a_sync_that_keeps_being_broken_off_gives_up_and_other_errors_end_it_at_once() {
        let mut calls = 0;
        let result = retrying(|| {
            calls += 1;
            Err(Error::from(ErrorKind::Interrupted))
        });
        assert!(result.is_err());
        assert_eq!(calls, SYNC_TRIES + 1);
        let mut calls = 0;
        let result = retrying(|| {
            calls += 1;
            Err(Error::from_raw_os_error(libc::EINVAL))
        });
        assert_eq!((result.is_err(), calls), (true, 1));
    }

    #[test]
    fn a_dma_buf_that_wont_sync_drops_the_picture_and_still_unmaps() {
        // A memfd is no DMA-BUF, so the sync ioctl fails for good
        let name = format!("telescope-sync-test-{}", std::process::id());
        let fd = memfd(&name, &[7u8; 32]);
        let copied = copy_shot(&shot(fd, true), far(), &|| false).expect("a sync failure isn't an error of the reader");
        assert!(matches!(copied, Copied::Skipped(_)));
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        assert!(!maps.contains(&name), "the mapping was left behind");
    }

    #[test]
    fn a_buffer_that_claims_more_memory_than_it_has_is_refused() {
        // One page, said to be three: reading the third would raise SIGBUS
        let fd = memfd("telescope-short-test", &[0u8; 4096]);
        let shot = Shot { negotiated: Negotiated { width: 1024, height: 3, format: VideoFormat::Bgra }, fd, dma_buf: false, map_offset: 0, max_size: 12288, offset: 0, stride: 4096 };
        assert!(copy_memory(&shot).is_err());
    }

    #[test]
    fn a_memfd_the_producer_shrinks_mid_read_doesnt_crash() {
        // Through a mapping, a read past the new end raises SIGBUS and takes the whole test process down
        let (width, height) = (1024u32, 1024u32);
        let size = (width * height * 4) as i64;
        let fd = memfd("telescope-shrink-test", &vec![1u8; size as usize]);
        let producer = fd.try_clone().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let shrinker = std::thread::spawn({
            let stop = stop.clone();
            move || {
                while !stop.load(Ordering::Relaxed) {
                    for len in [0, size] {
                        // SAFETY: ftruncate only takes the descriptor's number and a length
                        assert_eq!(unsafe { libc::ftruncate(producer.as_raw_fd(), len) }, 0);
                    }
                }
            }
        });
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(500) {
            let shot = Shot { negotiated: Negotiated { width, height, format: VideoFormat::Bgra }, fd: fd.try_clone().unwrap(), dma_buf: false, map_offset: 0, max_size: size as usize, offset: 0, stride: width as usize * 4 };
            let _ = copy_memory(&shot);
        }
        stop.store(true, Ordering::Relaxed);
        shrinker.join().unwrap();
    }

    #[test]
    fn a_memfd_picture_with_padded_rows_is_packed() {
        let bytes: Vec<u8> = (0u8..40).collect();
        let fd = memfd("telescope-stride-test", &bytes);
        let shot = Shot { negotiated: Negotiated { width: 2, height: 3, format: VideoFormat::Bgra }, fd, dma_buf: false, map_offset: 4, max_size: 36, offset: 2, stride: 12 };
        let Copied::Frame(frame) = copy_memory(&shot).unwrap() else { panic!("a padded picture should copy") };
        let rows: Vec<u8> = [6..14, 18..26, 30..38].into_iter().flatten().collect();
        assert_eq!(frame.data, rows);
    }

    #[test]
    fn a_memory_picture_is_copied_row_by_row() {
        let bytes: Vec<u8> = (0u8..32).collect();
        let fd = memfd(&format!("telescope-copy-test-{}", std::process::id()), &bytes);
        let Copied::Frame(frame) = copy_shot(&shot(fd, false), far(), &|| false).unwrap() else { panic!("a plain picture should copy") };
        assert_eq!((frame.width, frame.height), (4, 2));
        assert_eq!(frame.data, bytes);
    }
}
