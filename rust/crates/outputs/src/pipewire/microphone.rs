//! A microphone in PipeWire: a source that asks for its sound whenever an app takes some, so it's at most a cycle behind. PipeWire's own pipe
//! source, which it stands in for, always keeps 171 ms.

use super::ffi::{self, StreamState};
use super::pod::{self, Pod, Prop, Scalar, Value};
use super::{Connection, Stream, StreamConfig, StreamHandler, StreamRef, PW_DIRECTION_OUTPUT, PW_STREAM_FLAG_AUTOCONNECT, SPA_ID_INVALID};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telescope_core::audio::{FillMic, MicDevice, MicDevices};

const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 4;
const BYTES: usize = 2;
/// What one cycle takes when PipeWire doesn't say: 10 ms.
const USUAL: usize = 480;

/// Adds microphones to the PipeWire this computer runs.
pub struct Microphones;

struct Shared {
    fill: Mutex<Option<FillMic>>,
    failed: AtomicBool,
    used: AtomicBool,
}

/// Watches the stream; its cycles run on the real-time thread (Shared::cycle).
struct Watch(Arc<Shared>);

impl StreamHandler for Watch {
    fn state_changed(&mut self, _stream: &StreamRef, state: StreamState, error: Option<String>) {
        if matches!(state, StreamState::Error | StreamState::Unconnected) {
            log::warn!("PipeWire microphone: {}", error.unwrap_or_else(|| "let go".into()));
            self.0.failed.store(true, Ordering::SeqCst);
        }
    }
}

impl Shared {
    /// Fills the buffer an app is waiting for.
    fn cycle(&self, stream: &StreamRef) {
        let buffer = stream.dequeue();
        // SAFETY: a buffer just dequeued from this stream, or null
        if let Some(data) = unsafe { ffi::first_data(buffer) } {
            // SAFETY: the data and its chunk are the buffer's own until it's queued, and a buffer that's there says how much is asked for
            let (data, chunk, asked) = unsafe { (*data, (*data).chunk.as_mut(), (*buffer).requested as usize) };
            let room = if data.data.is_null() { 0 } else { data.maxsize as usize / BYTES };
            let samples = if asked == 0 { USUAL } else { asked }.min(room);
            if samples > 0 {
                self.used.store(true, Ordering::Relaxed);
                // SAFETY: data is mapped (MAP_BUFFERS) for maxsize bytes, aligned for samples, and nobody else has the buffer
                let out = unsafe { std::slice::from_raw_parts_mut(data.data.cast::<i16>(), samples) };
                match self.fill.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    Some(fill) => fill(out),
                    None => out.fill(0),
                }
            }
            if let Some(chunk) = chunk {
                (chunk.offset, chunk.size, chunk.stride) = (0, (samples * BYTES) as u32, BYTES as i32);
            }
        }
        if !buffer.is_null() {
            // SAFETY: dequeued above and not queued since; queueing doesn't run a callback on a stream that isn't the driver
            unsafe { stream.queue(buffer) };
        }
    }
}

struct Microphone {
    shared: Arc<Shared>,
    // Its own connection: on the shared one a camera's picture being copied would hold the sound up
    connection: Arc<Connection>,
    _stream: Stream,
}

impl MicDevices for Microphones {
    fn add(&self, name: &str, label: &str) -> Result<Arc<dyn MicDevice>, String> {
        let connection = Connection::connect()?;
        let shared = Arc::new(Shared { fill: Mutex::new(None), failed: AtomicBool::new(false), used: AtomicBool::new(false) });
        let props = [
            ("media.class", "Audio/Source"), ("node.name", name), ("node.description", label), ("node.virtual", "true"),
            // 10.7 ms at a time (it counts in powers of two) unless whoever records asks for less
            ("node.latency", "512/48000"), ("device.icon-name", "audio-input-microphone"),
            // As PipeWire's pipe source has it, so the system goes on picking the same default microphone
            ("priority.session", "2000"),
            // Without real-time priority (it's handed out to only so many programs) a late answer would cost the app that records this cycle's sound
            ("node.async", "true"),
        ];
        let one = |key, value| Prop { key, flags: 0, value: Value::One(value) };
        let format = Pod::object(pod::OBJECT_FORMAT, pod::PARAM_ENUM_FORMAT, &[
            one(pod::FORMAT_MEDIA_TYPE, Scalar::Id(pod::MEDIA_TYPE_AUDIO)),
            one(pod::FORMAT_MEDIA_SUBTYPE, Scalar::Id(pod::MEDIA_SUBTYPE_RAW)),
            one(pod::FORMAT_AUDIO_FORMAT, Scalar::Id(pod::AUDIO_S16_LE)),
            one(pod::FORMAT_AUDIO_RATE, Scalar::Int(48_000)),
            one(pod::FORMAT_AUDIO_CHANNELS, Scalar::Int(1)),
            Prop { key: pod::FORMAT_AUDIO_POSITION, flags: 0, value: Value::List(vec![Scalar::Id(pod::CHANNEL_MONO)]) },
        ]);
        let config = StreamConfig { name: label, props: &props, direction: PW_DIRECTION_OUTPUT, target: SPA_ID_INVALID,
                                    flags: PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS };
        let stream = {
            let cycles = shared.clone();
            Stream::connect_real_time(&connection, &config, &[format], Box::new(Watch(shared.clone())), Box::new(move |stream| cycles.cycle(stream)))?
        };
        Ok(Arc::new(Microphone { shared, connection, _stream: stream }))
    }
}

impl MicDevice for Microphone {
    fn fill_from(&self, fill: Option<FillMic>) {
        let before = std::mem::replace(&mut *self.shared.fill.lock().unwrap_or_else(|e| e.into_inner()), fill);
        drop(before); // outside the lock: it may take a while to let go of what it holds
    }

    fn alive(&self) -> bool {
        !self.shared.failed.load(Ordering::SeqCst) && !self.connection.is_dead()
    }

    fn refused(&self) -> bool {
        !self.shared.used.load(Ordering::Relaxed) && !self.connection.is_dead()
    }
}
