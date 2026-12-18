//! Network streams (RTSP, SRT, RTMP) read through libavformat as H.264 access units in Annex B. Audio and every video track
//! after the first are left out. What arrives is untrusted: sizes, probing and waiting all have limits and
//! `FeedStopper::stop` ends a blocked read from another thread.

use crate::annexb::{self, Config};
use crate::ffmpeg::err_text;
use ffmpeg_sys_next as ff;
use std::ffi::{c_int, c_void, CString};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use telescope_core::media::{FeedEnd, FeedStopper, NetworkError, NetworkStream, OpenStop, Packet, VideoFeed};
use telescope_core::time::monotonic_ns;

/// Connecting to a camera and asking it for its stream (RTSP).
const CONNECT_TIME: Duration = Duration::from_secs(10);
/// From a sender being connected to knowing the stream's parameters.
const PROBE_TIME: Duration = Duration::from_secs(10);
/// A running stream with no picture for this long counts as lost.
const STALL_TIME: Duration = Duration::from_secs(5);
/// From the stream being known to its first keyframe.
const FIRST_KEYFRAME_TIME: Duration = Duration::from_secs(20);
/// What a lost RTSP stream gets to say goodbye in.
const CLOSE_TIME: Duration = Duration::from_secs(1);
/// One access unit. A 4K keyframe at a high bit rate is well under this.
const MAX_PACKET: usize = 16 * 1024 * 1024;
/// Bytes and time the stream is probed for before it has to give its parameters.
const PROBE_BYTES: &str = "2000000";
const PROBE_MICROS: &str = "5000000";
/// Tracks a sender may announce.
const MAX_STREAMS: &str = "16";
/// A picture's size limits, the same as LensLink's.
const MAX_SIDE: i32 = 4096;
const MAX_AREA: i64 = 4096 * 2304;

/// What the interrupt callback and `FeedStopper` share. FFmpeg calls the callback from inside its blocking calls (connect,
/// accept, read) on the thread that made them.
#[derive(Default)]
struct Control {
    stopped: AtomicBool,
    timed_out: AtomicBool,
    /// Monotonic nanoseconds after which a blocking call gives up; 0 for never.
    deadline_ns: AtomicU64,
}

impl Control {
    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }

    fn wait_at_most(&self, time: Duration) {
        self.deadline_ns.store(monotonic_ns() + time.as_nanos() as u64, Ordering::Release);
    }

    fn wait_for_ever(&self) {
        self.deadline_ns.store(0, Ordering::Release);
    }

    fn callback(self: &Arc<Self>) -> ff::AVIOInterruptCB {
        ff::AVIOInterruptCB { callback: Some(interrupt), opaque: Arc::as_ptr(self) as *mut c_void }
    }
}

unsafe extern "C" fn interrupt(opaque: *mut c_void) -> c_int {
    // SAFETY: opaque is the Control the input keeps alive for as long as FFmpeg can call this
    let control = &*(opaque as *const Control);
    if control.stopped.load(Ordering::Acquire) {
        return 1;
    }
    let deadline = control.deadline_ns.load(Ordering::Acquire);
    if deadline != 0 && monotonic_ns() >= deadline {
        control.timed_out.store(true, Ordering::Release);
        return 1;
    }
    0
}

struct Stopper(Arc<Control>);

impl FeedStopper for Stopper {
    fn stop(&self) {
        self.0.stop();
    }
}

/// An opened libavformat input and what keeps it valid.
struct Input {
    ctx: *mut ff::AVFormatContext,
    /// The connection a listening stream is opened on first. Waiting for the sender has no time limit and probing has.
    io: *mut ff::AVIOContext,
    control: Arc<Control>,
}

impl Drop for Input {
    fn drop(&mut self) {
        // A camera is told goodbye but never for long
        self.control.wait_at_most(CLOSE_TIME);
        // SAFETY: both pointers are ours and the callback's Control is alive in self.control
        unsafe {
            ff::avformat_close_input(&mut self.ctx);
            if !self.io.is_null() {
                ff::avio_closep(&mut self.io);
            }
        }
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

/// What to open and how.
struct Target {
    url: String,
    /// The demuxer, named so nothing is probed for.
    format: &'static str,
    /// A listening stream accepts its sender on a connection of its own first, with these options.
    connection: Option<Vec<(&'static str, String)>>,
    /// Options for the demuxer.
    options: Vec<(&'static str, String)>,
}

fn target(stream: &NetworkStream) -> Target {
    let mut options: Vec<(&'static str, String)> = [("fflags", "+nobuffer+discardcorrupt"), ("probesize", PROBE_BYTES), ("analyzeduration", PROBE_MICROS), ("max_streams", MAX_STREAMS)]
        .iter().map(|(k, v)| (*k, v.to_string())).collect();
    match stream {
        NetworkStream::Rtsp { url } => {
            // Media goes over the control connection and a camera has no business with other kinds of address
            options.extend([
                ("rtsp_transport", "tcp".into()),
                ("allowed_media_types", "video".into()),
                ("timeout", (CONNECT_TIME.as_micros() / 2).to_string()),
                ("protocol_whitelist", "rtsp,tcp,rtp,udp".into()),
                ("format_whitelist", "rtsp".into()),
            ]);
            Target { url: url.clone(), format: "rtsp", connection: None, options }
        }
        NetworkStream::SrtListen { port } => {
            options.push(("format_whitelist", "mpegts".into()));
            Target { url: format!("srt://0.0.0.0:{port}?mode=listener"), format: "mpegts", connection: Some(Vec::new()), options }
        }
        NetworkStream::RtmpListen { port } => {
            options.push(("format_whitelist", "flv".into()));
            // Any application path and stream key is taken: FFmpeg only warns when they differ from these
            Target { url: format!("rtmp://0.0.0.0:{port}/live/telescope"), format: "flv", connection: Some(vec![("rtmp_listen", "1".into())]), options }
        }
    }
}

pub struct NetFeed {
    input: Input,
    packet: *mut ff::AVPacket,
    video: c_int,
    config: Config,
    synced: bool,
    first_keyframe_by: u64,
    last_picture: u64,
    end: Option<FeedEnd>,
}

// SAFETY: the raw pointers belong to this feed alone and one thread at a time (the stream's) uses them
unsafe impl Send for NetFeed {}

impl Drop for NetFeed {
    fn drop(&mut self) {
        // SAFETY: the packet is ours
        unsafe { ff::av_packet_free(&mut self.packet) };
    }
}

pub fn open(stream: &NetworkStream, open: &OpenStop) -> Result<NetFeed, NetworkError> {
    let control = Arc::new(Control::default());
    let abort = control.clone();
    open.watch(move || abort.stop());
    let result = open_with(stream, &control);
    // A stop during the open leaves nothing to read whatever else went wrong on the way
    result.map_err(|error| if control.stopped.load(Ordering::Acquire) { NetworkError::Stopped } else { error })
}

fn failed(what: &str, code: c_int) -> NetworkError {
    NetworkError::Failed(format!("{what}: {}", err_text(code)))
}

fn open_with(stream: &NetworkStream, control: &Arc<Control>) -> Result<NetFeed, NetworkError> {
    let target = target(stream);
    let url = CString::new(target.url.as_str()).map_err(|_| NetworkError::Failed("the address has a null byte".into()))?;
    let format_name = CString::new(target.format).unwrap();
    // SAFETY: FFmpeg's C API; every pointer made here is freed or handed to the Input that frees it
    unsafe {
        let iformat = ff::av_find_input_format(format_name.as_ptr());
        if iformat.is_null() {
            return Err(NetworkError::Failed(format!("this FFmpeg has no {} demuxer", target.format)));
        }
        let mut input = Input { ctx: ptr::null_mut(), io: ptr::null_mut(), control: control.clone() };
        let mut options = Dict::new(&target.options);
        let callback = control.callback();
        input.ctx = ff::avformat_alloc_context();
        if input.ctx.is_null() {
            return Err(NetworkError::Failed("out of memory".into()));
        }
        (*input.ctx).interrupt_callback = callback;
        if let Some(connection) = &target.connection {
            // Waiting for the sender has no limit: Stop and the stream being closed are the ways out
            control.wait_for_ever();
            let mut connection_options = Dict::new(connection);
            let code = ff::avio_open2(&mut input.io, url.as_ptr(), ff::AVIO_FLAG_READ as c_int, &callback, &mut connection_options.0);
            if code < 0 {
                return Err(failed("couldn't listen for the stream", code));
            }
            (*input.ctx).pb = input.io;
            (*input.ctx).flags |= ff::AVFMT_FLAG_CUSTOM_IO as c_int;
            control.wait_at_most(PROBE_TIME);
        } else {
            control.wait_at_most(CONNECT_TIME);
        }
        let mut ctx = input.ctx;
        let code = ff::avformat_open_input(&mut ctx, url.as_ptr(), iformat, &mut options.0);
        if code < 0 {
            // avformat_open_input freed the context itself
            input.ctx = ptr::null_mut();
            return Err(failed("couldn't open the stream", code));
        }
        input.ctx = ctx;
        let unknown = options.left_over();
        if !unknown.is_empty() {
            telescope_core::diagnostics::events().add("INFO", &format!("Network stream: this FFmpeg ignored the options {}", unknown.join(", ")));
        }
        control.wait_at_most(PROBE_TIME);
        // Audio and the rest are dropped before probing. Probing waits out its whole time for a track it can't decode (RTMP always
        // announces audio), so what is left out is also turned into plain data, which it has nothing to wait for.
        for index in 0..(*ctx).nb_streams as usize {
            let st = *(*ctx).streams.add(index);
            if (*(*st).codecpar).codec_type != ff::AVMediaType::AVMEDIA_TYPE_VIDEO {
                (*st).discard = ff::AVDiscard::AVDISCARD_ALL;
                (*(*st).codecpar).codec_type = ff::AVMediaType::AVMEDIA_TYPE_DATA;
                (*(*st).codecpar).codec_id = ff::AVCodecID::AV_CODEC_ID_NONE;
            }
        }
        let code = ff::avformat_find_stream_info(ctx, ptr::null_mut());
        if code < 0 {
            return Err(failed("couldn't read the stream's description", code));
        }
        let (video, config) = pick_video(ctx)?;
        let packet = ff::av_packet_alloc();
        if packet.is_null() {
            return Err(NetworkError::Failed("out of memory".into()));
        }
        let now = monotonic_ns();
        Ok(NetFeed { input, packet, video, config, synced: false, first_keyframe_by: now + FIRST_KEYFRAME_TIME.as_nanos() as u64, last_picture: now, end: None })
    }
}

/// The first video track, checked: H.264 in 8 bits, a size that is allowed and a configuration that makes sense.
unsafe fn pick_video(ctx: *mut ff::AVFormatContext) -> Result<(c_int, Config), NetworkError> {
    let mut found = None;
    for index in 0..(*ctx).nb_streams as usize {
        let st = *(*ctx).streams.add(index);
        if (*(*st).codecpar).codec_type == ff::AVMediaType::AVMEDIA_TYPE_VIDEO {
            found = Some((index as c_int, (*st).codecpar));
            break;
        }
    }
    let Some((index, par)) = found else {
        return Err(NetworkError::Failed("the stream has no video".into()));
    };
    if (*par).codec_id != ff::AVCodecID::AV_CODEC_ID_H264 {
        let name = std::ffi::CStr::from_ptr(ff::avcodec_get_name((*par).codec_id)).to_string_lossy().into_owned();
        return Err(NetworkError::Unsupported(name));
    }
    if (*par).bits_per_raw_sample > 8 {
        return Err(NetworkError::Unsupported(format!("H.264 with {} bits", (*par).bits_per_raw_sample)));
    }
    let (width, height) = ((*par).width, (*par).height);
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) || i64::from(width) * i64::from(height) > MAX_AREA {
        return Err(NetworkError::Failed(format!("the picture's size is outside what is allowed ({width}x{height})")));
    }
    let extra = if (*par).extradata.is_null() || (*par).extradata_size <= 0 {
        &[][..]
    } else {
        std::slice::from_raw_parts((*par).extradata, (*par).extradata_size as usize)
    };
    let config = Config::from_extradata(extra).map_err(NetworkError::Failed)?;
    Ok((index, config))
}

impl NetFeed {
    fn next(&mut self) -> Result<Packet, FeedEnd> {
        let control = self.input.control.clone();
        loop {
            // A stream that only sends audio or half pictures is as lost as a silent one
            let limit = if self.synced { self.last_picture + STALL_TIME.as_nanos() as u64 } else { self.first_keyframe_by };
            control.deadline_ns.store(limit, Ordering::Release);
            // SAFETY: packet and ctx are ours and the data is copied out before the packet is released
            let (code, data) = unsafe {
                let code = ff::av_read_frame(self.input.ctx, self.packet);
                if code < 0 {
                    (code, None)
                } else {
                    let pkt = &*self.packet;
                    let ours = pkt.stream_index == self.video;
                    let corrupt = pkt.flags & ff::AV_PKT_FLAG_CORRUPT as c_int != 0;
                    let size = pkt.size.max(0) as usize;
                    let data = (ours && !corrupt && size <= MAX_PACKET && !pkt.data.is_null()).then(|| std::slice::from_raw_parts(pkt.data, size).to_vec());
                    if ours && (corrupt || size > MAX_PACKET) {
                        // A damaged picture breaks the ones after it
                        self.synced = false;
                    }
                    if ours && size > MAX_PACKET {
                        ff::av_packet_unref(self.packet);
                        return Err(FeedEnd::Error(format!("network stream: a packet of {size} bytes is too big")));
                    }
                    ff::av_packet_unref(self.packet);
                    (0, data)
                }
            };
            if code < 0 {
                return Err(self.ended(code));
            }
            let Some(bytes) = data.filter(|d| !d.is_empty()) else { continue };
            let unit = self.config.annex_b(&bytes).map_err(|error| FeedEnd::Error(format!("network stream: {error}")))?;
            if !self.synced {
                if !annexb::starts_decoding(&unit) {
                    continue;
                }
                self.synced = true;
            }
            self.last_picture = monotonic_ns();
            return Ok(Packet { data: unit, time_ns: self.last_picture });
        }
    }

    fn ended(&self, code: c_int) -> FeedEnd {
        let control = &self.input.control;
        if control.stopped.load(Ordering::Acquire) {
            FeedEnd::Stopped
        } else if control.timed_out.load(Ordering::Acquire) {
            let what = if self.synced { "no picture for 5 seconds" } else { "no keyframe from the stream" };
            FeedEnd::Error(format!("network stream: {what}"))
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
            self.end = Some(end.clone());
        }
        result
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stopper(self.input.control.clone()))
    }

    fn is_keyframe(&self, data: &[u8]) -> bool {
        annexb::has_idr(data)
    }
}
