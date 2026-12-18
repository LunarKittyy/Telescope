//! A fake video producer for tests, negotiating the way libfunnel does (the library behind Spout2PW): one fixed-size
//! format per pixel format, a modifier list the producer fixes itself, DMA-BUF buffers it allocates, a driving stream.

use super::ffi::{self, PwBuffer, SpaData, SPA_DATA_DMA_BUF, SPA_DATA_MEM_FD};
use super::pod::{self, Choice, ObjectPod, Pod, Prop, Scalar, Value};
use super::{Connection, Stream, StreamConfig, StreamHandler, StreamRef, VideoFormat, PW_DIRECTION_OUTPUT, PW_STREAM_FLAG_ALLOC_BUFFERS, PW_STREAM_FLAG_DRIVER, SPA_ID_INVALID};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 4;

/// Where the fake's pictures live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Memory {
    /// Linear DMA-BUFs from the kernel's system heap, as Spout2PW's are.
    DmaBuf,
    /// Plain shared memory the stream allocates.
    MemFd,
}

pub struct SourceSpec {
    /// The stream's name and every property it gets (media.class, node.name, ...).
    pub name: String,
    pub props: Vec<(String, String)>,
    pub width: u32,
    pub height: u32,
    pub format: VideoFormat,
    pub memory: Memory,
}

/// The pixel at (x, y) of the test picture, in the format's byte order: left half one colour, right half another, bottom rows a third.
pub fn test_pixel(format: VideoFormat, width: u32, height: u32, x: u32, y: u32) -> [u8; 4] {
    let (r, g, b) = if y >= height - height / 4 {
        (10, 200, 30)
    } else if x < width / 2 {
        (220, 40, 20)
    } else {
        (20, 60, 230)
    };
    match format {
        VideoFormat::Bgra => [b, g, r, 255],
        VideoFormat::Bgrx => [b, g, r, 0],
        VideoFormat::Rgba => [r, g, b, 255],
        VideoFormat::Rgbx => [r, g, b, 0],
    }
}

/// Fills `rows` rows of `stride` bytes with the test picture.
fn paint(target: &mut [u8], spec: &SourceSpec, stride: usize) {
    for y in 0..spec.height {
        for x in 0..spec.width {
            let at = y as usize * stride + x as usize * 4;
            target[at..at + 4].copy_from_slice(&test_pixel(spec.format, spec.width, spec.height, x, y));
        }
    }
}

fn enum_format(spec: &SourceSpec, fixed_modifier: bool) -> Pod {
    let mut props = vec![
        Prop { key: pod::FORMAT_MEDIA_TYPE, flags: 0, value: Value::One(Scalar::Id(pod::MEDIA_TYPE_VIDEO)) },
        Prop { key: pod::FORMAT_MEDIA_SUBTYPE, flags: 0, value: Value::One(Scalar::Id(pod::MEDIA_SUBTYPE_RAW)) },
        Prop { key: pod::FORMAT_VIDEO_SIZE, flags: 0, value: Value::One(Scalar::Rect(spec.width, spec.height)) },
        Prop { key: pod::FORMAT_VIDEO_FRAMERATE, flags: 0, value: Value::Choice(Choice::Range, vec![Scalar::Frac(30, 1), Scalar::Frac(1, 1), Scalar::Frac(1000, 1)]) },
        Prop { key: pod::FORMAT_VIDEO_FORMAT, flags: 0, value: Value::One(Scalar::Id(spec.format.spa_id())) },
    ];
    if spec.memory == Memory::DmaBuf {
        let flags = if fixed_modifier { pod::PROP_MANDATORY } else { pod::PROP_MANDATORY | pod::PROP_DONT_FIXATE };
        props.push(Prop { key: pod::FORMAT_VIDEO_MODIFIER, flags, value: Value::Choice(Choice::Enum, vec![Scalar::Long(0), Scalar::Long(0)]) });
    }
    Pod::object(pod::OBJECT_FORMAT, pod::PARAM_ENUM_FORMAT, &props)
}

fn buffers(spec: &SourceSpec) -> Pod {
    let int = |v: i32| Value::One(Scalar::Int(v));
    let kind = if spec.memory == Memory::DmaBuf { 1 << SPA_DATA_DMA_BUF } else { 1 << SPA_DATA_MEM_FD };
    let mut props = vec![
        Prop { key: pod::BUFFERS_BUFFERS, flags: 0, value: Value::Choice(Choice::Range, vec![Scalar::Int(4), Scalar::Int(2), Scalar::Int(8)]) },
        Prop { key: pod::BUFFERS_BLOCKS, flags: 0, value: int(1) },
        Prop { key: pod::BUFFERS_DATA_TYPE, flags: 0, value: Value::Choice(Choice::Flags, vec![Scalar::Int(kind)]) },
    ];
    if spec.memory == Memory::MemFd {
        props.push(Prop { key: pod::BUFFERS_SIZE, flags: 0, value: int((spec.width * spec.height * 4) as i32) });
        props.push(Prop { key: pod::BUFFERS_STRIDE, flags: 0, value: int((spec.width * 4) as i32) });
        props.push(Prop { key: pod::BUFFERS_ALIGN, flags: 0, value: int(16) });
    }
    Pod::object(pod::OBJECT_PARAM_BUFFERS, pod::PARAM_BUFFERS, &props)
}

/// A linear buffer of `len` bytes from the system heap.
fn heap_buffer(len: usize) -> Result<OwnedFd, String> {
    #[repr(C)]
    struct Allocation {
        len: u64,
        fd: u32,
        fd_flags: u32,
        heap_flags: u64,
    }
    // _IOWR('H', 0, struct dma_heap_allocation_data)
    const DMA_HEAP_IOCTL_ALLOC: libc::c_ulong = 0xC018_4800;
    let heap = std::fs::OpenOptions::new().read(true).write(true).open("/dev/dma_heap/system").map_err(|e| format!("no DMA-BUF heap to allocate from: {e}"))?;
    let mut request = Allocation { len: len as u64, fd: 0, fd_flags: (libc::O_RDWR | libc::O_CLOEXEC) as u32, heap_flags: 0 };
    // SAFETY: the ioctl fills the Allocation passed, which is repr(C) and matches the kernel's struct
    let result = unsafe { libc::ioctl(heap.as_raw_fd(), DMA_HEAP_IOCTL_ALLOC, &mut request as *mut Allocation) };
    if result < 0 {
        return Err(format!("the DMA-BUF heap refused a buffer: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: the kernel just returned this descriptor, which nothing else owns
    Ok(unsafe { OwnedFd::from_raw_fd(request.fd as i32) })
}

struct Producer {
    spec: Arc<SourceSpec>,
    /// The DMA-BUFs handed to the stream's buffers, by buffer, closed when the buffer goes.
    fds: Vec<(usize, OwnedFd)>,
}

/// Tells the reader how much of the buffer is picture, through pointers since it maps the same memory.
///
/// # Safety
/// The data's chunk must be the live buffer's.
unsafe fn write_chunk(data: &SpaData, size: usize, stride: usize) {
    if data.chunk.is_null() {
        return;
    }
    // SAFETY: the caller's chunk is live
    unsafe {
        (&raw mut (*data.chunk).offset).write_volatile(0);
        (&raw mut (*data.chunk).size).write_volatile(size as u32);
        (&raw mut (*data.chunk).stride).write_volatile(stride as i32);
    }
}

impl StreamHandler for Producer {
    fn param_changed(&mut self, stream: &StreamRef, id: u32, format: Option<ObjectPod>) {
        let (true, Some(format)) = (id == pod::PARAM_FORMAT, format) else { return };
        let modifier = format.prop(pod::FORMAT_VIDEO_MODIFIER);
        if modifier.is_some_and(|m| m.flags & pod::PROP_DONT_FIXATE != 0) {
            // The way libfunnel settles it: pick the modifier and offer the format again with it fixed
            stream.update_params(&[enum_format(&self.spec, true)]);
        } else {
            stream.update_params(&[buffers(&self.spec)]);
        }
    }

    fn add_buffer(&mut self, _stream: &StreamRef, buffer: *mut PwBuffer) {
        if self.spec.memory != Memory::DmaBuf {
            return;
        }
        let stride = (self.spec.width as usize * 4).next_multiple_of(256);
        let len = stride * self.spec.height as usize;
        let Ok(fd) = heap_buffer(len) else { return };
        // SAFETY: a shared writable mapping of the fresh descriptor, unmapped below
        let map = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if map == libc::MAP_FAILED {
            return;
        }
        let mut picture = vec![0u8; len];
        paint(&mut picture, &self.spec, stride);
        // SAFETY: the mapping made above is len bytes, written and unmapped
        unsafe {
            std::ptr::copy_nonoverlapping(picture.as_ptr(), map.cast::<u8>(), len);
            libc::munmap(map, len);
        }
        // SAFETY: the buffer is the stream's own, valid inside this callback
        let Some(entry) = (unsafe { ffi::first_data(buffer) }) else { return };
        // SAFETY: a data entry of that buffer, which only this thread writes here
        let data = unsafe {
            (*entry).kind = SPA_DATA_DMA_BUF;
            (*entry).fd = fd.as_raw_fd() as i64;
            (*entry).mapoffset = 0;
            (*entry).maxsize = len as u32;
            (*entry).data = std::ptr::null_mut();
            entry.read()
        };
        // SAFETY: the data's chunk is the buffer's own
        unsafe { write_chunk(&data, len, stride) };
        self.fds.push((buffer as usize, fd));
    }

    fn remove_buffer(&mut self, _stream: &StreamRef, buffer: *mut PwBuffer) {
        // Only what add_buffer got as far as storing is closed
        self.fds.retain(|(held, _)| *held != buffer as usize);
    }

    fn process(&mut self, stream: &StreamRef) {
        let buffer = stream.dequeue();
        if buffer.is_null() {
            return;
        }
        if self.spec.memory == Memory::MemFd {
            // SAFETY: the buffer is the stream's own, valid until it is queued
            if let Some(entry) = unsafe { ffi::first_data(buffer) } {
                // SAFETY: a data entry of that buffer
                let data = unsafe { entry.read() };
                if !data.data.is_null() {
                    let stride = self.spec.width as usize * 4;
                    let mut picture = vec![0u8; stride * self.spec.height as usize];
                    paint(&mut picture, &self.spec, stride);
                    // SAFETY: data is mapped (MAP_BUFFERS) for maxsize bytes, and the chunk is the buffer's own
                    unsafe {
                        std::ptr::copy_nonoverlapping(picture.as_ptr(), data.data.cast::<u8>(), picture.len().min(data.maxsize as usize));
                        write_chunk(&data, picture.len().min(data.maxsize as usize), stride);
                    }
                }
            }
        }
        // SAFETY: the buffer was dequeued from this stream and is queued once here
        unsafe { stream.queue(buffer) };
    }
}

/// A running fake source, gone when dropped.
pub struct FakeSource {
    stream: Arc<Stream>,
    running: Arc<AtomicBool>,
    ticker: Option<std::thread::JoinHandle<()>>,
}

impl FakeSource {
    /// Err when this machine can't give the buffers the spec asks for (no DMA-BUF heap), so a test can skip.
    pub fn start(connection: &Arc<Connection>, spec: SourceSpec) -> Result<FakeSource, String> {
        if spec.memory == Memory::DmaBuf {
            heap_buffer(4096)?;
        }
        let spec = Arc::new(spec);
        let props: Vec<(&str, &str)> = spec.props.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        // The application allocates the DMA-BUFs itself, and shared memory is left to the stream
        let flags = PW_STREAM_FLAG_DRIVER | PW_STREAM_FLAG_MAP_BUFFERS | if spec.memory == Memory::DmaBuf { PW_STREAM_FLAG_ALLOC_BUFFERS } else { 0 };
        let config = StreamConfig { name: &spec.name, props: &props, direction: PW_DIRECTION_OUTPUT, target: SPA_ID_INVALID, flags };
        let stream = Arc::new(Stream::connect(connection, &config, &[enum_format(&spec, false)], Box::new(Producer { spec: spec.clone(), fds: Vec::new() }))?);
        let running = Arc::new(AtomicBool::new(true));
        let ticker = {
            let (stream, running) = (stream.clone(), running.clone());
            std::thread::spawn(move || {
                while running.load(Ordering::SeqCst) {
                    stream.trigger_process();
                    std::thread::sleep(Duration::from_millis(33));
                }
            })
        };
        Ok(FakeSource { stream, running, ticker: Some(ticker) })
    }
}

impl Drop for FakeSource {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(ticker) = self.ticker.take() {
            let _ = ticker.join();
        }
        let _ = &self.stream;
    }
}
