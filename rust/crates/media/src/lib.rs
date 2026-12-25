//! Decoding the phone's video and running each stream's frame steps, behind core's Media trait. FFmpeg's libavcodec
//! decodes (VA-API on Linux, D3D11VA on Windows); wgpu runs shader steps and draws the preview on the graphics card.

#[cfg(ffmpeg)]
pub mod ffmpeg;
#[cfg(ffmpeg)]
mod netfeed;
#[cfg(ffmpeg)]
mod rtmp;
mod decode_card;
#[cfg(ffmpeg)]
mod card_wait;
mod cut;
pub mod frames;
pub mod gpu;
#[cfg(ffmpeg)]
pub mod h264;
pub mod jpeg_guard;
#[cfg(ffmpeg)]
pub mod mjpeg;
#[cfg(ffmpeg)]
pub mod sound;
#[cfg(ffmpeg)]
pub mod vp8;
pub mod packets;
mod phone_draw;
pub mod picture;
pub mod pipeline;
pub mod plain_jpeg;
mod plain_scale;
mod pool;
mod range;
pub mod reader;
#[cfg(ffmpeg)]
mod slow;
#[cfg(ffmpeg)]
mod stamp;
mod surface_fit;
pub mod transfers;
#[cfg(ffmpeg)]
mod yuv;
#[cfg(all(target_os = "linux", ffmpeg))]
mod vaapi_import;
#[cfg(all(windows, ffmpeg))]
mod d3d11_import;
#[cfg(all(windows, ffmpeg))]
mod d3d11_copy;
#[cfg(all(windows, ffmpeg))]
mod d3d11_fit;
#[cfg(test)]
mod guard_alloc;
#[cfg(all(test, ffmpeg, target_os = "linux"))]
mod card_bench;
#[cfg(ffmpeg)]
#[allow(dead_code)] // the tests use the rest of what it makes
mod testenc;

#[cfg(test)]
#[global_allocator]
static ALLOC: guard_alloc::Guard = guard_alloc::Guard;

use std::sync::{Arc, OnceLock};
use telescope_core::frame::Frame;
#[cfg(ffmpeg)]
use telescope_core::frame::PixelFormat;
use telescope_core::media::*;

/// Whether a graphics card's driver has a thread that is held for good, which a normal exit would wait for.
pub fn driver_stopped() -> bool {
    #[cfg(all(target_os = "linux", ffmpeg))]
    return card_wait::driver_stopped();
    #[cfg(not(all(target_os = "linux", ffmpeg)))]
    false
}

/// H.264 made with this build's encoder for tests in other crates (None where it has none): a grey square moving over a picture
/// that changes every 6 frames, as raw packets with no delimiters.
#[doc(hidden)]
pub fn test_h264_moving(count: usize, w: u32, h: u32, gop: u32, profile: &str) -> Option<Vec<Vec<u8>>> {
    #[cfg(ffmpeg)]
    return testenc::h264_moving(count, w, h, gop, profile);
    #[cfg(not(ffmpeg))]
    {
        let _ = (count, w, h, gop, profile);
        None
    }
}

/// H.264 of flat greys for tests in other crates, one packet a frame with a delimiter after each, as the phone sends them. noisy: with
/// noise on the greys, so frames span several datagrams.
#[doc(hidden)]
pub fn test_h264(values: &[u8], w: u32, h: u32, gop: u32, noisy: bool) -> Option<Vec<Vec<u8>>> {
    #[cfg(ffmpeg)]
    return if noisy { testenc::h264_noisy(values, w, h, gop) } else { testenc::h264(values, w, h, gop) };
    #[cfg(not(ffmpeg))]
    {
        let _ = (values, w, h, gop, noisy);
        None
    }
}

/// test_h264 without noise, in H.265.
#[doc(hidden)]
pub fn test_h265(values: &[u8], w: u32, h: u32, gop: u32) -> Option<Vec<Vec<u8>>> {
    #[cfg(ffmpeg)]
    return testenc::greys(telescope_core::h264::Standard::H265, values, w, h, gop);
    #[cfg(not(ffmpeg))]
    {
        let _ = (values, w, h, gop);
        None
    }
}

/// Sound at 48 kHz in stereo, for tests in other crates: `count` packets of AAC (or Opus) and the codec's own header. `sample` gives each sample from -1 to 1.
#[doc(hidden)]
pub fn test_sound(aac: bool, count: usize, sample: &dyn Fn(usize) -> f64) -> Option<(Vec<Vec<u8>>, Vec<u8>)> {
    #[cfg(ffmpeg)]
    return testenc::sound(aac, 2, count, sample);
    #[cfg(not(ffmpeg))]
    {
        let _ = (aac, count, sample);
        None
    }
}

/// Opus packets of a 20 ms mono tone, made with this build's encoder for tests in other crates (None where it has none).
#[doc(hidden)]
pub fn test_opus_tone(packets: usize, peak: f64) -> Option<Vec<Vec<u8>>> {
    #[cfg(ffmpeg)]
    return testenc::opus_tone(packets, peak);
    #[cfg(not(ffmpeg))]
    {
        let _ = (packets, peak);
        None
    }
}

/// Why FFmpeg's libraries wouldn't load, where they didn't.
static FFMPEG_WHY: OnceLock<String> = OnceLock::new();

/// What a decoder that can't be made says: not in this build, or why this copy couldn't load FFmpeg. Windows 11's Smart App Control
/// (error 4551) blocks unsigned DLLs like FFmpeg's, which looks like a missing decoder unless it is said.
fn decoder_missing(what: &str, why: Option<&str>) -> String {
    match why {
        Some(why) if why.contains("os error 4551") => {
            format!("{what} decoding needs FFmpeg, and Windows blocked its DLLs (Smart App Control or an application control policy): {why}")
        }
        Some(why) => format!("{what} decoding needs FFmpeg, which couldn't be loaded: {why}"),
        None => format!("{what} decoding isn't in this build"),
    }
}

/// Held by a test that opens network streams, so they're closed before it is over. With the libsrt of an FFmpeg other than ours (tools/build_ffmpeg.sh)
/// a Windows program that ends while it still has a stream open never does.
pub struct TestStreams;

impl Drop for TestStreams {
    fn drop(&mut self) {
        #[cfg(ffmpeg)]
        if !netfeed::wait_until_closed(std::time::Duration::from_secs(30)) {
            eprintln!("a network stream is still open");
            // The normal way out would hang there and say nothing
            #[cfg(windows)]
            std::process::abort();
        }
    }
}

/// Whether FFmpeg can be called here (h264_reader.available()). Windows loads its DLLs on first use, so a copy that lost one still
/// starts: H.264, VP8 and Opus are then missing, MJPEG goes through plain_jpeg and pictures through picture. Without this, nothing
/// may touch FFmpeg, its destructors included.
pub fn ffmpeg_available() -> bool {
    #[cfg(all(ffmpeg, windows))]
    {
        static LOADS: OnceLock<bool> = OnceLock::new();
        *LOADS.get_or_init(|| {
            use ffmpeg_sys_next as ff;
            // These pull in whatever else they need, so a missing swresample fails the avcodec line too
            let libraries = [format!("avutil-{}.dll", ff::LIBAVUTIL_VERSION_MAJOR), format!("swscale-{}.dll", ff::LIBSWSCALE_VERSION_MAJOR),
                             format!("avcodec-{}.dll", ff::LIBAVCODEC_VERSION_MAJOR), format!("avformat-{}.dll", ff::LIBAVFORMAT_VERSION_MAJOR)];
            // SAFETY: FFmpeg's libraries run no code of ours on load, and stay loaded for the calls to come
            libraries.iter().all(|name| match unsafe { libloading::Library::new(name) } {
                Ok(library) => {
                    std::mem::forget(library);
                    true
                }
                Err(why) => {
                    // The system's own words are in the error's source ("...blocked this file (os error 4551)"), not in its own text
                    let mut text = why.to_string();
                    let mut source = std::error::Error::source(&why);
                    while let Some(e) = source {
                        text = format!("{text}: {e}");
                        source = e.source();
                    }
                    log::warn!("FFmpeg isn't available, so only MJPEG can be decoded: {text}");
                    let _ = FFMPEG_WHY.set(text);
                    false
                }
            })
        })
    }
    #[cfg(all(ffmpeg, not(windows)))]
    return true;
    #[cfg(not(ffmpeg))]
    false
}

/// A decoder for codec, from FFmpeg when `ffmpeg` says it can be called.
fn make_decoder(codec: Codec, options: &DecodeOptions, tap: Arc<dyn PacketTap>, ffmpeg: bool) -> Result<Box<dyn Decoder>, String> {
    #[cfg(ffmpeg)]
    if ffmpeg {
        // Only our own taps hand out steps; someone else's PacketTap can't be fed from here
        let tap = arc_tap(&tap);
        use telescope_core::h264::Standard;
        match codec {
            Codec::H264 => return Ok(Box::new(h264::H264::new(Standard::H264, options.hardware, tap)?)),
            Codec::H265 => return Ok(Box::new(h264::H264::new(Standard::H265, options.hardware, tap)?)),
            Codec::Mjpeg => return Ok(Box::new(mjpeg::Mjpeg::new()?)),
            Codec::Vp8 => return Ok(Box::new(vp8::Vp8::new()?)),
            _ => {}
        }
    }
    if !ffmpeg && matches!(codec, Codec::Mjpeg) {
        return Ok(Box::new(plain_jpeg::PlainJpeg));
    }
    let _ = (options, tap);
    Err(decoder_missing(&format!("{codec:?}"), FFMPEG_WHY.get().map(String::as_str)))
}

/// A picture file as RGBA, through FFmpeg when `ffmpeg` says it can be called. A photo past `netfeed::MAX_ALLOC` is read without it.
fn read_picture(bytes: &[u8], ffmpeg: bool) -> Result<Frame, String> {
    if !picture::size_allowed(bytes) {
        return Err("that picture is too big".into());
    }
    #[cfg(ffmpeg)]
    if ffmpeg {
        return ffmpeg::decode_picture(bytes).or_else(|why| picture::decode(bytes).map_err(|_| why));
    }
    let _ = ffmpeg;
    picture::decode(bytes)
}

/// The decoders and frame steps this build has.
#[derive(Default)]
pub struct FfmpegMedia;

/// The preview on the graphics card, scaled and converted there; on the processor when there's no card.
struct PreviewScaler {
    // Opened on the first preview frame: a stream with no window never loads the graphics driver
    gpu: Option<Option<Arc<gpu::Gpu>>>,
    // Only made where FFmpeg can be called, since dropping one calls it
    #[cfg(ffmpeg)]
    cpu: Option<ffmpeg::CpuScaler>,
}

impl PreviewScaler {
    fn new(ffmpeg: bool) -> PreviewScaler {
        #[cfg(not(ffmpeg))]
        let _ = ffmpeg;
        PreviewScaler {
            gpu: None,
            #[cfg(ffmpeg)]
            cpu: ffmpeg.then(ffmpeg::CpuScaler::default),
        }
    }
}

impl PreviewScaler {
    /// The picture as RGBA straight off the graphics card; None when there's no card or it failed (the processor takes over).
    fn card_rgba(&mut self, frame: &Frame, width: u32, height: u32) -> Option<Vec<u8>> {
        let gpu = self.gpu.get_or_insert_with(gpu::Gpu::shared).clone()?;
        match gpu.rgba(frame, width, height) {
            Ok(rgba) => Some(rgba),
            Err(why) => {
                log::warn!("The preview can't be drawn on the graphics card ({why}); drawing it on the processor");
                self.gpu = Some(None);
                None
            }
        }
    }

    /// The picture as RGBA straight off the graphics card when it already lives there; None when not on the card or it failed.
    fn card_rgba_picture(&mut self, frame: &telescope_core::media::PipelineFrame, width: u32, height: u32) -> Option<Vec<u8>> {
        let gpu = self.gpu.get_or_insert_with(gpu::Gpu::shared).clone()?;
        match gpu.rgba_picture(frame, width, height)? {
            Ok(rgba) => Some(rgba),
            Err(why) => {
                log::warn!("The preview can't be drawn on the graphics card ({why}); drawing it on the processor");
                self.gpu = Some(None);
                None
            }
        }
    }

    /// The picture as RGB from FFmpeg's scaler, or ours without it.
    fn processor_rgb(&mut self, frame: &Frame, width: u32, height: u32) -> Vec<u8> {
        #[cfg(ffmpeg)]
        if let (Some(cpu), PixelFormat::I420) = (&mut self.cpu, frame.format) {
            return cpu.rgb(frame, width, height);
        }
        plain_scale::rgb(frame, width, height)
    }
}

impl Scaler for PreviewScaler {
    fn rgb(&mut self, frame: &Frame, width: u32, height: u32) -> Vec<u8> {
        match self.card_rgba(frame, width, height) {
            Some(rgba) if rgba.len() == width as usize * height as usize * 4 => {
                let mut rgb = vec![0; rgba.len() / 4 * 3];
                telescope_core::image::drop_alpha(&rgba, width as usize, &mut rgb);
                rgb
            }
            Some(rgba) => rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect(),
            None => self.processor_rgb(frame, width, height),
        }
    }

    fn rgba(&mut self, frame: &Frame, width: u32, height: u32) -> Vec<u8> {
        if let Some(rgba) = self.card_rgba(frame, width, height) {
            return rgba;
        }
        #[cfg(ffmpeg)]
        if let (Some(cpu), PixelFormat::I420) = (&mut self.cpu, frame.format) {
            let mut rgba = vec![0; width as usize * height as usize * 4];
            if cpu.rgba_into(frame, width, height, &mut rgba) {
                return rgba;
            }
            return Vec::new();
        }
        let rgb = self.processor_rgb(frame, width, height);
        if rgb.len() != width as usize * height as usize * 3 {
            return Vec::new();
        }
        let mut rgba = vec![0; rgb.len() / 3 * 4];
        telescope_core::image::add_alpha(&rgb, width as usize, &mut rgba);
        rgba
    }

    fn rgb_into(&mut self, frame: &Frame, width: u32, height: u32, out: &mut [u8]) -> bool {
        if let Some(rgba) = self.card_rgba(frame, width, height) {
            if out.len() == width as usize * height as usize * 3 && rgba.len() == out.len() / 3 * 4 {
                telescope_core::image::drop_alpha(&rgba, width as usize, out);
                return true;
            }
            let rgb: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
            let fits = rgb.len() == out.len();
            if fits {
                out.copy_from_slice(&rgb);
            }
            return fits;
        }
        #[cfg(ffmpeg)]
        if let (Some(cpu), PixelFormat::I420) = (&mut self.cpu, frame.format) {
            return cpu.rgb_into(frame, width, height, out);
        }
        let rgb = plain_scale::rgb(frame, width, height);
        let fits = rgb.len() == out.len();
        if fits {
            out.copy_from_slice(&rgb);
        }
        fits
    }

    fn rgb_picture_into(&mut self, frame: &telescope_core::media::PipelineFrame, width: u32, height: u32, out: &mut [u8]) -> bool {
        if let Some(rgba) = self.card_rgba_picture(frame, width, height) {
            if out.len() == width as usize * height as usize * 3 && rgba.len() == out.len() / 3 * 4 {
                telescope_core::image::drop_alpha(&rgba, width as usize, out);
                return true;
            }
            let rgb: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
            let fits = rgb.len() == out.len();
            if fits {
                out.copy_from_slice(&rgb);
            }
            return fits;
        }
        self.rgb_into(&frame.land(), width, height, out)
    }

    fn rgba_into(&mut self, frame: &Frame, width: u32, height: u32, out: &mut [u8]) -> bool {
        let need = width as usize * height as usize * 4;
        if out.len() != need || need == 0 {
            return false;
        }
        if let Some(rgba) = self.card_rgba(frame, width, height) {
            if rgba.len() == need {
                out.copy_from_slice(&rgba);
                return true;
            }
            return false;
        }
        #[cfg(ffmpeg)]
        if let (Some(cpu), PixelFormat::I420) = (&mut self.cpu, frame.format) {
            return cpu.rgba_into(frame, width, height, out);
        }
        let rgb = plain_scale::rgb(frame, width, height);
        if rgb.len() != width as usize * height as usize * 3 {
            return false;
        }
        telescope_core::image::add_alpha(&rgb, width as usize, out);
        true
    }

    fn rgba_picture_into(&mut self, frame: &telescope_core::media::PipelineFrame, width: u32, height: u32, out: &mut [u8]) -> bool {
        let need = width as usize * height as usize * 4;
        if out.len() != need || need == 0 {
            return false;
        }
        if let Some(rgba) = self.card_rgba_picture(frame, width, height) {
            if rgba.len() == need {
                out.copy_from_slice(&rgba);
                return true;
            }
            return false;
        }
        self.rgba_into(&frame.land(), width, height, out)
    }
}

/// The one frame store for every stream.
fn frames() -> Arc<frames::Frames> {
    static FRAMES: OnceLock<Arc<frames::Frames>> = OnceLock::new();
    FRAMES.get_or_init(frames::Frames::new).clone()
}

impl Media for FfmpegMedia {
    fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
        self.decoder_with_tap(codec, options, new_tap())
    }

    fn decoder_with_tap(&self, codec: Codec, options: &DecodeOptions, tap: Arc<dyn PacketTap>) -> Result<Box<dyn Decoder>, String> {
        make_decoder(codec, options, tap, ffmpeg_available())
    }

    fn opus_decoder(&self) -> Result<Box<dyn AudioDecoder>, String> {
        #[cfg(ffmpeg)]
        if ffmpeg_available() {
            return Ok(Box::new(sound::Sound::opus()?));
        }
        Err(decoder_missing("Opus", FFMPEG_WHY.get().map(String::as_str)))
    }

    fn aac_decoder(&self, config: &[u8]) -> Result<Box<dyn AudioDecoder>, String> {
        #[cfg(ffmpeg)]
        if ffmpeg_available() {
            return Ok(Box::new(sound::Sound::aac(config)?));
        }
        let _ = config;
        Err(decoder_missing("AAC", FFMPEG_WHY.get().map(String::as_str)))
    }

    fn scaler(&self) -> Box<dyn Scaler> {
        Box::new(PreviewScaler::new(ffmpeg_available()))
    }

    fn frame_reader(&self, feed: Box<dyn VideoFeed>, decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
        Ok(Box::new(reader::Reader::new(feed, decoder)))
    }

    fn packet_tap(&self) -> Option<Arc<dyn PacketTap>> {
        Some(new_tap())
    }

    fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
        Ok(Box::new(pipeline::Pipeline::new()))
    }

    fn stream_frames(&self) -> Option<Arc<dyn StreamFrames>> {
        Some(frames())
    }

    fn h265_on_card(&self) -> telescope_core::media::H265Card {
        #[cfg(ffmpeg)]
        if ffmpeg_available() {
            return h264::h265_on_card();
        }
        Default::default()
    }

    fn h265_again(&self) {
        #[cfg(ffmpeg)]
        h264::h265_again();
    }

    fn decoding_status(&self) -> DecodingStatus {
        #[cfg(ffmpeg)]
        if ffmpeg_available() {
            return h264::status();
        }
        DecodingStatus::default()
    }

    fn decode_picture(&self, bytes: &[u8]) -> Result<Frame, String> {
        read_picture(bytes, ffmpeg_available())
    }

    fn open_network_stream(&self, stream: &NetworkStream, open: &OpenStop, notes: &NetworkNotes) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
        #[cfg(ffmpeg)]
        if ffmpeg_available() {
            let feed = netfeed::open(stream, open, notes)?;
            return Ok((feed.codec(), Box::new(feed)));
        }
        let _ = (stream, open, notes);
        Err(NetworkError::Failed(decoder_missing("Network stream", FFMPEG_WHY.get().map(String::as_str))))
    }

    fn open_byte_stream(&self, stream: ByteStream, open: &OpenStop, notes: &NetworkNotes) -> Result<(Codec, Box<dyn VideoFeed>), NetworkError> {
        #[cfg(ffmpeg)]
        if ffmpeg_available() {
            return netfeed::open_bytes(stream, open, notes);
        }
        let _ = (stream, open, notes);
        Err(NetworkError::Failed(decoder_missing("Network stream", FFMPEG_WHY.get().map(String::as_str))))
    }
}

/// The taps packet_tap() handed out, so a decoder can find its own type behind the trait object.
static TAPS: std::sync::Mutex<Vec<std::sync::Weak<packets::Tap>>> = std::sync::Mutex::new(Vec::new());

fn new_tap() -> Arc<packets::Tap> {
    let tap = packets::Tap::new();
    let mut taps = TAPS.lock().unwrap();
    taps.retain(|w| w.strong_count() > 0);
    taps.push(Arc::downgrade(&tap));
    tap
}

#[cfg(ffmpeg)]
fn arc_tap(tap: &Arc<dyn PacketTap>) -> Option<Arc<packets::Tap>> {
    let at = Arc::as_ptr(tap) as *const () as usize;
    TAPS.lock().unwrap().iter().filter_map(std::sync::Weak::upgrade).find(|t| Arc::as_ptr(t) as *const () as usize == at)
}

#[cfg(test)]
mod tests {
    use super::*;

    // test_without_pyav_the_reader_never_opens
    #[test]
    fn without_ffmpeg_h264_never_opens_and_mjpeg_still_does() {
        let options = DecodeOptions::default();
        assert!(make_decoder(Codec::H264, &options, new_tap(), false).is_err());
        assert!(make_decoder(Codec::Vp8, &options, new_tap(), false).is_err());
        assert!(!make_decoder(Codec::Mjpeg, &options, new_tap(), false).unwrap().hardware());
    }

    #[test]
    fn a_decoder_blocked_by_windows_says_so() {
        assert_eq!(decoder_missing("H264", None), "H264 decoding isn't in this build");
        let blocked = decoder_missing("H264", Some("LoadLibraryExW failed: An Application Control policy has blocked this file. (os error 4551)"));
        assert!(blocked.contains("Smart App Control") && blocked.contains("os error 4551"), "{blocked}");
        assert!(decoder_missing("Opus", Some("file not found (os error 126)")).contains("couldn't be loaded"));
        // The decoder that can't be made gives that reason once FFmpeg failed to load
        let _ = FFMPEG_WHY.set("LoadLibraryExW failed: An Application Control policy has blocked this file. (os error 4551)".into());
        let error = make_decoder(Codec::H264, &DecodeOptions::default(), new_tap(), false).err().expect("no decoder");
        assert!(error.contains("Smart App Control"), "{error}");
    }

    /// Flat salmon pink: Y 180, U 100, V 160.
    fn pink(w: u32, h: u32) -> Frame {
        let c = (w.div_ceil(2) * h.div_ceil(2)) as usize;
        Frame::new(w, h, telescope_core::frame::PixelFormat::I420, [vec![180; (w * h) as usize], vec![100; c], vec![160; c]].concat())
    }

    fn is_pink(rgb: &[u8]) -> bool {
        rgb.as_chunks::<3>().0.iter().all(|p| p.iter().zip([242, 175, 134]).all(|(&a, b)| (a as i32 - b).abs() <= 3))
    }

    #[test]
    fn with_no_card_and_no_ffmpeg_the_preview_still_shows_the_picture() {
        let mut scaler = PreviewScaler { gpu: Some(None), ..PreviewScaler::new(false) };
        let rgb = scaler.rgb(&pink(64, 48), 32, 24);
        assert_eq!(rgb.len(), 32 * 24 * 3);
        assert!(is_pink(&rgb));
    }

    #[test]
    fn the_preview_gives_the_same_picture_as_rgb_rgba_or_into_a_buffer() {
        for ffmpeg in [false, true] {
            let mut scaler = PreviewScaler { gpu: Some(None), ..PreviewScaler::new(ffmpeg && ffmpeg_available()) };
            let frame = pink(64, 48);
            let rgb = scaler.rgb(&frame, 32, 24);
            let rgba = scaler.rgba(&frame, 32, 24);
            assert_eq!(rgba.len(), 32 * 24 * 4);
            assert!(rgba.as_chunks::<4>().0.iter().zip(rgb.as_chunks::<3>().0).all(|(a, c)| a[..3] == c[..] && a[3] == 255));
            let mut into = vec![0; 32 * 24 * 3];
            assert!(scaler.rgb_into(&frame, 32, 24, &mut into));
            assert_eq!(into, rgb);
            assert!(!scaler.rgb_into(&frame, 32, 24, &mut [0; 30]));
        }
    }

    #[test]
    fn with_no_card_a_picture_that_isnt_i420_isnt_black_either() {
        let rgba = Frame::new(4, 2, telescope_core::frame::PixelFormat::Rgba, [10, 20, 30, 255].repeat(8));
        for ffmpeg in [false, true] {
            let mut scaler = PreviewScaler { gpu: Some(None), ..PreviewScaler::new(ffmpeg && ffmpeg_available()) };
            assert_eq!(scaler.rgb(&rgba, 2, 1), [10, 20, 30].repeat(2));
        }
    }

    #[test]
    fn without_ffmpeg_a_picture_still_reads() {
        // A 1 x 1 BMP with one red pixel
        let mut bmp = b"BM".to_vec();
        bmp.extend_from_slice(&58u32.to_le_bytes());
        bmp.extend_from_slice(&[0; 4]);
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&1i32.to_le_bytes());
        bmp.extend_from_slice(&1i32.to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&[0; 24]);
        bmp.extend_from_slice(&[0, 0, 255, 0]);
        assert_eq!(&read_picture(&bmp, false).unwrap().data[..], &[255, 0, 0, 255]);
    }

    #[cfg(ffmpeg)]
    #[test]
    fn a_photo_past_ffmpegs_limit_still_reads() {
        // SAFETY: a plain setter, with what every network stream sets
        unsafe { ffmpeg_sys_next::av_max_alloc(netfeed::MAX_ALLOC) };
        let (w, h) = (4800u32, 4700u32);
        let mut bmp = [&b"BM"[..], &(54 + w * h * 3).to_le_bytes(), &[0; 4], &54u32.to_le_bytes(), &40u32.to_le_bytes(), &w.to_le_bytes(), &h.to_le_bytes(), &[1, 0, 24, 0], &[0; 24]].concat();
        bmp.resize(bmp.len() + (w * h * 3) as usize, 120);
        assert!(ffmpeg::decode_picture(&bmp).is_err(), "small enough for FFmpeg, so this shows nothing");
        let picture = read_picture(&bmp, true).unwrap();
        assert_eq!((picture.width, picture.height, &picture.data[..4]), (w, h, &[120, 120, 120, 255][..]));
    }

    #[cfg(ffmpeg)]
    #[test]
    fn a_heavy_stream_without_ffmpeg_decodes_shows_and_ends_with_nothing_of_ffmpegs_to_drop() {
        let options = DecodeOptions::default();
        let mut decoder = make_decoder(Codec::Mjpeg, &options, new_tap(), false).unwrap();
        let mut scaler = PreviewScaler { gpu: Some(None), ..PreviewScaler::new(false) };
        assert!(scaler.cpu.is_none());
        let packet = Packet { data: testenc::jpeg_yuv(180, 100, 160, 64, 48), time_ns: 1 };
        let frame = decoder.decode(&packet).newest.unwrap();
        let rgb = scaler.rgb(&frame, 32, 24);
        assert!(rgb.as_chunks::<3>().0.iter().any(|p| p != &[0, 0, 0]));
        assert!(PreviewScaler::new(true).cpu.is_some());
    }

    #[cfg(ffmpeg)]
    #[test]
    fn with_ffmpeg_every_codec_opens() {
        let options = DecodeOptions::default();
        assert!(make_decoder(Codec::H264, &options, new_tap(), true).is_ok());
        assert!(make_decoder(Codec::Mjpeg, &options, new_tap(), true).is_ok());
    }
}
