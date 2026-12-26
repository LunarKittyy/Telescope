//! libavcodec underneath the decoders: one codec context and what it needs, and decoded pictures copied out packed.

use ffmpeg_sys_next as ff;
use std::ffi::c_int;
use std::ptr;
use crate::card_wait;
use crate::picture::{exif_orientation, kind, oriented, Kind};
use crate::transfers;
use crate::yuv;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::h264::Standard;
use telescope_core::time::{monotonic_ns, span};

/// The decoder kind whose pictures can stay on the card, and the module that shares them with the frame steps' device.
#[cfg(all(target_os = "linux", ffmpeg))]
use crate::vaapi_import as import_mod;
#[cfg(all(windows, ffmpeg))]
use crate::d3d11_import as import_mod;

/// A graphics card decoder FFmpeg can open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hw {
    Vaapi,
    D3d11va,
    Cuda,
    /// macOS' own decoder.
    VideoToolbox,
}

impl Hw {
    pub fn name(self) -> &'static str {
        match self {
            Hw::Vaapi => "vaapi",
            Hw::D3d11va => "d3d11va",
            Hw::Cuda => "cuda",
            Hw::VideoToolbox => "videotoolbox",
        }
    }

    fn device_type(self) -> ff::AVHWDeviceType {
        match self {
            Hw::Vaapi => ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
            Hw::D3d11va => ff::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
            Hw::Cuda => ff::AVHWDeviceType::AV_HWDEVICE_TYPE_CUDA,
            Hw::VideoToolbox => ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VIDEOTOOLBOX,
        }
    }

    fn pixel_format(self) -> ff::AVPixelFormat {
        match self {
            Hw::Vaapi => ff::AVPixelFormat::AV_PIX_FMT_VAAPI,
            Hw::D3d11va => ff::AVPixelFormat::AV_PIX_FMT_D3D11,
            Hw::Cuda => ff::AVPixelFormat::AV_PIX_FMT_CUDA,
            Hw::VideoToolbox => ff::AVPixelFormat::AV_PIX_FMT_VIDEOTOOLBOX,
        }
    }

    fn from_pixel_format(fmt: i32) -> Option<Hw> {
        [Hw::Vaapi, Hw::D3d11va, Hw::Cuda, Hw::VideoToolbox].into_iter().find(|h| h.pixel_format() as i32 == fmt)
    }
}

/// How many of a decoder's pictures left on the card are also copied down, to see that the driver wrote them.
#[cfg(surfaces)]
const CHECKED_PICTURES: u32 = 3;

/// A failure to force on a card decoder, so the fallback can be seen working on a real stream:
/// TELESCOPE_HW_FAULT=open or TELESCOPE_HW_FAULT=<kind>@<frames>, after that many good frames (0 when left out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Forced {
    /// The device doesn't open.
    Open,
    /// Every packet is refused as bad data.
    Reject,
    /// The decoder itself errors.
    Broken,
    /// The picture can't be copied off the card.
    Copy,
    /// The copied picture has no size.
    Empty,
    /// The copied picture is a surface nobody wrote to: all zeros.
    Blank,
    /// Packets go in and nothing comes out.
    Silent,
    /// The card doesn't finish a picture.
    Stuck,
}

impl Forced {
    /// What TELESCOPE_HW_FAULT asks for.
    pub fn asked() -> Option<(Forced, u32)> {
        Forced::parse(&std::env::var("TELESCOPE_HW_FAULT").ok()?)
    }

    fn parse(text: &str) -> Option<(Forced, u32)> {
        let (kind, after) = text.split_once('@').unwrap_or((text, "0"));
        let kind = match kind {
            "open" => Forced::Open,
            "reject" => Forced::Reject,
            "broken" => Forced::Broken,
            "copy" => Forced::Copy,
            "empty" => Forced::Empty,
            "blank" => Forced::Blank,
            "silent" => Forced::Silent,
            "stuck" => Forced::Stuck,
            _ => return None,
        };
        Some((kind, after.parse().ok()?))
    }
}

/// What the log says when the card doesn't finish a picture.
const STUCK: &str = "the card's decoder got stuck";

/// Why decoding a piece of the stream went wrong.
#[derive(Debug, PartialEq, Eq)]
pub enum Fault {
    /// The data isn't decodable as it is (joined mid-GOP, a lost reference): skip to the next keyframe.
    Invalid,
    /// The decoder itself fell over (a graphics card driver refusing the stream).
    Broken(String),
}

pub(crate) fn err_text(code: i32) -> String {
    let mut buf = [0 as std::ffi::c_char; 128];
    // SAFETY: buf is big enough and av_strerror always terminates it
    unsafe {
        ff::av_strerror(code, buf.as_mut_ptr(), buf.len());
        std::ffi::CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

// The bindings take the formats as a Rust enum, which a newer FFmpeg's own could be missing from; C takes an int, so it goes through as one
unsafe extern "C" {
    #[link_name = "sws_getCachedContext"]
    fn sws_from_format(context: *mut ff::SwsContext, src_w: c_int, src_h: c_int, src_format: c_int, dst_w: c_int, dst_h: c_int, dst_format: c_int,
                       flags: c_int, src_filter: *mut ff::SwsFilter, dst_filter: *mut ff::SwsFilter, param: *const f64) -> *mut ff::SwsContext;
}

/// The get_format callback: the card's format if it's on offer.
///
/// # Safety
/// ctx is a live codec context and formats a list ending in AV_PIX_FMT_NONE.
unsafe extern "C" fn pick_hw(ctx: *mut ff::AVCodecContext, formats: *const ff::AVPixelFormat) -> ff::AVPixelFormat {
    // The wanted format is kept in opaque as an integer; nothing else uses it
    let want = (*ctx).opaque as usize as i32;
    // Read as C's int: the FFmpeg that's running may list a format the enum doesn't have
    let mut formats = formats.cast::<c_int>();
    while *formats != ff::AVPixelFormat::AV_PIX_FMT_NONE as c_int {
        if *formats == want {
            return Hw::from_pixel_format(want).map_or(ff::AVPixelFormat::AV_PIX_FMT_NONE, Hw::pixel_format);
        }
        formats = formats.add(1);
    }
    // No software fallback: a card that can't take this stream fails, and the decoder switches to software itself
    ff::AVPixelFormat::AV_PIX_FMT_NONE
}

/// How software H.264 spreads its work: how many threads, and whether they take whole pictures (each adds a picture of delay) or slices.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Threads {
    pub count: i32,
    pub whole_frames: bool,
}

/// Slice threads for software H.264 and H.265 (measured with H.264): a stream of several slices a picture decodes up to this many times faster (4K in 4 slices: 13 ms
/// with one thread, 8.5 with 2, 6.8 with 4, no better with 8), one slice goes the same speed with any. Whole-picture threads would
/// decode single-slice streams faster too, but each one holds back a picture, so they stay off.
fn software_threads() -> Threads {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    Threads { count: cores.clamp(1, 4) as i32, whole_frames: false }
}

/// Reads a picture off the card the plain way until that fails, then by mapping, and keeps to whichever worked (`attempt(true)` maps).
/// Both failing gives the plain copy's error, so the caller falls back as before.
fn read_off_the_card(mapping: &mut bool, mut attempt: impl FnMut(bool) -> i32) -> i32 {
    if *mapping {
        let r = attempt(true);
        if r >= 0 {
            return r;
        }
        *mapping = false;
    }
    let r = attempt(false);
    if r >= 0 {
        return r;
    }
    if attempt(true) >= 0 {
        *mapping = true;
        return 0;
    }
    r
}

/// What FFmpeg's reads for uncached memory go by: whole blocks of this many bytes, each row padded to fit them.
const UNCACHED_ALIGN: usize = 64;

/// Whether every plane's rows can be read in whole blocks; FFmpeg checks the room in a row but not where the plane starts, and a misaligned one crashes.
fn reads_in_blocks(row: usize, planes: &[(usize, i32)]) -> bool {
    planes.iter().all(|&(at, stride)| at % UNCACHED_ALIGN == 0 && usize::try_from(stride).is_ok_and(|s| s % UNCACHED_ALIGN == 0 && s >= row.next_multiple_of(UNCACHED_ALIGN)))
}

/// av_frame_copy for an NV12 picture mapped from a card: memory the processor doesn't cache reads many times faster in blocks than byte by byte.
///
/// # Safety
/// Both are NV12 frames of the same size with their own live buffers, and to is writable.
unsafe fn copy_uncached(to: *mut ff::AVFrame, from: *const ff::AVFrame) -> i32 {
    let plane = |f: *const ff::AVFrame, i: usize| ((*f).data[i] as usize, (*f).linesize[i]);
    let row = usize::try_from((*from).width).unwrap_or(0).next_multiple_of(2);
    if !reads_in_blocks(row, &[plane(to, 0), plane(to, 1), plane(from, 0), plane(from, 1)]) {
        return ff::av_frame_copy(to, from);
    }
    let strides = |f: *const ff::AVFrame| [(*f).linesize[0] as isize, (*f).linesize[1] as isize, 0, 0];
    let mut planes = [(*to).data[0], (*to).data[1], ptr::null_mut(), ptr::null_mut()];
    let mut source = [(*from).data[0] as *const u8, (*from).data[1] as *const u8, ptr::null(), ptr::null()];
    ff::av_image_copy_uc_from(planes.as_mut_ptr(), strides(to).as_ptr(), source.as_mut_ptr(), strides(from).as_ptr(),
                              ff::AVPixelFormat::AV_PIX_FMT_NV12, (*from).width, (*from).height);
    0
}

/// One libavcodec decoder with its parser (for H.264 and H.265) and buffers.
pub struct Codec {
    ctx: *mut ff::AVCodecContext,
    parser: *mut ff::AVCodecParserContext,
    packet: *mut ff::AVPacket,
    frame: *mut ff::AVFrame,
    sw_frame: *mut ff::AVFrame,
    // The newest picture decode_newest has finished, still on the decoder's side until take_newest reads it
    held: *mut ff::AVFrame,
    hw_device: *mut ff::AVBufferRef,
    sws: *mut ff::SwsContext,
    pub hw: Option<Hw>,
    /// Its number among the decoders opened, for telling the ones that were there when the card got stuck.
    pub(crate) number: u64,
    /// Whether to ask the card for I420 at the copy. Off: the card's own NV12 is taken and split here, since a driver's conversion to
    /// I420 runs on the graphics card's compute queue and waits behind a game's work (48 ms a 4K picture beside one, 9 ms as NV12).
    /// Only tests and benches turn it on, to compare.
    pub(crate) card_gives_i420: bool,
    /// What to fail on purpose, and how many pictures have been good so far.
    pub forced: Option<(Forced, u32)>,
    pictures: u32,
    /// Pictures come off the card by mapping the surface for reading, because the plain copy failed once (some older Intel drivers can't copy but can map).
    pub(crate) mapping: bool,
    /// The colour tags the last picture had, so a change is logged once.
    tags: Option<yuv::Encoding>,
    /// A picture came out with decode errors FFmpeg covered up (concealment, missing references) since take_damaged last said so.
    damaged: bool,
    /// Tests: each picture's copy off the card, first and then again with the decoder surely done, in nanoseconds.
    #[cfg(test)]
    pub copy_ns: Option<Vec<(u64, u64)>>,
    /// Tests: this many pictures are refused as a card that can't take the stream would.
    #[cfg(test)]
    pub refusals: u32,
    /// Tests: how long each decode call and each copy off the card seem to take on the speed check's clock.
    #[cfg(test)]
    pub delays: (std::time::Duration, std::time::Duration),
    /// The last picture the card was given that nobody took.
    #[cfg(target_os = "linux")]
    unseen: Option<card_wait::Picture>,
    // A JPEG decoder: JFIF pictures are always full range BT.601, whatever the frame says (OpenCV decodes them so)
    jpeg: bool,
    converter: yuv::Converter,
    // Where swscale writes the pictures it converts, padded for its SIMD loops
    sws_out: Padded,
    // Copies of the bytes handed to FFmpeg with the zeroed tail its bitstream readers may read into
    parse_buf: Vec<u8>,
    unit_buf: Vec<u8>,
    #[cfg(surfaces)]
    defer_surfaces: bool,
    /// Whether the frame steps want pictures on the card, room or not.
    #[cfg(surfaces)]
    wished: bool,
    /// Whether the decoder's pool has room for pictures kept on the card (set before its first picture, see surfaces).
    #[cfg(surfaces)]
    surface_room: bool,
    #[cfg(surfaces)]
    import: std::sync::Arc<import_mod::Stream>,
    #[cfg(surfaces)]
    import_node: Option<String>,
    /// Copies D3D11VA pictures into memory waiting on a fence, not on Map (which spins a core on some drivers).
    #[cfg(all(windows, ffmpeg))]
    copier: crate::d3d11_copy::Copier,
    /// A download that the card's video processor scales first (fit_surface): the size the picture comes down at.
    #[cfg(all(windows, ffmpeg))]
    fit_to: Option<(u32, u32)>,
    #[cfg(all(windows, ffmpeg))]
    fitter: crate::d3d11_fit::Fitter,
    /// The pool has room for pictures held back for the camera to take scaled (set up before the first picture, whether or not anything wants one yet).
    #[cfg(surfaces)]
    fit_room: bool,
}

/// Copies data into buf followed by the AV_INPUT_BUFFER_PADDING_SIZE zero bytes FFmpeg requires after any input.
fn padded<'a>(buf: &'a mut Vec<u8>, data: &[u8]) -> &'a [u8] {
    buf.clear();
    buf.extend_from_slice(data);
    buf.resize(data.len() + ff::AV_INPUT_BUFFER_PADDING_SIZE as usize, 0);
    buf
}

// SAFETY: a Codec is used from one thread at a time; FFmpeg contexts aren't tied to the thread that made them
unsafe impl Send for Codec {}

impl Codec {
    /// H.264 with low delay, in software (two slice threads) or on hw with no software fallback.
    pub fn h264(hw: Option<Hw>) -> Result<Codec, String> {
        Codec::video(Standard::H264, hw)
    }

    /// H.264 or H.265, as h264() has it.
    pub fn video(standard: Standard, hw: Option<Hw>) -> Result<Codec, String> {
        let id = match standard {
            Standard::H264 => ff::AVCodecID::AV_CODEC_ID_H264,
            Standard::H265 => ff::AVCodecID::AV_CODEC_ID_HEVC,
        };
        Codec::open(id, hw, true)
    }

    /// Which of the two video() opened it for.
    pub fn standard(&self) -> Standard {
        // SAFETY: the context is live, and the id is read as C's int
        let id = unsafe { ptr::addr_of!((*self.ctx).codec_id).cast::<c_int>().read() };
        if id == ff::AVCodecID::AV_CODEC_ID_HEVC as c_int { Standard::H265 } else { Standard::H264 }
    }

    /// Tests: copy pictures off the card the way FFmpeg does.
    #[cfg(all(test, windows, ffmpeg))]
    pub(crate) fn fenced_copy_off(&mut self) {
        self.copier.disable();
    }

    /// Tests: the driver has no fences.
    #[cfg(all(test, windows, ffmpeg))]
    pub(crate) fn fence_unavailable(&self) -> bool {
        self.copier.fence_unavailable()
    }

    /// Tests: whether the fenced copy is still in use.
    #[cfg(all(test, windows, ffmpeg))]
    pub(crate) fn fenced_copy_works(&self) -> bool {
        self.copier.usable()
    }

    /// Whether the next pictures may stay on the card for import (VA-API only); the pool is sized at the first picture, so a decoder started without the wish copies to memory until it is opened again.
    #[cfg(surfaces)]
    pub(crate) fn surfaces(&mut self, wish: bool) {
        // On Windows the room is made for every stream: the camera opens after the first picture, and a plain stream's pictures are kept for it then
        let room_for_camera = cfg!(windows) && !self.fit_room;
        if (wish || room_for_camera) && !self.surface_room && self.hw == Some(import_mod::HW) {
            // SAFETY: the context is live, and the pool isn't made yet while it holds no hardware frames context
            unsafe {
                if (*self.ctx).hw_frames_ctx.is_null() {
                    (*self.ctx).extra_hw_frames = 1 + import_mod::MAX_HELD as i32;
                    if wish {
                        self.surface_room = true;
                    }
                    self.fit_room = true;
                }
            }
        }
        self.wished = wish;
        self.defer_surfaces = wish && (self.surface_room || self.fit_room);
    }

    pub fn mjpeg() -> Result<Codec, String> {
        Codec::open(ff::AVCodecID::AV_CODEC_ID_MJPEG, None, false)
    }

    /// VP8 in software, one whole frame per packet (the Browser camera from a browser without H.264).
    pub fn vp8() -> Result<Codec, String> {
        Codec::open(ff::AVCodecID::AV_CODEC_ID_VP8, None, false)
    }

    fn open(id: ff::AVCodecID, hw: Option<Hw>, parse: bool) -> Result<Codec, String> {
        Codec::open_threaded(id, hw, parse, software_threads())
    }

    /// Software H.264 as a bench or test wants it: this many threads, slice threading (low delay) or whole-frame threading.
    #[cfg(test)]
    pub(crate) fn h264_threaded(threads: Threads) -> Result<Codec, String> {
        Codec::open_threaded(ff::AVCodecID::AV_CODEC_ID_H264, None, true, threads)
    }

    fn open_threaded(id: ff::AVCodecID, hw: Option<Hw>, parse: bool, threads: Threads) -> Result<Codec, String> {
        // SAFETY: plain libavcodec setup; every pointer is checked before use and freed in Drop
        unsafe {
            let codec = ff::avcodec_find_decoder(id);
            if codec.is_null() {
                return Err(format!("this FFmpeg has no {id:?} decoder"));
            }
            let mut c = Codec {
                ctx: ff::avcodec_alloc_context3(codec),
                parser: if parse { ff::av_parser_init(id as i32) } else { ptr::null_mut() },
                packet: ff::av_packet_alloc(),
                frame: ff::av_frame_alloc(),
                sw_frame: ff::av_frame_alloc(),
                held: ff::av_frame_alloc(),
                hw_device: ptr::null_mut(),
                sws: ptr::null_mut(),
                hw,
                number: card_wait::opened(),
                card_gives_i420: false,
                forced: if hw.is_some() { Forced::asked() } else { None },
                pictures: 0,
                mapping: false,
                tags: None,
                damaged: false,
                #[cfg(target_os = "linux")]
                unseen: None,
                #[cfg(test)]
                copy_ns: None,
                #[cfg(test)]
                refusals: 0,
                #[cfg(test)]
                delays: Default::default(),
                jpeg: id == ff::AVCodecID::AV_CODEC_ID_MJPEG,
                converter: yuv::Converter::default(),
                sws_out: Padded::default(),
                parse_buf: Vec::new(),
                unit_buf: Vec::new(),
                #[cfg(surfaces)]
                defer_surfaces: false,
                #[cfg(surfaces)]
                wished: false,
                #[cfg(surfaces)]
                surface_room: false,
                #[cfg(surfaces)]
                import: std::sync::Arc::default(),
                #[cfg(surfaces)]
                import_node: None,
                #[cfg(all(windows, ffmpeg))]
                copier: crate::d3d11_copy::Copier::default(),
                #[cfg(all(windows, ffmpeg))]
                fit_to: None,
                #[cfg(all(windows, ffmpeg))]
                fitter: Default::default(),
                #[cfg(surfaces)]
                fit_room: false,
            };
            if c.ctx.is_null() || c.packet.is_null() || c.frame.is_null() || c.sw_frame.is_null() || c.held.is_null() || (parse && c.parser.is_null()) {
                return Err("out of memory opening a decoder".into());
            }
            // Show each frame as soon as it's decoded instead of holding some back for reordering
            if !threads.whole_frames {
                (*c.ctx).flags |= ff::AV_CODEC_FLAG_LOW_DELAY as i32;
            }
            match hw {
                Some(h) => {
                    if card_wait::over() || card_wait::resting(crate::slow::now()) {
                        return Err(STUCK.into());
                    }
                    #[cfg(target_os = "linux")]
                    if h == Hw::Vaapi {
                        card_wait::keep_running();
                    }
                    // On Windows D3D11VA opens the card the frame steps picked (by its DXGI adapter number), not Windows' default one
                    #[cfg(all(windows, ffmpeg))]
                    let (chosen, found) = if h == Hw::D3d11va {
                        let (device, found) = crate::decode_card::d3d11va_device();
                        (device, Some(found))
                    } else {
                        (None, None)
                    };
                    // On Linux VA-API opens the render node of the picked card, not the first one
                    #[cfg(all(target_os = "linux", ffmpeg))]
                    let node = if h == Hw::Vaapi { crate::decode_card::vaapi_device() } else { None };
                    #[cfg(all(target_os = "linux", ffmpeg))]
                    let chosen = node.as_ref().map(|n| n.0.clone());
                    #[cfg(not(any(all(windows, ffmpeg), all(target_os = "linux", ffmpeg))))]
                    let chosen: Option<std::ffi::CString> = None;
                    let name = chosen.as_ref().map_or(ptr::null(), |c| c.as_ptr());
                    let mut r = ff::av_hwdevice_ctx_create(&mut c.hw_device, h.device_type(), name, ptr::null_mut(), 0);
                    #[cfg(all(any(target_os = "linux", windows), ffmpeg))]
                    let mut on_picked = r >= 0;
                    // A chosen card that fails keeps decoding off the default card, except for VA-API: a card with a render node can lack a driver
                    if r < 0 && !name.is_null() && (h == Hw::Vaapi || !crate::decode_card::is_chosen()) {
                        log::warn!("{} didn't open on the picked card ({}), trying the default one", h.name(), err_text(r));
                        r = ff::av_hwdevice_ctx_create(&mut c.hw_device, h.device_type(), ptr::null(), ptr::null_mut(), 0);
                        #[cfg(all(any(target_os = "linux", windows), ffmpeg))]
                        {
                            on_picked = false;
                        }
                    }
                    if r < 0 {
                        return Err(format!("{} didn't open: {}", h.name(), err_text(r)));
                    }
                    #[cfg(all(target_os = "linux", ffmpeg))]
                    if let (Some((_, path)), true) = (&node, on_picked) {
                        log::info!("Hardware decoder found on render node {path}");
                        c.import_node = Some(path.clone());
                    }
                    #[cfg(all(windows, ffmpeg))]
                    if let (Some(found), true) = (found, on_picked) {
                        log::info!("{found}");
                    }
                    #[cfg(target_os = "linux")]
                    if h == Hw::Vaapi {
                        card_wait::belongs_to(c.hw_device, c.number);
                    }
                    #[cfg(windows)]
                    if h == Hw::D3d11va {
                        raise_gpu_priority(c.hw_device);
                    }
                    (*c.ctx).hw_device_ctx = ff::av_buffer_ref(c.hw_device);
                    (*c.ctx).opaque = h.pixel_format() as i32 as usize as *mut _;
                    (*c.ctx).get_format = Some(pick_hw);
                    // The picture decode_newest holds is a surface the decoder can't use meanwhile
                    (*c.ctx).extra_hw_frames = 1;
                }
                None if parse => {
                    (*c.ctx).thread_count = threads.count;
                    if threads.whole_frames {
                        (*c.ctx).thread_type = ff::FF_THREAD_FRAME;
                    }
                }
                None => {}
            }
            let r = ff::avcodec_open2(c.ctx, codec, ptr::null_mut());
            if r < 0 {
                return Err(format!("couldn't open the decoder: {}", err_text(r)));
            }
            Ok(c)
        }
    }

    /// Splits stream bytes into access units (H.264 or H.265), calling unit for each one the parser finishes.
    pub fn parse(&mut self, data: &[u8], mut unit: impl FnMut(&mut Codec, &[u8])) {
        // Only a codec opened with a parser can split anything; the others have none to call
        if self.parser.is_null() {
            return;
        }
        let mut buf = std::mem::take(&mut self.parse_buf);
        let len = data.len();
        let input = padded(&mut buf, data);
        let mut at = 0;
        // SAFETY: input has FFmpeg's padding after len; the parser hands back a pointer into its own (padded) buffer or
        // into input, valid until the next parse call, and unit gets a copy
        unsafe {
            while at < len {
                let mut out: *mut u8 = ptr::null_mut();
                let mut out_len: i32 = 0;
                let used = ff::av_parser_parse2(self.parser, self.ctx, &mut out, &mut out_len, input[at..].as_ptr(), (len - at).min(i32::MAX as usize) as i32,
                                                ff::AV_NOPTS_VALUE, ff::AV_NOPTS_VALUE, 0);
                if used < 0 {
                    break;
                }
                at += used as usize;
                if out_len > 0 {
                    let piece = std::slice::from_raw_parts(out, out_len as usize).to_vec();
                    unit(self, &piece);
                }
            }
        }
        self.parse_buf = buf;
    }

    /// Decodes one access unit (or one whole JPEG); every frame it finishes goes to done.
    pub fn decode(&mut self, unit: &[u8], mut done: impl FnMut(Frame)) -> Result<u32, Fault> {
        self.feed(unit, None, Some(&mut done))
    }

    /// Decodes one access unit, keeping the newest picture it finishes on the decoder's side for take_newest. A picture that a
    /// later one replaces is never downloaded or converted.
    pub fn decode_newest(&mut self, unit: &[u8]) -> Result<u32, Fault> {
        self.feed(unit, None, None)
    }

    /// decode_newest with a pts on the packet, which comes back on the picture it decodes (take_newest_stamped) whatever the decoder holds back or reorders.
    pub fn decode_newest_at(&mut self, unit: &[u8], pts: Option<i64>) -> Result<u32, Fault> {
        self.feed(unit, pts, None)
    }

    /// The newest picture decode_newest kept, as a frame, and nothing is kept after it.
    pub fn take_newest(&mut self) -> Result<Option<Frame>, Fault> {
        Ok(self.take_newest_stamped()?.map(|(frame, _)| frame))
    }

    /// take_newest, with the pts the packet that made the picture had been given (None when it had none).
    pub fn take_newest_stamped(&mut self) -> Result<Option<(Frame, Option<i64>)>, Fault> {
        // SAFETY: held and frame are this codec's own frames; move_ref leaves held empty, and take_frame reads the picture in frame
        unsafe {
            if (*self.held).buf[0].is_null() {
                return Ok(None);
            }
            ff::av_frame_unref(self.frame);
            ff::av_frame_move_ref(self.frame, self.held);
            #[cfg(test)]
            crate::slow::advance(self.delays.1);
            let began = monotonic_ns();
            let taken = self.take_frame()?;
            span("take_frame", began);
            Ok(Some(taken))
        }
    }

    /// Whether any picture since the last call carried errors FFmpeg concealed, which makes it a picture that isn't the stream's.
    pub fn take_damaged(&mut self) -> bool {
        std::mem::take(&mut self.damaged)
    }

    /// Lets go of the picture decode_newest kept.
    pub fn drop_newest(&mut self) {
        // SAFETY: held is this codec's own frame
        unsafe {
            #[cfg(target_os = "linux")]
            if !(*self.held).buf[0].is_null() && Hw::from_pixel_format((*self.held).format) == Some(Hw::Vaapi) {
                self.unseen = Some(card_wait::Picture::of(&*self.held));
            }
            ff::av_frame_unref(self.held)
        }
    }

    /// Waits until the card is done with a picture. One that is stuck on it is given up on.
    ///
    /// # Safety
    /// picture is a live decoded frame.
    unsafe fn finish(&self, picture: *const ff::AVFrame) -> Result<(), Fault> {
        if self.forced_now() == Some(Forced::Stuck) {
            card_wait::got_stuck(self.number, crate::slow::now());
            return Err(Fault::Broken(STUCK.into()));
        }
        #[cfg(target_os = "linux")]
        if Hw::from_pixel_format((*picture).format) == Some(Hw::Vaapi) && card_wait::Picture::of(&*picture).finished() == Some(false) {
            return Err(Fault::Broken(STUCK.into()));
        }
        let _ = picture;
        Ok(())
    }

    fn feed(&mut self, unit: &[u8], pts: Option<i64>, mut done: Option<&mut dyn FnMut(Frame)>) -> Result<u32, Fault> {
        #[cfg(test)]
        if self.refusals > 0 {
            self.refusals -= 1;
            return Err(Fault::Invalid);
        }
        match self.forced_now() {
            Some(Forced::Reject) => return Err(Fault::Invalid),
            Some(Forced::Broken) => return Err(Fault::Broken("forced by TELESCOPE_HW_FAULT".into())),
            Some(Forced::Silent) => return Ok(0),
            _ => {}
        }
        // One nobody waited for is long done by now, unless the card is stuck on it
        #[cfg(target_os = "linux")]
        if let Some(picture) = self.unseen.take() {
            picture.finished();
        }
        if self.left_alone() {
            return Err(Fault::Broken(STUCK.into()));
        }
        #[cfg(test)]
        crate::slow::advance(self.delays.0);
        let mut count = 0;
        let input = padded(&mut self.unit_buf, unit).as_ptr();
        // SAFETY: the packet points at a padded copy of unit for the length of send_packet, which copies it (the packet
        // isn't refcounted)
        unsafe {
            (*self.packet).data = input as *mut u8;
            (*self.packet).size = unit.len() as i32;
            // A picture is shown in the order it's decoded, but a decoder that holds some back keeps each one's own pts with it
            (*self.packet).pts = pts.unwrap_or(ff::AV_NOPTS_VALUE);
            (*self.packet).dts = pts.unwrap_or(ff::AV_NOPTS_VALUE);
            let began = monotonic_ns();
            let r = ff::avcodec_send_packet(self.ctx, self.packet);
            span("decode", began);
            (*self.packet).data = ptr::null_mut();
            (*self.packet).size = 0;
            (*self.packet).pts = ff::AV_NOPTS_VALUE;
            (*self.packet).dts = ff::AV_NOPTS_VALUE;
            if r == ff::AVERROR_INVALIDDATA {
                return Err(Fault::Invalid);
            }
            if r < 0 && r != ff::AVERROR(libc::EAGAIN) {
                return Err(Fault::Broken(err_text(r)));
            }
            loop {
                let began = monotonic_ns();
                let r = ff::avcodec_receive_frame(self.ctx, self.frame);
                span("receive", began);
                if r == ff::AVERROR(libc::EAGAIN) || r == ff::AVERROR_EOF {
                    break;
                }
                if r == ff::AVERROR_INVALIDDATA {
                    return Err(Fault::Invalid);
                }
                if r < 0 {
                    return Err(Fault::Broken(err_text(r)));
                }
                count += 1;
                // SAFETY (the read): frame was just filled by receive_frame
                if (*self.frame).decode_error_flags != 0 || (*self.frame).flags & ff::AV_FRAME_FLAG_CORRUPT != 0 {
                    self.damaged = true;
                }
                match done.as_mut() {
                    Some(done) => {
                        let began = monotonic_ns();
                        let (frame, _) = self.take_frame()?;
                        span("take_frame", began);
                        done(frame);
                    }
                    None => {
                        // A picture this one replaces still counts as one the card gave
                        if !(*self.held).buf[0].is_null() {
                            self.pictures = self.pictures.saturating_add(1);
                        }
                        ff::av_frame_unref(self.held);
                        ff::av_frame_move_ref(self.held, self.frame);
                    }
                }
            }
        }
        Ok(count)
    }

    /// Whether nothing is asked of this decoder any more, because the card got stuck while it was open.
    pub(crate) fn left_alone(&self) -> bool {
        self.hw.is_some() && card_wait::gone(self.number)
    }

    fn forced_now(&self) -> Option<Forced> {
        self.forced.filter(|(_, after)| self.pictures >= *after).map(|(kind, _)| kind)
    }

    /// The card's picture in sw_frame, in main memory.
    ///
    /// # Safety
    /// self.frame holds a decoded picture on the card.
    unsafe fn copy_off_the_card(&mut self) -> Result<(), Fault> {
        #[cfg(test)]
        let _timing = transfers::measurement::time(transfers::measurement::Stage::Transfer);
        ff::av_frame_unref(self.sw_frame);
        // The card's own NV12 is split in take_frame, unless a test asked for I420
        if self.card_gives_i420 {
            (*self.sw_frame).format = ff::AVPixelFormat::AV_PIX_FMT_YUV420P as i32;
        }
        #[cfg(all(windows, ffmpeg))]
        if let Some(size) = self.fit_to.take() {
            let began = monotonic_ns();
            // SAFETY: both frames are this codec's own
            return match self.fitter.fit(self.frame, self.sw_frame, size) {
                Ok(()) => {
                    span("transfer", began);
                    transfers::decoded_down();
                    Ok(())
                }
                Err(why) => {
                    ff::av_frame_unref(self.sw_frame);
                    Err(Fault::Broken(format!("couldn't scale the picture on the card: {why}")))
                }
            };
        }
        #[cfg(all(windows, ffmpeg))]
        if self.hw == Some(Hw::D3d11va) && !self.card_gives_i420 && self.copier.usable() && self.forced_now() != Some(Forced::Copy) {
            #[cfg(test)]
            let measured = self.copy_ns.is_some();
            #[cfg(not(test))]
            let measured = false;
            if !measured {
                let began = monotonic_ns();
                match self.copier.copy(self.frame, self.sw_frame) {
                    Ok(true) => {
                        span("transfer", began);
                        transfers::decoded_down();
                        return Ok(());
                    }
                    Ok(false) => {}
                    Err(why) if self.copier.device_removed() => {
                        // FFmpeg's copy would make its staging texture on the removed device and could return with the device lock held
                        return Err(Fault::Broken(format!("the card's device was removed during a copy ({why})")));
                    }
                    Err(why) => {
                        log::warn!("Copying a decoded picture with a fence failed ({why}); FFmpeg's copy takes over for this decoder");
                        ff::av_frame_unref(self.sw_frame);
                    }
                }
            }
        }
        let mut mapping = self.mapping;
        let r = read_off_the_card(&mut mapping, |map| if map { self.map_off_the_card() } else { self.plain_copy() });
        if mapping && !self.mapping && r >= 0 {
            log::info!("The card can't copy pictures to memory; reading frames by mapping");
        }
        self.mapping = mapping;
        if r < 0 {
            return Err(Fault::Broken(format!("couldn't copy the picture off the card: {}", err_text(r))));
        }
        transfers::decoded_down();
        Ok(())
    }

    /// copy_off_the_card, refusing a picture the driver never wrote.
    ///
    /// # Safety
    /// self.frame holds a decoded picture on the card.
    unsafe fn copy_checked(&mut self) -> Result<(), Fault> {
        self.copy_off_the_card()?;
        let copy = self.sw_frame;
        match self.forced_now() {
            Some(Forced::Empty) => (*copy).width = 0,
            Some(Forced::Blank) => {
                // Bottom-up rows would start elsewhere in the buffer
                for (plane, rows) in [(0, (*copy).height), (1, (*copy).height / 2)].into_iter().filter(|&(plane, _)| (*copy).linesize[plane] >= 0) {
                    ptr::write_bytes((*copy).data[plane], 0, ((*copy).linesize[plane] * rows) as usize);
                }
            }
            _ => {}
        }
        if (*copy).width > 0 && unwritten(copy) {
            return Err(Fault::Invalid);
        }
        Ok(())
    }

    /// The plain copy (av_hwframe_transfer_data) into sw_frame; a negative FFmpeg error when it fails.
    ///
    /// # Safety
    /// self.frame holds a decoded picture on the card.
    unsafe fn plain_copy(&mut self) -> i32 {
        #[cfg(test)]
        let started = std::time::Instant::now();
        let began = monotonic_ns();
        let mut r = ff::av_hwframe_transfer_data(self.sw_frame, self.frame, 0);
        span("transfer", began);
        #[cfg(test)]
        if let Some(times) = &mut self.copy_ns {
            let first = started.elapsed().as_nanos() as u64;
            let again = std::time::Instant::now();
            ff::av_hwframe_transfer_data(self.sw_frame, self.frame, 0);
            times.push((first, again.elapsed().as_nanos() as u64));
        }
        if r < 0 && self.card_gives_i420 {
            ff::av_frame_unref(self.sw_frame);
            r = ff::av_hwframe_transfer_data(self.sw_frame, self.frame, 0);
            self.card_gives_i420 = r < 0;
        }
        if self.forced_now() == Some(Forced::Copy) {
            r = ff::AVERROR(libc::EIO);
        }
        r
    }

    /// The picture mapped for reading and copied out once into sw_frame's own memory (a direct map may be uncached, so nothing reads it twice).
    ///
    /// # Safety
    /// self.frame holds a decoded picture on the card.
    unsafe fn map_off_the_card(&mut self) -> i32 {
        // By the picture, not this decoder: the one that only downloads was opened without a card
        if self.forced_now() == Some(Forced::Copy) || Hw::from_pixel_format((*self.frame).format) != Some(Hw::Vaapi) {
            return ff::AVERROR(libc::EIO);
        }
        ff::av_frame_unref(self.sw_frame);
        let mut mapped = ff::av_frame_alloc();
        if mapped.is_null() {
            return ff::AVERROR(libc::ENOMEM);
        }
        (*mapped).format = ff::AVPixelFormat::AV_PIX_FMT_NV12 as i32;
        let began = monotonic_ns();
        let mut r = ff::av_hwframe_map(mapped, self.frame, ff::AV_HWFRAME_MAP_READ as i32 | ff::AV_HWFRAME_MAP_DIRECT as i32);
        if r >= 0 {
            (*self.sw_frame).format = (*mapped).format;
            (*self.sw_frame).width = (*mapped).width;
            (*self.sw_frame).height = (*mapped).height;
            r = ff::av_frame_get_buffer(self.sw_frame, UNCACHED_ALIGN as c_int);
            if r >= 0 {
                r = copy_uncached(self.sw_frame, mapped);
            }
            if r >= 0 {
                r = ff::av_frame_copy_props(self.sw_frame, mapped);
            }
        }
        // Freeing the mapping unmaps the surface
        ff::av_frame_free(&mut mapped);
        span("transfer", began);
        if r < 0 {
            ff::av_frame_unref(self.sw_frame);
        }
        r
    }

    /// take_picture, with what a copy off the card cost noted on the frame (Frame::copied_off_card) when only the frame steps' wish made it:
    /// this decoder could have left the picture on the card for them. A copy that every way pays isn't noted.
    ///
    /// # Safety
    /// self.frame holds a decoded picture.
    unsafe fn take_frame(&mut self) -> Result<(Frame, Option<i64>), Fault> {
        let began = monotonic_ns();
        self.finish(self.frame)?;
        let spared = self.could_leave_on_card();
        let (frame, pts) = self.take_picture()?;
        let copied = spared && frame.surface().is_none();
        Ok((if copied { frame.with_copied_off_card(monotonic_ns().saturating_sub(began)) } else { frame }, pts))
    }

    /// Whether the picture in hand would have stayed on the card had the frame steps wished it.
    ///
    /// # Safety
    /// self.frame holds a decoded picture.
    #[cfg(surfaces)]
    unsafe fn could_leave_on_card(&self) -> bool {
        !self.defer_surfaces && self.surface_room && self.forced.is_none() && (*self.frame).format == import_mod::HW.pixel_format() as i32 && self.import.enabled()
    }

    #[cfg(not(surfaces))]
    unsafe fn could_leave_on_card(&self) -> bool {
        false
    }

    /// Says why a stream's picture is about to be copied off the card, unless a failed import already did or it's one that was offered and is now read back.
    #[cfg(surfaces)]
    fn note_copied(&self, from: Hw) {
        if self.hw.is_none() || self.defer_surfaces || !self.import.enabled() {
            return;
        }
        let why = if from != import_mod::HW {
            "this decoder can't share them"
        } else if self.wished {
            "the decoder was opened before anything on the card wanted them"
        } else {
            "what comes next runs on the processor"
        };
        self.import.path.say(&format!("are copied through memory ({why})"));
    }

    /// Logs the stream's colour tags the first time and whenever they change; two ints compared per picture otherwise.
    fn note_tags(&mut self, enc: yuv::Encoding) {
        if self.tags != Some(enc) {
            self.tags = Some(enc);
            yuv::note_tags(enc);
        }
    }

    /// A stream that doesn't say its matrix is read as BT.709 from HD up, as every player reads it, and as BT.601 below.
    unsafe fn guess_matrix(&mut self) {
        // SAFETY: self.frame is this decoder's own frame, holding the picture it just made; the matrix is read and written as a plain integer
        unsafe {
            let matrix = ptr::addr_of_mut!((*self.frame).colorspace).cast::<i32>();
            if !self.jpeg && matrix.read() == ff::AVColorSpace::AVCOL_SPC_UNSPECIFIED as i32 && ((*self.frame).width >= 1280 || (*self.frame).height > 576) {
                matrix.write(ff::AVColorSpace::AVCOL_SPC_BT709 as i32);
            }
        }
    }

    /// The decoded picture as one packed I420 frame (NV12 from the card is split into U and V), and the pts its packet had.
    ///
    /// # Safety
    /// self.frame holds a decoded picture.
    unsafe fn take_picture(&mut self) -> Result<(Frame, Option<i64>), Fault> {
        self.guess_matrix();
        // Read off the decoder's own frame (on a card that's the surface, which the copy to memory leaves be)
        let pts = Some((*self.frame).pts).filter(|&p| p != ff::AV_NOPTS_VALUE);
        #[cfg(surfaces)]
        if self.defer_surfaces && (self.forced.is_none() || self.pictures < CHECKED_PICTURES) && (*self.frame).format == import_mod::HW.pixel_format() as i32 && self.import.enabled() {
            match import_mod::Surface::capture(self.frame, self.import.clone(), self.import_node.clone()) {
                Ok(Some(surface)) => {
                    // A driver can decode nothing without an error, which only shows in memory, so the first pictures are looked at there
                    if cfg!(target_os = "linux") && self.pictures < CHECKED_PICTURES {
                        self.copy_checked()?;
                    }
                    // The card converts these, so their tags are only seen here
                    let matrix = ptr::addr_of!((*self.frame).colorspace).cast::<i32>().read();
                    let full_range = ptr::addr_of!((*self.frame).color_range).cast::<i32>().read() == ff::AVColorRange::AVCOL_RANGE_JPEG as i32;
                    self.note_tags(yuv::Encoding { matrix, full_range });
                    let frame = Frame::from_surface((*self.frame).width as u32, (*self.frame).height as u32, PixelFormat::I420, surface);
                    ff::av_frame_unref(self.frame);
                    self.pictures = self.pictures.saturating_add(1);
                    return Ok((frame, pts));
                }
                Ok(None) => {}
                Err(why) => self.import.disable(&why),
            }
        }
        let mut src = self.frame;
        if let Some(from) = Hw::from_pixel_format((*src).format) {
            #[cfg(surfaces)]
            self.note_copied(from);
            #[cfg(not(surfaces))]
            let _ = from;
            self.copy_checked()?;
            src = self.sw_frame;
        }
        let (w, h) = ((*src).width as usize, (*src).height as usize);
        if w == 0 || h == 0 {
            return Err(Fault::Invalid);
        }
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let fmt = (*src).format;
        // A JPEG is always BT.601 over the whole 0..255; a stream says so in the headers on the decoder's own frame, read as plain integers
        let int_of = |field: *const i32| field.read();
        let matrix = if self.jpeg { 5 } else { int_of(ptr::addr_of!((*self.frame).colorspace).cast()) };
        let mut full_range = self.jpeg || fmt == ff::AVPixelFormat::AV_PIX_FMT_YUVJ420P as i32
            || int_of(ptr::addr_of!((*self.frame).color_range).cast()) == ff::AVColorRange::AVCOL_RANGE_JPEG as i32;
        let i420 = if let Some(planes) = planes_of(src, w, h) {
            let enc = yuv::Encoding { matrix, full_range };
            self.note_tags(enc);
            // Converted where the decoder left it, with no copy first
            if let Some(out) = self.converter.direct(&planes, w, h, enc) {
                // The decoded picture is held as it is for the BGR, which few streams ask for (copied if it can't be held)
                let bgr = match Kept::of(src) {
                    Some(kept) => yuv::lazy_bgr(move || kept.packed(), w, h, enc),
                    None => {
                        let i420 = yuv::packed(&planes, w, h);
                        yuv::lazy_bgr(move || i420, w, h, enc)
                    }
                };
                ff::av_frame_unref(self.frame);
                self.pictures = self.pictures.saturating_add(1);
                return Ok((Frame::new(w as u32, h as u32, PixelFormat::I420, out).with_lazy_bgr(bgr), pts));
            }
            yuv::packed(&planes, w, h)
        } else {
            // Anything else (a 4:2:2 or 4:4:4 JPEG) goes through swscale
            self.sws = sws_from_format(self.sws, w as i32, h as i32, fmt, w as i32, h as i32,
                                       ff::AVPixelFormat::AV_PIX_FMT_YUV420P as c_int, ff::SwsFlags::SWS_BILINEAR as i32,
                                                ptr::null_mut(), ptr::null_mut(), ptr::null());
            if self.sws.is_null() {
                return Err(Fault::Invalid);
            }
            // swscale's SIMD loops run past each row and the end, so it writes into padded rows and the planes are copied out tight
            let (ys, cs) = (padded_stride(w), padded_stride(cw));
            let base = self.sws_out.reserve(ys * h + 2 * cs * ch);
            let dst = [base, base.add(ys * h), base.add(ys * h + cs * ch), ptr::null_mut()];
            let dst_stride = [ys as i32, cs as i32, cs as i32, 0];
            ff::sws_scale(self.sws, (*src).data.as_ptr() as *const *const u8, (*src).linesize.as_ptr(), 0, h as i32, dst.as_ptr(), dst_stride.as_ptr());
            let mut i420 = Vec::with_capacity(w * h + 2 * cw * ch);
            for (from, pw, ph, stride) in [(0, w, h, ys), (ys * h, cw, ch, cs), (ys * h + cs * ch, cw, ch, cs)] {
                for row in 0..ph {
                    i420.extend_from_slice(self.sws_out.bytes(from + row * stride, pw));
                }
            }
            // swscale takes the J formats' full range as it goes; any other format is left as it was
            use ff::AVPixelFormat::*;
            full_range &= ![AV_PIX_FMT_YUVJ422P, AV_PIX_FMT_YUVJ444P, AV_PIX_FMT_YUVJ440P].iter().any(|&j| j as i32 == fmt);
            self.note_tags(yuv::Encoding { matrix, full_range });
            i420
        };
        let (i420, bgr) = self.converter.standard(i420, w, h, yuv::Encoding { matrix, full_range });
        ff::av_frame_unref(self.frame);
        self.pictures = self.pictures.saturating_add(1);
        let frame = Frame::new(w as u32, h as u32, PixelFormat::I420, i420);
        Ok((match bgr {
            Some(bgr) => frame.with_lazy_bgr(bgr),
            None => frame,
        }, pts))
    }

    /// A card's picture brought into memory.
    ///
    /// # Safety
    /// surface is a live decoded frame that nothing changes during the call.
    #[cfg(surfaces)]
    pub(crate) unsafe fn download_surface(&mut self, surface: *const ff::AVFrame) -> Result<Frame, Fault> {
        // SAFETY: the caller keeps surface alive; this codec is a separate, serialised download context
        unsafe {
            ff::av_frame_unref(self.frame);
            if ff::av_frame_ref(self.frame, surface) < 0 {
                return Err(Fault::Broken("couldn't retain a decoded surface".into()));
            }
            self.take_frame().map(|(frame, _)| frame)
        }
    }

    /// download_surface, with the card's video processor scaling the picture to `size` before it comes down.
    ///
    /// # Safety
    /// As download_surface.
    #[cfg(all(windows, ffmpeg))]
    pub(crate) unsafe fn fit_surface(&mut self, surface: *const ff::AVFrame, size: (u32, u32)) -> Result<Frame, Fault> {
        self.fit_to = Some(size);
        // SAFETY: the caller's promise is the same
        let frame = unsafe { self.download_surface(surface) };
        self.fit_to = None;
        frame
    }
}

/// Asks Windows to schedule the D3D11 device FFmpeg made ahead of other programs' graphics work, so a game in front doesn't hold the decoder up.
/// AVHWDeviceContext.hwctx points at an AVD3D11VADeviceContext, whose first field is the ID3D11Device (libavutil/hwcontext_d3d11va.h).
#[cfg(windows)]
unsafe fn raise_gpu_priority(buffer: *mut ff::AVBufferRef) {
    use windows::core::{IUnknown, Interface};
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;
    static SAID: std::sync::Once = std::sync::Once::new();
    let say = |text: String| SAID.call_once(|| log::info!("{text}"));
    if buffer.is_null() || (*buffer).data.is_null() {
        return say("Couldn't find the graphics device to raise its priority".into());
    }
    let ctx = (*buffer).data as *const ff::AVHWDeviceContext;
    let device = if (*ctx).hwctx.is_null() { ptr::null_mut() } else { *((*ctx).hwctx as *const *mut std::ffi::c_void) };
    let Some(unknown) = IUnknown::from_raw_borrowed(&device) else {
        return say("Couldn't find the graphics device to raise its priority".into());
    };
    // SAFETY: the device is alive as long as FFmpeg's device context is, which outlives this call
    match unknown.cast::<IDXGIDevice>().and_then(|dxgi| dxgi.SetGPUThreadPriority(7)) {
        Ok(()) => say("The hardware decoder's graphics device has a raised GPU priority".into()),
        Err(e) => say(format!("Couldn't raise the decoder's GPU priority: {e}")),
    }
}

/// A decoded 4:2:0 picture's planes where they lie (I420 or NV12, rows going down); None for any other layout.
///
/// # Safety
/// f is a decoded frame of at least w by h, both above 0, and its buffers stay as they are for as long as the planes are used.
unsafe fn planes_of<'a>(f: *const ff::AVFrame, w: usize, h: usize) -> Option<yuv::Planes<'a>> {
    use ff::AVPixelFormat::*;
    let fmt = (*f).format;
    let nv12 = fmt == AV_PIX_FMT_NV12 as i32;
    if !nv12 && fmt != AV_PIX_FMT_YUV420P as i32 && fmt != AV_PIX_FMT_YUVJ420P as i32 {
        return None;
    }
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    // Each plane runs to the end of its last row's pixels, which the decoder's buffer holds
    let plane = |i: usize, row: usize, rows: usize| -> Option<yuv::Plane<'a>> {
        let (data, stride) = ((*f).data[i], usize::try_from((*f).linesize[i]).ok()?);
        (!data.is_null() && stride >= row).then(|| yuv::Plane { bytes: std::slice::from_raw_parts(data, stride * (rows - 1) + row), stride })
    };
    let luma = plane(0, w, h)?;
    let chroma = if nv12 { yuv::Chroma::Paired(plane(1, cw * 2, ch)?) } else { yuv::Chroma::Split(plane(1, cw, ch)?, plane(2, cw, ch)?) };
    Some(yuv::Planes { luma, chroma })
}

/// A decoded picture held for as long as a frame made from it may still want its BGR (a reference: the pixels aren't copied).
struct Kept(*mut ff::AVFrame);

// SAFETY: the picture is only read, and its buffers are reference counted by FFmpeg, whatever thread lets go of them
unsafe impl Send for Kept {}

impl Kept {
    /// Another reference to f's picture, or None when FFmpeg can't make one.
    ///
    /// # Safety
    /// f is a live decoded frame.
    unsafe fn of(f: *const ff::AVFrame) -> Option<Kept> {
        let kept = Kept(ff::av_frame_alloc());
        (!kept.0.is_null() && ff::av_frame_ref(kept.0, f) >= 0).then_some(kept)
    }

    /// The picture as packed I420.
    fn packed(&self) -> Vec<u8> {
        // SAFETY: the frame holds its buffers until Drop
        unsafe {
            let (w, h) = ((*self.0).width as usize, (*self.0).height as usize);
            planes_of(self.0, w, h).map(|p| yuv::packed(&p, w, h)).unwrap_or_default()
        }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        // SAFETY: allocated in of(), freed once (av_frame_free takes null)
        unsafe { ff::av_frame_free(&mut self.0) }
    }
}

/// Whether a picture copied off the card is a surface the driver never wrote: all zeros, which no camera gives, since even
/// black has chroma at the middle. A few samples down the first two planes, so it costs nothing.
///
/// # Safety
/// f is an NV12 or I420 picture in memory with at least its width and height, both above 0.
unsafe fn unwritten(f: *const ff::AVFrame) -> bool {
    let (w, h) = ((*f).width as isize, (*f).height as isize);
    (0..16).all(|i| {
        let (x, y) = (w * i / 16, h * i / 16);
        let luma = *(*f).data[0].offset(y * (*f).linesize[0] as isize + x);
        let chroma = *(*f).data[1].offset(y / 2 * (*f).linesize[1] as isize + x / 2);
        luma == 0 && chroma == 0
    })
}

impl Drop for Codec {
    fn drop(&mut self) {
        // Closing a decoder asks something of the card too
        #[cfg(target_os = "linux")]
        if let Some(picture) = self.unseen.take() {
            picture.finished();
        }
        if self.left_alone() {
            return;
        }
        // SAFETY: each was allocated in open() and is freed exactly once here (the free functions take null)
        unsafe {
            if !self.parser.is_null() {
                ff::av_parser_close(self.parser);
            }
            ff::av_packet_free(&mut self.packet);
            ff::av_frame_free(&mut self.frame);
            ff::av_frame_free(&mut self.sw_frame);
            ff::av_frame_free(&mut self.held);
            ff::avcodec_free_context(&mut self.ctx);
            if !self.hw_device.is_null() {
                ff::av_buffer_unref(&mut self.hw_device);
            }
            ff::sws_freeContext(self.sws);
        }
    }
}

/// A PNG, JPEG, WebP or BMP file as RGBA, in the colours a picture viewer shows (a JPEG's full range kept).
pub fn decode_picture(bytes: &[u8]) -> Result<Frame, String> {
    let id = match kind(bytes) {
        Some(Kind::Png) => ff::AVCodecID::AV_CODEC_ID_PNG,
        Some(Kind::Jpeg) => ff::AVCodecID::AV_CODEC_ID_MJPEG,
        Some(Kind::Webp) => ff::AVCodecID::AV_CODEC_ID_WEBP,
        Some(Kind::Bmp) => ff::AVCodecID::AV_CODEC_ID_BMP,
        None => return Err("not a picture Telescope reads".into()),
    };
    // The decoders read a few bytes past the end
    let mut data = Vec::new();
    padded(&mut data, bytes);
    // SAFETY: every pointer is checked before use and freed on each way out; the packet points at data for the length of send_packet
    unsafe {
        let codec = ff::avcodec_find_decoder(id);
        if codec.is_null() {
            return Err("this FFmpeg can't read that kind of picture".into());
        }
        let mut ctx = ff::avcodec_alloc_context3(codec);
        let mut packet = ff::av_packet_alloc();
        let mut frame = ff::av_frame_alloc();
        let mut sws: *mut ff::SwsContext = ptr::null_mut();
        let result = (|| {
            if ctx.is_null() || packet.is_null() || frame.is_null() {
                return Err("out of memory".to_string());
            }
            let r = ff::avcodec_open2(ctx, codec, ptr::null_mut());
            if r < 0 {
                return Err(err_text(r));
            }
            (*packet).data = data.as_mut_ptr();
            (*packet).size = bytes.len() as i32;
            let mut r = ff::avcodec_send_packet(ctx, packet);
            (*packet).data = ptr::null_mut();
            (*packet).size = 0;
            if r >= 0 {
                ff::avcodec_send_packet(ctx, ptr::null());
                r = ff::avcodec_receive_frame(ctx, frame);
            }
            if r < 0 {
                return Err(err_text(r));
            }
            let (w, h) = ((*frame).width, (*frame).height);
            if w <= 0 || h <= 0 {
                return Err("an empty picture".into());
            }
            sws = sws_from_format(sws, w, h, (*frame).format, w, h, ff::AVPixelFormat::AV_PIX_FMT_RGBA as c_int,
                                           ff::SwsFlags::SWS_BILINEAR as i32, ptr::null_mut(), ptr::null_mut(), ptr::null());
            if sws.is_null() {
                return Err("can't convert that picture".into());
            }
            // Written to a padded buffer, since swscale's SIMD loops run past the end of a tight one
            let (row, stride) = ((w * 4) as usize, padded_stride((w * 4) as usize));
            let mut padded = Padded::default();
            let out = padded.reserve(stride * h as usize);
            let dst = [out, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()];
            let dst_stride = [stride as i32, 0, 0, 0];
            ff::sws_scale(sws, (*frame).data.as_ptr() as *const *const u8, (*frame).linesize.as_ptr(), 0, h, dst.as_ptr(), dst_stride.as_ptr());
            let mut rgba = vec![0u8; row * h as usize];
            for (i, line) in rgba.chunks_exact_mut(row).enumerate() {
                line.copy_from_slice(padded.bytes(i * stride, row));
            }
            Ok(oriented(rgba, w as usize, h as usize, exif_orientation(bytes)))
        })();
        ff::sws_freeContext(sws);
        ff::av_frame_free(&mut frame);
        ff::av_packet_free(&mut packet);
        ff::avcodec_free_context(&mut ctx);
        result
    }
}

/// Alignment and tail swscale's SIMD loops are given: they work in whole vectors, touching bytes past a row's end.
const SIMD_ALIGN: usize = 64;
const SIMD_TAIL: usize = 64;

/// A row length rounded up to what swscale's SIMD loops stride by.
pub(crate) fn padded_stride(bytes: usize) -> usize {
    bytes.next_multiple_of(SIMD_ALIGN)
}

/// A buffer swscale can run on: aligned, rows padded to a stride, a spare tail after the last row. Reused between calls.
#[derive(Default)]
pub(crate) struct Padded {
    buf: Vec<u8>,
    off: usize,
}

/// Makes buf big enough for len bytes swscale can run on; where they start in it comes back.
pub(crate) fn aligned_start(buf: &mut Vec<u8>, len: usize) -> usize {
    let need = len + SIMD_TAIL + SIMD_ALIGN;
    if buf.len() < need {
        *buf = vec![0; need];
    }
    buf.as_ptr().align_offset(SIMD_ALIGN)
}

impl Padded {
    /// An aligned pointer to len usable bytes with SIMD_TAIL more behind them.
    pub(crate) fn reserve(&mut self, len: usize) -> *mut u8 {
        self.off = aligned_start(&mut self.buf, len);
        self.buf[self.off..].as_mut_ptr()
    }

    pub(crate) fn bytes(&self, from: usize, len: usize) -> &[u8] {
        &self.buf[self.off + from..self.off + from + len]
    }

    /// Copies packed I420 planes in with padded rows; the pointers and strides swscale takes come back.
    pub(crate) fn load_i420(&mut self, w: usize, h: usize, planes: (&[u8], &[u8], &[u8])) -> ([*const u8; 4], [i32; 4]) {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        assert!(planes.0.len() >= w * h && planes.1.len() >= cw * ch && planes.2.len() >= cw * ch, "an I420 picture shorter than its size");
        let (ys, cs) = (padded_stride(w), padded_stride(cw));
        let base = self.reserve(ys * h + 2 * cs * ch);
        let mut ptrs = [ptr::null(); 4];
        let mut at = 0;
        for (i, (plane, pw, ph, stride)) in [(planes.0, w, h, ys), (planes.1, cw, ch, cs), (planes.2, cw, ch, cs)].into_iter().enumerate() {
            // SAFETY: the planes sit one after another inside the len reserved above
            unsafe {
                ptrs[i] = base.add(at);
                for row in 0..ph {
                    ptr::copy_nonoverlapping(plane.as_ptr().add(row * pw), base.add(at + row * stride), pw);
                }
            }
            at += stride * ph;
        }
        (ptrs, [ys as i32, cs as i32, cs as i32, 0])
    }
}

/// I420 to RGB on the processor, scaled to the size the window shows it at: the preview when there's no graphics card.
pub struct CpuScaler {
    sws: *mut ff::SwsContext,
    src: Padded,
    dst: Padded,
}

// SAFETY: used from one thread at a time
unsafe impl Send for CpuScaler {}

impl Default for CpuScaler {
    fn default() -> Self {
        CpuScaler { sws: ptr::null_mut(), src: Padded::default(), dst: Padded::default() }
    }
}

impl CpuScaler {
    pub fn rgb(&mut self, frame: &Frame, out_w: u32, out_h: u32) -> Vec<u8> {
        let mut rgb = vec![0u8; (out_w * out_h * 3) as usize];
        self.rgb_into(frame, out_w, out_h, &mut rgb);
        rgb
    }

    /// Scales an I420 frame into `self.dst` as strided RGBA (alpha 255) using swscale's SIMD RGBA path, returning the row stride in bytes.
    fn scale_rgba(&mut self, frame: &Frame, out_w: u32, out_h: u32) -> Option<usize> {
        if out_w == 0 || out_h == 0 {
            return None;
        }
        let planes = frame.i420_planes()?;
        let (w, h) = (frame.width as usize, frame.height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        // When Y and U are 64-byte-stride aligned and followed by >= SIMD_TAIL readable bytes (U and V in the same I420 buffer),
        // only V needs copying into the padded tail buffer (saves ~2.6 MB memcpy per 1080p frame).
        let (src, src_stride) = if w.is_multiple_of(SIMD_ALIGN)
            && cw.is_multiple_of(SIMD_ALIGN)
            && cw * ch >= SIMD_TAIL
            && planes.0.as_ptr().wrapping_add(w * h) == planes.1.as_ptr()
            && planes.1.as_ptr().wrapping_add(cw * ch) == planes.2.as_ptr()
        {
            let v_dst = self.src.reserve(cw * ch);
            // SAFETY: v_dst has cw * ch + SIMD_TAIL bytes allocated and planes.2 has cw * ch bytes
            unsafe { ptr::copy_nonoverlapping(planes.2.as_ptr(), v_dst, cw * ch) };
            ([planes.0.as_ptr(), planes.1.as_ptr(), v_dst as *const u8, ptr::null()], [w as i32, cw as i32, cw as i32, 0])
        } else {
            self.src.load_i420(w, h, planes)
        };
        let rgba_stride = padded_stride((out_w * 4) as usize);
        let out = self.dst.reserve(rgba_stride * out_h as usize);
        // SAFETY: src and out have padded strides and SIMD_TAIL behind them
        unsafe {
            self.sws = ff::sws_getCachedContext(self.sws, w as i32, h as i32, ff::AVPixelFormat::AV_PIX_FMT_YUV420P, out_w as i32, out_h as i32,
                                                ff::AVPixelFormat::AV_PIX_FMT_RGBA, ff::SwsFlags::SWS_BILINEAR as i32,
                                                ptr::null_mut(), ptr::null_mut(), ptr::null());
            if self.sws.is_null() {
                return None;
            }
            let dst = [out, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()];
            let dst_stride = [rgba_stride as i32, 0, 0, 0];
            ff::sws_scale(self.sws, src.as_ptr(), src_stride.as_ptr(), 0, h as i32, dst.as_ptr(), dst_stride.as_ptr());
        }
        Some(rgba_stride)
    }

    /// Scales an I420 frame directly into tightly packed RGB24 `out` using swscale's SIMD RGBA path
    /// (avoiding scalar `yuv2rgb24_X_c`) and zero-copy Y/U planes when row widths are SIMD-aligned.
    pub fn rgb_into(&mut self, frame: &Frame, out_w: u32, out_h: u32, out_rgb: &mut [u8]) -> bool {
        let need = (out_w * out_h * 3) as usize;
        if out_rgb.len() != need {
            return false;
        }
        let Some(rgba_stride) = self.scale_rgba(frame, out_w, out_h) else { return false };
        telescope_core::image::drop_alpha_strided(self.dst.bytes(0, rgba_stride * out_h as usize), out_w as usize, rgba_stride, out_rgb);
        true
    }

    /// Scales an I420 frame directly into tightly packed opaque RGBA `out`, avoiding alpha stripping and UI-thread re-expansion.
    pub fn rgba_into(&mut self, frame: &Frame, out_w: u32, out_h: u32, out_rgba: &mut [u8]) -> bool {
        let row_bytes = (out_w * 4) as usize;
        if out_rgba.len() != row_bytes * out_h as usize {
            return false;
        }
        let Some(rgba_stride) = self.scale_rgba(frame, out_w, out_h) else { return false };
        let src = self.dst.bytes(0, rgba_stride * out_h as usize);
        if rgba_stride == row_bytes {
            out_rgba.copy_from_slice(src);
        } else {
            for (dst_row, src_row) in out_rgba.chunks_exact_mut(row_bytes).zip(src.chunks_exact(rgba_stride)) {
                dst_row.copy_from_slice(&src_row[..row_bytes]);
            }
        }
        true
    }
}

impl Drop for CpuScaler {
    fn drop(&mut self) {
        // SAFETY: made by sws_getCachedContext, freed once
        unsafe { ff::sws_freeContext(self.sws) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_reaches_ffmpeg_with_a_zeroed_padding_tail() {
        let mut buf = vec![7; 200];
        let out = padded(&mut buf, &[1, 2, 3]);
        assert_eq!(out.len(), 3 + ff::AV_INPUT_BUFFER_PADDING_SIZE as usize);
        assert_eq!(&out[..3], &[1, 2, 3]);
        assert!(out[3..].iter().all(|&b| b == 0));
    }

    #[test]
    fn cpu_scaler_rgba_into_matches_rgb_into_with_opaque_alpha() {
        let (w, h) = (128u32, 64u32);
        let mut data = vec![0u8; PixelFormat::I420.size(w, h)];
        for (i, b) in data.iter_mut().enumerate() {
            *b = ((i * 37 + 19) % 240) as u8;
        }
        let frame = Frame::new(w, h, PixelFormat::I420, data);
        let mut scaler = CpuScaler::default();
        for (ow, oh) in [(64, 32), (50, 28)] {
            let mut rgb = vec![0u8; (ow * oh * 3) as usize];
            let mut rgba = vec![0u8; (ow * oh * 4) as usize];
            assert!(scaler.rgb_into(&frame, ow, oh, &mut rgb));
            assert!(scaler.rgba_into(&frame, ow, oh, &mut rgba));
            for (c3, c4) in rgb.as_chunks::<3>().0.iter().zip(rgba.as_chunks::<4>().0) {
                assert_eq!(&c4[..3], c3);
                assert_eq!(c4[3], 255);
            }
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod videotoolbox_tests {
    use super::*;

    #[test]
    fn videotoolbox_decodes_the_phones_h264() {
        let greys = [40u8, 90, 140, 200];
        let packets = crate::testenc::h264(&greys, 640, 480, 4).expect("Homebrew's FFmpeg has libx264");
        let mut codec = Codec::h264(Some(Hw::VideoToolbox)).expect("a VideoToolbox device");
        let frames = decode_bench::run(&mut codec, &packets).frames;
        assert!(frames.len() >= greys.len() - 1, "{} pictures from {}", frames.len(), greys.len());
        for (frame, grey) in frames.iter().zip(greys) {
            assert_eq!((frame.width, frame.height, frame.format), (640, 480, PixelFormat::I420));
            // The encoder puts the greys in the limited range
            let luma = 16.0 + f64::from(grey) * 219.0 / 255.0;
            assert!((f64::from(frame.data[0]) - luma).abs() <= 3.0, "{} for a grey of {grey}", frame.data[0]);
        }
    }
}

#[cfg(test)]
mod scaler_tests {
    use super::*;
    use crate::guard_alloc::overran;

    /// A flat colour picture: Y, U and V all the same across it.
    fn flat(w: u32, h: u32, yuv: (u8, u8, u8)) -> Frame {
        let c = (w.div_ceil(2) * h.div_ceil(2)) as usize;
        Frame::new(w, h, PixelFormat::I420, [vec![yuv.0; (w * h) as usize], vec![yuv.1; c], vec![yuv.2; c]].concat())
    }

    #[test]
    fn scaling_stays_inside_its_buffers_at_awkward_widths() {
        // Y 180, U 100, V 160 is a salmon pink in BT.601 limited range: R 242, G 176, B 134 give or take
        // The size of the picture and the size it's drawn at: unscaled, shrunk and stretched
        for (w, h, ow, oh) in [(638u32, 48u32, 638u32, 48u32), (637, 47, 637, 47), (641, 3, 641, 3), (33, 17, 33, 17), (638, 48, 321, 25), (99, 31, 203, 61)] {
            let size = (ow * oh * 3) as usize;
            let mut scaler = CpuScaler::default();
            let rgb = scaler.rgb(&flat(w, h, (180, 100, 160)), ow, oh);
            assert_eq!(rgb.len(), size);
            for px in rgb.as_chunks::<3>().0 {
                let want = [242, 175, 134];
                assert!(px.iter().zip(want).all(|(&a, b)| (a as i32 - b).abs() <= 3), "{w}x{h} to {ow}x{oh} came out {px:?}");
            }
            drop(rgb);
            drop(scaler);
            assert!(!overran(size), "{w}x{h} to {ow}x{oh}: swscale wrote past the end of the RGB buffer");
        }
    }
}

/// Expected levels are what Python's steps give a flat picture: PyAV to BGR with the stream's matrix and range, then OpenCV's I420.
#[cfg(test)]
mod colour_tests {
    use super::*;
    use crate::testenc;

    fn level(f: &Frame) -> (u8, u8, u8) {
        let (y, u, v) = f.i420_planes().unwrap();
        // Every pixel of a flat picture is the same
        assert!(y.iter().all(|&p| p == y[0]) && u.iter().all(|&p| p == u[0]) && v.iter().all(|&p| p == v[0]));
        (y[0], u[0], v[0])
    }

    fn near(got: (u8, u8, u8), want: (u8, u8, u8)) {
        let d = |a: u8, b: u8| (a as i32 - b as i32).abs();
        assert!(d(got.0, want.0) <= 2 && d(got.1, want.1) <= 2 && d(got.2, want.2) <= 2, "decoded to {got:?}, Python gives {want:?}");
    }

    fn h264(yuv: (u8, u8, u8), matrix: &str, range: &str) -> Option<Frame> {
        h264_at((64, 48), yuv, matrix, range)
    }

    fn h264_at((w, h): (u32, u32), yuv: (u8, u8, u8), matrix: &str, range: &str) -> Option<Frame> {
        let packets = testenc::h264_yuv(yuv.0, yuv.1, yuv.2, w, h, matrix, range)?;
        let mut codec = Codec::h264(None).unwrap();
        let mut out = None;
        for p in &packets {
            codec.parse(p, |c, unit| {
                c.decode(unit, |f| out = Some(f)).unwrap();
            });
        }
        Some(out.expect("the stream decodes to a picture"))
    }

    fn jpeg(yuv: (u8, u8, u8)) -> Frame {
        let mut codec = Codec::mjpeg().unwrap();
        let mut out = None;
        codec.decode(&testenc::jpeg_yuv(yuv.0, yuv.1, yuv.2, 64, 48), |f| out = Some(f)).unwrap();
        out.unwrap()
    }

    #[test]
    fn a_full_range_jpeg_keeps_its_blacks_and_whites() {
        // Grey 16 and 235 are real greys in a JPEG; Python's picture has them at 30 and 218 once it is limited range
        near(level(&jpeg((16, 128, 128))), (30, 128, 128));
        near(level(&jpeg((235, 128, 128))), (218, 128, 128));
        near(level(&jpeg((0, 128, 128))), (16, 128, 128));
        near(level(&jpeg((255, 128, 128))), (235, 128, 128));
        near(level(&jpeg((81, 90, 240))), (85, 94, 226));
    }

    #[test]
    fn a_bt709_stream_comes_out_the_way_python_converts_it() {
        // Y 81, U 90, V 240 is BGR [0, 23, 255] in BT.709, where BT.601 would give [0, 0, 253]
        let Some(f) = h264((81, 90, 240), "bt709", "tv") else { return };
        near(level(&f), (93, 84, 231));
    }

    #[test]
    fn a_stream_that_names_no_matrix_is_bt709_from_hd_up() {
        let Some(hd) = h264_at((1280, 720), (81, 90, 240), "unspecified", "tv") else { return };
        near(level(&hd), (93, 84, 231));
        near(level(&h264((81, 90, 240), "unspecified", "tv").unwrap()), (81, 90, 240));
        near(level(&h264_at((1280, 720), (81, 90, 240), "smpte170m", "tv").unwrap()), (81, 90, 240));
    }

    #[test]
    fn a_full_range_stream_is_converted_with_or_without_a_matrix() {
        let Some(f) = h264((81, 90, 240), "bt470bg", "pc") else { return };
        near(level(&f), (85, 94, 226));
        let Some(f) = h264((81, 90, 240), "bt709", "pc") else { return };
        near(level(&f), (100, 84, 226));
    }

    #[test]
    fn bt2020_and_the_other_named_matrices_are_honoured_too() {
        let Some(f) = h264((81, 90, 240), "bt2020nc", "tv") else { return };
        near(level(&f), (86, 88, 237));
    }

    #[test]
    fn a_plain_bt601_limited_stream_is_left_as_it_is() {
        let Some(f) = h264((81, 90, 240), "bt470bg", "tv") else { return };
        near(level(&f), (81, 90, 240));
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    use crate::picture::tests::ORIENTED;

    /// A 2 x 1 BMP: a red pixel then a blue one.
    fn bmp() -> Vec<u8> {
        let mut b = b"BM".to_vec();
        b.extend_from_slice(&(54u32 + 8).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&2i32.to_le_bytes());
        b.extend_from_slice(&1i32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        // BGR rows pad to four bytes
        b.extend_from_slice(&[0, 0, 255, 255, 0, 0, 0, 0]);
        b
    }

    #[test]
    fn a_bmp_reads_as_rgba() {
        let f = decode_picture(&bmp()).unwrap();
        assert_eq!((f.width, f.height, f.format), (2, 1, PixelFormat::Rgba));
        assert_eq!(&f.data[..8], &[255, 0, 0, 255, 0, 0, 255, 255]);
    }

    // A 16 x 8 JPEG with orientation 6, which cv2.imdecode makes 8 x 16
    const TURNED_JPEG: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xe1, 0x00, 0x22, 0x45, 0x78, 0x69, 0x66, 0x00, 0x00, 0x4d, 0x4d, 0x00, 0x2a, 0x00, 0x00, 0x00, 0x08, 0x00, 0x01, 0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x03, 0x02, 0x02, 0x03, 0x02, 0x02, 0x03, 0x03, 0x03, 0x03, 0x04, 0x03, 0x03, 0x04, 0x05, 0x08, 0x05, 0x05, 0x04, 0x04, 0x05, 0x0a, 0x07, 0x07, 0x06, 0x08, 0x0c, 0x0a, 0x0c, 0x0c, 0x0b, 0x0a, 0x0b, 0x0b, 0x0d, 0x0e, 0x12, 0x10, 0x0d, 0x0e, 0x11, 0x0e, 0x0b, 0x0b, 0x10, 0x16, 0x10, 0x11, 0x13, 0x14, 0x15, 0x15, 0x15, 0x0c, 0x0f, 0x17, 0x18, 0x16, 0x14, 0x18, 0x12, 0x14, 0x15, 0x14, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x03, 0x04, 0x04, 0x05, 0x04, 0x05, 0x09, 0x05, 0x05, 0x09, 0x14, 0x0d, 0x0b, 0x0d, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0x14, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x08, 0x00, 0x10, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xc4, 0x00, 0x1f, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7d, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xc4, 0x00, 0x1f, 0x01, 0x00, 0x03, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0xff, 0xc4, 0x00, 0xb5, 0x11, 0x00, 0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0xf1, 0x4a, 0x28, 0xa2, 0xbf, 0x37, 0x3f, 0xb5, 0x4f, 0xff, 0xd9];

    #[test]
    fn a_picture_turns_by_its_exif_orientation_as_opencv_does() {
        for (o, file, w, h, want) in ORIENTED {
            let f = decode_picture(file).unwrap();
            assert_eq!((exif_orientation(file), f.width, f.height), (*o, *w, *h), "orientation {o}");
            assert_eq!(&f.data[..], *want, "orientation {o}");
        }
    }

    #[test]
    fn a_turned_jpeg_comes_back_on_its_side() {
        let f = decode_picture(TURNED_JPEG).unwrap();
        assert_eq!((f.width, f.height), (8, 16));
    }

    #[test]
    fn a_picture_with_no_exif_is_left_as_it_is() {
        assert_eq!(exif_orientation(&bmp()), 1);
        assert_eq!(exif_orientation(&[0xff, 0xd8, 0xff, 0xda, 0, 2]), 1);
    }

    /// A w x 3 BMP of one colour.
    fn wide_bmp(w: usize, bgr: [u8; 3]) -> Vec<u8> {
        let row = (w * 3).next_multiple_of(4);
        let mut b = b"BM".to_vec();
        b.extend_from_slice(&((54 + row * 3) as u32).to_le_bytes());
        b.extend_from_slice(&[0; 4]);
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&(w as i32).to_le_bytes());
        b.extend_from_slice(&3i32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0; 24]);
        for _ in 0..3 {
            let mut line: Vec<u8> = bgr.iter().copied().cycle().take(w * 3).collect();
            line.resize(row, 0);
            b.extend_from_slice(&line);
        }
        b
    }

    #[test]
    fn a_wide_picture_reads_without_writing_past_its_buffer() {
        for w in [637usize, 638, 641] {
            let f = decode_picture(&wide_bmp(w, [10, 20, 30])).unwrap();
            assert_eq!((f.width as usize, f.height), (w, 3));
            assert!(f.data.as_chunks::<4>().0.iter().all(|p| *p == [30, 20, 10, 255]));
            let size = f.data.len();
            drop(f);
            assert!(!crate::guard_alloc::overran(size), "{w}: swscale wrote past the end of the RGBA buffer");
        }
    }

    #[test]
    fn a_422_jpeg_converts_without_writing_past_its_buffer() {
        for w in [637usize, 638, 641] {
            let mut codec = Codec::mjpeg().unwrap();
            let mut out = None;
            codec.decode(&crate::testenc::jpeg_422(100, w as u32, 3), |f| out = Some(f)).unwrap();
            let f = out.unwrap();
            assert_eq!((f.width as usize, f.height), (w, 3));
            let size = w * 3 + 2 * w.div_ceil(2) * 2;
            assert_eq!(f.data.len(), size);
            drop(f);
            assert!(!crate::guard_alloc::overran(size), "{w}: swscale wrote past the end of the I420 buffer");
        }
    }

    /// The picture is read by the plain copy; a failing copy is followed by a map, which is then kept to, and only both failing gives up.
    #[test]
    fn a_failed_copy_is_followed_by_a_map_that_is_then_kept_to() {
        let mut mapping = false;
        let tried = std::cell::RefCell::new(Vec::new());
        let card = |map: bool| {
            tried.borrow_mut().push(map);
            if map { 0 } else { -5 }
        };
        assert!(read_off_the_card(&mut mapping, card) >= 0);
        assert!(mapping, "the map worked, so it is remembered");
        assert_eq!(*tried.borrow(), [false, true]);
        tried.borrow_mut().clear();
        assert!(read_off_the_card(&mut mapping, card) >= 0);
        assert_eq!(*tried.borrow(), [true], "the failing copy isn't tried again");
    }

    #[test]
    fn a_working_copy_never_tries_the_map() {
        let mut mapping = false;
        let mut tried = Vec::new();
        for _ in 0..3 {
            assert_eq!(read_off_the_card(&mut mapping, |map| { tried.push(map); 0 }), 0);
        }
        assert!(!mapping);
        assert_eq!(tried, [false; 3]);
    }

    #[test]
    fn both_failing_gives_the_copys_error_and_remembers_nothing() {
        let mut mapping = false;
        let mut tried = Vec::new();
        let r = read_off_the_card(&mut mapping, |map| { tried.push(map); if map { -38 } else { -5 } });
        assert_eq!(r, -5);
        assert!(!mapping);
        assert_eq!(tried, [false, true]);
    }

    #[test]
    fn a_map_that_stops_working_goes_back_to_the_copy() {
        let mut mapping = true;
        let r = read_off_the_card(&mut mapping, |map| if map { -5 } else { 0 });
        assert!(r >= 0);
        assert!(!mapping);
    }

    /// An NV12 frame, all of it (the padding too) patterned when filled, zero otherwise.
    unsafe fn nv12(width: i32, height: i32, align: i32, filled: bool) -> *mut ff::AVFrame {
        let f = ff::av_frame_alloc();
        (*f).format = ff::AVPixelFormat::AV_PIX_FMT_NV12 as i32;
        ((*f).width, (*f).height) = (width, height);
        assert!(ff::av_frame_get_buffer(f, align) >= 0);
        for (i, rows) in [(0, height), (1, height / 2)] {
            for at in 0..((*f).linesize[i] * rows) as usize {
                *(*f).data[i].add(at) = if filled { (at * 31 + (at >> 9) + i) as u8 | 1 } else { 0 };
            }
        }
        f
    }

    /// The copy from uncached memory gives av_frame_copy's bytes at the usual widths; the filled padding shows that the block reads ran.
    #[test]
    fn a_mapped_picture_is_read_in_blocks_and_matches_the_plain_copy() {
        for (w, h) in [(1080, 1920), (1920, 1080), (1440, 1920), (1280, 720), (720, 1280), (640, 480), (854, 480)] {
            // SAFETY: the frames are made, used and freed here
            unsafe {
                let mut from = nv12(w, h, 256, true);
                let (mut plain, mut blocks) = (nv12(w, h, 64, false), nv12(w, h, 64, false));
                assert!(ff::av_frame_copy(plain, from) >= 0 && copy_uncached(blocks, from) >= 0);
                for (i, rows) in [(0, h), (1, h / 2)] {
                    for y in 0..rows {
                        let row = |f: *const ff::AVFrame| std::slice::from_raw_parts((*f).data[i].offset((y * (*f).linesize[i]) as isize), w as usize);
                        assert!(row(plain) == row(blocks), "{w}x{h} plane {i} row {y}");
                    }
                }
                #[cfg(target_arch = "x86_64")]
                if w % 64 != 0 && std::arch::is_x86_feature_detected!("sse4.1") {
                    let past = w as usize;
                    assert_eq!(*(*blocks).data[0].add(past), *(*from).data[0].add(past), "{w}x{h} took the plain copy");
                }
                ff::av_frame_free(&mut from);
                ff::av_frame_free(&mut plain);
                ff::av_frame_free(&mut blocks);
            }
        }
    }

    #[test]
    fn rows_that_dont_fit_whole_blocks_take_the_plain_copy() {
        for (width, stride) in [(1080, 1088), (1080, 1280), (1920, 1920), (1440, 1472), (1440, 1536), (1280, 1280)] {
            assert!(reads_in_blocks(width, &[(4096, stride)]), "{width} in {stride}");
        }
        assert!(!reads_in_blocks(1440, &[(4096, 1440)]), "no room for the last block");
        assert!(!reads_in_blocks(1080, &[(4096, 1100)]), "the second row starts off a block");
        assert!(!reads_in_blocks(1080, &[(4096, 1280), (4104, 1280)]), "one plane starts off a block");
        assert!(!reads_in_blocks(1080, &[(4096, -1280)]), "rows going up");
    }

    /// Decodes a generated clip on a real VA-API card with mapping on from the start and checks the pictures match the plain copy's.
    /// cargo test -p telescope-media --lib -- --ignored --nocapture mapped_pictures_match_the_copy
    #[test]
    #[ignore = "needs a VA-API card and ffmpeg"]
    fn mapped_pictures_match_the_copy() {
        let Some(packets) = crate::testenc::h264_yuv(90, 120, 200, 1920, 1080, "bt709", "tv") else { return };
        let mut got = Vec::new();
        for map in [false, true] {
            let mut codec = Codec::h264(Some(Hw::Vaapi)).expect("VA-API");
            codec.mapping = map;
            let mut out = Vec::new();
            for p in &packets {
                codec.parse(p, |c, unit| {
                    c.decode(unit, |f| out.push(f)).unwrap();
                });
            }
            assert!(!out.is_empty());
            assert_eq!(codec.mapping, map);
            got.push(out);
        }
        assert_eq!(got[0].len(), got[1].len());
        for (a, b) in got[0].iter().zip(&got[1]) {
            assert_eq!((a.width, a.height), (b.width, b.height));
            assert_eq!(a.data, b.data);
        }
        println!("{} pictures identical by copy and by map", got[0].len());
    }

    #[test]
    fn a_codec_without_a_parser_takes_no_stream_bytes() {
        let mut codec = Codec::mjpeg().unwrap();
        codec.parse(b"\x00\x00\x00\x01abc", |_, _| panic!("no parser, no units"));
    }

    #[test]
    fn something_else_is_refused() {
        assert!(decode_picture(b"hello there, not a picture").is_err());
        assert!(decode_picture(&bmp()[..30]).is_err());
    }
}

/// Timed runs on recorded-phone-like clips. TELESCOPE_BENCH_CLIPS is a folder of Annex-B .h264 files with an access unit
/// delimiter in front of each picture (made with ffmpeg, libx264 high profile, no B-frames, a keyframe a second).
#[cfg(test)]
pub(crate) mod decode_bench {
    use super::*;
    use std::hash::{Hash, Hasher};
    use std::time::Instant;

    pub(crate) fn clip_dir() -> std::path::PathBuf {
        std::env::var_os("TELESCOPE_BENCH_CLIPS").map(Into::into)
            .unwrap_or_else(|| std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache/telescope-scratch/decode-clips"))
    }

    /// The file cut into access units at each delimiter (NAL type 9).
    pub(crate) fn packets(name: &str) -> Option<Vec<Vec<u8>>> {
        let data = std::fs::read(clip_dir().join(name)).ok()?;
        let mut starts = Vec::new();
        for i in 0..data.len().saturating_sub(5) {
            if data[i..i + 3] == [0, 0, 1] && data[i + 3] & 0x1f == 9 {
                starts.push(if i > 0 && data[i - 1] == 0 { i - 1 } else { i });
            }
        }
        starts.push(data.len());
        Some(starts.windows(2).map(|w| data[w[0]..w[1]].to_vec()).collect())
    }

    pub(crate) fn digest(frames: &[Frame]) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for f in frames {
            (f.width, f.height).hash(&mut h);
            f.data.hash(&mut h);
        }
        h.finish()
    }

    pub(crate) struct Run {
        pub per_packet_ms: Vec<f64>,
        pub frames: Vec<Frame>,
        pub lag: Vec<usize>,
    }

    pub(crate) fn run(codec: &mut Codec, packets: &[Vec<u8>]) -> Run {
        let mut out = Run { per_packet_ms: Vec::new(), frames: Vec::new(), lag: Vec::new() };
        for (i, p) in packets.iter().enumerate() {
            let began = Instant::now();
            codec.parse(p, |c, unit| {
                c.decode(unit, |f| {
                    out.lag.push(i.saturating_sub(out.frames.len()));
                    out.frames.push(f);
                }).unwrap();
            });
            out.per_packet_ms.push(began.elapsed().as_secs_f64() * 1000.0);
        }
        out
    }

    pub(crate) fn pct(v: &[f64], p: f64) -> f64 {
        let mut s = v.to_vec();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        s[((s.len() - 1) as f64 * p) as usize]
    }

    /// TELESCOPE_BENCH_CLIPS=<folder> cargo test --release -p telescope-media decode_lift_land_per_frame -- --ignored --nocapture --test-threads=1
    /// BENCH_CLIP (p1080 or p4k), BENCH_READER (ram or preview) and BENCH_MODE (transfer or import) each pick one case.
    #[test]
    #[ignore = "a measurement, needs recorded H.264 clips and a graphics card"]
    fn decode_lift_land_per_frame() {
        use crate::pipeline::{tests::NoContext, Pipeline};
        use crate::transfers::measurement::{measure, Costs};
        use std::sync::Arc;
        use telescope_core::balance::{Balance, Place};
        use telescope_core::frame::{FrameStage, FrameStep, ShaderStep};
        use telescope_core::media::{FramePipeline, StagedStep};

        if crate::gpu::Gpu::shared().is_none() {
            return eprintln!("no graphics card for the frame step; skipped");
        }
        let run = |codec: &mut Codec, packets: &[Vec<u8>], preview_only: bool, import: bool| -> Result<Vec<Costs>, Fault> {
            #[cfg(surfaces)]
            {
                codec.surfaces(import);
            }
            let _ = import;
            let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Card)));
            pipeline.set_steps(vec![StagedStep {
                owner: "decode measurement".into(), stage: FrameStage::Effects,
                step: FrameStep::Shader(ShaderStep {
                    wgsl: "fn effect(uv: vec2<f32>) -> vec4<f32> { let c = sample(uv); return vec4<f32>(1.0 - c.rgb, 1.0); }".into(),
                    uniforms: serde_json::json!({}), textures: Vec::new(), keeps_geometry: true,
                }),
            }]);
            let mut preview = crate::gpu::CardPreview::new(crate::gpu::Gpu::shared().unwrap(), 256);
            let mut rows = Vec::new();
            for packet in packets {
                codec.decode_newest(packet)?;
                let (result, costs) = measure(|| -> Result<bool, Fault> {
                    let Some(frame) = codec.take_newest()? else { return Ok(false) };
                    let out = pipeline.process_picture(frame, &NoContext);
                    if preview_only {
                        assert!(preview.paint_picture(&out, 640, 360, None).is_some());
                    } else {
                        let out = out.land();
                        assert_eq!(out.data.len(), out.format.size(out.width, out.height));
                        std::hint::black_box(&out.data);
                    }
                    Ok(true)
                });
                if result? {
                    assert_eq!((costs.up, costs.down), (1, u32::from(!preview_only)), "the picture lands only for the RAM reader");
                    rows.push(costs);
                }
            }
            Ok(rows)
        };
        let wanted = |var: &str, value: &str| std::env::var(var).map_or(true, |v| v == value);
        for name in ["p1080.h264", "p4k.h264"] {
            if !wanted("BENCH_CLIP", name.trim_end_matches(".h264")) {
                continue;
            }
            let Some(packets) = packets(name).filter(|p| !p.is_empty()) else {
                eprintln!("no access units in {name}; skipped");
                continue;
            };
            for (preview_only, import) in [(false, false), (true, false), (false, true), (true, true)] {
                let reader = if preview_only { "preview" } else { "ram" };
                let mode = if import { "import" } else { "transfer" };
                if !wanted("BENCH_READER", reader) || !wanted("BENCH_MODE", mode) {
                    continue;
                }
                let mut measured = None;
                for hw in [Hw::Vaapi, Hw::D3d11va, Hw::Cuda] {
                    let Ok(mut codec) = Codec::h264(Some(hw)) else { continue };
                    // A picture that went into Vulkan has no decode download; one that fell back has it inside the lift
                    match run(&mut codec, &packets, preview_only, import) {
                        Ok(rows) if !rows.is_empty() && (import || rows.iter().all(|r| r.decoded_down == 1)) => {
                            let imported = rows.iter().filter(|r| r.decoded_down == 0).count();
                            eprintln!("{name} {reader} {mode} on {}: {imported} of {} pictures needed no decode download", hw.name(), rows.len());
                            measured = Some((hw.name(), rows));
                            break;
                        }
                        _ => eprintln!("{} could not decode {name}; trying the next decoder", hw.name()),
                    }
                }
                let (decoder, rows) = measured.unwrap_or_else(|| {
                    eprintln!("no hardware decoder for {name}; hardware measurement skipped, using software decode");
                    let mut codec = Codec::h264(None).expect("software H.264 decoder");
                    ("software", run(&mut codec, &packets, preview_only, false).expect("software decode"))
                });
                assert!(!rows.is_empty(), "{name} produced no frames");
                println!("clip,reader,mode,decoder,frame,decode_transfer_ms,lift_ms,land_ms,decode_down,up,land_down,total_down");
                for (i, r) in rows.iter().enumerate() {
                    println!("{name},{reader},{mode},{decoder},{i},{:.4},{:.4},{:.4},{},{},{},{}", r.transfer_ns as f64 / 1e6,
                        r.lift_ns as f64 / 1e6, r.land_ns as f64 / 1e6, r.decoded_down, r.up, r.down, r.decoded_down + r.down);
                }
            }
        }
    }

    /// Pictures of the real clips through the import and through the transfer, landed and compared.
    /// TELESCOPE_BENCH_CLIPS=<folder> cargo test --release -p telescope-media --lib -- --ignored --nocapture imported_pictures_match_the_transfer_on_real_clips
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "a measurement, needs recorded H.264 clips, a VA-API card and Vulkan"]
    fn imported_pictures_match_the_transfer_on_real_clips() {
        let gpu = crate::gpu::Gpu::shared().expect("a graphics card");
        for name in ["p1080.h264", "p4k.h264"] {
            let Some(packets) = packets(name) else { continue };
            let mut codec = Codec::h264(Some(Hw::Vaapi)).expect("VA-API");
            codec.surfaces(true);
            let (mut compared, mut worst, mut total, mut bytes) = (0, 0u8, 0u64, 0u64);
            for packet in packets.iter().take(60) {
                codec.decode_newest(packet).unwrap();
                let Some(frame) = codec.take_newest().unwrap() else { continue };
                let mut imported = gpu.lift_with(&frame, true).unwrap();
                assert!(imported.was_imported(), "{name}: the picture was not imported");
                let imported_pixels = gpu.land(&mut imported).unwrap();
                gpu.put_down(imported);
                let mut uploaded = gpu.lift_with(&frame.materialise(), true).unwrap();
                let transferred = gpu.land(&mut uploaded).unwrap();
                gpu.put_down(uploaded);
                assert_eq!(imported_pixels.data.len(), transferred.data.len());
                for (a, b) in imported_pixels.data.iter().zip(transferred.data.iter()) {
                    let d = a.abs_diff(*b);
                    worst = worst.max(d);
                    total += d as u64;
                }
                bytes += transferred.data.len() as u64;
                compared += 1;
            }
            println!("{name}: {compared} pictures, worst level difference {worst}, mean {:.4}", total as f64 / bytes.max(1) as f64);
            assert!(compared > 0 && worst <= 8, "{name}: imported pictures differ from the transfer by {worst} levels");
        }
    }

    /// What each picture's copy off a VA-API card takes, asking for I420 and for the card's own NV12.
    /// cargo test --release -p telescope-media --lib -- --ignored --nocapture what_the_copy_off_the_card_costs
    #[test]
    #[ignore = "a measurement, needs the clips and a VA-API card"]
    fn what_the_copy_off_the_card_costs() {
        for name in ["p1080.h264", "p4k.h264"] {
            let Some(packets) = packets(name) else { continue };
            for i420 in [true, false] {
                let mut codec = Codec::h264(Some(Hw::Vaapi)).expect("VA-API");
                codec.card_gives_i420 = i420;
                codec.copy_ns = Some(Vec::new());
                let r = run(&mut codec, &packets);
                let times = codec.copy_ns.take().unwrap();
                let times = &times[30..];
                let ms = |mut v: Vec<u64>| {
                    v.sort();
                    v[v.len() / 2] as f64 / 1e6
                };
                println!("{name:11} as {}: copy {:.2} ms waiting on the decoder, {:.2} ms with it done; {} pictures", if i420 { "I420" } else { "NV12" },
                         ms(times.iter().map(|t| t.0).collect()), ms(times.iter().map(|t| t.1).collect()), r.frames.len());
            }
        }
    }

    /// Where a VA-API card's decoding time shows up: in the decode call, or in the copy that waits for the picture (the second copy has nothing to wait for).
    /// cargo test --release -p telescope-media --lib -- --ignored --nocapture where_a_cards_decoding_time_shows_up
    #[test]
    #[ignore = "a measurement, needs the clips and a VA-API card"]
    fn where_a_cards_decoding_time_shows_up() {
        for name in ["p1080.h264", "p4k.h264"] {
            let Some(packets) = packets(name) else { continue };
            let mut codec = Codec::h264(Some(Hw::Vaapi)).expect("VA-API");
            codec.copy_ns = Some(Vec::new());
            let mut decode_ms = Vec::new();
            for p in &packets {
                let began = Instant::now();
                let mut count = 0;
                codec.parse(p, |c, unit| count += c.decode_newest(unit).unwrap());
                if count > 0 {
                    decode_ms.push(began.elapsed().as_secs_f64() * 1000.0);
                    codec.take_newest().unwrap();
                }
            }
            let copies = codec.copy_ns.take().unwrap();
            let first: Vec<f64> = copies[30..].iter().map(|t| t.0 as f64 / 1e6).collect();
            let again: Vec<f64> = copies[30..].iter().map(|t| t.1 as f64 / 1e6).collect();
            println!("{name:11}: decode call {:.2} ms, first copy {:.2} ms, same copy again {:.2} ms (medians over {} pictures)",
                     pct(&decode_ms[30..], 0.5), pct(&first, 0.5), pct(&again, 0.5), first.len());
        }
    }

    /// cargo test --release -p telescope-media --lib -- --ignored --nocapture software_thread_counts
    #[test]
    #[ignore = "a measurement, needs the clips"]
    fn software_thread_counts() {
        for name in ["p1080.h264", "p1080s4.h264", "p4k.h264", "p4ks4.h264"] {
            let Some(packets) = packets(name) else {
                eprintln!("no clip {name}");
                continue;
            };
            let mut reference = None;
            for (count, whole_frames) in [(1, false), (2, false), (4, false), (8, false), (0, false), (2, true), (4, true), (8, true), (0, true)] {
                let mut best: Option<(f64, f64, f64, usize, usize, u64, i32)> = None;
                for _ in 0..3 {
                    let mut codec = Codec::h264_threaded(Threads { count, whole_frames }).unwrap();
                    // SAFETY: the context is open and owned by codec
                    let active = unsafe { ((*codec.ctx).active_thread_type, (*codec.ctx).thread_count) };
                    let began = Instant::now();
                    let r = run(&mut codec, &packets);
                    let total = began.elapsed().as_secs_f64() * 1000.0;
                    let per = total / r.frames.len().max(1) as f64;
                    let maxlag = r.lag.iter().copied().max().unwrap_or(0);
                    let row = (per, pct(&r.per_packet_ms, 0.5), pct(&r.per_packet_ms, 0.99), maxlag, r.frames.len(), digest(&r.frames), active.0);
                    let _ = active.1;
                    if best.is_none_or(|b| row.0 < b.0) {
                        best = Some(row);
                    }
                }
                let b = best.unwrap();
                let same = *reference.get_or_insert(b.5) == b.5;
                println!("{name:13} threads {count} {:6} active type {} | {:5.2} ms/frame, packet p50 {:5.2} p99 {:5.2}, max frame lag {} packets, {} frames, same pixels as 1 thread: {same}",
                         if whole_frames { "frames" } else { "slices" }, b.6, b.0, b.1, b.2, b.3, b.4);
            }
        }
    }
}

/// take_frame on synthetic pictures: a reference built from the plain planes, and timings by source format and range.
#[cfg(test)]
mod extract_tests {
    use super::*;
    use std::time::Instant;

    /// Gives the codec a decoded picture of this format, full of a pattern that differs per plane, padding included.
    unsafe fn load(codec: &mut Codec, fmt: ff::AVPixelFormat, w: usize, h: usize, matrix: i32, full: bool, seed: u32) {
        let f = codec.frame;
        ff::av_frame_unref(f);
        (*f).format = fmt as i32;
        (*f).width = w as i32;
        (*f).height = h as i32;
        assert!(ff::av_frame_get_buffer(f, 0) >= 0);
        let mut x = seed.wrapping_mul(2_654_435_761) | 1;
        let (ch, nv12) = (h.div_ceil(2), fmt == ff::AVPixelFormat::AV_PIX_FMT_NV12);
        for (plane, rows) in [(0, h), (1, ch), (2, ch)] {
            if plane == 2 && nv12 || (*f).data[plane].is_null() {
                continue;
            }
            let bytes = std::slice::from_raw_parts_mut((*f).data[plane], (*f).linesize[plane] as usize * rows);
            for b in bytes {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                *b = (x >> 11) as u8;
            }
        }
        ptr::addr_of_mut!((*f).colorspace).cast::<i32>().write(matrix);
        let range = if full { ff::AVColorRange::AVCOL_RANGE_JPEG } else { ff::AVColorRange::AVCOL_RANGE_MPEG };
        ptr::addr_of_mut!((*f).color_range).cast::<i32>().write(range as i32);
    }

    /// The picture's planes as packed I420 straight from the definition: rows without padding, NV12 chroma split in two.
    unsafe fn expected(codec: &Codec, w: usize, h: usize) -> Vec<u8> {
        let f = codec.frame;
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let row = |plane: usize, y: usize, n: usize| std::slice::from_raw_parts((*f).data[plane].add(y * (*f).linesize[plane] as usize), n);
        let mut out: Vec<u8> = (0..h).flat_map(|y| row(0, y, w).to_vec()).collect();
        if (*f).format == ff::AVPixelFormat::AV_PIX_FMT_NV12 as i32 {
            out.extend((0..ch).flat_map(|y| row(1, y, cw * 2).iter().step_by(2).copied().collect::<Vec<_>>()));
            out.extend((0..ch).flat_map(|y| row(1, y, cw * 2).iter().skip(1).step_by(2).copied().collect::<Vec<_>>()));
        } else {
            out.extend((0..ch).flat_map(|y| row(1, y, cw).to_vec()));
            out.extend((0..ch).flat_map(|y| row(2, y, cw).to_vec()));
        }
        out
    }

    const CASES: [(ff::AVPixelFormat, i32, bool, &str); 7] = [
        (ff::AVPixelFormat::AV_PIX_FMT_YUV420P, 5, false, "I420 limited"),
        (ff::AVPixelFormat::AV_PIX_FMT_YUV420P, 5, true, "I420 full"),
        (ff::AVPixelFormat::AV_PIX_FMT_NV12, 5, false, "NV12 limited"),
        (ff::AVPixelFormat::AV_PIX_FMT_NV12, 5, true, "NV12 full"),
        (ff::AVPixelFormat::AV_PIX_FMT_YUV420P, 1, false, "I420 BT.709"),
        (ff::AVPixelFormat::AV_PIX_FMT_NV12, 1, true, "NV12 BT.709 full"),
        (ff::AVPixelFormat::AV_PIX_FMT_NV12, 1, false, "NV12 BT.709"),
    ];

    /// What the old take_frame gave: the planes, then the range squeeze or the BGR round trip, and the BGR the effects read.
    fn reference(planes: Vec<u8>, w: usize, h: usize, matrix: i32, full: bool) -> (Vec<u8>, Option<Vec<u8>>) {
        let (out, bgr) = yuv::Converter::default().standard(planes, w, h, yuv::Encoding { matrix, full_range: full });
        (out, bgr.map(|b| (0..h).flat_map(|y| b.get().row(y, w).to_vec()).collect()))
    }

    #[test]
    fn every_source_gives_the_same_bytes_as_its_definition() {
        let mut codec = Codec::h264(None).unwrap();
        // Odd sizes, and widths with padding on the end of each row
        for (w, h) in [(64, 48), (37, 21), (37, 22), (2, 2), (1, 1), (130, 7), (130, 8)] {
            for (n, (fmt, matrix, full, name)) in CASES.into_iter().enumerate() {
                // SAFETY: codec is open, and load leaves it a picture of its own of the given size
                unsafe {
                    load(&mut codec, fmt, w, h, matrix, full, n as u32 + 1);
                    let (want, want_bgr) = reference(expected(&codec, w, h), w, h, matrix, full);
                    let got = codec.take_frame().unwrap().0;
                    assert_eq!((got.width as usize, got.height as usize), (w, h), "{name} {w}x{h}");
                    assert!(*got.data == want, "{name} {w}x{h} differs from its definition");
                    // The decoded picture the BGR is made from outlives the decoder's next one
                    load(&mut codec, fmt, w, h, matrix, full, n as u32 + 99);
                    let bgr = got.bgr().map(|b| (0..h).flat_map(|y| b.row(y, w).to_vec()).collect::<Vec<_>>());
                    assert!(bgr == want_bgr, "{name} {w}x{h}: its BGR differs");
                }
            }
        }
    }

    /// cargo test --release -p telescope-media --lib -- --ignored --nocapture what_extracting_costs
    #[test]
    #[ignore = "a measurement"]
    fn what_extracting_costs() {
        let mut codec = Codec::h264(None).unwrap();
        for (w, h) in [(1920, 1080), (3840, 2160)] {
            println!("{w}x{h}");
            for (n, (fmt, matrix, full, name)) in CASES.into_iter().enumerate() {
                let mut times = Vec::new();
                let mut hash = 0u64;
                for round in 0..25 {
                    // SAFETY: codec is open, and load leaves it a picture of its own of the given size
                    unsafe {
                        load(&mut codec, fmt, w, h, matrix, full, n as u32 + 1);
                        let began = Instant::now();
                        let frame = codec.take_frame().unwrap().0;
                        times.push(began.elapsed().as_nanos() as u64);
                        if round == 0 {
                            hash = frame.data.iter().fold(1469598103934665603u64, |a, &b| (a ^ b as u64).wrapping_mul(1099511628211));
                        }
                    }
                }
                times.sort();
                println!("  {name:<18} median {:6.2} ms, best {:6.2} ms, hash {hash:016x}", times[12] as f64 / 1e6, times[0] as f64 / 1e6);
            }
        }
    }
}
