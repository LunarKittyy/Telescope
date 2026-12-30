//! Network streams (RTSP, SRT, RTMP and what the streams crate downloads over HTTP) read through libavformat as H.264 or H.265 access units in Annex B, with the first sound track that
//! can be played going to a `SoundSink`. The other tracks are left out. What arrives is untrusted: sizes, probing and waiting all have limits and
//! `FeedStopper::stop` ends a blocked read from another thread.

use crate::ffmpeg::err_text;
use crate::rtmp;
use crate::sound::{self, Sound};
use ffmpeg_sys_next as ff;
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::ErrorKind;
use std::net::TcpListener;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use telescope_core::audio::{SoundSink, WaitingSound, ONE_CLOCK_NS, SOUND_LEAD_NS};
use telescope_core::frame_rate::{FrameRate, SharedRate};
use telescope_core::h264::{self, Config, Converter, Refusal, Standard};
use telescope_core::media::{ByteStream, Codec, Container, FeedEnd, FeedStopper, NetworkError, NetworkNotes, NetworkStream, OpenStop, Packet, StreamBytes, VideoFeed};
use telescope_core::time::monotonic_ns;

mod paced;

/// Connecting to a camera and asking it for its stream (RTSP).
const CONNECT_TIME: Duration = Duration::from_secs(10);
/// How long an RTSP camera may take over one answer.
const RTSP_QUIET: Duration = Duration::from_secs(5);
/// From a sender being connected to knowing the stream's parameters.
const PROBE_TIME: Duration = Duration::from_secs(10);
/// A running stream with no picture for this long counts as lost.
const STALL_TIME: Duration = Duration::from_secs(5);
/// From the stream being known to its first keyframe.
const FIRST_KEYFRAME_TIME: Duration = Duration::from_secs(20);
/// What a lost RTSP stream gets to say goodbye in.
const CLOSE_TIME: Duration = Duration::from_secs(1);
/// One access unit. A 4K keyframe at a high bit rate is well under this.
pub(crate) const MAX_PACKET: usize = 16 * 1024 * 1024;
/// The most FFmpeg may ask for at once, in the whole program from the first stream on. Four times a packet, or a picture of 64 megapixels.
pub(crate) const MAX_ALLOC: usize = 64 * 1024 * 1024;
/// An RTMP sender that connects but doesn't finish the handshake in this time is dropped, so it can't keep the real one out.
const HANDSHAKE_TIME: Duration = Duration::from_secs(4);
/// How long a stream of ours that was stopped may take to let go of its port.
const LET_GO_TIME: Duration = Duration::from_secs(3);
/// What FFmpeg may read, wait for and hold before it has to give its parameters: bytes, microseconds, frames and packets.
const PROBE_BYTES: &str = "2000000";
const PROBE_MICROS: &str = "5000000";
const PROBE_FRAMES: &str = "5";
const PROBE_PACKETS: &str = "500";
/// How long FFmpeg may hold packets to put them in order, in microseconds.
const MAX_DELAY_MICROS: &str = "500000";
/// What FFmpeg asks for at a time of a stream somebody else downloads.
const READ_BUFFER: usize = 32 * 1024;
/// Tracks a sender may announce.
const MAX_STREAMS: &str = "16";
/// A new configuration (RTMP sequence header sent again) is a few hundred bytes; this is far more.
const MAX_EXTRADATA: usize = 256 * 1024;

/// Sound that comes up to this long after its picture is left alone, since holding pictures adds delay for everyone.
const LATE_ALLOWED_NS: i64 = 30_000_000;
/// The most a picture is held for its sound; the reader waits no longer than this either.
const MAX_PICTURE_HOLD_NS: i64 = 240_000_000;
/// How much the hold changes from one picture to the next, too little to see.
const HOLD_STEP_NS: i64 = 3_000_000;
/// Pictures over which the latest sound counts, a few seconds.
const LATE_WINDOW: usize = 90;

/// What the interrupt callback and `FeedStopper` share. FFmpeg calls the callback from inside its blocking calls (connect,
/// accept, read) on the thread that made them.
#[derive(Default)]
struct Control {
    stopped: Arc<AtomicBool>,
    timed_out: AtomicBool,
    /// Monotonic nanoseconds after which a blocking call gives up; 0 for never.
    deadline_ns: AtomicU64,
    /// Ends the download of a stream that comes from outside FFmpeg.
    download: OnceLock<Arc<dyn FeedStopper>>,
}

impl Control {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(download) = self.download.get() {
            download.stop();
        }
    }

    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn wait_at_most(&self, time: Duration) {
        self.deadline_ns.store(monotonic_ns() + time.as_nanos() as u64, Ordering::Release);
    }

    fn wait_for_ever(&self) {
        self.deadline_ns.store(0, Ordering::Release);
    }

    /// One with time limits of its own that stops along with this one.
    fn beside(&self) -> Arc<Control> {
        Arc::new(Control { stopped: self.stopped.clone(), ..Control::default() })
    }

    fn callback(self: &Arc<Self>) -> ff::AVIOInterruptCB {
        ff::AVIOInterruptCB { callback: Some(interrupt), opaque: Arc::as_ptr(self) as *mut c_void }
    }
}

unsafe extern "C" fn interrupt(opaque: *mut c_void) -> c_int {
    // SAFETY: opaque is the Control the input keeps alive for as long as FFmpeg can call this
    let control = &*(opaque as *const Control);
    if control.stopped() {
        return 1;
    }
    let deadline = control.deadline_ns.load(Ordering::Acquire);
    if deadline != 0 && monotonic_ns() >= deadline {
        control.timed_out.store(true, Ordering::Release);
        return 1;
    }
    0
}

/// FFmpeg's name for the demuxer that reads RTSP.
const RTSP: &CStr = c"rtsp";

thread_local! {
    /// How many times FFmpeg found RTP packets missing on this thread since `losses` was last asked.
    static LOSSES: Cell<u32> = const { Cell::new(0) };
}

/// FFmpeg gives a picture with a piece missing like any other and only says so in its log, from inside the read.
unsafe extern "C" fn hear_loss<V>(from: *mut c_void, level: c_int, format: *const c_char, values: V) {
    if !format.is_null() && CStr::from_ptr(format).to_bytes().starts_with(b"RTP: missed ") {
        LOSSES.set(LOSSES.get().saturating_add(1));
    }
    // SAFETY: the same function with its last argument, a va_list, named by the type the bindings have for it on this system
    let print: unsafe extern "C" fn(*mut c_void, c_int, *const c_char, V) = std::mem::transmute(ff::av_log_default_callback as *const ());
    print(from, level, format, values);
}

fn losses() -> u32 {
    LOSSES.take()
}

/// Which pictures a lost packet broke. FFmpeg reads one packet at a time, so it's the picture the read gave, or the one after it.
#[derive(Default)]
struct Broken {
    /// Packets were lost and no picture came since.
    here: bool,
    /// The picture before this one was the broken one, unless the beginning of this one is what's missing.
    next: bool,
    /// When the last sound was recorded and how long after the one before it.
    sound: Option<(i64, i64)>,
}

impl Broken {
    /// Sound recorded at `time` came, with `losses` on the way to it. Its own loss is no business of the picture.
    fn sound(&mut self, time: i64, losses: u32) {
        let step = self.sound.map_or(0, |(last, _)| time.saturating_sub(last));
        let gap = self.sound.is_some_and(|(_, usual)| usual > 0 && step > usual + usual / 2);
        self.here |= losses > u32::from(gap);
        self.sound = Some((time, if gap { self.sound.map_or(0, |(_, usual)| usual) } else { step }));
    }

    /// Whether the picture that came, with `losses` on the way to it, is one to leave out.
    fn picture(&mut self, standard: Standard, data: &[u8], losses: u32) -> bool {
        let (here, next) = (std::mem::take(&mut self.here) || losses > 0, std::mem::take(&mut self.next));
        self.next = here;
        here || next && !standard.has_first_slice(data)
    }
}

struct Stopper(Arc<Control>);

impl FeedStopper for Stopper {
    fn stop(&self) {
        self.0.stop();
    }
}

/// How many streams FFmpeg has open, with those whose reader was dropped and that close on their own thread.
static OPEN: Mutex<usize> = Mutex::new(0);
static ONE_CLOSED: Condvar = Condvar::new();

/// Waits at most this long until every stream is closed, and says whether they are.
pub(crate) fn wait_until_closed(limit: Duration) -> bool {
    let open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
    *ONE_CLOSED.wait_timeout_while(open, limit, |open| *open > 0).unwrap_or_else(PoisonError::into_inner).0 == 0
}

/// An opened libavformat input and what keeps it valid.
struct Input {
    ctx: *mut ff::AVFormatContext,
    /// The connection a listening stream is opened on first. Waiting for the sender has no time limit and probing has.
    io: *mut ff::AVIOContext,
    /// Where `io` gets its bytes, when that isn't a connection of FFmpeg's.
    download: Option<Box<Download>>,
    control: Arc<Control>,
    /// The port it listens on. Dropped after the connection is closed.
    port: Option<Held>,
}

/// The ports our streams listen on, and since when those that did are free.
static PORTS: Mutex<BTreeMap<u16, Option<Instant>>> = Mutex::new(BTreeMap::new());

/// A port one of our streams has.
struct Held(u16);

impl Held {
    /// Has `bind` take the port. A stream of ours that was just stopped still has it for a moment, which is waited for.
    fn take<T>(port: u16, control: &Control, bind: impl Fn() -> std::io::Result<T>) -> Result<(T, Held), NetworkError> {
        let began = Instant::now();
        loop {
            let mut ports = PORTS.lock().unwrap_or_else(PoisonError::into_inner);
            let its = ports.get(&port).copied();
            // One of ours may have the port and not listen yet, so a bind that works would take it away
            let bound = if its == Some(None) { Err(ErrorKind::AddrInUse.into()) } else { bind() };
            let ours = its.is_some_and(|free| free.is_none_or(|at| at.elapsed() < LET_GO_TIME));
            match bound {
                Ok(bound) => {
                    ports.insert(port, None);
                    return Ok((bound, Held(port)));
                }
                Err(_) if control.stopped() => return Err(NetworkError::Stopped),
                Err(e) if e.kind() != ErrorKind::AddrInUse => return Err(NetworkError::Failed(format!("couldn't listen for the stream: {e}"))),
                Err(_) if !ours || began.elapsed() >= LET_GO_TIME => return Err(NetworkError::PortInUse(port)),
                Err(_) => {}
            }
            drop(ports);
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        PORTS.lock().unwrap_or_else(PoisonError::into_inner).insert(self.0, Some(Instant::now()));
    }
}

impl Input {
    fn new(download: Option<Box<Download>>, control: Arc<Control>) -> Input {
        *OPEN.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Input { ctx: ptr::null_mut(), io: ptr::null_mut(), download, control, port: None }
    }

    fn close(&mut self) {
        // A camera is told goodbye but never for long
        self.control.wait_at_most(CLOSE_TIME);
        // SAFETY: both pointers are ours and the callback's Control is alive in self.control
        unsafe {
            ff::avformat_close_input(&mut self.ctx);
            if self.io.is_null() {
                return;
            }
            if self.download.is_some() {
                ff::av_freep(&mut (*self.io).buffer as *mut *mut u8 as *mut c_void);
                ff::avio_context_free(&mut self.io);
            } else {
                ff::avio_closep(&mut self.io);
            }
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.close();
        *OPEN.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        ONE_CLOSED.notify_all();
    }
}

impl Input {
    /// Reads the next packet. FFmpeg remembers every fragment of an MP4 stream until it's told that one is where the stream begins.
    unsafe fn read(&mut self, packet: *mut ff::AVPacket) -> c_int {
        if self.download.as_ref().and_then(|d| d.boxes.as_ref()).is_some_and(Boxes::between_fragments) && (*self.io).buf_ptr >= (*self.io).buf_end {
            (*self.io).pos = 0;
        }
        ff::av_read_frame(self.ctx, packet)
    }

    /// What a failed call is reported as: the download's own words where it was at fault.
    fn failed(&self, what: &str, code: c_int) -> NetworkError {
        match self.download.as_ref().and_then(|d| d.error.as_ref()) {
            Some(why) => NetworkError::Failed(why.clone()),
            None => failed(what, code),
        }
    }
}

/// Bytes the streams crate downloads, on their way into FFmpeg.
struct Download {
    bytes: Box<dyn StreamBytes>,
    control: Arc<Control>,
    /// Why the last read failed, which FFmpeg's codes can't say.
    error: Option<String>,
    /// Where an MP4 stream is among its boxes; None for the others.
    boxes: Option<Boxes>,
}

/// How far into an MP4 stream's outermost boxes it has been read.
#[derive(Default)]
struct Boxes {
    /// Bytes until the box being read ends.
    left: u64,
    /// Fragments whose pictures and sound haven't been read yet.
    open: i64,
}

impl Boxes {
    /// Reads no further than the end of the box, so nothing of the next one waits in FFmpeg's buffer.
    fn read(&mut self, from: &mut dyn std::io::Read, into: &mut [u8]) -> std::io::Result<usize> {
        if self.left > 0 {
            let most = into.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
            let got = from.read(&mut into[..most])?;
            self.left -= got as u64;
            return Ok(got);
        }
        use std::io::Read as _;
        let mut header = Vec::new();
        (&mut *from).take(8).read_to_end(&mut header)?;
        if header.starts_with(&[0, 0, 0, 1]) {
            (&mut *from).take(8).read_to_end(&mut header)?;
        }
        let size = match header[..] {
            [a, b, c, d, _, _, _, _] => u64::from(u32::from_be_bytes([a, b, c, d])),
            [_, _, _, _, _, _, _, _, ref long @ ..] => long.try_into().map_or(0, u64::from_be_bytes),
            _ => 0,
        };
        // One without a size, or with one that makes no sense, goes on to the end
        self.left = size.checked_sub(header.len() as u64).unwrap_or(u64::MAX);
        self.open += match header.get(4..8) {
            Some(b"moof") => 1,
            Some(b"mdat") => -1,
            _ => 0,
        };
        into[..header.len()].copy_from_slice(&header);
        Ok(header.len())
    }

    /// Whether everything FFmpeg knows of has been read, so it could as well start over here.
    fn between_fragments(&self) -> bool {
        self.left == 0 && self.open <= 0
    }
}

unsafe extern "C" fn read_download(opaque: *mut c_void, buf: *mut u8, size: c_int) -> c_int {
    // SAFETY: opaque is the Download the input keeps alive for as long as FFmpeg can call this, on the one thread that reads it
    let download = &mut *(opaque as *mut Download);
    if interrupt(Arc::as_ptr(&download.control) as *mut c_void) != 0 {
        return ff::AVERROR_EXIT;
    }
    let into = std::slice::from_raw_parts_mut(buf, size.max(0) as usize);
    // A panic can't cross into C
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &mut download.boxes {
        Some(boxes) => boxes.read(&mut download.bytes, into),
        None => download.bytes.read(into),
    })) {
        Ok(Ok(0)) => ff::AVERROR_EOF,
        Ok(Ok(got)) => got as c_int,
        Ok(Err(why)) => {
            download.error = Some(why.to_string());
            ff::AVERROR_EXTERNAL
        }
        Err(_) => ff::AVERROR_BUG,
    }
}

struct Dict(*mut ff::AVDictionary);

impl Dict {
    fn new(entries: &[(&str, String)]) -> Dict {
        let mut dict = Dict(ptr::null_mut());
        for (key, value) in entries {
            let (key, value) = (CString::new(*key).unwrap(), CString::new(value.as_str()).unwrap());
            // SAFETY: valid C strings, copied by FFmpeg
            unsafe { ff::av_dict_set(&mut dict.0, key.as_ptr(), value.as_ptr(), 0) };
        }
        dict
    }

    /// Options FFmpeg didn't take: a name this build doesn't know.
    fn left_over(&self) -> Vec<String> {
        let mut keys = Vec::new();
        let mut entry: *const ff::AVDictionaryEntry = ptr::null();
        // SAFETY: walks the dictionary's own entries
        unsafe {
            loop {
                entry = ff::av_dict_iterate(self.0, entry);
                if entry.is_null() {
                    break;
                }
                keys.push(std::ffi::CStr::from_ptr((*entry).key).to_string_lossy().into_owned());
            }
        }
        keys
    }
}

impl Drop for Dict {
    fn drop(&mut self) {
        // SAFETY: the dictionary is ours (or null)
        unsafe { ff::av_dict_free(&mut self.0) };
    }
}

/// How a listening stream takes its sender: on a connection of its own, opened first.
enum Connection {
    Srt { port: u16 },
    Rtmp { port: u16 },
}

/// What to open and how.
struct Target {
    url: String,
    /// The demuxer, named so nothing is probed for.
    format: &'static str,
    connection: Option<Connection>,
    /// Options for the demuxer.
    options: Vec<(&'static str, String)>,
}

/// What RTSP media travels on: the control connection (TCP, the first choice) or UDP ports of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Tcp,
    Udp,
}

impl Transport {
    fn option(self) -> &'static str {
        match self {
            Transport::Tcp => "tcp",
            Transport::Udp => "udp",
        }
    }

    fn other(self) -> Transport {
        match self {
            Transport::Tcp => Transport::Udp,
            Transport::Udp => Transport::Tcp,
        }
    }
}

/// FFmpeg's errno for "unsupported protocol", which it answers a SETUP with 461 Unsupported Transport with (its own value on Windows).
#[cfg(not(windows))]
const EPROTONOSUPPORT: c_int = libc::EPROTONOSUPPORT;
#[cfg(windows)]
const EPROTONOSUPPORT: c_int = 135;

/// Whether an RTSP open that failed with this FFmpeg code (negated errno or tag) means the camera won't take the transport asked for
/// and the other one is worth a try: the SETUP was answered 461, or with a transport that isn't the one asked for (FFmpeg calls that
/// invalid data). A refused connection, a wrong password, a missing path, a timeout and a stop are no business of the transport.
fn refuses_transport(code: c_int, stopped: bool, timed_out: bool) -> bool {
    !stopped && !timed_out && (code == -EPROTONOSUPPORT || code == ff::AVERROR_INVALIDDATA)
}

/// Whether an RTSP open that failed with this code may work without asking for the sound: the camera turned down one of its requests.
fn may_refuse_sound(code: c_int) -> bool {
    [ff::AVERROR_HTTP_BAD_REQUEST, ff::AVERROR_HTTP_NOT_FOUND, ff::AVERROR_HTTP_OTHER_4XX, ff::AVERROR_HTTP_SERVER_ERROR].contains(&code)
}

/// What every stream is opened with.
fn limits() -> Vec<(&'static str, String)> {
    // Without discardcorrupt, which would drop a damaged picture before `next` can hold the last good one until a keyframe
    [("fflags", "+nobuffer"), ("probesize", PROBE_BYTES), ("analyzeduration", PROBE_MICROS), ("fpsprobesize", PROBE_FRAMES), ("max_probe_packets", PROBE_PACKETS), ("max_delay", MAX_DELAY_MICROS), ("max_streams", MAX_STREAMS)]
        .iter().map(|(k, v)| (*k, v.to_string())).collect()
}

fn target(stream: &NetworkStream, transport: Transport, sound: bool) -> Target {
    let mut options = limits();
    match stream {
        NetworkStream::Rtsp { url } => {
            // Media goes over the control connection unless the camera refuses that, and it has no business with other kinds of address
            options.extend([
                ("rtsp_transport", transport.option().into()),
                ("allowed_media_types", if sound { "video+audio" } else { "video" }.into()),
                ("timeout", RTSP_QUIET.as_micros().to_string()),
                ("protocol_whitelist", "rtsp,tcp,rtp,udp".into()),
                ("format_whitelist", "rtsp".into()),
            ]);
            Target { url: url.clone(), format: "rtsp", connection: None, options }
        }
        NetworkStream::SrtListen { port } => {
            options.push(("format_whitelist", "mpegts".into()));
            Target { url: format!("srt://0.0.0.0:{port}?mode=listener"), format: "mpegts", connection: Some(Connection::Srt { port: *port }), options }
        }
        // Downloaded by the streams crate, which opens it with open_bytes
        NetworkStream::Http { .. } => Target { url: String::new(), format: "mjpeg", connection: None, options: Vec::new() },
        NetworkStream::RtmpListen { port } => {
            options.push(("format_whitelist", "flv".into()));
            Target { url: format!("rtmp://0.0.0.0:{port}"), format: "flv", connection: Some(Connection::Rtmp { port: *port }), options }
        }
    }
}

/// One packet as read, copied out of FFmpeg's.
struct Read {
    ours: bool,
    corrupt: bool,
    /// What its track is in by now.
    codec: ff::AVCodecID,
    size: usize,
    data: Option<Vec<u8>>,
    /// A new configuration that came with it, when it is a size worth reading.
    extradata: Option<Vec<u8>>,
    extradata_size: usize,
}

pub struct NetFeed {
    input: Input,
    packet: *mut ff::AVPacket,
    video: c_int,
    converter: Converter,
    /// Where a picture that grows too large is noted for the source's card.
    notes: NetworkNotes,
    first_keyframe_by: u64,
    last_picture: u64,
    /// When that picture is due on the stream's own clock, in nanoseconds.
    picture_time: Option<i64>,
    /// How long it may go without a picture.
    patience: Duration,
    end: Option<FeedEnd>,
    /// The sender's rate, as it says and as its pictures show.
    rate: FrameRate,
    stated: Option<f64>,
    sound: Option<Track>,
    /// Only for RTSP, the one stream here that FFmpeg puts together from RTP packets.
    broken: Option<Broken>,
}

/// The sound of a stream on its way to who listens.
struct Track {
    sink: Box<dyn SoundSink>,
    /// The stream's track it's read from: the first that sends sound Telescope can play.
    index: Option<c_int>,
    /// Made when someone listens; None inside when the track can't be decoded.
    decoder: Option<Option<Sound>>,
    /// A track that can't be played was noted in the log.
    said: bool,
    to: To,
}

/// Where a track's decoded sound goes.
enum To {
    /// To who listens, once its picture is there.
    Waiting(Waiting),
    /// To the queue of a stream that is played at its own speed, under this round.
    Line(Arc<paced::Line>, u32),
}

/// Sound that waits for its picture, and how long pictures wait for sound that comes after them.
#[derive(Default)]
struct Waiting {
    sound: WaitingSound,
    /// How far behind the newest picture sound came lately, the latest one before each picture.
    late: VecDeque<i64>,
    /// The same since the last picture.
    latest: i64,
    /// How long pictures wait for their sound, for senders that collect sound into big packets.
    hold: i64,
}

impl Waiting {
    /// Sound recorded at `time` arrived `now`.
    fn arrived(&mut self, time: Option<i64>, now: u64, pcm: Vec<u8>) {
        if let (Some(sound), Some(picture)) = (time, self.sound.newest_picture()) {
            let late = picture.saturating_sub(sound);
            if late <= ONE_CLOCK_NS {
                self.latest = self.latest.max(late);
            }
        }
        self.sound.arrived(time, now, pcm);
    }

    /// A picture arrived `now`: how long it should wait for its sound.
    fn picture(&mut self, time: Option<i64>, now: u64) {
        self.sound.picture(time, now);
        self.late.push_back(std::mem::take(&mut self.latest));
        if self.late.len() > LATE_WINDOW {
            self.late.pop_front();
        }
        let late = self.late.iter().copied().max().unwrap_or(0);
        let wanted = if late <= LATE_ALLOWED_NS { 0 } else { late.min(MAX_PICTURE_HOLD_NS) };
        self.hold += (wanted - self.hold).clamp(-HOLD_STEP_NS, HOLD_STEP_NS);
    }
}

impl Track {
    /// Takes in a packet that isn't the picture's.
    ///
    /// # Safety
    /// ctx is the open input the packet was just read from.
    unsafe fn take(&mut self, ctx: *mut ff::AVFormatContext, packet: *mut ff::AVPacket) {
        let index = (*packet).stream_index;
        if self.index.is_some_and(|ours| ours != index) {
            return;
        }
        let st = *(*ctx).streams.add(index as usize);
        let par = (*st).codecpar;
        if (*par).codec_type != ff::AVMediaType::AVMEDIA_TYPE_AUDIO {
            return;
        }
        if !sound::plays((*par).codec_id) {
            let codec = codec_name((*par).codec_id);
            self.note(&format!("Telescope can't play its sound ({codec})"));
            self.sink.cannot_play(&codec);
            return;
        }
        self.index = Some(index);
        if !self.sink.wanted() {
            self.decoder = None;
            if let To::Waiting(waiting) = &mut self.to {
                waiting.sound.clear();
            }
            return;
        }
        if self.decoder.is_none() {
            let cut = CStr::from_ptr((*(*ctx).iformat).name) == c"mpegts";
            let made = Sound::of_stream(par, cut);
            if let Err(why) = &made {
                self.note(why);
            }
            self.decoder = Some(made.ok());
        }
        let Some(Some(decoder)) = &mut self.decoder else { return };
        let pcm = decoder.decode_packet(packet);
        if !pcm.is_empty() {
            let time = nanoseconds((*packet).pts, (*st).time_base);
            match &mut self.to {
                To::Waiting(waiting) => waiting.arrived(time, monotonic_ns(), pcm),
                To::Line(line, round) => line.sound(*round, time, pcm),
            }
        }
    }

    fn note(&mut self, what: &str) {
        if !std::mem::replace(&mut self.said, true) {
            telescope_core::diagnostics::events().add("INFO", &format!("Network stream: {what}"));
        }
    }

    fn picture(&mut self, time: Option<i64>) {
        if let To::Waiting(waiting) = &mut self.to {
            waiting.picture(time, monotonic_ns());
        }
    }

    fn hand_on(&mut self) {
        let To::Waiting(waiting) = &mut self.to else { return };
        let now = monotonic_ns();
        while let Some(pcm) = waiting.sound.next(now) {
            self.sink.push(&pcm);
        }
    }
}

fn codec_name(id: ff::AVCodecID) -> String {
    // SAFETY: always a static C string, whatever the id
    unsafe { CStr::from_ptr(ff::avcodec_get_name(id)) }.to_string_lossy().into_owned()
}

/// A stream's timestamp in nanoseconds, when it has one that makes sense.
fn nanoseconds(time: i64, base: ff::AVRational) -> Option<i64> {
    if time == ff::AV_NOPTS_VALUE || base.num <= 0 || base.den <= 0 {
        return None;
    }
    i64::try_from(i128::from(time) * 1_000_000_000 * i128::from(base.num) / i128::from(base.den)).ok()
}

/// Sound tracks as the stream described them, kept while probing sees plain data in their place.
struct Hidden(Vec<(usize, *mut ff::AVCodecParameters)>);

impl Hidden {
    /// Drops every track that is neither video nor sound to play and hides the sound. Probing waits out its whole time for a track that
    /// is announced and never sent (RTMP always announces sound), and it has nothing to wait for in plain data.
    unsafe fn all(ctx: *mut ff::AVFormatContext) -> Hidden {
        let mut hidden = Hidden(Vec::new());
        for index in 0..(*ctx).nb_streams as usize {
            let st = *(*ctx).streams.add(index);
            let par = (*st).codecpar;
            if (*par).codec_type == ff::AVMediaType::AVMEDIA_TYPE_VIDEO {
                continue;
            }
            let copy = if (*par).codec_type == ff::AVMediaType::AVMEDIA_TYPE_AUDIO && sound::plays((*par).codec_id) { ff::avcodec_parameters_alloc() } else { ptr::null_mut() };
            if copy.is_null() {
                (*st).discard = ff::AVDiscard::AVDISCARD_ALL;
                (*par).codec_id = ff::AVCodecID::AV_CODEC_ID_NONE;
            } else {
                hidden.0.push((index, copy));
                ff::avcodec_parameters_copy(copy, par);
                // The MPEG-TS reader holds everything back to find out what a track without a codec is
                (*par).codec_id = ff::AVCodecID::AV_CODEC_ID_BIN_DATA;
            }
            (*par).codec_type = ff::AVMediaType::AVMEDIA_TYPE_DATA;
        }
        hidden
    }

    unsafe fn put_back(self, ctx: *mut ff::AVFormatContext) {
        for (index, par) in &self.0 {
            ff::avcodec_parameters_copy((**(*ctx).streams.add(*index)).codecpar, *par);
        }
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        for (_, par) in &mut self.0 {
            // SAFETY: each was allocated in all() and is freed once
            unsafe { ff::avcodec_parameters_free(par) };
        }
    }
}

// SAFETY: the raw pointers belong to this feed alone and one thread at a time (the stream's) uses them
unsafe impl Send for NetFeed {}

impl Drop for NetFeed {
    fn drop(&mut self) {
        // SAFETY: the packet is ours
        unsafe { ff::av_packet_free(&mut self.packet) };
    }
}

/// Whether this FFmpeg can read SRT, looked up once among the protocols it was built with.
pub fn reads_srt() -> bool {
    static READS: OnceLock<bool> = OnceLock::new();
    *READS.get_or_init(|| {
        let mut at: *mut c_void = ptr::null_mut();
        // SAFETY: walks libavformat's own list of input protocols, whose names are static strings
        std::iter::from_fn(|| unsafe {
            let name = ff::avio_enum_protocols(&mut at, 0);
            (!name.is_null()).then(|| CStr::from_ptr(name))
        }).any(|name| name == c"srt")
    })
}

pub fn open(stream: &NetworkStream, open: &OpenStop, notes: &NetworkNotes) -> Result<NetFeed, NetworkError> {
    let control = Arc::new(Control::default());
    let abort = control.clone();
    open.watch(move || abort.stop());
    let result = open_with(stream, &control, notes);
    // A stop during the open leaves nothing to read whatever else went wrong on the way
    result.map_err(|error| if control.stopped() { NetworkError::Stopped } else { error })
}

/// Opens video the streams crate downloads.
pub fn open_bytes(stream: ByteStream, open: &OpenStop, notes: &NetworkNotes) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
    let control = Arc::new(Control::default());
    let _ = control.download.set(stream.stop);
    let abort = control.clone();
    open.watch(move || abort.stop());
    let download = |bytes| Box::new(Download { bytes, control: control.beside(), error: None, boxes: None });
    let result = match stream.pace {
        None => open_piece(Box::new(Download { bytes: stream.video, control: control.clone(), error: None, boxes: None }), notes, STALL_TIME).map(|(feed, _)| (feed.codec(), Box::new(feed) as Box<dyn VideoFeed>)),
        Some(pace) => paced::Paced::open(download(stream.video), stream.sound.map(download), pace, &control, notes).map(|(codec, feed)| (codec, Box::new(feed) as Box<dyn VideoFeed>)),
    };
    result.map_err(|error| if control.stopped() { NetworkError::Stopped } else { error })
}

/// FFmpeg's names of the demuxers for downloaded video.
fn demuxer(container: Container) -> &'static str {
    match container {
        Container::MpegTs => "mpegts",
        Container::Flv => "flv",
        Container::Mp4 => "mov",
        Container::Matroska => "matroska",
        Container::H264 => "h264",
        Container::H265 => "hevc",
    }
}

/// Opens the next piece of a download without looking for its picture; the round it belongs to comes along.
fn open_download(mut download: Box<Download>) -> Result<(Input, u32), NetworkError> {
    let Some(piece) = download.bytes.next_piece() else { return Err(NetworkError::Failed("the stream has no more to give".into())) };
    let format = demuxer(piece.container);
    download.boxes = (piece.container == Container::Mp4).then(Boxes::default);
    let mut options = limits();
    // What was read to know the stream is played too, or an HLS part with one keyframe would be lost
    options.retain(|(name, _)| *name != "fflags");
    // A file can name others to open in it
    options.extend([("format_whitelist", format.into()), ("protocol_whitelist", "none".into())]);
    let control = download.control.clone();
    let mut input = Input::new(Some(download), control);
    // SAFETY: the buffer goes to the context, which Input frees with it, and the Download stays where it is in its Box
    unsafe {
        let buffer = ff::av_malloc(READ_BUFFER) as *mut u8;
        let opaque = input.download.as_deref_mut().map_or(ptr::null_mut(), |d| d as *mut Download as *mut c_void);
        input.io = ff::avio_alloc_context(buffer, READ_BUFFER as c_int, 0, opaque, Some(read_download), None, None);
        if input.io.is_null() {
            ff::av_free(buffer as *mut c_void);
            return Err(NetworkError::Failed("out of memory".into()));
        }
    }
    open_input(&mut input, c"", format, &options, PROBE_TIME)?;
    Ok((input, piece.round))
}

/// Opens the next piece of a download with a picture in it.
fn open_piece(download: Box<Download>, notes: &NetworkNotes, patience: Duration) -> Result<(NetFeed, u32), NetworkError> {
    let (input, round) = open_download(download)?;
    Ok((describe(input, notes, patience)?, round))
}

fn failed(what: &str, code: c_int) -> NetworkError {
    if code == ff::AVERROR_HTTP_UNAUTHORIZED || code == ff::AVERROR_HTTP_FORBIDDEN {
        return NetworkError::WrongLogin;
    }
    if code == ff::AVERROR_HTTP_NOT_FOUND {
        return NetworkError::NotFound;
    }
    NetworkError::Failed(format!("{what}: {}", err_text(code)))
}

/// What FFmpeg reports (as a positive errno) for a port something else already listens on.
#[cfg(not(windows))]
const ADDRESS_IN_USE: c_int = 98;
#[cfg(windows)]
const ADDRESS_IN_USE: c_int = 100;

/// `bound` is what binding the port ourselves said, None when it worked.
fn listen_failed(port: u16, code: c_int, bound: Option<ErrorKind>) -> NetworkError {
    if -code == ADDRESS_IN_USE || bound == Some(ErrorKind::AddrInUse) {
        NetworkError::PortInUse(port)
    } else {
        failed("couldn't listen for the stream", code)
    }
}

/// Waits for a sender and returns its connection, the handshake done. Waiting for one has no limit: Stop and the stream being
/// closed are the ways out.
unsafe fn listen(connection: &Connection, url: &CStr, control: &Arc<Control>, notes: &NetworkNotes, held: &mut Option<Held>) -> Result<*mut ff::AVIOContext, NetworkError> {
    match *connection {
        Connection::Srt { port } => {
            let bound = || std::net::UdpSocket::bind(("0.0.0.0", port)).err().map(|e| e.kind());
            // FFmpeg listens with SO_REUSEADDR, which on Windows lets it share a port another program listens on and wait there forever
            *held = Some(Held::take(port, control, || if bound() == Some(ErrorKind::AddrInUse) { Err(ErrorKind::AddrInUse.into()) } else { Ok(()) })?.1);
            control.wait_for_ever();
            open_io(url, &[], control).map_err(|code| if control.stopped() { NetworkError::Stopped } else { listen_failed(port, code, bound()) })
        }
        Connection::Rtmp { port } => listen_rtmp(port, control, notes, held),
    }
}

unsafe fn open_io(url: &CStr, options: &[(&str, String)], control: &Arc<Control>) -> Result<*mut ff::AVIOContext, c_int> {
    let mut dict = Dict::new(options);
    let mut io = ptr::null_mut();
    let code = ff::avio_open2(&mut io, url.as_ptr(), ff::AVIO_FLAG_READ as c_int, &control.callback(), &mut dict.0);
    if code < 0 { Err(code) } else { Ok(io) }
}

/// Listens itself and has FFmpeg read each sender over loopback, one after the other until one finishes the handshake.
unsafe fn listen_rtmp(port: u16, control: &Arc<Control>, notes: &NetworkNotes, held: &mut Option<Held>) -> Result<*mut ff::AVIOContext, NetworkError> {
    let failed = |e: std::io::Error| if e.kind() == ErrorKind::AddrInUse { NetworkError::PortInUse(port) } else { NetworkError::Failed(format!("couldn't listen for the stream: {e}")) };
    let (listener, its) = Held::take(port, control, || TcpListener::bind(("0.0.0.0", port)))?;
    *held = Some(its);
    let mut told = false;
    loop {
        // Picked before the wait, so a program started right now has let go of its copy by the time FFmpeg listens there
        let inner = TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_err(failed)?.port();
        let sender = rtmp::next_sender(&listener, || control.stopped(), notes).map_err(failed)?.ok_or(NetworkError::Stopped)?;
        let over = Arc::new(AtomicBool::new(false));
        if let Ok(from) = sender.peer_addr() {
            notes.set_sender(from.ip().to_canonical());
        }
        rtmp::pass_on(sender, inner, over.clone(), notes.clone()).map_err(failed)?;
        control.timed_out.store(false, Ordering::Release);
        control.wait_at_most(HANDSHAKE_TIME);
        // Any application path and stream key is taken: FFmpeg only warns when they differ from these
        let url = CString::new(format!("rtmp://127.0.0.1:{inner}/live/telescope")).unwrap();
        if let Ok(io) = open_io(&url, &[("rtmp_listen", "1".into())], control) {
            return Ok(io);
        }
        over.store(true, Ordering::Release);
        if control.stopped() {
            return Err(NetworkError::Stopped);
        }
        if !std::mem::replace(&mut told, true) {
            telescope_core::diagnostics::events().add("INFO", "Network stream: a sender that didn't finish connecting was dropped");
        }
    }
}

/// Opens the stream. An RTSP camera is read over TCP, or over UDP when it refused TCP before (remembered in `notes`). One that refuses
/// the transport asked for (and, where it may have only hung up, does so twice) is asked with the other, then without its sound (where it
/// may have hung up, only after one more try with it), and the transport that worked is remembered for the next open.
fn open_with(stream: &NetworkStream, control: &Arc<Control>, notes: &NetworkNotes) -> Result<NetFeed, NetworkError> {
    let first = if notes.rtsp_udp() { Transport::Udp } else { Transport::Tcp };
    let mut setup_code = None;
    let asked = Instant::now();
    let first_error = match open_over(stream, first, true, control, notes, &mut setup_code) {
        Err(error) if matches!(stream, NetworkStream::Rtsp { .. }) => error,
        done => return done,
    };
    // A camera that went quiet for FFmpeg's own limit gives invalid data as well, and more tries would only take longer
    let (stopped, timed_out) = (control.stopped(), control.timed_out.load(Ordering::Acquire) || asked.elapsed() >= RTSP_QUIET);
    let ways: &[(Transport, bool)] = match setup_code {
        // FFmpeg says the same of a camera that hung up in the middle of the questions, which one more try the same way tells apart
        Some(ff::AVERROR_INVALIDDATA) if refuses_transport(ff::AVERROR_INVALIDDATA, stopped, timed_out) =>
            &[(first, true), (first.other(), true), (first, true), (first, false), (first.other(), false)],
        Some(code) if refuses_transport(code, stopped, timed_out) => &[(first.other(), true), (first, false), (first.other(), false)],
        Some(code) if may_refuse_sound(code) && !stopped => &[(first, false)],
        _ => &[],
    };
    for &(transport, sound) in ways {
        let without = if sound { "" } else { " without sound" };
        telescope_core::diagnostics::events().add("INFO", &format!("Network stream: the camera refused {}, trying {}{without}", first.option(), transport.option()));
        if let Ok(feed) = open_over(stream, transport, sound, control, notes, &mut None) {
            notes.set_rtsp_udp(transport == Transport::Udp);
            return Ok(feed);
        }
        if control.stopped() {
            break;
        }
    }
    // The first error is the one to report when the other ways fail too
    Err(first_error)
}

fn open_over(stream: &NetworkStream, transport: Transport, sound: bool, control: &Arc<Control>, notes: &NetworkNotes, setup_code: &mut Option<c_int>) -> Result<NetFeed, NetworkError> {
    let target = target(stream, transport, sound);
    let url = CString::new(target.url.as_str()).map_err(|_| NetworkError::Failed("the address has a null byte".into()))?;
    let mut input = Input::new(None, control.clone());
    let mut time = CONNECT_TIME;
    if let Some(connection) = &target.connection {
        // SAFETY: the connection made is the Input's to close
        input.io = unsafe { listen(connection, &url, control, notes, &mut input.port)? };
        time = PROBE_TIME;
    }
    if let Err(error) = open_input(&mut input, &url, target.format, &target.options, time) {
        *setup_code = error.1;
        return Err(error.0);
    }
    describe(input, notes, STALL_TIME)
}

/// Why an input didn't open, with FFmpeg's code where it gave one.
struct NotOpened(NetworkError, Option<c_int>);

impl From<NotOpened> for NetworkError {
    fn from(error: NotOpened) -> Self {
        error.0
    }
}

/// Opens `input` with the demuxer named, on its own connection where it has one, within `time`.
fn open_input(input: &mut Input, url: &CStr, format: &'static str, options: &[(&str, String)], time: Duration) -> Result<(), NotOpened> {
    let other = |why: String| NotOpened(NetworkError::Failed(why), None);
    let format_name = CString::new(format).unwrap();
    // SAFETY: FFmpeg's C API; the context made here is the Input's, which frees it
    unsafe {
        ff::av_max_alloc(MAX_ALLOC);
        if format_name.as_c_str() == RTSP {
            ff::av_log_set_callback(Some(hear_loss));
            losses();
        }
        let iformat = ff::av_find_input_format(format_name.as_ptr());
        if iformat.is_null() {
            return Err(other(format!("this FFmpeg has no {format} demuxer")));
        }
        let mut options = Dict::new(options);
        input.ctx = ff::avformat_alloc_context();
        if input.ctx.is_null() {
            return Err(other("out of memory".into()));
        }
        (*input.ctx).interrupt_callback = input.control.callback();
        if !input.io.is_null() {
            (*input.ctx).pb = input.io;
            (*input.ctx).flags |= ff::AVFMT_FLAG_CUSTOM_IO as c_int;
        }
        input.control.wait_at_most(time);
        // avformat_open_input frees the context itself when it fails
        let code = ff::avformat_open_input(&mut input.ctx, url.as_ptr(), iformat, &mut options.0);
        if code < 0 {
            input.ctx = ptr::null_mut();
            return Err(NotOpened(input.failed("couldn't open the stream", code), Some(code)));
        }
        let unknown = options.left_over();
        if !unknown.is_empty() {
            telescope_core::diagnostics::events().add("INFO", &format!("Network stream: this FFmpeg ignored the options {}", unknown.join(", ")));
        }
    }
    Ok(())
}

/// Finds out what an opened input carries and gives its picture's feed.
fn describe(input: Input, notes: &NetworkNotes, patience: Duration) -> Result<NetFeed, NetworkError> {
    let ctx = input.ctx;
    // A sender is here: whatever was said about the last one no longer holds
    notes.clear();
    input.control.wait_at_most(PROBE_TIME);
    // SAFETY: FFmpeg's C API on the context `input` keeps
    unsafe {
        let hidden = Hidden::all(ctx);
        let code = ff::avformat_find_stream_info(ctx, ptr::null_mut());
        hidden.put_back(ctx);
        // A track whose first packet only comes now would get a parser, which writes the hidden codec over the one put back. The picture has its parser
        (*ctx).flags |= ff::AVFMT_FLAG_NOPARSE as c_int;
        if code < 0 {
            return Err(input.failed("couldn't read the stream's description", code));
        }
        let (video, converter) = pick_video(ctx, notes)?;
        let title = said((*ctx).metadata, c"title").or_else(|| (0..(*ctx).nb_programs as usize).find_map(|i| said((**(*ctx).programs.add(i)).metadata, c"service_name")));
        notes.set_title(title.unwrap_or_default(), said((*ctx).metadata, c"encoder").unwrap_or_default());
        let packet = ff::av_packet_alloc();
        if packet.is_null() {
            return Err(NetworkError::Failed("out of memory".into()));
        }
        let now = monotonic_ns();
        let mut rate = FrameRate::default();
        let stated = stated_rate(*(*ctx).streams.add(video as usize));
        if let Some(said) = stated {
            rate.stated(said);
        }
        let first_keyframe_by = now + FIRST_KEYFRAME_TIME.max(patience).as_nanos() as u64;
        let broken = (CStr::from_ptr((*(*ctx).iformat).name) == RTSP).then(|| Broken { here: losses() > 0, ..Broken::default() });
        Ok(NetFeed { input, packet, video, converter, notes: notes.clone(), first_keyframe_by, last_picture: now, picture_time: None, patience, end: None, rate, stated, sound: None, broken })
    }
}

/// The most bytes of a title that are looked at.
const MAX_TITLE: usize = 256;

/// The start of a text the sender put in its stream.
unsafe fn said(metadata: *mut ff::AVDictionary, key: &CStr) -> Option<String> {
    let entry = ff::av_dict_get(metadata, key.as_ptr(), ptr::null(), 0);
    if entry.is_null() || (*entry).value.is_null() {
        return None;
    }
    let text = CStr::from_ptr((*entry).value).to_bytes();
    Some(String::from_utf8_lossy(&text[..text.len().min(MAX_TITLE)]).into_owned()).filter(|t| !t.is_empty())
}

/// The rate a stream says it has: the sequence parameters' timing, else what probing averaged. A guess at the lowest rate that fits the timestamps (`r_frame_rate`) is no use.
unsafe fn stated_rate(st: *mut ff::AVStream) -> Option<f64> {
    let per_second = |r: ff::AVRational| (r.num > 0 && r.den > 0).then(|| f64::from(r.num) / f64::from(r.den));
    per_second((*(*st).codecpar).framerate).or_else(|| per_second((*st).avg_frame_rate))
}

// Takes the format as C's int, since a newer FFmpeg may have one the bindings' enum lacks
unsafe extern "C" {
    #[link_name = "av_pix_fmt_desc_get"]
    fn pixel_layout(format: c_int) -> *const ff::AVPixFmtDescriptor;
}

fn standard(id: ff::AVCodecID) -> Option<Standard> {
    match id {
        ff::AVCodecID::AV_CODEC_ID_H264 => Some(Standard::H264),
        ff::AVCodecID::AV_CODEC_ID_HEVC => Some(Standard::H265),
        _ => None,
    }
}

/// The first video track, checked: H.264 or H.265 in 8 bits, a size that is allowed and a configuration that makes sense.
unsafe fn pick_video(ctx: *mut ff::AVFormatContext, notes: &NetworkNotes) -> Result<(c_int, Converter), NetworkError> {
    let mut found = None;
    for index in 0..(*ctx).nb_streams as usize {
        let st = *(*ctx).streams.add(index);
        if (*(*st).codecpar).codec_type == ff::AVMediaType::AVMEDIA_TYPE_VIDEO {
            found = Some((index as c_int, (*st).codecpar));
            break;
        }
    }
    let Some((index, par)) = found else {
        return Err(NetworkError::NoVideo);
    };
    let standard = standard((*par).codec_id).ok_or_else(|| NetworkError::Unsupported(codec_name((*par).codec_id)))?;
    // What probing saw, for streams whose parameter sets only come with the pictures (SRT)
    let layout = pixel_layout((*par).format);
    if let Some(layout) = layout.as_ref() {
        standard.check_colour(layout.comp[0].depth.max(0) as u32, layout.log2_chroma_w == 1 && layout.log2_chroma_h == 1).map_err(|why| refused(notes, &why))?;
    }
    let (width, height) = (u64::try_from((*par).width).unwrap_or(0), u64::try_from((*par).height).unwrap_or(0));
    h264::check_size(width, height).map_err(|why| refused(notes, &why))?;
    let extra = if (*par).extradata.is_null() || (*par).extradata_size <= 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts((*par).extradata, (*par).extradata_size as usize)
    };
    let config = Config::from_extradata(standard, extra).map_err(|why| refused(notes, &why))?;
    Ok((index, Converter::new(config)))
}

/// What a refused picture is reported as; one that is too large is also left on the notes for the card.
fn refused(notes: &NetworkNotes, why: &Refusal) -> NetworkError {
    match why {
        Refusal::TooLarge { width, height } => notes.too_large(*width, *height),
        Refusal::Unsupported(what) => return NetworkError::Unsupported(what.clone()),
        Refusal::Bad(_) => {}
    }
    NetworkError::Failed(why.to_string())
}

impl NetFeed {
    pub fn codec(&self) -> Codec {
        self.converter.config().standard().codec()
    }

    /// The picture is broken or the configuration changed: nothing is shown until a keyframe comes, and for a limited time.
    fn lose_sync(&mut self) {
        self.converter.lose_sync();
        self.first_keyframe_by = monotonic_ns() + FIRST_KEYFRAME_TIME.as_nanos() as u64;
    }

    /// The feed ends because the stream isn't one Telescope takes.
    fn refuse(&self, why: &Refusal) -> FeedEnd {
        if let Refusal::TooLarge { width, height } = why {
            self.notes.too_large(*width, *height);
        }
        FeedEnd::Error(format!("network stream: {why}"))
    }

    fn next(&mut self) -> Result<Packet, FeedEnd> {
        let control = self.input.control.clone();
        loop {
            // A stream that only sends audio or half pictures is as lost as a silent one
            let limit = if self.converter.synced() { self.last_picture + self.patience.as_nanos() as u64 } else { self.first_keyframe_by };
            control.deadline_ns.store(limit, Ordering::Release);
            // SAFETY: packet and ctx are ours and the data is copied out before the packet is released
            let read = unsafe {
                let code = self.input.read(self.packet);
                if code < 0 {
                    Err(code)
                } else {
                    let pkt = &*self.packet;
                    let ours = pkt.stream_index == self.video;
                    let size = pkt.size.max(0) as usize;
                    let codec = (*(**(*self.input.ctx).streams.add(pkt.stream_index as usize)).codecpar).codec_id;
                    let broken = match &mut self.broken {
                        Some(broken) if ours => !pkt.data.is_null() && broken.picture(self.converter.config().standard(), std::slice::from_raw_parts(pkt.data, size), losses()),
                        Some(broken) => {
                            broken.sound(pkt.pts, losses());
                            false
                        }
                        None => false,
                    };
                    let mut read = Read { ours, codec, corrupt: ours && (broken || pkt.flags & ff::AV_PKT_FLAG_CORRUPT as c_int != 0), size, data: None, extradata: None, extradata_size: 0 };
                    if ours {
                        let mut side_size = 0usize;
                        let side = ff::av_packet_get_side_data(self.packet, ff::AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA, &mut side_size);
                        read.extradata_size = side_size;
                        if !side.is_null() && side_size > 0 && side_size <= MAX_EXTRADATA {
                            read.extradata = Some(std::slice::from_raw_parts(side, side_size).to_vec());
                        }
                        if !read.corrupt && size <= MAX_PACKET && !pkt.data.is_null() {
                            read.data = Some(std::slice::from_raw_parts(pkt.data, size).to_vec());
                        }
                    }
                    if ours {
                        let st = *(*self.input.ctx).streams.add(self.video as usize);
                        // In decoding order, which is when a picture comes out even where some are sent ahead of their turn
                        let time = if pkt.dts == ff::AV_NOPTS_VALUE { pkt.pts } else { pkt.dts };
                        self.picture_time = nanoseconds(time, (*st).time_base);
                    }
                    if let Some(sound) = &mut self.sound {
                        if ours {
                            sound.picture(self.picture_time);
                        } else {
                            sound.take(self.input.ctx, self.packet);
                        }
                        sound.hand_on();
                    }
                    ff::av_packet_unref(self.packet);
                    Ok(read)
                }
            };
            let read = match read {
                Ok(read) => read,
                Err(code) => return Err(self.ended(code)),
            };
            if !read.ours {
                continue;
            }
            // Opened again, it gets a decoder for what it sends now
            if standard(read.codec) != Some(self.converter.config().standard()) {
                return Err(FeedEnd::Error(format!("network stream: the video changed to {}", codec_name(read.codec))));
            }
            if read.size > MAX_PACKET {
                self.lose_sync();
                return Err(FeedEnd::Error(format!("network stream: a packet of {} bytes is too big", read.size)));
            }
            if read.extradata_size > MAX_EXTRADATA {
                return Err(FeedEnd::Error("network stream: the new configuration is too big".into()));
            }
            // The sender changed its parameter sets (RTMP's sequence header sent again): what follows is read by the new ones
            if let Some(extra) = read.extradata {
                let config = Config::from_extradata(self.converter.config().standard(), &extra).map_err(|why| self.refuse(&why))?;
                self.converter.set_config(config);
                self.lose_sync();
            }
            if read.corrupt {
                // A damaged picture breaks the ones after it
                self.lose_sync();
                continue;
            }
            let Some(bytes) = read.data.filter(|d| !d.is_empty()) else { continue };
            let unit = match self.converter.unit(&bytes) {
                Ok(Some(unit)) => unit,
                Ok(None) => continue,
                Err(why) => return Err(self.refuse(&why)),
            };
            self.last_picture = monotonic_ns();
            self.rate.frame(self.last_picture);
            return Ok(Packet { data: unit.data, time_ns: self.last_picture });
        }
    }

    fn ended(&self, code: c_int) -> FeedEnd {
        let control = &self.input.control;
        if control.stopped() {
            FeedEnd::Stopped
        } else if control.timed_out.load(Ordering::Acquire) {
            let what = if self.converter.synced() { "no picture for too long" } else { "no keyframe from the stream" };
            FeedEnd::Error(format!("network stream: {what}"))
        } else if let Some(why) = self.input.download.as_ref().and_then(|d| d.error.as_ref()) {
            FeedEnd::Error(format!("network stream: {why}"))
        } else if code == ff::AVERROR_EOF {
            FeedEnd::Closed
        } else {
            FeedEnd::Error(format!("network stream: {}", err_text(code)))
        }
    }
}

impl VideoFeed for NetFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        if let Some(end) = &self.end {
            return Err(end.clone());
        }
        let result = self.next();
        if let Err(end) = &result {
            if let FeedEnd::Error(why) = end {
                telescope_core::diagnostics::events().add("INFO", why);
            }
            // Whatever still blocks in FFmpeg lets go and the sender sees the connection end
            self.input.control.stop();
            self.sound = None;
            self.end = Some(end.clone());
        }
        result
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stopper(self.input.control.clone()))
    }

    fn frame_rate(&self) -> Option<SharedRate> {
        Some(self.rate.shared())
    }

    fn is_keyframe(&self, data: &[u8]) -> bool {
        self.converter.can_start_at(data)
    }

    fn show_at_ns(&mut self) -> Option<u64> {
        let hold = self.sound.as_ref().map_or(0, |sound| if let To::Waiting(waiting) = &sound.to { waiting.hold } else { 0 });
        (hold > 0).then(|| self.last_picture + hold as u64)
    }

    fn send_sound_to(&mut self, sink: Box<dyn SoundSink>) {
        self.sound = Some(Track { sink, index: None, decoder: None, said: false, to: To::Waiting(Waiting::default()) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_mp4_stream_is_read_box_by_box() {
        let short = |name: &[u8], body: &[u8]| [&(body.len() as u32 + 8).to_be_bytes()[..], name, body].concat();
        let long = [&1u32.to_be_bytes()[..], b"mdat", &20u64.to_be_bytes(), b"abcd"].concat();
        let stream = [short(b"moov", &[0; 40]), short(b"moof", &[0; 9]), long, short(b"styp", b""), short(b"moof", b"x"), 0u32.to_be_bytes().to_vec(), b"mdat rest".to_vec()].concat();
        let (mut boxes, mut from, mut read, mut starts) = (Boxes::default(), &stream[..], Vec::<u8>::new(), Vec::new());
        let mut into = [0; 32];
        loop {
            if boxes.between_fragments() {
                starts.push(read.len());
            }
            match boxes.read(&mut from, &mut into).unwrap() {
                0 => break,
                got => read.extend(&into[..got]),
            }
        }
        assert_eq!(read, stream);
        // The beginning, after the header box, after the first fragment's pictures and after the box that follows
        assert_eq!(starts, [0, 48, 85, 93]);
    }

    #[test]
    fn only_a_transport_the_camera_wont_take_asks_for_the_other() {
        // 461 Unsupported Transport, and a SETUP answered with another transport (invalid data to FFmpeg)
        assert!(refuses_transport(-EPROTONOSUPPORT, false, false));
        assert!(refuses_transport(ff::AVERROR_INVALIDDATA, false, false));
        // Wrong password, missing path, refused connection, no answer, server trouble
        for code in [ff::AVERROR_HTTP_UNAUTHORIZED, ff::AVERROR_HTTP_NOT_FOUND, ff::AVERROR_HTTP_FORBIDDEN, ff::AVERROR_HTTP_BAD_REQUEST, ff::AVERROR_HTTP_SERVER_ERROR, -libc_errno_refused(), ff::AVERROR_EOF, ff::AVERROR_EXIT] {
            assert!(!refuses_transport(code, false, false), "{code}");
        }
        // A stop or a timeout is not the camera's answer
        assert!(!refuses_transport(-EPROTONOSUPPORT, true, false));
        assert!(!refuses_transport(ff::AVERROR_INVALIDDATA, false, true));
    }

    /// The hold in ms after 10 s of pictures, with sound that comes `late` ms after its picture every fifth one.
    fn held(late: i64) -> i64 {
        let mut waiting = Waiting::default();
        for n in 0..300 {
            waiting.picture(Some(n * 33_000_000), 0);
            if n % 5 == 0 {
                waiting.arrived(Some((n * 33 - late) * 1_000_000), 0, Vec::new());
            }
        }
        waiting.hold / 1_000_000
    }

    #[test]
    fn pictures_wait_for_sound_that_comes_late_within_limits() {
        assert_eq!(held(150), 150);
        assert_eq!(held(20), 0, "too little to add delay for");
        assert_eq!(held(-200), 0, "the sound is ahead");
        assert_eq!(held(900), 240);
        assert_eq!(held(5_000), 0, "not the same clock");
    }

    #[test]
    fn a_time_that_makes_no_sense_is_none() {
        let base = |num, den| ff::AVRational { num, den };
        assert_eq!(nanoseconds(90_000, base(1, 90_000)), Some(1_000_000_000));
        assert_eq!(nanoseconds(ff::AV_NOPTS_VALUE, base(1, 90_000)), None);
        assert_eq!(nanoseconds(1, base(1, 0)), None);
        assert_eq!(nanoseconds(i64::MAX, base(1, 1)), None);
    }

    fn libc_errno_refused() -> c_int {
        #[cfg(not(windows))]
        return libc::ECONNREFUSED;
        #[cfg(windows)]
        return 107;
    }

    #[test]
    fn each_open_starts_where_the_last_one_worked() {
        let notes = NetworkNotes::default();
        assert!(!notes.rtsp_udp());
        notes.set_rtsp_udp(true);
        assert!(notes.clone().rtsp_udp(), "shared with its clones");
        let url = NetworkStream::Rtsp { url: "rtsp://camera/x".into() };
        let option = |transport| target(&url, transport, true).options.into_iter().find(|(k, _)| *k == "rtsp_transport").map(|(_, v)| v);
        assert_eq!(option(Transport::Tcp).as_deref(), Some("tcp"));
        assert_eq!(option(Transport::Udp).as_deref(), Some("udp"));
        assert_eq!(Transport::Tcp.other(), Transport::Udp);
        assert_eq!(Transport::Udp.other(), Transport::Tcp);
    }

    #[test]
    fn a_port_that_is_taken_is_said_so_whoever_noticed() {
        assert_eq!(listen_failed(1935, -ADDRESS_IN_USE, None), NetworkError::PortInUse(1935));
        assert_eq!(listen_failed(9000, -5, Some(ErrorKind::AddrInUse)), NetworkError::PortInUse(9000));
    }

    #[test]
    fn other_listening_failures_stay_as_they_were() {
        assert!(matches!(listen_failed(1935, -13, Some(ErrorKind::PermissionDenied)), NetworkError::Failed(why) if why.contains("couldn't listen")));
        assert!(matches!(listen_failed(1935, -5, None), NetworkError::Failed(_)));
    }

    #[test]
    fn a_lost_packet_of_sound_leaves_the_picture_alone() {
        const WHOLE: &[u8] = &[0, 0, 0, 1, 0x65, 0x88];
        const CUT: &[u8] = &[0, 0, 0, 1, 0x65, 0x44];
        let mut broken = Broken::default();
        for n in 0..5 {
            broken.sound(n * 1024, 0);
        }
        broken.sound(6 * 1024, 1);
        assert!(!broken.picture(Standard::H264, WHOLE, 0), "the sound's own loss");
        broken.sound(7 * 1024, 1);
        assert!(broken.picture(Standard::H264, WHOLE, 0), "sound came between the loss and its picture");
        assert!(!broken.picture(Standard::H264, WHOLE, 0), "the next one is whole");
        assert!(broken.picture(Standard::H264, WHOLE, 1) && broken.picture(Standard::H264, CUT, 0) && !broken.picture(Standard::H264, CUT, 0), "the next one lost its beginning");
        // The bit that says so comes after H.265's longer header
        const WHOLE_H265: &[u8] = &[0, 0, 0, 1, 2, 1, 0xd0];
        const CUT_H265: &[u8] = &[0, 0, 0, 1, 2, 1, 0x50];
        assert!(broken.picture(Standard::H265, WHOLE_H265, 1) && !broken.picture(Standard::H265, WHOLE_H265, 0));
        assert!(broken.picture(Standard::H265, WHOLE_H265, 1) && broken.picture(Standard::H265, CUT_H265, 0));
    }

    #[test]
    fn a_port_of_ours_that_does_not_listen_yet_is_not_taken_from_it() {
        let (port, stopped) = (1, Control::default());
        stopped.stop();
        let (_, first) = Held::take(port, &Control::default(), || Ok(())).unwrap();
        let taken = Held::take(port, &stopped, || -> std::io::Result<()> { panic!("tried to bind it") });
        assert_eq!(taken.err(), Some(NetworkError::Stopped));
        drop(first);
        assert!(Held::take(port, &stopped, || Ok(())).is_ok(), "free again");
    }

    #[test]
    fn a_login_the_camera_turned_down_is_a_wrong_login() {
        assert_eq!(failed("couldn't open the stream", ff::AVERROR_HTTP_UNAUTHORIZED), NetworkError::WrongLogin);
        assert_eq!(failed("couldn't open the stream", ff::AVERROR_HTTP_FORBIDDEN), NetworkError::WrongLogin);
        assert_eq!(failed("couldn't open the stream", ff::AVERROR_HTTP_NOT_FOUND), NetworkError::NotFound);
    }
}
