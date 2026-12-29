//! Between link and media: encoded video coming in, decoded frames going out. The media crate implements Decoders.

use crate::frame::{Frame, FrameContext, FrameStage, FrameStep};
use crate::host::{FrameStore, PacketStepFactory};
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Codec {
    /// Annex-B H.264, in chunks that needn't line up with access units.
    H264,
    /// Annex-B H.265, framed as H.264 is (network streams and Mobcam).
    H265,
    /// One JPEG per packet (Heavy streams).
    Mjpeg,
    /// One VP8 frame per packet (the Browser camera, from a browser that has no H.264).
    Vp8,
}

/// The H.264 access unit delimiter. The decoder knows a picture is complete once the next unit starts, so a feed puts this after each one.
pub const ACCESS_UNIT_DELIMITER: [u8; 6] = [0, 0, 0, 1, 0x09, 0xf0];

/// A piece of encoded video as it arrived.
#[derive(Clone, Debug)]
pub struct Packet {
    pub data: Vec<u8>,
    /// When it arrived, monotonic nanoseconds.
    pub time_ns: u64,
}

/// Why a feed ended.
#[derive(Clone, Debug, PartialEq)]
pub enum FeedEnd {
    /// Stopped from this side (FeedStopper).
    Stopped,
    /// The other side closed it.
    Closed,
    Error(String),
}

/// Ends a feed's blocked read from another thread.
pub trait FeedStopper: Send + Sync {
    fn stop(&self);
}

/// Lets a stop reach a feed that is still being opened (connecting, handshaking, waiting for the head), before there is a
/// FeedStopper to ask. The opener registers what ends its blocked step with `watch`; a stop before that ends it at once.
#[derive(Clone, Default)]
pub struct OpenStop {
    state: Arc<std::sync::Mutex<(bool, Option<Box<dyn Fn() + Send>>)>>,
    waiting: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    needed: Option<Arc<dyn Fn(&str) + Send + Sync>>,
}

impl OpenStop {
    /// Report a source-specific wait while opening stays in progress.
    pub fn with_waiting(report: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self { waiting: Some(Arc::new(report)), ..Self::default() }
    }

    pub fn report_waiting(&self, text: &str) {
        if let Some(report) = &self.waiting {
            report(text);
        }
    }

    /// The same with a report for what only the person can do.
    pub fn with_needed(self, report: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self { needed: Some(Arc::new(report)), ..self }
    }

    /// Report that opening waits for the person, like for a key.
    pub fn report_needed(&self, text: &str) {
        match &self.needed {
            Some(report) => report(text),
            None => self.report_waiting(text),
        }
    }

    pub fn stop(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.0 = true;
        if let Some(abort) = st.1.take() {
            abort();
        }
    }

    pub fn stopped(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    /// What ends the open's blocked step, called at once when it's stopped already.
    pub fn watch(&self, abort: impl Fn() + Send + 'static) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.0 {
            abort();
        }
        st.1 = Some(Box::new(abort));
    }

    /// Whether both are the same open.
    pub fn is(&self, other: &OpenStop) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }
}

/// Encoded video from a phone or another source, read on the stream's thread.
pub trait VideoFeed: Send {
    fn read(&mut self) -> Result<Packet, FeedEnd>;
    fn stopper(&self) -> Box<dyn FeedStopper>;
    /// What the last read gave decoded to a picture; a feed that falls back while none has (UDP) waits for this.
    fn decoded(&mut self) {}
    /// A flag the reader sets when a picture came out of the decoder, for a feed that is blocked in read() when that happens and so can't be told
    /// with decoded(). A feed that gives one doesn't hear decoded().
    fn decoded_flag(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }
    /// A count the feed adds to when it skips frames to catch up (UDP resyncing on a keyframe), so they still count as arrived. The reader takes it as it decodes.
    fn skipped_frames(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicU32>> {
        None
    }
    /// Where the feed keeps the rate its sender really runs at, for the stream to follow (see `frame_rate`); None for a feed whose source asks the sender.
    fn frame_rate(&self) -> Option<crate::frame_rate::SharedRate> {
        None
    }
    /// Whether this data (as read() gave it) lets decoding start afresh, for the reader that drops a stale backlog up to one.
    /// Our phone's Light by default: an IDR slice or a sequence parameter set in H.264 (the phone sends one just ahead of an IDR, as a write of its own over TCP),
    /// a video parameter set in H.265.
    fn is_keyframe(&self, data: &[u8]) -> bool {
        crate::h264::has_idr_or_sps(data) || crate::h264::has_h265_vps(data)
    }
    /// Whether each packet read is a whole picture (or a unit the decoder can start at), so a reader may drop whole packets to catch up.
    /// A byte stream cut into chunks (TCP's H.264) isn't, so the reader cuts it into pictures itself.
    fn packetized(&self) -> bool {
        true
    }
    /// Asks the sender for a keyframe, soon; false if this feed has no way to. Called on the thread that reads.
    fn request_keyframe(&mut self) -> bool {
        false
    }
    /// When (monotonic nanoseconds) the packet read last should reach the screen, for a feed that evens out a sender's bursts. The reader decodes at once
    /// and waits for this afterwards, so the wait hides behind the decoding instead of adding to it.
    fn show_at_ns(&mut self) -> Option<u64> {
        None
    }
    /// Where the sound that comes in the same stream goes from now on; a feed that carries none ignores it.
    fn send_sound_to(&mut self, sink: Box<dyn crate::audio::SoundSink>) {
        let _ = sink;
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DecodeOptions {
    /// Decode on the graphics card when it can (VA-API, D3D11VA); software otherwise.
    pub hardware: bool,
}

/// What one packet decoded to: the newest finished frame (older ones are dropped to keep latency down) and how many finished.
#[derive(Debug, Default)]
pub struct Decoded {
    pub newest: Option<Frame>,
    pub count: u32,
}

/// Why a phone's H.265 is given up on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum H265Trouble {
    /// The graphics card doesn't decode it (any more), so the processor would have to.
    Card,
    /// The card got stuck and decodes no more H.265 from phones this run, which isn't the phone's doing.
    CardStuck,
    /// The card decodes it more slowly than it comes.
    TooSlow,
    /// It says it may hold pictures back, or isn't 8-bit.
    Setup,
}

/// What the graphics card makes of H.265.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum H265Card {
    /// There's none that decodes it, or it got stuck this run.
    #[default]
    No,
    /// It can, but went wrong at it this run: only when someone asks for another try (h265_again).
    Failed,
    Yes,
}

/// Encoded audio to 48 kHz mono s16le, the PCM the phone's /v1/audio sends.
pub trait AudioDecoder: Send {
    /// One packet's samples; empty when it doesn't decode.
    fn decode(&mut self, packet: &[u8]) -> Vec<u8>;
}

pub trait Decoder: Send {
    fn decode(&mut self, packet: &Packet) -> Decoded;
    /// Whether it really ended up on the graphics card.
    fn hardware(&self) -> bool;
    /// Whether it reads H.265, which costs the processor more than H.264.
    fn h265(&self) -> bool {
        false
    }
    /// For a decoder that may change horses mid-stream: ask gets the stream a keyframe, so a new decoder has something to start from.
    fn on_keyframe_needed(&mut self, ask: Box<dyn Fn() + Send>) {
        let _ = ask;
    }
    /// For our phone's stream, which goes from H.264 to H.265 and back while it runs: tell hears once each time H.265 doesn't go well here,
    /// so the phone is asked for H.264. The decoder keeps the picture going meanwhile.
    fn on_h265_trouble(&mut self, tell: Box<dyn Fn(H265Trouble) + Send>) {
        let _ = tell;
    }
    /// Where the frame rate the stream is meant to run at goes, for a decoder that hands over to software when the card can't keep up.
    /// The stream sets it when it opens and whenever the rate changes.
    fn target_fps_cell(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicU32>> {
        None
    }
    /// Asks how decoding has gone lately: one plain line (the decoder in use, decode and copy time a picture), for the log when a stream struggles.
    fn timing_probe(&self) -> Option<TimingProbe> {
        None
    }
    /// Where this stream's phone clock offset is kept up to date, for a decoder that reads the capture time the phone stamps on each frame:
    /// it turns it into this computer's clock (Frame::capture_ns). Set before the first packet; a decoder with no capture times ignores it.
    fn set_phone_clock(&mut self, clock: std::sync::Arc<crate::clock::PhoneClock>) {
        let _ = clock;
    }
    /// Where the stream's frame steps say whether they start on the graphics card (FramePipeline::surface_wish). Only while it is set may a decoder
    /// hand over a picture that still sits on the card instead of one in memory; a decoder with nothing on the card ignores it.
    fn set_surface_wish(&mut self, wish: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        let _ = wish;
    }
    /// decode, while nobody looks at the stream's pictures: the packet still goes into the decoder, so the picture after the pause needs no keyframe,
    /// but no picture comes out, and a decoder that can skips copying it off the card and converting it. Only count is set.
    fn decode_unseen(&mut self, packet: &Packet) -> Decoded {
        Decoded { newest: None, count: self.decode(packet).count }
    }
    /// decode, for a picture that newer ones already wait behind: a decoder that can leaves it where it is and gives only the count, others give it.
    fn decode_overdue(&mut self, packet: &Packet) -> Decoded {
        self.decode(packet)
    }
}

/// What a Decoder's timing_probe gives: callable from another thread while the decoder runs.
pub type TimingProbe = std::sync::Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// Turns a frame into RGB at another size, for the preview.
pub trait Scaler: Send {
    /// RGB24, width * height * 3 bytes.
    fn rgb(&mut self, frame: &Frame, width: u32, height: u32) -> Vec<u8>;

    /// The same picture as RGBA with alpha 255, width * height * 4 bytes (empty when rgb gives the wrong size).
    fn rgba(&mut self, frame: &Frame, width: u32, height: u32) -> Vec<u8> {
        let rgb = self.rgb(frame, width, height);
        if rgb.len() != width as usize * height as usize * 3 {
            return Vec::new();
        }
        let mut rgba = vec![0; rgb.len() / 3 * 4];
        crate::image::add_alpha(&rgb, width as usize, &mut rgba);
        rgba
    }

    /// The picture as RGB into `out` (width * height * 3 bytes), so the caller's own buffer is the one that's filled. False when
    /// it didn't fit and out is left as it was.
    fn rgb_into(&mut self, frame: &Frame, width: u32, height: u32, out: &mut [u8]) -> bool {
        let rgb = self.rgb(frame, width, height);
        let fits = rgb.len() == out.len();
        if fits {
            out.copy_from_slice(&rgb);
        }
        fits
    }

    /// The picture as opaque RGBA (alpha 255) into `out` (width * height * 4 bytes), avoiding RGB-to-RGBA conversion on the UI thread.
    fn rgba_into(&mut self, frame: &Frame, width: u32, height: u32, out: &mut [u8]) -> bool {
        let pixels = width as usize * height as usize;
        if out.len() != pixels * 4 || pixels == 0 {
            return false;
        }
        if !self.rgb_into(frame, width, height, &mut out[..pixels * 3]) {
            return false;
        }
        for i in (0..pixels).rev() {
            let (r, g, b) = (out[i * 3], out[i * 3 + 1], out[i * 3 + 2]);
            out[i * 4] = r;
            out[i * 4 + 1] = g;
            out[i * 4 + 2] = b;
            out[i * 4 + 3] = 255;
        }
        true
    }

    /// Like `rgba_into`, for a picture that may still be on the graphics card: scales it there when possible instead of reading the whole frame back first.
    fn rgba_picture_into(&mut self, frame: &PipelineFrame, width: u32, height: u32, out: &mut [u8]) -> bool {
        self.rgba_into(&frame.land(), width, height, out)
    }
}

/// A video stream FFmpeg reads off the network, for the stream sources of other camera apps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkStream {
    /// Telescope pulls it from a phone or camera. The URL is `rtsp://` with the host, an optional port and path.
    Rtsp { url: String },
    /// Telescope listens on the port for one app to send SRT (MPEG-TS inside), until the feed is closed.
    SrtListen { port: u16 },
    /// Telescope listens on the port for one RTMP publish, whatever the application path and stream key, until the feed is closed.
    RtmpListen { port: u16 },
    /// An `http://` or `https://` address. The streams crate does the downloading and FFmpeg never gets the address.
    Http { url: String },
}

/// What downloaded video is wrapped in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    MpegTs,
    Flv,
    /// MP4 in fragments, as live streams send it.
    Mp4,
    /// Matroska, WebM included.
    Matroska,
    /// Bare H.264 in Annex B.
    H264,
    /// Bare H.265 in Annex B.
    H265,
}

/// A stretch of downloaded video that reads as one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub container: Container,
    /// Pieces of one round share a clock, and so do the picture and the sound of that round.
    pub round: u32,
}

/// Video a source downloads itself, piece by piece. A read gives 0 at the end of a piece; the errors it gives are for the log.
pub trait StreamBytes: std::io::Read + Send {
    /// The piece that the reads after this give, None once there are no more. Asked before the first read too.
    fn next_piece(&mut self) -> Option<Piece>;
}

/// How much of a stream arrives at once, for one that comes in parts of a few seconds: the reader plays them at their own speed and keeps
/// at least this much in hand.
#[derive(Clone, Debug, Default)]
pub struct Pace(Arc<std::sync::atomic::AtomicU64>);

impl Pace {
    pub fn set(&self, time: Duration) {
        self.0.store(time.as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn get(&self) -> Duration {
        Duration::from_nanos(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// Downloaded video for `Media::open_byte_stream`.
pub struct ByteStream {
    pub video: Box<dyn StreamBytes>,
    /// The sound, where it comes by itself.
    pub sound: Option<Box<dyn StreamBytes>>,
    /// None for a stream that arrives as it's filmed.
    pub pace: Option<Pace>,
    /// Ends the download, a read that is waiting included.
    pub stop: Arc<dyn FeedStopper>,
}

/// Why a network stream didn't open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetworkError {
    /// The open was stopped from this side.
    Stopped,
    /// The stream carries video Telescope doesn't take; the codec's name.
    Unsupported(String),
    /// The stream carries sound or data and no video.
    NoVideo,
    /// The camera refused the user name or password (RTSP 401 or 403).
    WrongLogin,
    /// The camera answered that it has nothing at that path (RTSP 404).
    NotFound,
    /// Another program already uses the port to listen on.
    PortInUse(u16),
    /// Anything else (English, for the log and bug reports).
    Failed(String),
}

/// What a network stream leaves for the source's card besides an error (a picture too large, even one that grows while it runs) and what
/// it remembers for its next open: whether its RTSP camera has to be read over UDP, and which senders were refused and until when.
#[derive(Clone, Default)]
pub struct NetworkNotes(Arc<Mutex<Option<(u64, u64)>>>, Arc<std::sync::atomic::AtomicBool>, Arc<Mutex<Vec<(IpAddr, Instant)>>>, Arc<Mutex<StreamOrigin>>);

/// What a network stream says about where it comes from. The texts are the sender's own words, cut to a length and not cleaned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamOrigin {
    pub title: String,
    pub encoder: String,
    /// Who sends it, for a stream that comes to this computer.
    pub sender: Option<IpAddr>,
}

/// How long a refused sender leaves the port to others.
const REFUSED_FOR: Duration = Duration::from_secs(60);

impl NetworkNotes {
    pub fn too_large(&self, width: u64, height: u64) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some((width, height));
    }

    pub fn clear(&self) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn set_sender(&self, sender: IpAddr) {
        self.3.lock().unwrap_or_else(|e| e.into_inner()).sender = Some(sender);
    }

    /// Leaves out what is empty: only some of an HLS stream's parts may say it.
    pub fn set_title(&self, title: String, encoder: String) {
        let mut origin = self.3.lock().unwrap_or_else(|e| e.into_inner());
        if !title.is_empty() {
            origin.title = title;
        }
        if !encoder.is_empty() {
            origin.encoder = encoder;
        }
    }

    pub fn origin(&self) -> StreamOrigin {
        self.3.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The size of the picture that was refused for being too large.
    pub fn refused_size(&self) -> Option<(u64, u64)> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The camera refused TCP and the last open that worked used UDP; the next one starts there.
    pub fn rtsp_udp(&self) -> bool {
        self.1.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_rtsp_udp(&self, udp: bool) {
        self.1.store(udp, std::sync::atomic::Ordering::Relaxed);
    }

    /// Takes nothing from this sender for a while.
    pub fn refuse(&self, sender: IpAddr) {
        self.2.lock().unwrap_or_else(|e| e.into_inner()).push((sender, Instant::now() + REFUSED_FOR));
    }

    pub fn refused(&self, sender: IpAddr) -> bool {
        let mut refused = self.2.lock().unwrap_or_else(|e| e.into_inner());
        refused.retain(|(_, until)| *until > Instant::now());
        refused.iter().any(|(ip, _)| *ip == sender)
    }
}

/// What the media crate offers the rest of the app.
pub trait Media: Send + Sync {
    fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String>;
    fn scaler(&self) -> Box<dyn Scaler>;
    /// Opus as WebRTC carries it (the Browser camera's mic).
    fn opus_decoder(&self) -> Result<Box<dyn AudioDecoder>, String> {
        Err("Opus decoding isn't in this build".into())
    }
    /// AAC-LC in packets of one frame, as its AudioSpecificConfig describes it.
    fn aac_decoder(&self, _config: &[u8]) -> Result<Box<dyn AudioDecoder>, String> {
        Err("AAC decoding isn't in this build".into())
    }

    /// A decoder whose H.264 goes through tap's packet steps first (StreamWorker.packets); other codecs ignore the tap.
    fn decoder_with_tap(&self, codec: Codec, options: &DecodeOptions, tap: Arc<dyn PacketTap>) -> Result<Box<dyn Decoder>, String> {
        let _ = tap;
        self.decoder(codec, options)
    }
    /// Reads frames off a feed through a decoder (H264Reader.read): ends data that never makes a frame and counts what's behind each one.
    fn frame_reader(&self, feed: Box<dyn VideoFeed>, decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
        let _ = (feed, decoder);
        Err("frame readers aren't in this build".into())
    }
    /// A stream's packet steps, empty until set.
    fn packet_tap(&self) -> Option<Arc<dyn PacketTap>> {
        None
    }
    /// Runs a stream's frame steps; one per stream.
    fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
        Err("frame steps aren't in this build".into())
    }
    /// Every running stream's newest frame (frames.Frames); one for the whole app.
    fn stream_frames(&self) -> Option<Arc<dyn StreamFrames>> {
        None
    }
    /// What decodes now and what the next decoder may use, for Advanced and Copy diagnostics.
    fn decoding_status(&self) -> DecodingStatus {
        DecodingStatus::default()
    }
    /// Whether the graphics card decodes H.265, found out once by giving it a small picture. Blocking the first time.
    fn h265_on_card(&self) -> H265Card {
        H265Card::No
    }
    /// Someone asked for H.265 again: a card that failed at it this run may be used for it once more.
    fn h265_again(&self) {}
    /// A picture file's bytes (PNG, JPEG, WebP or BMP) as an RGBA frame, for the pictures plugins put behind the person.
    fn decode_picture(&self, bytes: &[u8]) -> Result<Frame, String> {
        let _ = bytes;
        Err("pictures can't be read in this build".into())
    }
    /// Whether open_network_stream can read SRT, which not every FFmpeg is built with.
    fn reads_srt(&self) -> bool {
        true
    }
    /// The H.264 or H.265 of a network stream as Annex B access units, with its sound for `VideoFeed::send_sound_to`. A listening stream waits for its sender until `open` stops it.
    fn open_network_stream(&self, stream: &NetworkStream, open: &OpenStop, notes: &NetworkNotes) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
        let _ = (stream, open, notes);
        Err(NetworkError::Failed("network streams aren't in this build".into()))
    }
    /// The same for video the source downloads itself.
    fn open_byte_stream(&self, stream: ByteStream, open: &OpenStop, notes: &NetworkNotes) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
        let _ = (stream, open, notes);
        Err(NetworkError::Failed("network streams aren't in this build".into()))
    }
}

/// A frame read off a feed, with the wire bytes behind it and how many frames arrived for it (the ones skipped to keep up too).
#[derive(Debug)]
pub struct ReadFrame {
    pub frame: Frame,
    pub bytes: u64,
    pub count: u32,
}

/// What arrived off a feed while nobody looked at its pictures (FrameReader::read_unseen): the wire bytes and how many frames.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Arrived {
    pub bytes: u64,
    pub count: u32,
}

/// Frames from one feed, read on the stream's thread.
pub trait FrameReader: Send {
    fn read(&mut self) -> Result<ReadFrame, FeedEnd>;
    /// read, while nobody looks at the stream's pictures (the frame steps paused): the feed is read and decoded as usual, so the next read
    /// needs no keyframe, but what was made is only counted, and a reader that can leaves out the work of handing the picture over.
    fn read_unseen(&mut self) -> Result<Arrived, FeedEnd> {
        self.read().map(|f| Arrived { bytes: f.bytes, count: f.count })
    }
    fn stopper(&self) -> Box<dyn FeedStopper>;
    /// Whether its decoder runs on the graphics card.
    fn hardware(&self) -> bool;
}

/// The plugins' packet steps for one stream (packets.Tap). Each decoder opened with it gets fresh steps of its own.
pub trait PacketTap: Send + Sync {
    /// The steps by owner, in order: an owner new here gets a fresh step in each decoder, one already on keeps its own, [] takes them all off.
    /// True if any came on or off, so the stream asks the phone for a keyframe.
    fn set(&self, makers: Vec<(String, Arc<dyn PacketStepFactory>)>) -> bool;
    /// Whether any plugin changes this stream's packets.
    fn on(&self) -> bool;
}

/// One plugin's frame step, where it runs.
#[derive(Debug)]
pub struct StagedStep {
    /// The plugin's name, for the log when its step fails.
    pub owner: String,
    pub stage: FrameStage,
    pub step: FrameStep,
}

/// What a card picture's landing gave instead of the picture when the card failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandIn {
    /// The picture the card's steps began from, without them (uncropped, ungraded): nothing to send in the picture's place but the last good one.
    Unprocessed,
    /// A dark frame, for a picture whose steps hide something: showing the room would be worse.
    Dark,
}

/// The camera's size as FramePipeline::camera_fit holds it (width in the high half), 0 while the camera isn't open.
pub fn pack_camera_fit((width, height): (u32, u32)) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}

/// The size pack_camera_fit stored, None for 0.
pub fn unpack_camera_fit(packed: u64) -> Option<(u32, u32)> {
    (packed != 0).then_some(((packed >> 32) as u32, packed as u32))
}

/// A media-owned card picture; landing and its cache belong to the implementation.
pub trait CardPicture: Send + Sync {
    fn land(&self) -> Frame;
    fn land_until(&self, _cancel: &dyn Fn() -> bool) -> Frame {
        self.land()
    }
    /// The RAM picture if a landing already made it, without waiting for the card.
    fn landed(&self) -> Option<Frame>;
    fn as_any(&self) -> &dyn std::any::Any;
    /// The picture fitted into width x height as the virtual camera fits frames (image::fit_box, black bars), scaled on the card so only
    /// that much comes back. None when this picture can't be (the caller lands it and fits it itself).
    fn land_fitted(&self, _width: u32, _height: u32, _cancel: &dyn Fn() -> bool) -> Option<Frame> {
        None
    }
    /// The picture land_fitted made for width x height, if it was made already: for a reader that paints from the camera's size and can't wait for the card.
    fn landed_fitted(&self, _width: u32, _height: u32) -> Option<Frame> {
        None
    }
    /// Whether the card can fit this picture into width x height (land_fitted may still fail), whether or not it landed already.
    fn fits_on_card(&self, _width: u32, _height: u32) -> bool {
        false
    }
    /// Whether land_fitted keeps what it makes, so landed_fitted can give it to a reader that can't wait for the card.
    fn keeps_fitted(&self) -> bool {
        false
    }
    /// The whole picture's bytes where the card put them, for a reader that only passes them on (DecodedSurface::read). None when it has to be landed.
    fn in_place(&self) -> Option<Arc<dyn crate::frame::DecodedSurface>> {
        None
    }
    /// What stands in for the picture, once its landing failed; None while it is the real one (or not landed yet).
    fn stood_in(&self) -> Option<StandIn> {
        None
    }
}

/// A finished pipeline picture; with a card picture its own frame has only the size and stamps, and every landing shares the same pixels.
#[derive(Clone)]
pub struct PipelineFrame {
    frame: Frame,
    picture: Option<Arc<dyn CardPicture>>,
}

impl PipelineFrame {
    pub fn new(frame: Frame, picture: Option<Arc<dyn CardPicture>>) -> Self {
        // The pixels in hand are the picture's input, not what it came to: nothing reads them, and a decoder surface in them would stay held
        let frame = if picture.is_some() { frame.without_pixels() } else { frame };
        Self { frame, picture }
    }

    /// Size, number and stamps; the pixels are only here when there is no card picture (see landed).
    pub fn metadata(&self) -> &Frame {
        &self.frame
    }

    /// How long ago (in ns) the picture was published, at now.
    pub fn age(&self, now_ns: u64) -> u64 {
        now_ns.saturating_sub(self.frame.time_ns)
    }

    /// Whether this is the same picture as other, whatever their stamps.
    pub fn same_picture(&self, other: &PipelineFrame) -> bool {
        match (&self.picture, &other.picture) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => Arc::ptr_eq(&self.frame.data, &other.frame.data),
            _ => false,
        }
    }

    /// Frame::set_layout_at, for a picture that may still be on the card.
    pub fn set_layout_at(&mut self, hidings: Option<u64>) {
        self.frame.set_layout_at(hidings);
    }

    pub fn picture(&self) -> Option<&Arc<dyn CardPicture>> {
        self.picture.as_ref()
    }

    /// The RAM picture with the publication's stamps, read back from the card if it hasn't been: the caller waits, so never the window's thread or under a lock others need.
    pub fn land(&self) -> Frame {
        self.land_until(&|| false)
    }

    pub fn land_until(&self, cancel: &dyn Fn() -> bool) -> Frame {
        let mut frame = self.picture.as_ref().map_or_else(|| self.frame.clone(), |p| p.land_until(cancel));
        frame.number = self.frame.number;
        frame.time_ns = self.frame.time_ns;
        frame.capture_ns = self.frame.capture_ns;
        frame.phone_share = self.frame.phone_share;
        frame.set_layout_at(self.frame.layout_at());
        frame
    }

    /// The picture fitted into width x height on the card with the publication's stamps (CardPicture::land_fitted), None for a picture
    /// already in memory or one the card can't fit. The caller waits, like land.
    pub fn land_fitted_until(&self, width: u32, height: u32, cancel: &dyn Fn() -> bool) -> Option<Frame> {
        let mut frame = self.picture.as_ref()?.land_fitted(width, height, cancel)?;
        frame.number = self.frame.number;
        frame.time_ns = self.frame.time_ns;
        frame.capture_ns = self.frame.capture_ns;
        frame.phone_share = self.frame.phone_share;
        frame.set_layout_at(self.frame.layout_at());
        Some(frame)
    }

    /// What land_fitted_until already made for width x height, with the publication's stamps, without waiting for the card.
    pub fn landed_fitted(&self, width: u32, height: u32) -> Option<Frame> {
        let mut frame = self.picture.as_ref()?.landed_fitted(width, height)?;
        frame.number = self.frame.number;
        frame.time_ns = self.frame.time_ns;
        frame.capture_ns = self.frame.capture_ns;
        frame.phone_share = self.frame.phone_share;
        frame.set_layout_at(self.frame.layout_at());
        Some(frame)
    }

    /// Whether the card can fit the picture into width x height (CardPicture::fits_on_card); a picture in memory can't.
    pub fn fits_on_card(&self, width: u32, height: u32) -> bool {
        self.picture.as_ref().is_some_and(|p| p.fits_on_card(width, height))
    }

    /// Whether the picture keeps the fitted copy the card makes (CardPicture::keeps_fitted).
    pub fn keeps_fitted(&self) -> bool {
        self.picture.as_ref().is_some_and(|p| p.keeps_fitted())
    }

    /// The picture as a frame whose pixels stay where the card put them (CardPicture::in_place), with the publication's stamps.
    pub fn in_place(&self) -> Option<Frame> {
        let mut frame = Frame::from_surface(self.frame.width, self.frame.height, self.frame.format, self.picture.as_ref()?.in_place()?);
        frame.number = self.frame.number;
        frame.time_ns = self.frame.time_ns;
        frame.capture_ns = self.frame.capture_ns;
        frame.phone_share = self.frame.phone_share;
        frame.set_layout_at(self.frame.layout_at());
        Some(frame)
    }

    /// What stands in for the picture when the card failed to land it (CardPicture::stood_in).
    pub fn stood_in(&self) -> Option<StandIn> {
        self.picture.as_ref()?.stood_in()
    }

    /// The RAM picture if it is there without a readback, so a thread that can't wait for the card can still read what has landed.
    pub fn landed(&self) -> Option<Frame> {
        let mut frame = match &self.picture {
            Some(p) => p.landed()?,
            None => self.frame.clone(),
        };
        frame.number = self.frame.number;
        frame.time_ns = self.frame.time_ns;
        frame.capture_ns = self.frame.capture_ns;
        frame.phone_share = self.frame.phone_share;
        frame.set_layout_at(self.frame.layout_at());
        Some(frame)
    }

    pub fn stamp(&mut self, number: u64, time_ns: u64) {
        self.frame.number = number;
        self.frame.time_ns = time_ns;
    }
}

impl From<Frame> for PipelineFrame {
    fn from(frame: Frame) -> Self {
        Self::new(frame, None)
    }
}

/// A stream's frame steps, run in stage order (registration order within a stage); a step that fails passes the frame on unchanged.
pub trait FramePipeline: Send {
    /// The steps from the next frame on (set_pipeline); give them in registration order.
    fn set_steps(&mut self, steps: Vec<StagedStep>);
    /// `owner`'s steps swapped for these, the others left as they are with what they hold.
    fn replace_steps(&mut self, _owner: &str, _stage: crate::frame::FrameStage, _steps: Vec<crate::frame::FrameStep>) {}
    /// The same for an owner with steps at several stages, each going behind the ones of `after` in its stage.
    fn replace_staged(&mut self, _owner: &str, _steps: Vec<(crate::frame::FrameStage, crate::frame::FrameStep)>, _after: &[String]) {}
    fn process(&mut self, frame: Frame, ctx: &dyn FrameContext) -> Frame;
    /// Keep a card picture when supported; existing pipelines still return their RAM frame.
    fn process_picture(&mut self, frame: Frame, ctx: &dyn FrameContext) -> PipelineFrame {
        self.process(frame, ctx).into()
    }
    /// A frame that already went through process, run through the steps that hide things (stages Privacy and Cover) again: for the frame
    /// a stalled stream keeps sending when those steps just changed. A Background step that wasn't in the steps before can't be run on a finished
    /// picture, so it makes the frame dark instead. None when none of them had anything to hide, or this pipeline can't.
    fn hide_again(&mut self, _frame: Frame, _ctx: &dyn FrameContext) -> Option<Frame> {
        None
    }
    fn is_empty(&self) -> bool;
    /// The steps that would hide something in the next frame, by plugin and stage.
    fn hiding(&self, _ctx: &dyn FrameContext) -> Vec<(String, crate::frame::FrameStage)> {
        Vec::new()
    }
    /// Whether the next frame can show other streams' pictures: a step lays them out, and none covers the result. That is decided here for the frame, and kept to.
    fn shows_others(&mut self, _source_id: &str) -> bool {
        false
    }
    /// Whether the next frame shows this stream's own picture alone: no step lays out others' and none covers it. Asked right after shows_others.
    fn shows_itself(&mut self, _source_id: &str) -> bool {
        false
    }
    /// The next frame follows a gap (the steps were not run for a while): every step that keeps pictures of its own starts again.
    fn forget_history(&mut self) {}
    /// True once after pictures stopped being worked on in memory a while ago: what that freed can go back to the system.
    fn take_freed(&mut self) -> bool {
        false
    }
    /// Whether the stream's phone may be asked to draw steps into the picture before it sends it, for a computer that can't keep up.
    fn let_phone_draw(&mut self, _on: bool) {}
    /// The `draw` control the phone needs now, once each time it changes.
    fn take_phone_drawing(&mut self) -> Option<serde_json::Value> {
        None
    }
    /// The share of a picture's time the steps took lately: 0 while none of them is one the phone could draw, 1 while such a step can't be shown here at all.
    fn phone_could_save(&self) -> f32 {
        0.0
    }
    /// Where to count what each step costs while the stats ask for it (Timers::on); a pipeline that can't just doesn't.
    fn set_stats(&mut self, _stats: Arc<crate::stats::SourceStats>) {}
    /// Set while the first step to run does it on the graphics card: the only frames a decoder may leave on the card are the ones this wants.
    /// None for a pipeline that never takes one.
    fn surface_wish(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        None
    }
    /// Where the stream's camera says what size it takes, (width << 32 | height) while it is open and 0 while it isn't, so a plain stream's
    /// pictures can be scaled to it on the card. None for a pipeline that never does.
    fn camera_fit(&self) -> Option<Arc<std::sync::atomic::AtomicU64>> {
        None
    }
    /// Which stream this is, before its first frame: what its steps answer can depend on it (CpuStep::idle).
    fn set_source(&mut self, _source_id: &str) {}
    /// Set while no step needs the picture and nothing converts it on the card, so the stream may let pictures wait for the card to scale them. None for a pipeline that never does.
    fn plain_steps(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        None
    }
}

/// Goes with a stream's picture to whatever keeps it for a while before it leaves the app, which sends it inside `let_out`.
#[derive(Clone)]
pub struct Leave {
    pub slot: Arc<dyn FrameSlot>,
    /// The epoch the picture was made under, as FrameSlot::publish_at has it.
    pub entered: u64,
    /// FrameSlot::hidings when its steps began, for a picture that can show other streams.
    pub layout: Option<u64>,
}

impl Leave {
    /// Whether nothing began hiding since the picture was made.
    pub fn ok(&self) -> bool {
        !self.slot.owes_hiding(Some(self.entered)) && self.entered >= self.slot.leaves_from() && self.layout.is_none_or(|at| at == self.slot.hidings())
    }

    /// Runs `send` if the picture may still leave (None: nothing can hide it). What begins hiding meanwhile waits for it, so `send` only takes the picture out.
    pub fn let_out<R>(leave: Option<&Leave>, send: impl FnOnce() -> R) -> Option<R> {
        let _on_its_way = leave.and_then(|leave| leave.slot.sending());
        leave.is_none_or(Leave::ok).then(send)
    }
}

/// The pictures on their way out of the app, each from the last look for a hiding until it is out.
#[derive(Default)]
pub struct OnTheWay {
    /// The next one's number, and the numbers of those under way.
    pictures: Mutex<(u64, Vec<u64>)>,
    gone: Condvar,
}

/// One of them, out once this is dropped.
pub struct Sending<'a>(&'a OnTheWay, u64);

impl OnTheWay {
    pub fn enter(&self) -> Sending<'_> {
        let mut pictures = self.pictures.lock().unwrap_or_else(PoisonError::into_inner);
        let number = pictures.0;
        pictures.0 += 1;
        pictures.1.push(number);
        Sending(self, number)
    }

    /// Waits for those under way now, `most` at the longest. One that isn't out by then hangs and is never waited for again.
    pub fn wait(&self, most: Duration) {
        let pictures = self.pictures.lock().unwrap_or_else(PoisonError::into_inner);
        let next = pictures.0;
        let (mut pictures, waited) = self.gone.wait_timeout_while(pictures, most, |p| p.1.iter().any(|n| *n < next)).unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            log::warn!("Hiding went on without waiting for an output that hangs");
            pictures.1.retain(|n| *n >= next);
        }
    }
}

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        self.0.pictures.lock().unwrap_or_else(PoisonError::into_inner).1.retain(|n| *n != self.1);
        self.0.gone.notify_all();
    }
}

/// One stream's newest frames: what it made, and what goes out on its virtual camera (which replace_frame can swap).
pub trait FrameSlot: Send + Sync {
    /// Publish a picture that may still be on the card; the publisher already landed it if ram_wanted said so, so readers of pixels find them there.
    fn publish_picture_at(&self, frame: PipelineFrame, epoch: u64) -> u64 {
        self.publish_at(frame.land(), epoch)
    }
    /// The newest picture as kept, for a reader that paints from the card or lands it where waiting is fine; the window's preview reads this and never lands.
    fn latest_picture(&self) -> Option<(PipelineFrame, u64)> {
        self.latest().map(|(f, v)| (f.into(), v))
    }
    /// Whether anything reads this stream's pictures from memory; the publisher lands each before it goes out when so, on its own thread and outside every lock.
    fn ram_wanted(&self) -> bool {
        true
    }
    /// A reader that needs pictures in memory and can't land one itself (the window): from the next picture on they are landed before they go out, for a while after the last ask.
    fn want_ram(&self) {}
    /// Makes frame the stream's newest, numbered after every frame any stream made before; hands back that number.
    fn publish(&self, frame: Frame) -> u64;
    /// The newest frame the stream itself made, numbered, from any thread.
    fn published(&self) -> Option<Frame>;
    /// Sends frame out in place of the newest one unless a newer one came since (number isn't published's); published keeps the stream's own.
    fn replace(&self, frame: Frame, number: u64) -> bool;
    /// The same as `replace`, but only while the camera's frame still has the pixels `expected`: another plugin may have put its own out since.
    fn replace_if(&self, frame: Frame, number: u64, expected: &Arc<Vec<u8>>) -> bool {
        self.latest().is_some_and(|(f, _)| Arc::ptr_eq(&f.data, expected)) && self.replace(frame, number)
    }
    /// The frame for the virtual camera and a count that goes up whenever it changes.
    fn latest(&self) -> Option<(Frame, u64)>;
    /// The newest picture the stream itself made, as kept (see latest_picture).
    fn published_picture(&self) -> Option<PipelineFrame> {
        self.published().map(PipelineFrame::from)
    }
    /// The stream's frame steps pause because nobody needs its picture, or go on (FrameStore::resting).
    fn set_resting(&self, _resting: bool) {}
    fn resting(&self) -> bool {
        false
    }
    /// Something began hiding and the picture out is from before it: whoever asks for the stream's pictures gets a dark one until the next is published, or until this is taken back.
    fn withhold(&self, _on: bool) {}
    /// Something began hiding a moment ago and the hidden picture isn't out yet: a layout with this stream waits for it (FrameStore::wait_for_hidden).
    fn hidden_soon(&self) -> bool {
        false
    }
    /// Something began hiding in this stream, and its picture from before is out of reach (FrameStore::hidings).
    fn began_hiding(&self) {}
    /// Held from the last look for a hiding until the picture is out: whatever begins hiding in any stream waits for that, so nothing clear goes out after it.
    fn sending(&self) -> Option<Sending<'_>> {
        None
    }
    /// Waits for the pictures on their way out now, a tenth of a second at most (OnTheWay::wait).
    fn wait_for_sending(&self) {}
    /// Steps that hide came into this stream with `epoch`: no picture made before it leaves any more (Leave::ok), and one on its way is out once this returns.
    fn leave_only_from(&self, _epoch: u64) {}
    /// The epoch last given to leave_only_from, 0 before any.
    fn leaves_from(&self) -> u64 {
        0
    }
    /// FrameStore::hidings as this slot sees it.
    fn hidings(&self) -> u64 {
        0
    }
    /// wait_newer that also ends once hidings isn't `hidings` any more or the picture out is withheld.
    fn wait_newer_or_hiding(&self, seen: u64, _hidings: u64, timeout: Duration) -> bool {
        self.wait_newer(seen, timeout)
    }
    /// Waits until latest's count passes seen, or timeout; true if it did.
    fn wait_newer(&self, seen: u64, timeout: Duration) -> bool;
    /// The stream's phone clock, which is what its frames' capture times were read against (None for a stream with no phone clock), so
    /// FrameStore::clock_sync can say how good they are. Set again whenever the stream opens a new connection.
    fn set_phone_clock(&self, _clock: Option<Arc<crate::clock::PhoneClock>>) {}
    fn phone_clock(&self) -> Option<Arc<crate::clock::PhoneClock>> {
        None
    }
    /// The frame in the recent history (see StreamFrames::set_history) whose capture time is nearest to capture_ns, None when there's no history
    /// or none of it has a capture time.
    fn near(&self, _capture_ns: u64) -> Option<Frame> {
        None
    }
    /// The pipeline epoch (FrameStore::pipeline_epoch) as this slot sees it now; 0 for a slot that has none.
    fn epoch(&self) -> u64 {
        0
    }
    /// Like `publish`, for a frame the steps started on while the pipeline epoch was `epoch`: if it has gone up since, the frame is told from
    /// the ones made after, whatever the epoch is when it comes out.
    fn publish_at(&self, frame: Frame, _epoch: u64) -> u64 {
        self.publish(frame)
    }
    /// The steps of this stream's pipeline were just handed out again: lets go of the frames `near` would hand out and starts a new epoch for
    /// every stream (FrameStore::pipeline_epoch), so one that went out before a Blur came on is never handed to a plugin that puts stream
    /// frames together afterwards, and frames published from now on are told from the ones before.
    fn forget_history(&self) {}
    /// Pictures whose steps began under an epoch before `epoch` owe a hiding that has begun since (StreamFrames::hiding_began).
    fn hide_from(&self, _epoch: u64) {}
    /// Whether the picture made under `entered`, None for the newest, is one of those.
    fn owes_hiding(&self, _entered: Option<u64>) -> bool {
        false
    }
    /// The epoch last given to hide_from, 0 before any.
    fn hiding_epoch(&self) -> u64 {
        0
    }
    /// The steps found nothing to hide on the newest picture in a run that began under `entered`, so it owes nothing that began before.
    fn hiding_done(&self, _entered: u64) {}
}

/// The FrameStore plugins read, plus what the window tells it (Frames.set_streams).
pub trait StreamFrames: FrameStore {
    /// A slot for a new stream to publish into.
    fn new_slot(&self) -> Arc<dyn FrameSlot>;
    /// The streams running now as (source id, name, slot), in the order they started; a stream with the camera off is left out.
    fn set_streams(&self, streams: Vec<(String, String, Arc<dyn FrameSlot>)>);
    /// How many of each stream's newest frames are kept for FrameStore::stream_frame_near; 0, the default, keeps none (the stream's newest
    /// frame is the only one held). Takes effect from the next frame each stream publishes.
    fn set_history(&self, _frames: usize) {}
    /// A plugin began hiding something on source_id's stream, None for every stream: pictures from before this owe it (FrameStore::owes_hiding).
    fn hiding_began(&self, _source_id: Option<&str>) {}
}

/// What Setup's saved settings say about decoding on the graphics card: Some for a choice made there, None for one never made. Older
/// versions always saved `hw_decode`, so a false only counts as a choice when `hw_decode_chosen` came with it; a value that isn't a
/// boolean is no choice either.
pub fn hardware_decode_choice(setup: Option<&serde_json::Value>) -> Option<bool> {
    match setup.and_then(|c| c.get("hw_decode")) {
        Some(serde_json::Value::Bool(true)) => Some(true),
        Some(serde_json::Value::Bool(false)) => setup.and_then(|c| c.get("hw_decode_chosen")).is_some_and(|v| v == &serde_json::Value::Bool(true)).then_some(false),
        Some(_) | None => None,
    }
}

/// Whether decoding on the graphics card is on when nobody chose: on Linux when the card found is VA-API, which decodes H.264 well
/// there. Anything else stays in software until it's turned on.
pub fn hardware_decode_default(linux: bool, device: Option<&str>) -> bool {
    linux && device == Some("vaapi")
}

/// Decoding as it stands (h264_reader's hardware_device, decoding_backends, hardware_failed).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecodingStatus {
    /// The graphics card decoder this computer has ("vaapi", "d3d11va", "cuda"), or None.
    pub hardware_device: Option<String>,
    /// What the live decoders use, sorted: a device name or "processor".
    pub backends: Vec<String>,
    /// A graphics card decoder failed or got stuck too often this run, so decoding stays in software until restart.
    pub hardware_failed: bool,
    /// The graphics card was too slow or got stuck lately, so the processor decodes for a while and the card gets another go after.
    #[serde(default)]
    pub hardware_slow: bool,
    /// The processor decodes H.265, which takes it more work than H.264.
    #[serde(default)]
    pub h265_on_processor: bool,
    /// Where a card decoder's pictures go, like "stay on the card" or "are copied through memory (why)", or None with no card decoding.
    #[serde(default)]
    pub decoded_pictures: Option<String>,
    /// The colour tags of the last stream picture, like "BT.709, limited range (converted)", or None before one arrived.
    #[serde(default)]
    pub stream_colours: Option<String>,
}

/// Hands the newest packet from a stream's reader to its decoders (stream._Newest): one nobody took in time is
/// dropped, so a slow decoder skips frames instead of letting them queue up as lag.
pub struct Newest<T> {
    item: std::sync::Mutex<(std::collections::VecDeque<(std::time::Instant, T)>, bool, Option<std::time::Duration>)>,
    ready: std::sync::Condvar,
}

impl<T> Default for Newest<T> {
    fn default() -> Self {
        Newest { item: std::sync::Mutex::new((std::collections::VecDeque::new(), false, None)), ready: std::sync::Condvar::new() }
    }
}

impl<T> Newest<T> {
    /// Replaces whatever is waiting.
    /// True when it replaced an item nobody had taken, which is dropped.
    pub fn put(&self, item: T) -> bool {
        self.put_keeping(item, 1, None) > 0
    }

    /// Adds an item behind up to `kept - 1` waiting ones, dropping the oldest beyond that and any that have waited more than `max_age` (so a slow patch leaves no standing delay): for a stage that now and then takes more than one frame time.
    /// How many items nobody had taken were dropped.
    pub fn put_keeping(&self, item: T, kept: usize, max_age: Option<std::time::Duration>) -> usize {
        let now = std::time::Instant::now();
        let mut st = self.item.lock().unwrap();
        st.2 = max_age;
        let mut dropped = 0;
        while max_age.is_some_and(|age| st.0.front().is_some_and(|(at, _)| now.duration_since(*at) > age)) {
            st.0.pop_front();
            dropped += 1;
        }
        st.0.push_back((now, item));
        while st.0.len() > kept.max(1) {
            st.0.pop_front();
            dropped += 1;
        }
        drop(st);
        self.ready.notify_one();
        dropped
    }

    /// No more items come; take() hands out what's left, then None.
    pub fn finish(&self) {
        self.item.lock().unwrap().1 = true;
        self.ready.notify_all();
    }

    /// The oldest item waiting (the only one unless put_keeping kept more), waiting for one; None once finished and nothing is left.
    pub fn take(&self) -> Option<T> {
        self.take_counting().0
    }

    /// `take`, and how many items it dropped because they had waited longer than the `max_age` of the last put_keeping: nothing newer came to push them out (the feed stalled or ended), and they are never handed out late.
    pub fn take_counting(&self) -> (Option<T>, usize) {
        let mut st = self.item.lock().unwrap();
        let mut dropped = 0;
        loop {
            let now = std::time::Instant::now();
            while st.2.is_some_and(|age| st.0.front().is_some_and(|(at, _)| now.duration_since(*at) > age)) {
                st.0.pop_front();
                dropped += 1;
            }
            if let Some((_, item)) = st.0.pop_front() {
                return (Some(item), dropped);
            }
            if st.1 {
                return (None, dropped);
            }
            st = self.ready.wait(st).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_without_a_title_leaves_the_last_one() {
        let notes = NetworkNotes::default();
        notes.set_title("Shed".into(), String::new());
        notes.set_title(String::new(), "OBS".into());
        assert_eq!((notes.origin().title.as_str(), notes.origin().encoder.as_str()), ("Shed", "OBS"));
    }

    #[test]
    fn newest_keeps_the_asked_number_and_hands_out_the_oldest_first() {
        let q = Newest::default();
        assert_eq!(q.put_keeping(1, 2, None), 0);
        assert_eq!(q.put_keeping(2, 2, None), 0);
        assert_eq!(q.put_keeping(3, 2, None), 1, "the oldest is dropped beyond two");
        assert_eq!((q.take(), q.take()), (Some(2), Some(3)));
        assert!(!q.put(4));
        assert!(q.put(5), "the plain put still keeps only the newest");
        assert_eq!(q.take(), Some(5));
    }

    #[test]
    fn newest_drops_what_waited_too_long_and_counts_every_drop() {
        let q = Newest::default();
        q.put_keeping(1, 3, None);
        q.put_keeping(2, 3, None);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(q.put_keeping(3, 3, Some(std::time::Duration::from_millis(10))), 2, "both stale pictures go at once");
        assert_eq!(q.take(), Some(3));
    }

    #[test]
    fn newest_never_hands_out_what_waited_too_long_for_a_taker_even_when_nothing_newer_came() {
        let q = Newest::default();
        q.put_keeping(1, 3, Some(std::time::Duration::from_millis(10)));
        q.put_keeping(2, 3, Some(std::time::Duration::from_millis(10)));
        std::thread::sleep(std::time::Duration::from_millis(40));
        q.finish();
        assert_eq!(q.take_counting(), (None, 2), "stale pictures were drained after the feed ended");
        let q = Newest::default();
        q.put_keeping(1, 3, Some(std::time::Duration::from_secs(60)));
        q.finish();
        assert_eq!(q.take_counting(), (Some(1), 0), "a picture within its time is handed out as before");
    }

    /// A scaler that only knows rgb, as most do.
    struct Greys(usize);

    impl Scaler for Greys {
        fn rgb(&mut self, _frame: &Frame, width: u32, height: u32) -> Vec<u8> {
            (0..width as usize * height as usize * 3).map(|i| (i % 251) as u8).take(self.0).collect()
        }
    }

    #[test]
    fn a_scaler_that_only_gives_rgb_gives_rgba_and_fills_a_buffer_too() {
        let frame = Frame::new(1, 1, crate::frame::PixelFormat::Rgba, vec![0; 4]);
        let mut scaler = Greys(usize::MAX);
        let rgb = scaler.rgb(&frame, 5, 3);
        let rgba = scaler.rgba(&frame, 5, 3);
        assert_eq!(rgba.len(), 5 * 3 * 4);
        assert!(rgba.as_chunks::<4>().0.iter().zip(rgb.as_chunks::<3>().0).all(|(a, c)| a[..3] == c[..] && a[3] == 255));
        let mut out = vec![0; 5 * 3 * 3];
        assert!(scaler.rgb_into(&frame, 5, 3, &mut out));
        assert_eq!(out, rgb);
        assert!(!scaler.rgb_into(&frame, 5, 3, &mut [0; 10]), "a buffer of the wrong size isn't filled");
        // A picture of the wrong size is none
        assert!(Greys(10).rgba(&frame, 5, 3).is_empty());
        let mut out = vec![9; 5 * 3 * 3];
        assert!(!Greys(10).rgb_into(&frame, 5, 3, &mut out) && out.iter().all(|v| *v == 9));
    }

    #[test]
    fn newest_hands_over_only_the_latest_item() {
        let newest = Newest::default();
        newest.put("old");
        newest.put("new");
        newest.finish();
        assert_eq!(newest.take(), Some("new"));
        assert_eq!(newest.take(), None);
    }

    #[test]
    fn a_waiting_taker_wakes_for_an_item_or_the_end() {
        let newest = std::sync::Arc::new(Newest::default());
        let n = newest.clone();
        let taker = std::thread::spawn(move || (n.take(), n.take()));
        std::thread::sleep(Duration::from_millis(20));
        newest.put(1);
        std::thread::sleep(Duration::from_millis(20));
        newest.finish();
        assert_eq!(taker.join().unwrap(), (Some(1), None));
    }

    /// A card picture that only knows its pixels once landed.
    struct Away(std::sync::OnceLock<Frame>);

    impl CardPicture for Away {
        fn land(&self) -> Frame {
            self.0.get_or_init(|| Frame::new(2, 2, crate::frame::PixelFormat::Rgba, vec![9; 16])).clone()
        }
        fn landed(&self) -> Option<Frame> {
            self.0.get().cloned()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[test]
    fn a_pipeline_picture_on_the_card_keeps_only_its_stamps_until_it_is_landed() {
        let mut input = Frame::new(2, 2, crate::frame::PixelFormat::Rgba, vec![1; 16]);
        (input.number, input.capture_ns) = (7, Some(3));
        let mut picture = PipelineFrame::new(input.clone(), Some(Arc::new(Away(Default::default()))));
        assert!(picture.metadata().data.is_empty(), "the input's pixels aren't kept beside a picture made from them");
        assert_eq!((picture.metadata().number, picture.metadata().capture_ns), (7, Some(3)));
        assert!(picture.landed().is_none());
        picture.stamp(8, 100);
        let landed = picture.land();
        assert_eq!((landed.data[0], landed.number, landed.time_ns), (9, 8, 100), "landed with the publication's stamps");
        assert_eq!(picture.landed().unwrap().data[0], 9);
        assert_eq!(PipelineFrame::from(input).landed().unwrap().data[0], 1, "a picture with none on the card is its own pixels");
    }
}
