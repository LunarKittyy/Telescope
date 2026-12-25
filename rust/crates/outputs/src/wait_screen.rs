//! The wait screen (vcam.WaitScreen): what the virtual camera shows while nothing streams to it, so apps list the
//! camera and show a picture instead of the driver's own "no signal" screen, and a reader starting up can be noticed.
//!
//! Cheap on purpose: frames are prepared once, in the camera's own format, and sent once a second until someone reads
//! the camera.

use crate::convert::rgb_to_i420;
use crate::drawn::Drawn;
use crate::held::{Gate, Held, Job, Nudge, Stop};
use crate::start_show::{Show, StartOn, Waiting};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::i18n::tr;
use telescope_core::output::{Shown, VideoOutput};

/// Before any stream has said how big the camera is (most phones stream 1080p).
pub const DEFAULT_SIZE: (u32, u32) = (1920, 1080);
/// A still image while someone reads: enough to look alive, near-free to send.
pub const STILL_PERIOD: f64 = 0.2;
/// Fastest an animation plays.
pub const MIN_GIF_PERIOD: f64 = 1.0 / 15.0;
/// Bytes of prepared animation frames kept in memory.
pub const FRAME_BUDGET: usize = 64 * 1024 * 1024;

/// How often things happen; tests make them shorter.
#[derive(Clone, Copy, Debug)]
pub struct Pace {
    /// Between wait-screen frames while nobody is reading.
    pub idle: Duration,
    /// Windows: how often to look for an app's filter while nothing receives the frames.
    pub filter_poll: Duration,
    /// Before trying a camera that wouldn't open again.
    pub retry_open: Duration,
    /// At most this long between sends of a frame that stays up for longer, so the camera doesn't take Telescope for gone.
    pub refresh: Duration,
}

impl Default for Pace {
    fn default() -> Pace {
        Pace { idle: Duration::from_secs(1), filter_poll: Duration::from_millis(50), retry_open: Duration::from_secs(3), refresh: Duration::from_secs(1) }
    }
}

// The app's colours
const BG: [u8; 3] = [0x0f, 0x12, 0x16];
const SURFACE: [u8; 3] = [0x16, 0x1a, 0x20];
const SURFACE_SUNK: [u8; 3] = [0x0a, 0x0c, 0x0f];
const TEXT: [u8; 3] = [0xe7, 0xea, 0xef];
const TEXT_DIM: [u8; 3] = [0xa1, 0xab, 0xb8];
const ACCENT: [u8; 3] = [0xaa, 0x9c, 0xf5];
const ACCENT_SOFT: [u8; 3] = [0xcd, 0xc4, 0xfa];
const GLOW: [u8; 3] = [0x6a, 0x58, 0xcf];

/// An RGB picture, 3 bytes a pixel, rows packed.
#[derive(Clone, Debug, PartialEq)]
pub struct Rgb {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

// ── The default screen ──────────────────────────────────────────────────────

// The default screen in the project banner's units, which the Windows 11 camera's DLL lays out by too (wait_screen.cpp)
const SCREEN_WIDTH: f32 = 500.0;
const SCREEN_WIDTH_SHARE: f32 = 0.8;
const SCREEN_LENS: f32 = 500.0;
const SCREEN_HEIGHT_SHARE: f32 = 0.82;
const SCREEN_WITH_NAME: f32 = 654.0;
const SCREEN_CENTRE: f32 = 250.0;
const SCREEN_NAME_TOP: f32 = 290.0;
const SCREEN_NAME_PX: f32 = 56.0;
const SCREEN_NAME_MIN_PX: f32 = 14.0;

/// (scale in pixels per banner unit, the lens's centre, whether the name fits under it) for a width x height screen.
pub fn screen_layout(width: u32, height: u32) -> (f32, (f32, f32), bool) {
    let (w, h) = (width as f32, height as f32);
    let fit = |group_h: f32| (w * SCREEN_WIDTH_SHARE / SCREEN_WIDTH).min(h * SCREEN_HEIGHT_SHARE / group_h);
    let mut k = fit(SCREEN_WITH_NAME);
    let with_name = SCREEN_NAME_PX * k >= SCREEN_NAME_MIN_PX;
    if !with_name {
        k = fit(SCREEN_LENS);
    }
    let group_h = if with_name { SCREEN_WITH_NAME } else { SCREEN_LENS } * k;
    (k, (w / 2.0, (h - group_h) / 2.0 + SCREEN_CENTRE * k), with_name)
}

fn colour(rgb: [u8; 3], alpha: f32) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba8(rgb[0], rgb[1], rgb[2], (alpha * 255.0).round() as u8)
}

fn radial(centre: (f32, f32), radius: f32, stops: &[(f32, tiny_skia::Color)]) -> Option<tiny_skia::Shader<'static>> {
    let p = tiny_skia::Point::from_xy(centre.0, centre.1);
    let stops = stops.iter().map(|(at, c)| tiny_skia::GradientStop::new(*at, *c)).collect();
    tiny_skia::RadialGradient::new(p, 0.0, p, radius, stops, tiny_skia::SpreadMode::Pad, tiny_skia::Transform::identity())
}

fn circle(c: (f32, f32), r: f32) -> Option<tiny_skia::Path> {
    tiny_skia::PathBuilder::from_circle(c.0, c.1, r.max(0.01))
}

/// The lens from the project banner, with its glow over the whole width x height (vcam.paint_lens).
fn paint_lens(pm: &mut tiny_skia::Pixmap, c: (f32, f32), k: f32) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let id = tiny_skia::Transform::identity();
    let mut paint = tiny_skia::Paint { anti_alias: true, ..Default::default() };
    if let Some(shader) = radial(c, 420.0 * k, &[(0.0, colour(GLOW, 0.34)), (0.55, colour(GLOW, 0.08)), (1.0, colour(GLOW, 0.0))]) {
        paint.shader = shader;
        if let Some(rect) = tiny_skia::Rect::from_xywh(0.0, 0.0, w, h) {
            pm.fill_rect(rect, &paint, id, None);
        }
    }
    for (r, a) in [(300.0, 0.10), (372.0, 0.06), (452.0, 0.035)] {
        paint.set_color(colour(ACCENT, a));
        let stroke = tiny_skia::Stroke { width: (1.5 * k).max(1.0), ..Default::default() };
        if let Some(path) = circle(c, r * k) {
            pm.stroke_path(&path, &paint, &stroke, id, None);
        }
    }
    for i in 0..120 {
        let major = i % 10 == 0;
        let angle = (i as f32 * 3.0).to_radians();
        let (inner, outer) = (232.0 * k, if major { 250.0 } else { 241.0 } * k);
        paint.set_color(colour(ACCENT, if major { 0.55 } else { 0.22 }));
        let stroke = tiny_skia::Stroke {
            width: (if major { 2.0 } else { 1.4 } * k).max(1.0), line_cap: tiny_skia::LineCap::Round, ..Default::default()
        };
        let (dx, dy) = (angle.cos(), angle.sin());
        let mut pb = tiny_skia::PathBuilder::new();
        pb.move_to(c.0 + dx * inner, c.1 + dy * inner);
        pb.line_to(c.0 + dx * outer, c.1 + dy * outer);
        if let Some(path) = pb.finish() {
            pm.stroke_path(&path, &paint, &stroke, id, None);
        }
    }
    let fill = |pm: &mut tiny_skia::Pixmap, path: Option<tiny_skia::Path>, shader: Option<tiny_skia::Shader<'static>>, t: tiny_skia::Transform| {
        if let (Some(path), Some(shader)) = (path, shader) {
            let paint = tiny_skia::Paint { shader, anti_alias: true, ..Default::default() };
            pm.fill_path(&path, &paint, tiny_skia::FillRule::Winding, t, None);
        }
    };
    let soft = tiny_skia::Color::from_rgba8(ACCENT_SOFT[0], ACCENT_SOFT[1], ACCENT_SOFT[2], 255);
    let accent = tiny_skia::Color::from_rgba8(ACCENT[0], ACCENT[1], ACCENT[2], 255);
    fill(pm, circle(c, 190.0 * k), radial((c.0 - 60.0 * k, c.1 - 70.0 * k), 260.0 * k, &[(0.0, soft), (1.0, accent)]), id);
    let surface = tiny_skia::Color::from_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 255);
    let sunk = tiny_skia::Color::from_rgba8(SURFACE_SUNK[0], SURFACE_SUNK[1], SURFACE_SUNK[2], 255);
    fill(pm, circle(c, 86.0 * k), radial((c.0 + 18.0 * k, c.1 + 22.0 * k), 110.0 * k, &[(0.0, surface), (1.0, sunk)]), id);
    let glint = tiny_skia::Rect::from_xywh(-20.0 * k, -13.0 * k, 40.0 * k, 26.0 * k).and_then(tiny_skia::PathBuilder::from_oval);
    let t = tiny_skia::Transform::from_translate(c.0 - 28.0 * k, c.1 - 30.0 * k).pre_rotate(-35.0);
    fill(pm, glint, Some(tiny_skia::Shader::SolidColor(colour([255, 255, 255], 0.16))), t);
    fill(pm, circle((c.0 + 26.0 * k, c.1 + 30.0 * k), 5.0 * k), Some(tiny_skia::Shader::SolidColor(colour([255, 255, 255], 0.10))), id);
}

/// A font to draw the name and note with: Inter like the app, else whatever sans the system has. Loaded once, as each load keeps its bytes for good.
fn find_font(display: bool) -> Option<telescope_core::text::FontArc> {
    static NAME: OnceLock<Option<telescope_core::text::FontArc>> = OnceLock::new();
    if !display {
        return telescope_core::text::app_font(telescope_core::text::Weight::Regular);
    }
    NAME.get_or_init(|| telescope_core::text::font_named(&["InterDisplay-Bold.ttf", "Inter-Bold.ttf", "DejaVuSans-Bold.ttf", "segoeuib.ttf", "arialbd.ttf"])).clone()
}

/// text centred across the pixmap with its top at top, px high, letters spaced apart by spacing px.
fn draw_text(pm: &mut tiny_skia::Pixmap, font: &telescope_core::text::FontArc, text: &str, top: f32, px: f32, spacing: f32, rgb: [u8; 3]) {
    let face = telescope_core::text::Face::em(font.clone(), px);
    let line = face.layout(text, spacing);
    let (w, h) = (pm.width() as i32, pm.height() as i32);
    let data = pm.data_mut();
    face.draw(&line, (w as f32 - line.width) / 2.0, top + face.ascent(), |x, y, cov| {
        if x < 0 || y < 0 || x >= w || y >= h {
            return;
        }
        let i = ((y * w + x) * 4) as usize;
        for c in 0..3 {
            let under = data[i + c] as f32;
            data[i + c] = (under + (rgb[c] as f32 - under) * cov.clamp(0.0, 1.0)).round() as u8;
        }
    });
}

/// The lens from the project banner, centred (calls crop tiles to squares and circles), with the name under it.
pub fn default_screen(width: u32, height: u32) -> Rgb {
    screen_with(width, height, &tr("Waiting for camera"))
}

/// The default screen with `note` under the name instead of the usual line.
pub fn note_screen(width: u32, height: u32, note: &str) -> Rgb {
    screen_with(width, height, note)
}

/// The default screen with `waiting` under the name ("" for no such line).
fn screen_with(width: u32, height: u32, waiting: &str) -> Rgb {
    let Some(mut pm) = tiny_skia::Pixmap::new(width.max(1), height.max(1)) else {
        return Rgb { width, height, data: BG.repeat((width * height) as usize) };
    };
    pm.fill(tiny_skia::Color::from_rgba8(BG[0], BG[1], BG[2], 255));
    let (k, centre, with_name) = screen_layout(width, height);
    paint_lens(&mut pm, centre, k);
    if with_name {
        let top = centre.1 + SCREEN_NAME_TOP * k;
        if let Some(font) = find_font(true) {
            draw_text(&mut pm, &font, "Telescope", top, (SCREEN_NAME_PX * k).round(), -1.5 * k, TEXT);
        }
        if let Some(font) = find_font(false).filter(|_| !waiting.is_empty()) {
            draw_text(&mut pm, &font, waiting, top + 74.0 * k, (22.0 * k).round().max(9.0), 0.0, TEXT_DIM);
        }
    }
    Rgb { width, height, data: rgb_of(&pm) }
}

fn rgb_of(pm: &tiny_skia::Pixmap) -> Vec<u8> {
    pm.data().as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect()
}

// ── The Windows 11 camera's built-in screen ─────────────────────────────────

const CAMERA_MAGIC: u32 = 0x5357_5354; // "TSWS"
const CAMERA_VERSION: u32 = 1;
/// Nothing is drawn further than this from the lens's centre: the outer ring and the glow.
const SCREEN_REACH: f32 = 460.0;
const SCREEN_NAME_HEIGHT: f32 = 70.0;
/// Pixels per banner unit: the lens is sharp up to 1080p and resized up beyond.
const LENS_SCALE: f32 = 1.4;
/// The name's edges show more, so it's kept sharper.
const NAME_SCALE: f32 = 3.0;
/// Banner units across the canvas the name is drawn on, before its mask is cut to it.
const NAME_ROOM: f32 = 1000.0;

/// (Y, interleaved UV) as the camera's frames are converted.
fn nv12(rgb: &[u8], width: u32, height: u32) -> (Vec<u8>, Vec<u8>) {
    let mut planes = Vec::new();
    crate::bt709::planes_into(&rgb_to_i420(rgb, width, height, 3, false), &mut planes);
    let mut out = vec![0; (width * height * 3 / 2) as usize];
    crate::convert::write_nv12(&Frame::new(width, height, PixelFormat::I420, planes), &mut out);
    let uv = out.split_off((width * height) as usize);
    (out, uv)
}

fn solid(rgb: [u8; 3]) -> [u32; 3] {
    let (y, uv) = nv12(&rgb.repeat(4), 2, 2);
    [y[0] as u32, uv[0] as u32, uv[1] as u32]
}

/// What the camera's DLL shows while Telescope sends nothing (`telescope-rs camera-wait-screen`): the lens as NV12 and the name as a mask, read by wait_screen.cpp.
pub fn camera_wait_screen() -> Result<Vec<u8>, String> {
    let blank = |w, h, fill: [u8; 3]| {
        let mut pm = tiny_skia::Pixmap::new(w, h).ok_or("a picture that size won't fit")?;
        pm.fill(tiny_skia::Color::from_rgba8(fill[0], fill[1], fill[2], 255));
        Ok::<_, String>(pm)
    };
    let size = 2 * (SCREEN_REACH * LENS_SCALE).round() as u32;
    let mut pm = blank(size, size, BG)?;
    paint_lens(&mut pm, (size as f32 / 2.0, size as f32 / 2.0), LENS_SCALE);
    let (lens_y, lens_uv) = nv12(&rgb_of(&pm), size, size);

    let font = find_font(true).ok_or("No font here can draw the name: it would show as boxes")?;
    let (room, name_h) = ((NAME_ROOM * NAME_SCALE).round() as u32, (SCREEN_NAME_HEIGHT * NAME_SCALE).round() as u32);
    let mut pm = blank(room, name_h, [0, 0, 0])?;
    draw_text(&mut pm, &font, "Telescope", 0.0, (SCREEN_NAME_PX * NAME_SCALE).round(), -1.5 * NAME_SCALE, [255, 255, 255]);
    let reds: Vec<u8> = pm.data().as_chunks::<4>().0.iter().map(|p| p[0]).collect();
    let rows: Vec<&[u8]> = reds.chunks(room as usize).collect();
    let used = |x: &usize| rows.iter().any(|row| row[*x] != 0);
    let room_px = room as usize;
    let inside = |x: &usize| *x != 0 && *x != room_px - 1;
    let (Some(first), Some(last)) = ((0..room_px).find(used).filter(inside), (0..room_px).rev().find(used).filter(inside)) else {
        return Err("The name doesn't fit its canvas: raise NAME_ROOM".into());
    };
    // Cut evenly, so the mask stays centred on the name
    let reach = (room_px / 2 - first).max(last + 1 - room_px / 2) + 2;
    let mask: Vec<u8> = rows.iter().flat_map(|row| row[room_px / 2 - reach..room_px / 2 + reach].iter().copied()).collect();

    let [bg_y, bg_u, bg_v] = solid(BG);
    let [text_y, text_u, text_v] = solid(TEXT);
    let header = [
        CAMERA_MAGIC, CAMERA_VERSION, bg_y, bg_u, bg_v, text_y, text_u, text_v,
        (SCREEN_WIDTH_SHARE * 1000.0).round() as u32, (SCREEN_HEIGHT_SHARE * 1000.0).round() as u32, SCREEN_WIDTH as u32,
        SCREEN_LENS as u32, SCREEN_WITH_NAME as u32, SCREEN_CENTRE as u32, SCREEN_NAME_TOP as u32, SCREEN_NAME_PX as u32,
        SCREEN_NAME_MIN_PX as u32, size, (LENS_SCALE * 1000.0).round() as u32, 2 * reach as u32, name_h, (NAME_SCALE * 1000.0).round() as u32,
    ];
    let mut out: Vec<u8> = header.iter().flat_map(|v| v.to_le_bytes()).collect();
    out.extend(lens_y);
    out.extend(lens_uv);
    out.extend(mask);
    Ok(out)
}

// ── Pictures people pick ────────────────────────────────────────────────────

/// img scaled to fit width x height, centred on the app background (transparency shows it too).
fn fit_image(img: &image::RgbaImage, width: u32, height: u32) -> Rgb {
    let mut data = SURFACE_SUNK.repeat((width * height) as usize);
    let scale = (width as f64 / img.width() as f64).min(height as f64 / img.height() as f64);
    let (sw, sh) = (((img.width() as f64 * scale).round() as u32).max(1), ((img.height() as f64 * scale).round() as u32).max(1));
    let scaled = image::imageops::resize(img, sw.min(width), sh.min(height), image::imageops::FilterType::Triangle);
    let (x0, y0) = ((width - scaled.width()) / 2, (height - scaled.height()) / 2);
    for (x, y, p) in scaled.enumerate_pixels() {
        let i = (((y0 + y) * width + x0 + x) * 3) as usize;
        let a = p[3] as f32 / 255.0;
        for c in 0..3 {
            data[i + c] = (data[i + c] as f32 * (1.0 - a) + p[c] as f32 * a).round() as u8;
        }
    }
    Rgb { width, height, data }
}

/// What a prepared picture costs to keep in memory, which is what FRAME_BUDGET counts.
pub trait KeptPicture {
    fn nbytes(&self) -> usize;
}

impl KeptPicture for Rgb {
    fn nbytes(&self) -> usize {
        self.data.len()
    }
}

impl KeptPicture for Frame {
    fn nbytes(&self) -> usize {
        self.data.len()
    }
}

/// Why a picture didn't load.
#[derive(Debug)]
pub enum PictureError {
    /// The file couldn't be opened.
    File(std::io::Error),
    /// Reading it would take more memory than a picture may.
    TooBig,
    /// It isn't a picture, or a broken one.
    Unreadable(String),
}

impl std::fmt::Display for PictureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PictureError::File(e) => write!(f, "{e}"),
            PictureError::TooBig => f.write_str("it's over the memory limit for reading a picture"),
            PictureError::Unreadable(why) => f.write_str(why),
        }
    }
}

impl From<image::ImageError> for PictureError {
    fn from(e: image::ImageError) -> Self {
        match e {
            image::ImageError::Limits(_) => PictureError::TooBig,
            other => PictureError::Unreadable(other.to_string()),
        }
    }
}

/// The image or animation at path as [(picture, seconds)] fitted to width x height; empty if it won't load. An
/// animation keeps every nth frame if all of them wouldn't fit in FRAME_BUDGET (vcam.read_image_frames).
pub fn read_image_frames(path: &str, width: u32, height: u32) -> Vec<(Rgb, f64)> {
    read_image_frames_as(path, width, height, &|rgb| rgb)
}

/// read_image_frames, with convert turning each picture into what gets kept as it loads, so the budget counts that.
pub fn read_image_frames_as<T: KeptPicture>(path: &str, width: u32, height: u32, convert: &dyn Fn(Rgb) -> T) -> Vec<(T, f64)> {
    read_frames(path, width, height, FRAME_BUDGET, convert).unwrap_or_else(|e| {
        log::warn!("Wait screen image {path:?} didn't load: {e}");
        Vec::new()
    })
}

/// Only the first picture of a file, for a small view of it.
pub fn first_picture(path: &str, width: u32, height: u32) -> Option<Rgb> {
    read_frames_up_to(path, width, height, (0, 0), &|rgb| rgb).ok()?.pop().map(|(rgb, _)| rgb)
}

/// read_image_frames, saying why when it won't load.
pub fn try_image_frames(path: &str, width: u32, height: u32) -> Result<Vec<(Rgb, f64)>, PictureError> {
    read_frames(path, width, height, FRAME_BUDGET, &|rgb| rgb)
}

/// The most the frames of an animation may come to while it's read, one after the other: 500 at 1080p, thousands of an ordinary GIF's.
/// What comes after that isn't played.
const ANIMATION_BUDGET: u64 = 4 << 30;
/// What a frame counts as at least, since even a tiny one takes a moment.
const LEAST_FRAME: u64 = 64 * 1024;

/// The frames of the animation at path up to the first that can't be read, or None for a picture that isn't one (a WebP can be either).
fn animation_frames(path: &str, format: Option<image::ImageFormat>, budget: u64) -> Result<Option<impl Iterator<Item = image::Frame>>, PictureError> {
    use image::{AnimationDecoder, ImageDecoder};
    let file = || std::fs::File::open(path).map(std::io::BufReader::new).map_err(PictureError::File);
    let frames = match format {
        Some(image::ImageFormat::Gif) => {
            let mut decoder = image::codecs::gif::GifDecoder::new(file()?)?;
            within_limit(&decoder)?;
            decoder.set_limits(decode_limits())?;
            decoder.into_frames()
        }
        Some(image::ImageFormat::WebP) => {
            let decoder = image::codecs::webp::WebPDecoder::new(file()?)?;
            if !decoder.has_animation() {
                return Ok(None);
            }
            within_limit(&decoder)?;
            decoder.into_frames()
        }
        _ => return Ok(None),
    };
    let mut left = budget;
    Ok(Some(frames.map_while(Result::ok).take_while(move |frame| {
        let (w, h) = frame.buffer().dimensions();
        let cost = (u64::from(w) * u64::from(h) * 4).max(LEAST_FRAME);
        let fits = cost <= left;
        left = left.saturating_sub(cost);
        fits
    })))
}

fn read_frames<T: KeptPicture>(path: &str, width: u32, height: u32, budget: usize, convert: &dyn Fn(Rgb) -> T) -> Result<Vec<(T, f64)>, PictureError> {
    read_frames_up_to(path, width, height, (budget, ANIMATION_BUDGET), convert)
}

/// The same with another budget for what's read.
fn read_frames_up_to<T: KeptPicture>(
    path: &str, width: u32, height: u32, (budget, read_budget): (usize, u64), convert: &dyn Fn(Rgb) -> T,
) -> Result<Vec<(T, f64)>, PictureError> {
    use image::ImageDecoder;
    let open = || -> Result<image::ImageReader<std::io::BufReader<std::fs::File>>, PictureError> {
        let mut reader = image::ImageReader::open(path).and_then(|r| r.with_guessed_format()).map_err(PictureError::File)?;
        reader.limits(decode_limits());
        Ok(reader)
    };
    let format = open()?.format();
    let count = animation_frames(path, format, read_budget)?.map_or(0, |frames| frames.count());
    if count > 1 {
        let mut keep_every = 1;
        let mut frames: Vec<(T, f64)> = Vec::new();
        for (i, frame) in animation_frames(path, format, read_budget)?.into_iter().flatten().enumerate() {
            let (num, den) = frame.delay().numer_denom_ms();
            let seconds = (num as f64 / den.max(1) as f64 / 1000.0).max(MIN_GIF_PERIOD);
            if i % keep_every == 0 && frames.first().is_none_or(|first| frames.len() * first.0.nbytes() < budget) {
                frames.push((convert(fit_image(frame.buffer(), width, height)), seconds));
                if i == 0 {
                    keep_every = (count * frames[0].0.nbytes()).div_ceil(budget).max(1);
                }
            } else if let Some(last) = frames.last_mut() {
                last.1 += seconds;
            }
        }
        return Ok(frames);
    }
    let mut decoder = open()?.into_decoder()?;
    let orientation = decoder.orientation().ok();
    let mut img = decode_still(decoder, width.max(height), QT_ALLOC_LIMIT)?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    Ok(vec![(convert(fit_image(&img.to_rgba8(), width, height)), STILL_PERIOD)])
}

/// What Qt's allocation limit is by default, which Python's wait screen measures a photo against.
const QT_ALLOC_LIMIT: u64 = 256 * 1024 * 1024;
/// The most a picture's decoder may allocate: room for a 100 megapixel photo, and nothing a few header bytes could claim.
const DECODE_LIMIT: u64 = 512 * 1024 * 1024;

/// A huge photo is scaled down as it's read, but nothing is allowed to ask for more than DECODE_LIMIT.
fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(DECODE_LIMIT);
    limits
}

/// Not every decoder holds itself to the limits, so the header's claim is checked before anything is allocated.
fn within_limit(decoder: &impl image::ImageDecoder) -> Result<(), PictureError> {
    if decoder.total_bytes() > DECODE_LIMIT { Err(PictureError::TooBig) } else { Ok(()) }
}

/// The size a picture too big for Qt's allocation limit is read at, if it is (vcam._limit_decode_size): fitted to
/// longest a side, keeping its shape. The longest side, not width x height, so a rotated photo still has pixels to spare.
fn reduced_decode_size(w: u32, h: u32, longest: u32, limit: u64) -> Option<(u32, u32)> {
    if w.max(h) <= longest || (w as u64 * h as u64 * 4) <= limit / 2 {
        return None;
    }
    // QSize::scaled(KeepAspectRatio) in whole numbers, which truncates
    let (w, h, longest) = (w as u64, h as u64, longest as u64);
    let wide = longest * w / h;
    Some(if wide <= longest { (wide as u32, longest as u32) } else { (longest as u32, (longest * h / w) as u32) })
}

/// A still picture, shrunk to the reduced size when it is big. Python asks Qt for that size, which a JPEG gives by
/// decoding fewer coefficients; the image crate reads it whole (within DECODE_LIMIT) and it is shrunk before it is kept.
fn decode_still(decoder: impl image::ImageDecoder, longest: u32, limit: u64) -> Result<image::DynamicImage, PictureError> {
    let (w, h) = decoder.dimensions();
    within_limit(&decoder)?;
    let img = image::DynamicImage::from_decoder(decoder)?;
    Ok(match reduced_decode_size(w, h, longest, limit) {
        Some((rw, rh)) => img.resize_exact(rw.max(1), rh.max(1), image::imageops::FilterType::Triangle),
        None => img,
    })
}

/// The wait screen as [(picture, seconds)] fitted to width x height: the image or animation, one of ours at rest, or the default
/// screen when nothing else is chosen or the image won't load (vcam.load_frames).
pub fn load_frames(what: &Shown, width: u32, height: u32) -> Vec<(Rgb, f64)> {
    load_frames_as(what, width, height, &|rgb| rgb)
}

/// load_frames, with convert turning each picture into what gets kept as it loads.
pub fn load_frames_as<T: KeptPicture>(what: &Shown, width: u32, height: u32, convert: &dyn Fn(Rgb) -> T) -> Vec<(T, f64)> {
    let mut frames = what.image.as_deref().map(|p| read_image_frames_as(p, width, height, convert)).unwrap_or_default();
    if frames.is_empty() {
        let ours = what.drawn().map(|screen| crate::drawn::still(screen, &what.words, width, height));
        frames = vec![(convert(ours.unwrap_or_else(|| match what.words.trim() {
            "" => default_screen(width, height),
            words => note_screen(width, height, words),
        })), STILL_PERIOD)];
    }
    if frames.len() == 1 {
        frames[0].1 = STILL_PERIOD;
    }
    frames
}

// ── Holding the camera ──────────────────────────────────────────────────────

/// Opens the camera at width x height, fps, taking frames of the format given.
pub type OpenCamera = Arc<dyn Fn(u32, u32, u32, PixelFormat) -> Result<Box<dyn VideoOutput>, String> + Send + Sync>;
/// The wait screen's pictures at (width, height); Err when they couldn't be made at all.
pub type Loader = Arc<dyn Fn(&Shown, u32, u32) -> Result<Vec<(Rgb, f64)>, String> + Send + Sync>;
/// The wait screen's frames at (width, height), each turned into what's sent as it loads.
pub type FrameLoader = Arc<dyn Fn(&Shown, u32, u32, &dyn Fn(Rgb) -> Packed) -> Result<Vec<(Packed, f64)>, String> + Send + Sync>;
/// The size an app still reading the camera holds it at.
pub type Locked = Arc<dyn Fn() -> Option<(u32, u32)> + Send + Sync>;
/// Windows: a check made once per opening, telling whether an app has opened the camera yet.
pub type FilterProbe = Arc<dyn Fn() -> Option<Box<dyn Fn() -> bool + Send>> + Send + Sync>;

/// What the wait screen needs from the system, so tests can stand in for it.
#[derive(Clone)]
pub struct Deps {
    pub open_camera: OpenCamera,
    pub loader: FrameLoader,
    pub locked: Locked,
    pub filter_probe: Option<FilterProbe>,
    /// Prepare frames as I420 (the camera's own format) when the size allows; RGBA otherwise.
    pub i420: bool,
    pub pace: Pace,
    /// The camera's start animation, drawn over the wait screen for whoever reads it.
    pub start: Arc<StartOn>,
}

/// When the next animation frame is due, scheduled from the due time of the one before and not from when its send finished, so what a send costs doesn't slow the animation. One far behind starts over from now instead of rushing to catch up.
#[derive(Default)]
struct Beat {
    due: Option<Instant>,
    /// How late a frame may start and still count as on time (timers wake a little late).
    slack: Duration,
}

impl Beat {
    /// When the frame about to be sent counts as started: its due time when it is on time, now when it is early (it was woken) or far behind.
    fn start(&self, now: Instant) -> Instant {
        match self.due {
            Some(due) if now >= due && now - due <= self.slack => due,
            _ => now,
        }
    }

    /// The frame started at started shows for seconds: how long to wait from now for the next.
    fn next(&mut self, started: Instant, seconds: f64, now: Instant) -> Duration {
        let shows = Duration::from_secs_f64(seconds);
        let due = started + shows;
        self.due = Some(due);
        self.slack = shows / 2;
        due.saturating_duration_since(now)
    }

    /// Nothing is animating: the next frame starts when it is sent.
    fn reset(&mut self) {
        self.due = None;
    }
}

/// A frame packed for the time nobody reads the camera: a wait screen is mostly smooth and packs to a twentieth or less.
pub struct Packed {
    width: u32,
    height: u32,
    format: PixelFormat,
    size: usize,
    data: Vec<u8>,
}

impl Packed {
    fn new(frame: &Frame) -> Packed {
        let mut packer = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::new(6));
        std::io::Write::write_all(&mut packer, &frame.data).expect("writing to memory");
        let mut data = packer.finish().expect("writing to memory");
        data.shrink_to_fit();
        Packed { width: frame.width, height: frame.height, format: frame.format, size: frame.data.len(), data }
    }

    fn frame(&self) -> Frame {
        let mut data = Vec::with_capacity(self.size);
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&self.data[..]), &mut data).expect("packed by us");
        Frame::new(self.width, self.height, self.format, data)
    }
}

impl KeptPicture for Packed {
    /// What it costs while the camera is read.
    fn nbytes(&self) -> usize {
        self.size
    }
}

/// Frames ready to send, each with how long it shows.
type Frames = Arc<Vec<(Packed, f64)>>;
/// Prepared frames for one size, and the format they're in.
type Prepared = ((u32, u32), PixelFormat, Frames);

pub struct ScreenJob {
    deps: Deps,
    shown: Mutex<((u32, u32), Shown, bool)>,
    /// Something else is to be shown at the same size: the camera stays open for it.
    changed: AtomicBool,
    watched: AtomicBool,
    /// A stream is about to open the camera: this only stays for the start it draws.
    leaving: AtomicBool,
    nudge: Nudge,
}

/// The production loader: loads custom images via `load_frames_as` and shares the default screen buffer across slots.
pub fn default_loader() -> FrameLoader {
    static LOADER: OnceLock<FrameLoader> = OnceLock::new();
    LOADER
        .get_or_init(|| Arc::new(|what, w, h, convert| Ok(load_frames_as(what, w, h, convert))))
        .clone()
}

/// A loader for a plain black picture, whatever is asked for.
pub fn black_loader() -> FrameLoader {
    Arc::new(|_, width, height, convert| {
        let black = Rgb { width, height, data: vec![0; width as usize * height as usize * 3] };
        Ok(vec![(convert(black), STILL_PERIOD)])
    })
}

fn is_default_loader(loader: &FrameLoader) -> bool {
    Arc::ptr_eq(loader, &default_loader())
}

/// What makes two screens' frames the same: what is shown, size, format, mirror and the default's words.
type ScreenKey = (Shown, u32, u32, PixelFormat, bool, String);
type Slot = Arc<Mutex<Weak<Vec<(Packed, f64)>>>>;

/// The frames for key that another screen still holds, or made now; screens asking for the same ones at once wait for the first.
fn shared(key: ScreenKey, make: impl FnOnce() -> Result<Vec<(Packed, f64)>, String>) -> Result<Frames, String> {
    static CACHE: Mutex<Vec<(ScreenKey, Slot)>> = Mutex::new(Vec::new());
    let slot = {
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        // Kept while someone is making it or holds what was made
        cache.retain(|(_, slot)| Arc::strong_count(slot) > 1 || slot.try_lock().is_ok_and(|held| held.strong_count() > 0));
        match cache.iter().find(|(k, _)| *k == key) {
            Some((_, slot)) => slot.clone(),
            None => {
                let slot = Slot::default();
                cache.push((key, slot.clone()));
                slot
            }
        }
    };
    let mut held = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(frames) = held.upgrade() {
        return Ok(frames);
    }
    let frames = Arc::new(make()?);
    *held = Arc::downgrade(&frames);
    Ok(frames)
}

impl ScreenJob {
    fn prepare(&self, width: u32, height: u32) -> Result<(PixelFormat, Frames), String> {
        let (what, mirror) = {
            let s = self.shown.lock().unwrap();
            (s.1.clone(), s.2)
        };
        let i420 = self.deps.i420 && width.is_multiple_of(2) && height.is_multiple_of(2);
        let fmt = if i420 { PixelFormat::I420 } else { PixelFormat::Rgba };
        let convert = |rgb: Rgb| {
            Packed::new(&if i420 {
                rgb_to_i420(&rgb.data, rgb.width, rgb.height, 3, mirror)
            } else {
                Frame::new(rgb.width, rgb.height, PixelFormat::Rgba, rgba(&rgb, mirror))
            })
        };
        let load = || (self.deps.loader)(&what, width, height, &convert);
        // Only the real loader's pictures are the same for the same key
        let frames = if is_default_loader(&self.deps.loader) {
            shared((what.clone(), width, height, fmt, mirror, tr("Waiting for camera")), load)?
        } else {
            Arc::new(load()?)
        };
        Ok((fmt, frames))
    }

    pub(crate) fn is_watched(&self) -> bool {
        self.watched.load(Ordering::SeqCst)
    }

    /// Whether there is a start for it to draw, None where there isn't or nobody would see it.
    fn start_under_way(&self) -> Option<Show> {
        self.deps.start.going().filter(|_| self.is_watched())
    }

    /// What the start shows changed.
    pub(crate) fn look_again(&self) {
        self.nudge.set();
    }

    /// Draws the start under way over `shown` until it has gone again or the camera is to be let go.
    fn draw_start(&self, cam: &mut dyn VideoOutput, shown: &Frame, stop: &Stop) -> Result<(), String> {
        const EVERY: Duration = Duration::from_micros(33_333);
        let mut waiting = Waiting::over(shown);
        let own = self.shown.lock().unwrap().1.drawn().and_then(|screen| screen.start);
        own.into_iter().for_each(|look| self.deps.start.carried_by(look));
        let mut due = Instant::now();
        while let Some(show) = self.start_under_way() {
            if stop.is_set() {
                self.deps.start.left(waiting);
                break;
            }
            cam.send(&waiting.draw(&show, shown.format))?;
            due = (due + EVERY).max(Instant::now());
            stop.wait(due - Instant::now());
        }
        Ok(())
    }

    /// The drawing that moves while someone watches, None for what stands still or has its frames made.
    fn drawn(&self, size: (u32, u32), format: PixelFormat) -> Option<Drawn> {
        let (_, what, mirror) = self.shown.lock().unwrap().clone();
        what.drawn().filter(|screen| screen.pace > 0.0).and_then(|screen| Drawn::new(screen, &what.words, size, format, mirror))
    }

    fn feed(&self, cam: &mut dyn VideoOutput, frames: &[(Packed, f64)], stop: &Stop) -> Result<(), String> {
        let pace = self.deps.pace;
        let filter_open = self.deps.filter_probe.as_ref().and_then(|probe| probe());
        let mut i = 0;
        let mut checked = Instant::now();
        let mut beat = Beat::default();
        // Unpacked only while someone reads the camera
        let mut open: Vec<Frame> = Vec::new();
        let mut drawn: Option<Drawn> = None;
        loop {
            // Cleared before the stop is looked at: a stop and its wake coming after that leave the wake set
            self.nudge.clear();
            if stop.is_set() || self.changed.load(Ordering::SeqCst) {
                break;
            }
            if checked.elapsed() >= pace.idle {
                checked = Instant::now();
                if cam.outdated() {
                    return Ok(());
                }
            }
            let seconds = &frames[i].1;
            if !self.is_watched() {
                (open, drawn) = (Vec::new(), None);
            } else if open.is_empty() {
                open = frames.iter().map(|(packed, _)| packed.frame()).collect();
                drawn = self.drawn((open[0].width, open[0].height), open[0].format);
            } else if let Some(drawn) = &mut drawn {
                // One small step on from the last picture; time stands still during a start
                drawn.go_on(*seconds);
                open[0] = drawn.frame().clone();
            }
            if let Some(frame) = open.get(i).filter(|_| self.start_under_way().is_some()) {
                self.draw_start(cam, frame, stop)?;
                beat.reset();
                continue;
            }
            if self.leaving.load(Ordering::SeqCst) {
                break;
            }
            let started = beat.start(Instant::now());
            match open.get(i) {
                Some(frame) => cam.send(frame)?,
                // Gone again before the wait for the next one
                None => cam.send(&frames[i].0.frame())?,
            }
            if let Some(frame) = open.get(i) {
                i = (i + 1) % frames.len();
                let due = Instant::now() + beat.next(started, *seconds, Instant::now());
                // A frame that stays up for long is sent again meanwhile, or the camera takes the silence for Telescope gone
                loop {
                    let left = due.saturating_duration_since(Instant::now());
                    if left <= pace.refresh {
                        self.nudge.wait(left);
                        break;
                    }
                    if self.nudge.wait(pace.refresh) {
                        break;
                    }
                    cam.send(frame)?;
                }
            } else if let Some(open) = filter_open.as_ref().filter(|open| !open()) {
                beat.reset();
                // Until an app opens the camera there's nowhere to send, and it shows its own screen until our first
                // frame lands: send the moment it's there (and at the idle pace regardless, should the probe be wrong).
                let until = Instant::now() + pace.idle;
                while !self.nudge.wait(pace.filter_poll) && !open() && Instant::now() < until {}
            } else {
                beat.reset();
                self.nudge.wait(pace.idle);
            }
        }
        Ok(())
    }
}

/// An RGB picture as RGBA bytes, flipped left to right if mirror.
pub(crate) fn rgba(rgb: &Rgb, mirror: bool) -> Vec<u8> {
    let (w, h) = (rgb.width as usize, rgb.height as usize);
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let x = if mirror { w - 1 - x } else { x };
            let i = (y * w + x) * 3;
            out.extend_from_slice(&[rgb.data[i], rgb.data[i + 1], rgb.data[i + 2], 255]);
        }
    }
    out
}

impl Job for ScreenJob {
    fn run(&self, stop: &Stop) {
        let mut prepared: Option<Prepared> = None;
        // Kept open while something else is made ready for it: the last picture stays up until then
        let mut open: Option<((u32, u32), PixelFormat, Box<dyn VideoOutput>)> = None;
        let mut complained = false;
        while !stop.is_set() && !self.leaving.load(Ordering::SeqCst) {
            // An app still reading what the stream sent keeps the camera at that size, so show the screen at it.
            let size = (self.deps.locked)().unwrap_or_else(|| self.shown.lock().unwrap().0);
            if self.changed.swap(false, Ordering::SeqCst) || prepared.as_ref().is_none_or(|p| p.0 != size) {
                match self.prepare(size.0, size.1) {
                    Ok((fmt, frames)) => prepared = Some((size, fmt, frames)),
                    Err(e) => {
                        log::error!("Preparing the wait screen failed: {e}");
                        return;
                    }
                }
            }
            let (_, fmt, frames) = prepared.as_ref().unwrap();
            // Preparing can outlast the wait Stop makes for this thread: a stopped screen doesn't open the camera, which a new stream or a driver reload may be taking over
            if stop.is_set() {
                return;
            }
            if open.as_ref().is_none_or(|(at, format, _)| (at, format) != (&size, fmt)) {
                // Closed before it is opened again
                drop(open.take());
                match (self.deps.open_camera)(size.0, size.1, 30, *fmt) {
                    Ok(cam) => open = Some((size, *fmt, cam)),
                    Err(e) => {
                        if !complained {
                            log::info!("Wait screen can't open the virtual camera yet: {e}");
                            complained = true;
                        }
                        stop.wait(self.deps.pace.retry_open);
                        continue;
                    }
                }
            }
            complained = false;
            let Some((_, _, cam)) = open.as_mut() else { continue };
            let fed = self.feed(cam.as_mut(), frames, stop);
            if !self.changed.load(Ordering::SeqCst) || fed.is_err() {
                drop(open.take());
            }
            if let Err(e) = fed {
                log::error!("Wait screen lost the virtual camera: {e}");
                stop.wait(self.deps.pace.retry_open);
            }
        }
    }

    fn wake(&self) {
        self.nudge.set();
    }
}

/// Holds the virtual camera while nothing streams and shows the wait screen on it.
pub struct WaitScreen {
    held: Arc<Held<ScreenJob>>,
}

impl WaitScreen {
    pub fn new(deps: Deps, gate: &Arc<Gate>) -> WaitScreen {
        let job = ScreenJob { deps, shown: Mutex::new((DEFAULT_SIZE, Shown::default(), false)), changed: AtomicBool::new(false), watched: AtomicBool::new(false), leaving: AtomicBool::new(false), nudge: Nudge::default() };
        let start = job.deps.start.clone();
        let held = Arc::new(Held::new(job, gate));
        start.drawn_by(&held);
        WaitScreen { held }
    }
}

impl telescope_core::output::Held for WaitScreen {
    fn start(&self) {
        self.held.job().leaving.store(false, Ordering::SeqCst);
        self.held.start();
    }
    fn stop(&self) {
        self.held.stop();
    }
    fn running(&self) -> bool {
        self.held.running()
    }
}

impl telescope_core::output::WaitScreen for WaitScreen {
    fn show(&self, width: u32, height: u32, what: &Shown, mirror: bool) {
        let wanted = ((width, height), what.clone(), mirror);
        let job = self.held.job().clone();
        job.leaving.store(false, Ordering::SeqCst);
        let shown = job.shown.lock().unwrap().clone();
        if shown.0 == wanted.0 && self.held.stay() {
            if shown != wanted {
                *job.shown.lock().unwrap() = wanted;
                job.changed.store(true, Ordering::SeqCst);
                job.nudge.set();
            }
            return;
        }
        self.held.restart_with(move || *job.shown.lock().unwrap() = wanted);
    }

    fn set_watched(&self, watched: bool) {
        let job = self.held.job();
        job.watched.store(watched, Ordering::SeqCst);
        job.nudge.set();
    }

    fn make_way(&self) {
        let job = self.held.job();
        if job.start_under_way().is_none() || !self.held.running() {
            return self.held.stop();
        }
        self.held.leave();
        job.leaving.store(true, Ordering::SeqCst);
        job.nudge.set();
    }
}

#[cfg(test)]
mod camera_tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    const HARNESS: &str = r#"
#include "wait_screen.h"
#include <cstdio>
#include <cstdlib>
int main(int, char** argv) {
    std::vector<uint8_t> data, out;
    FILE* f = fopen(argv[1], "rb");
    for (int c; (c = fgetc(f)) != EOF;) data.push_back(static_cast<uint8_t>(c));
    fclose(f);
    if (!telescope::ComposeWaitScreen(data.data(), data.size(), atoi(argv[3]), atoi(argv[4]), out)) return 3;
    f = fopen(argv[2], "wb");
    fwrite(out.data(), 1, out.size(), f);
    fclose(f);
}
"#;

    fn camera() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../windows/virtualcamera")
    }

    fn read(name: &str) -> String {
        std::fs::read_to_string(camera().join(name)).unwrap()
    }

    fn compiler() -> Option<&'static str> {
        ["c++", "clang++", "g++"].into_iter().find(|c| Command::new(c).arg("--version").output().is_ok())
    }

    /// The header's fields as wait_screen.h names them, in order.
    fn header_fields() -> Vec<String> {
        let header = read("wait_screen.h");
        let body = &header[header.find("struct WaitScreenHeader {").unwrap()..];
        let body = &body[..body.find("};").unwrap()];
        body.lines().filter_map(|l| l.trim().strip_prefix("uint32_t ")).flat_map(|l| l[..l.find(';').unwrap()].split(','))
            .map(|n| n.trim().to_string()).collect()
    }

    fn harness(dir: &Path, flags: &[&str]) -> Option<PathBuf> {
        let exe = dir.join("harness");
        std::fs::write(dir.join("harness.cpp"), HARNESS).unwrap();
        let built = Command::new(compiler()?).args(flags).arg(format!("-I{}", camera().display())).arg(dir.join("harness.cpp"))
            .arg(camera().join("wait_screen.cpp")).arg("-o").arg(&exe).status().unwrap();
        assert!(built.success());
        Some(exe)
    }

    /// Made once, since drawing it takes a while.
    fn resource() -> Option<Vec<u8>> {
        static MADE: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        MADE.get_or_init(|| find_font(true).map(|_| camera_wait_screen().unwrap())).clone()
    }

    /// The resources to check: (what it is, its bytes).
    fn resources() -> Vec<(&'static str, Vec<u8>)> {
        resource().map(|r| ("this app's", r)).into_iter().collect()
    }

    #[test]
    fn the_header_is_the_one_the_dll_reads() {
        let fields = header_fields();
        for (what, resource) in resources() {
            let value = |name: &str| {
                let at = fields.iter().position(|f| f == name).unwrap_or_else(|| panic!("{name}"));
                u32::from_le_bytes(resource[at * 4..at * 4 + 4].try_into().unwrap())
            };
            assert_eq!((value("magic"), value("version")), (CAMERA_MAGIC, CAMERA_VERSION), "{what}");
            assert!(read("wait_screen.h").contains(&format!("kWaitScreenVersion = {CAMERA_VERSION};")));
            assert_eq!((value("screen_width"), value("screen_with_name"), value("name_top")), (500, 654, 290), "{what}");
            let (lens, mask) = (value("lens_size").pow(2) as usize, (value("name_width") * value("name_height")) as usize);
            assert_eq!(resource.len(), 4 * fields.len() + lens + lens / 2 + mask, "{what}");
        }
    }

    #[test]
    fn the_cmake_resource_id_is_the_one_the_dll_loads() {
        assert!(read("wait_screen.h").contains("kWaitScreenResource = 101;"));
        assert!(read("CMakeLists.txt").contains("\"101 RCDATA"));
    }

    fn rgb_of_nv12(data: &[u8], w: usize, h: usize) -> Vec<[u8; 3]> {
        let (y, uv) = data.split_at(w * h);
        (0..h).flat_map(|r| (0..w).map(move |c| (r, c))).map(|(r, c)| {
            let at = (r / 2) * w + (c / 2) * 2;
            crate::convert::yuv_to_rgb(y[r * w + c], uv[at], uv[at + 1])
        }).collect()
    }

    // With this app's screen as the one to match
    #[test]
    fn the_dll_lays_it_out_like_the_app_and_turns_down_a_cut_short_resource() {
        let Some(_) = compiler() else { return };
        let dir = telescope_core::testing::scratch_dir("camera-layout");
        let exe = harness(&dir, &["-std=c++17"]).unwrap();
        let sizes = [(640u32, 360u32), (640, 480), (540, 960)];
        for (what, (w, h)) in resources().into_iter().flat_map(|(what, resource)| {
            std::fs::write(dir.join(format!("{}.bin", what.len())), resource).unwrap();
            sizes.map(|size| (what, size))
        }) {
            let screen_bin = dir.join(format!("{}.bin", what.len()));
            let ran = Command::new(&exe).arg(screen_bin).arg(dir.join("out.nv12")).arg(w.to_string()).arg(h.to_string()).status().unwrap();
            assert!(ran.success());
            let (ws, hs) = (w as usize, h as usize);
            let dll = rgb_of_nv12(&std::fs::read(dir.join("out.nv12")).unwrap(), ws, hs);
            let screen = screen_with(w, h, ""); // the camera has no "Waiting for camera" line
            let (y, uv) = nv12(&screen.data, w, h);
            let app = rgb_of_nv12(&[y, uv].concat(), ws, hs);
            let (k, (_x, cy), _with_name) = screen_layout(w, h);
            let name_top = (cy + SCREEN_NAME_TOP * k) as usize;
            let mut above: Vec<i32> = Vec::new();
            let mut below: Vec<i32> = Vec::new();
            for (i, (a, b)) in dll.iter().zip(&app).enumerate() {
                let side = if i / ws < name_top { &mut above } else { &mut below };
                side.extend((0..3).map(|c| (a[c] as i32 - b[c] as i32).abs()));
            }
            let mean = |v: &[i32]| v.iter().map(|d| *d as f64).sum::<f64>() / v.len().max(1) as f64;
            above.sort_unstable();
            let p99 = above[above.len() * 99 / 100];
            assert!(mean(&above) < 1.0 && p99 < 8, "{what}, {w}x{h}: mean {}, 99% {p99}", mean(&above));
            assert!(mean(&below) < 5.0, "{what}, {w}x{h}: the name: {}", mean(&below));
        }
        let Some(mut short) = resource() else { return };
        short.pop();
        std::fs::write(dir.join("short.bin"), short).unwrap();
        let ran = Command::new(&exe).arg(dir.join("short.bin")).arg(dir.join("out.nv12")).args(["640", "480"]).status().unwrap();
        assert_eq!(ran.code(), Some(3));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::output::{Held as _, WaitScreen as _};

    /// An image of someone's own.
    fn own(path: &str) -> Shown {
        Shown { image: Some(path.into()), ..Shown::default() }
    }

    #[test]
    fn the_wait_screen_fonts_are_loaded_once() {
        let (Some(a), Some(b)) = (find_font(true), find_font(true)) else { return };
        assert!(a.same(&b), "each redraw would otherwise keep another copy of the font file");
    }

    #[test]
    fn the_black_picture_is_black_and_not_the_default_screen() {
        let deps = Deps { open_camera: Arc::new(|_, _, _, _| Err("none".into())), loader: black_loader(), locked: Arc::new(|| None), filter_probe: None, i420: false, pace: Pace::default(), start: Arc::default() };
        let job = ScreenJob { deps, shown: Mutex::new((DEFAULT_SIZE, Shown::default(), false)), changed: AtomicBool::new(false), watched: AtomicBool::new(false), leaving: AtomicBool::new(false), nudge: Nudge::default() };
        let (_, frames) = job.prepare(4, 2).unwrap();
        assert!(frames.len() == 1 && frames[0].0.frame().data.chunks(4).all(|p| p == [0, 0, 0, 255]));
    }

    #[test]
    fn cameras_that_miss_the_cache_together_share_one_render() {
        let job = || {
            let deps = Deps { open_camera: Arc::new(|_, _, _, _| Err("none".into())), loader: default_loader(), locked: Arc::new(|| None), filter_probe: None, i420: true, pace: Pace::default(), start: Arc::default() };
            ScreenJob { deps, shown: Mutex::new((DEFAULT_SIZE, Shown::default(), false)), changed: AtomicBool::new(false), watched: AtomicBool::new(false), leaving: AtomicBool::new(false), nudge: Nudge::default() }
        };
        // A size no other test uses, so the cache starts empty for it
        let frames: Vec<Frames> = std::thread::scope(|s| {
            let jobs: Vec<_> = (0..4).map(|_| s.spawn(|| job().prepare(642, 362).unwrap().1)).collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        assert!(frames.iter().all(|f| Arc::ptr_eq(f, &frames[0])));
    }

    #[derive(Default)]
    struct Log {
        cams: Mutex<Vec<Arc<CamLog>>>,
        attempts: Mutex<Vec<(u32, u32)>>,
    }

    struct CamLog {
        size: (u32, u32),
        fmt: PixelFormat,
        sent: Mutex<Vec<Frame>>,
        closed: AtomicBool,
    }

    struct Cam(Arc<CamLog>, Arc<AtomicBool>);

    impl VideoOutput for Cam {
        fn send(&mut self, frame: &Frame) -> Result<(), String> {
            self.0.sent.lock().unwrap().push(frame.clone());
            Ok(())
        }
        fn size(&self) -> (u32, u32) {
            self.0.size
        }
        fn device(&self) -> String {
            "fake".into()
        }
        fn outdated(&self) -> bool {
            self.1.load(Ordering::SeqCst)
        }
    }

    impl Drop for Cam {
        fn drop(&mut self) {
            self.0.closed.store(true, Ordering::SeqCst);
        }
    }

    impl Log {
        fn cams(&self) -> Vec<Arc<CamLog>> {
            self.cams.lock().unwrap().clone()
        }
        fn sent(&self, i: usize) -> usize {
            self.cams().get(i).map_or(0, |c| c.sent.lock().unwrap().len())
        }
    }

    fn black(_what: &Shown, w: u32, h: u32) -> Result<Vec<(Rgb, f64)>, String> {
        Ok(vec![(Rgb { width: w, height: h, data: vec![0; (w * h * 3) as usize] }, STILL_PERIOD)])
    }

    struct Setup {
        fail: usize,
        loader: Loader,
        locked: Locked,
        filter: Option<FilterProbe>,
        pace: Pace,
        outdated: Arc<AtomicBool>,
    }

    impl Default for Setup {
        fn default() -> Setup {
            Setup { fail: 0, loader: Arc::new(black), locked: Arc::new(|| None), filter: None, pace: Pace::default(), outdated: Arc::default() }
        }
    }

    fn screen(setup: Setup) -> (WaitScreen, Arc<Log>, Arc<Gate>) {
        let log = Arc::new(Log::default());
        let l = log.clone();
        let (fail, outdated) = (setup.fail, setup.outdated.clone());
        let open: OpenCamera = Arc::new(move |w, h, _fps, fmt| {
            let mut attempts = l.attempts.lock().unwrap();
            attempts.push((w, h));
            if attempts.len() <= fail {
                return Err("no device".into());
            }
            let cam = Arc::new(CamLog { size: (w, h), fmt, sent: Mutex::default(), closed: AtomicBool::new(false) });
            l.cams.lock().unwrap().push(cam.clone());
            Ok(Box::new(Cam(cam, outdated.clone())) as Box<dyn VideoOutput>)
        });
        let gate = Arc::new(Gate::default());
        let pictures = setup.loader;
        let loader: FrameLoader = Arc::new(move |path, w, h, convert| {
            Ok(pictures(path, w, h)?.into_iter().map(|(rgb, seconds)| (convert(rgb), seconds)).collect())
        });
        let deps = Deps { open_camera: open, loader, locked: setup.locked, filter_probe: setup.filter, i420: true, pace: setup.pace, start: Arc::default() };
        (WaitScreen::new(deps, &gate), log, gate)
    }

    fn wait_for(what: impl Fn() -> bool, secs: f64) {
        let until = Instant::now() + Duration::from_secs_f64(secs);
        while !what() {
            assert!(Instant::now() < until, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn another_picture_comes_without_letting_go_of_the_camera() {
        let grey = |what: &Shown, w: u32, h: u32| Ok(vec![(Rgb { width: w, height: h, data: vec![what.words.parse().unwrap(); (w * h * 3) as usize] }, 0.05)]);
        let with = |words: &str| Shown { words: words.into(), ..Shown::default() };
        let (s, log, _g) = screen(Setup { loader: Arc::new(grey), ..Setup::default() });
        s.show(64, 36, &with("10"), false);
        wait_for(|| log.cams.lock().unwrap().first().is_some_and(|c| !c.sent.lock().unwrap().is_empty()), 5.0);
        s.show(64, 36, &with("200"), false);
        let cam = log.cams.lock().unwrap()[0].clone();
        wait_for(|| cam.sent.lock().unwrap().last().is_some_and(|f| f.data[0] > 150), 5.0);
        assert!(!cam.closed.load(Ordering::SeqCst) && log.cams.lock().unwrap().len() == 1);
        assert!(cam.sent.lock().unwrap().iter().all(|f| f.data[0] > 20), "nothing darker in between");
        s.stop();
    }

    #[test]
    fn one_of_ours_moves_only_while_somebody_watches() {
        let (s, log, _g) = screen(Setup { loader: Arc::new(|what: &Shown, w, h| Ok(load_frames(what, w, h))), pace: Pace { idle: Duration::from_millis(20), ..Pace::default() }, ..Setup::default() });
        s.show(320, 180, &Shown { screen: Some("lamp".into()), ..Shown::default() }, false);
        let pictures = || {
            let cams = log.cams.lock().unwrap();
            let mut sent: Vec<_> = cams.iter().flat_map(|c| c.sent.lock().unwrap().iter().map(|f| f.data.clone()).collect::<Vec<_>>()).collect();
            let all = sent.len();
            sent.dedup();
            (all, sent.len())
        };
        wait_for(|| pictures().0 > 4, 5.0);
        assert_eq!(pictures().1, 1);
        s.set_watched(true);
        wait_for(|| pictures().1 > 2, 5.0);
        s.stop();
    }

    #[test]
    fn holds_the_camera_until_stopped() {
        let (s, log, _g) = screen(Setup::default());
        s.show(64, 36, &Shown::default(), false);
        wait_for(|| log.sent(0) > 0, 2.0);
        assert_eq!(log.cams()[0].size, (64, 36));
        assert!(s.running());
        s.stop();
        assert!(log.cams()[0].closed.load(Ordering::SeqCst) && !s.running());
    }

    #[test]
    fn a_wait_screen_that_failed_to_prepare_starts_again_when_asked() {
        let calls = Arc::new(Mutex::new(0));
        let c = calls.clone();
        let loader: Loader = Arc::new(move |p, w, h| {
            *c.lock().unwrap() += 1;
            if *c.lock().unwrap() == 1 { Err("image unreadable for a moment".into()) } else { black(p, w, h) }
        });
        let (s, log, _g) = screen(Setup { loader, ..Setup::default() });
        s.show(64, 36, &Shown::default(), false);
        wait_for(|| !s.running(), 2.0);
        s.show(64, 36, &Shown::default(), false);
        wait_for(|| log.sent(0) > 0, 2.0);
        s.stop();
    }

    #[test]
    fn a_screen_stopped_while_its_picture_was_being_made_never_opens_the_camera() {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let (entered, inside) = std::sync::mpsc::channel::<()>();
        let entered = Mutex::new(entered);
        let loader: Loader = Arc::new(move |p, w, h| {
            let _ = entered.lock().unwrap().send(());
            let _ = gate.lock().unwrap().recv();
            black(p, w, h)
        });
        let (s, log, _g) = screen(Setup { loader, ..Setup::default() });
        s.show(64, 36, &Shown::default(), false);
        inside.recv_timeout(Duration::from_secs(5)).expect("the picture to be asked for");
        // Stop gives the thread a moment and leaves it to end by itself
        s.stop();
        release.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(log.attempts.lock().unwrap().is_empty(), "the stopped screen opened the camera: {:?}", log.attempts.lock().unwrap());
        assert!(log.cams().is_empty());
    }

    #[test]
    fn mirror_flips_the_screen_left_to_right() {
        let loader: Loader = Arc::new(|_p, w, h| {
            let mut data = vec![0u8; (w * h * 3) as usize];
            for y in 0..h {
                for x in 0..w / 2 {
                    let i = ((y * w + x) * 3) as usize;
                    data[i..i + 3].copy_from_slice(&[255, 255, 255]);
                }
            }
            Ok(vec![(Rgb { width: w, height: h, data }, STILL_PERIOD)])
        });
        let (s, log, _g) = screen(Setup { loader, ..Setup::default() });
        s.show(64, 36, &Shown::default(), true);
        wait_for(|| log.sent(0) > 0, 2.0);
        s.stop();
        let frame = log.cams()[0].sent.lock().unwrap()[0].clone();
        let (y, _, _) = frame.i420_planes().unwrap();
        let (left, right) = (y[0] as u32, y[63] as u32);
        assert!(left < right, "the white half is on the right now");
    }

    #[test]
    fn opens_at_the_size_a_reader_holds_the_camera_at() {
        let (s, log, _g) = screen(Setup { locked: Arc::new(|| Some((640, 480))), ..Setup::default() });
        s.show(64, 36, &Shown::default(), false);
        wait_for(|| log.sent(0) > 0, 2.0);
        s.stop();
        assert_eq!(log.cams()[0].size, (640, 480));
        assert_eq!(log.cams()[0].sent.lock().unwrap()[0].width, 640);
    }

    #[test]
    fn sends_the_cameras_own_format_prepared_once() {
        let (s, log, _g) = screen(Setup::default());
        s.show(64, 36, &Shown::default(), false);
        wait_for(|| log.sent(0) > 0, 2.0);
        s.stop();
        assert_eq!(log.cams()[0].fmt, PixelFormat::I420);
        assert_eq!(log.cams()[0].sent.lock().unwrap()[0].data.len(), 64 * 36 * 3 / 2);
    }

    // Windows' cameras here take I420 too
    #[test]
    fn odd_sizes_send_rgba() {
        let (s, log, _g) = screen(Setup::default());
        s.show(63, 36, &Shown::default(), false);
        wait_for(|| log.sent(0) > 0, 2.0);
        s.stop();
        assert_eq!(log.cams()[0].fmt, PixelFormat::Rgba);
    }

    #[test]
    fn sends_rarely_until_someone_watches() {
        let pace = Pace { idle: Duration::from_millis(300), ..Pace::default() };
        let (s, log, _g) = screen(Setup { pace, ..Setup::default() });
        s.show(8, 8, &Shown::default(), false);
        wait_for(|| log.sent(0) > 0, 2.0);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(log.sent(0), 1);
        s.set_watched(true);
        wait_for(|| log.sent(0) >= 3, 1.0);
        s.stop();
    }

    #[test]
    fn a_long_frame_is_sent_again_while_it_stays_up() {
        let loader: Loader = Arc::new(|_p, w, h| Ok(vec![(Rgb { width: w, height: h, data: vec![0; (w * h * 3) as usize] }, 10.0)]));
        let pace = Pace { refresh: Duration::from_millis(30), ..Pace::default() };
        let (s, log, _g) = screen(Setup { loader, pace, ..Setup::default() });
        s.show(8, 8, &Shown::default(), false);
        s.set_watched(true);
        wait_for(|| log.sent(0) >= 4, 2.0);
        s.stop();
    }

    #[test]
    fn sends_the_moment_an_app_opens_the_camera() {
        let polls = Arc::new(Mutex::new(0));
        let p = polls.clone();
        let filter: FilterProbe = Arc::new(move || {
            let p = p.clone();
            Some(Box::new(move || {
                let mut n = p.lock().unwrap();
                *n += 1;
                *n > 5
            }) as Box<dyn Fn() -> bool + Send>)
        });
        let pace = Pace { idle: Duration::from_secs(5), filter_poll: Duration::from_millis(10), ..Pace::default() };
        let (s, log, _g) = screen(Setup { filter: Some(filter), pace, ..Setup::default() });
        s.show(8, 8, &Shown::default(), false);
        wait_for(|| log.sent(0) >= 2, 1.0);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(log.sent(0), 2);
        assert_eq!(*polls.lock().unwrap(), 7, "then one look per idle send, not every 10 ms");
        s.stop();
    }

    #[test]
    fn a_filter_never_found_still_gets_the_idle_pace() {
        let filter: FilterProbe = Arc::new(|| Some(Box::new(|| false) as Box<dyn Fn() -> bool + Send>));
        let pace = Pace { idle: Duration::from_millis(100), filter_poll: Duration::from_millis(10), ..Pace::default() };
        let (s, log, _g) = screen(Setup { filter: Some(filter), pace, ..Setup::default() });
        s.show(8, 8, &Shown::default(), false);
        wait_for(|| log.sent(0) >= 3, 1.0);
        s.stop();
    }

    #[test]
    fn a_camera_that_wont_open_is_tried_again() {
        let pace = Pace { retry_open: Duration::from_millis(10), ..Pace::default() };
        let (s, log, _g) = screen(Setup { fail: 2, pace, ..Setup::default() });
        s.show(8, 8, &Shown::default(), false);
        wait_for(|| !log.cams().is_empty(), 2.0);
        s.stop();
        assert_eq!(log.attempts.lock().unwrap().len(), 3);
    }

    #[test]
    fn showing_the_same_thing_again_keeps_the_camera_open() {
        let (s, log, _g) = screen(Setup::default());
        s.show(8, 8, &Shown::default(), false);
        wait_for(|| !log.cams().is_empty(), 2.0);
        s.show(8, 8, &Shown::default(), false);
        assert_eq!(log.cams().len(), 1);
        s.show(16, 16, &Shown::default(), false);
        wait_for(|| log.cams().len() == 2, 2.0);
        s.stop();
        assert!(log.cams()[0].closed.load(Ordering::SeqCst));
        assert_eq!(log.cams()[1].size, (16, 16));
    }

    #[test]
    fn lets_go_for_a_driver_reload_and_takes_it_back() {
        let (s, log, gate) = screen(Setup::default());
        s.show(8, 8, &Shown::default(), false);
        wait_for(|| !log.cams().is_empty(), 2.0);
        {
            let _released = gate.release();
            assert!(log.cams()[0].closed.load(Ordering::SeqCst) && !s.running());
            s.show(8, 8, &Shown::default(), false);
            assert!(!s.running());
        }
        wait_for(|| log.cams().len() == 2, 2.0);
        s.stop();
    }

    #[test]
    fn a_stopped_screen_stays_stopped_after_a_reload() {
        let (s, log, gate) = screen(Setup::default());
        s.show(8, 8, &Shown::default(), false);
        wait_for(|| !log.cams().is_empty(), 2.0);
        s.stop();
        drop(gate.release());
        assert!(!s.running());
        assert_eq!(log.cams().len(), 1);
    }

    #[test]
    fn the_wait_screen_moves_to_a_camera_installed_while_it_runs() {
        let outdated = Arc::new(AtomicBool::new(false));
        let pace = Pace { idle: Duration::from_millis(30), ..Pace::default() };
        let (s, log, _g) = screen(Setup { pace, outdated: outdated.clone(), ..Setup::default() });
        s.show(8, 8, &Shown::default(), false);
        wait_for(|| !log.cams().is_empty(), 2.0);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(log.attempts.lock().unwrap().len(), 1, "the same kind: kept");
        outdated.store(true, Ordering::SeqCst);
        wait_for(|| log.cams().len() >= 2, 2.0);
        assert!(log.cams()[0].closed.load(Ordering::SeqCst));
        s.stop();
    }

    #[test]
    fn no_image_is_the_default_screen_at_the_camera_size() {
        let frames = load_frames(&Shown::default(), 320, 180);
        assert_eq!(frames.len(), 1);
        assert_eq!((frames[0].0.width, frames[0].0.height), (320, 180));
        assert_eq!(frames[0].0.data.len(), 320 * 180 * 3);
        assert_eq!(frames[0].1, STILL_PERIOD);
        // The lens is lavender in the middle and the corners are the window's background
        let (k, (cx, cy), _) = screen_layout(320, 180);
        let mid = (cy as usize * 320 + (cx + 130.0 * k) as usize) * 3;
        assert!(frames[0].0.data[mid + 2] > 150, "{:?}", &frames[0].0.data[mid..mid + 3]);
        assert_eq!(&frames[0].0.data[..3], &BG);
    }

    #[test]
    fn an_image_that_wont_load_falls_back_to_the_default() {
        let dir = telescope_core::testing::scratch_dir("wait");
        let bad = dir.join("bad.png");
        std::fs::write(&bad, b"not a picture").unwrap();
        let frames = load_frames(&own(&bad.to_string_lossy()), 64, 36);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, default_screen(64, 36));
        let frames = load_frames(&own(&dir.join("missing.gif").to_string_lossy()), 64, 36);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, default_screen(64, 36));
    }

    #[test]
    fn read_image_frames_is_empty_for_an_image_that_wont_load() {
        let dir = telescope_core::testing::scratch_dir("wait");
        let bad = dir.join("bad.png");
        std::fs::write(&bad, b"not an image").unwrap();
        assert!(read_image_frames(&bad.to_string_lossy(), 64, 36).is_empty());
        assert!(read_image_frames("/nonexistent/picture.png", 64, 36).is_empty());
    }

    #[test]
    fn a_big_photo_still_loads_fitted_to_the_camera() {
        let dir = telescope_core::testing::scratch_dir("wait");
        let path = dir.join("big.png");
        image::RgbImage::from_pixel(1000, 750, image::Rgb([200, 10, 10])).save(&path).unwrap();
        let frames = read_image_frames(&path.to_string_lossy(), 64, 36);
        assert_eq!(frames.len(), 1);
        let mid = ((18 * 64 + 32) * 3) as usize;
        assert_eq!(&frames[0].0.data[mid..mid + 3], &[200, 10, 10]);
        // 4:3 in a 16:9 box leaves the background at the sides
        assert_eq!(&frames[0].0.data[..3], &SURFACE_SUNK);
    }

    /// A small JPEG whose header claims w x h.
    fn jpeg_claiming(w: u16, h: u16) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut out).encode(&[90u8; 16 * 16 * 3], 16, 16, image::ExtendedColorType::Rgb8).unwrap();
        let at = out.windows(2).position(|p| p == [0xFF, 0xC0]).unwrap() + 5;
        out[at..at + 2].copy_from_slice(&h.to_be_bytes());
        out[at + 2..at + 4].copy_from_slice(&w.to_be_bytes());
        out
    }

    #[test]
    fn a_photo_claiming_a_size_nobody_could_hold_is_refused_before_decoding() {
        let dir = telescope_core::testing::scratch_dir("wait");
        let path = dir.join("claims.jpg");
        std::fs::write(&path, jpeg_claiming(30000, 30000)).unwrap();
        // Not unwrap_err: a picture that did load would be printed pixel by pixel
        let Err(why) = read_frames(&path.to_string_lossy(), 64, 36, FRAME_BUDGET, &|rgb| rgb) else { panic!("a 30000 x 30000 photo was decoded") };
        assert!(matches!(why, PictureError::TooBig), "{why}");
    }

    /// A GIF saying it's this big a side, with this many frames of one pixel, no colours of its own for them when `colours` is false.
    fn tiny_frames(side: u16, frames: usize, colours: bool) -> Vec<u8> {
        let mut out = b"GIF89a".to_vec();
        out.extend(side.to_le_bytes().iter().chain(&side.to_le_bytes()));
        out.extend(if colours { &[0x80, 0, 0, 0, 0, 0, 255, 255, 255][..] } else { &[0, 0, 0] });
        out.extend([0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 1, 0].repeat(frames));
        out.push(0x3b);
        out
    }

    /// try_image_frames for a file with these bytes, on a thread so one that never ends fails the test instead of hanging it.
    fn read_soon(name: &str, bytes: Vec<u8>) -> Result<Vec<(Rgb, f64)>, PictureError> {
        let path = telescope_core::testing::scratch_dir("wait").join(name);
        std::fs::write(&path, bytes).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(try_image_frames(&path.to_string_lossy(), 64, 36)));
        rx.recv_timeout(Duration::from_secs(60)).expect("the picture is never read to its end")
    }

    #[test]
    fn an_animation_over_the_memory_limit_isnt_read() {
        assert!(matches!(read_soon("huge.gif", tiny_frames(60_000, 2, true)), Err(PictureError::TooBig)));
    }

    #[test]
    fn a_very_long_animation_is_cut_off() {
        // The app's own limit is the same sum 64 times over
        assert_eq!(ANIMATION_BUDGET / LEAST_FRAME, 65_536);
        let most = 1024;
        let path = telescope_core::testing::scratch_dir("wait").join("long.gif");
        std::fs::write(&path, tiny_frames(8, most + 100, true)).unwrap();
        // Only a few hundred are kept, as in the app
        let frames = read_frames_up_to(&path.to_string_lossy(), 64, 36, (300 * 64 * 36 * 3, 1024 * LEAST_FRAME), &|rgb| rgb).unwrap();
        let played = frames.iter().map(|f| f.1).sum::<f64>() / MIN_GIF_PERIOD;
        assert_eq!(played.round() as usize, most);
    }

    #[test]
    fn a_damaged_animation_plays_up_to_the_damage() {
        assert!(matches!(read_soon("none.gif", tiny_frames(8, 3, false)), Err(PictureError::Unreadable(_))), "no frame of it can be read");
        let cut = WAIT_GIF.len() - 20;
        let frames = read_soon("cut.gif", WAIT_GIF[..cut].to_vec()).unwrap();
        assert_eq!(frames.len(), 2, "the frames before the end of what's there");
    }

    #[test]
    fn every_format_the_picker_offers_loads() {
        let dir = telescope_core::testing::scratch_dir("wait");
        // The picker lists the formats Qt reads in the Python app that this can read too
        for ext in ["bmp", "gif", "ico", "jpeg", "jpg", "pbm", "pgm", "png", "ppm", "tga", "webp"] {
            let path = dir.join(format!("pic.{ext}"));
            let img = image::RgbImage::from_pixel(32, 32, image::Rgb([200, 200, 200]));
            match ext {
                // These keep one channel
                "pbm" | "pgm" => image::DynamicImage::ImageRgb8(img).to_luma8().save(&path).unwrap(),
                // The icon decoder only takes the RGBA pictures real icon files hold
                "ico" => image::DynamicImage::ImageRgb8(img).to_rgba8().save(&path).unwrap(),
                _ => img.save(&path).unwrap(),
            }
            let frames = match read_frames(&path.to_string_lossy(), 64, 36, FRAME_BUDGET, &|rgb| rgb) {
                Ok(frames) => frames,
                Err(why) => panic!("{ext} didn't load: {why}"),
            };
            assert_eq!(frames.len(), 1, "{ext} gave {} pictures", frames.len());
            let mid = ((18 * 64 + 32) * 3) as usize;
            let got = frames[0].0.data[mid];
            assert!(got > 150, "{ext} came out as {got}");
            assert!(crate::wait_screen_plugin::PICKER_FORMATS.contains(&format!("*.{ext}")), "{ext} isn't in the picker");
        }
        assert!(crate::wait_screen_plugin::PICKER_FORMATS.contains("*.jfif"));
    }

    #[test]
    fn a_huge_photo_is_decoded_at_the_size_qt_would_be_asked_for() {
        // 12000 x 9000 on a 1920 x 1080 screen: 1920 x 1440, the screen's longest side on the longest side
        assert_eq!(reduced_decode_size(12000, 9000, 1920, QT_ALLOC_LIMIT), Some((1920, 1440)));
        assert_eq!(reduced_decode_size(9000, 12000, 1920, QT_ALLOC_LIMIT), Some((1440, 1920)));
        assert_eq!(reduced_decode_size(40000, 1000, 1920, QT_ALLOC_LIMIT), Some((1920, 48)));
        // 4000 x 3000 is 48 MB, under half the limit: decoded whole
        assert_eq!(reduced_decode_size(4000, 3000, 1920, QT_ALLOC_LIMIT), None);
        // Small enough for the screen already, however low the limit
        assert_eq!(reduced_decode_size(1920, 1080, 1920, 1000), None);
        assert_eq!(reduced_decode_size(5000, 4000, 1920, QT_ALLOC_LIMIT / 4), Some((1920, 1536)));
    }

    #[test]
    fn a_photo_over_the_limit_is_scaled_down_while_it_is_read() {
        let dir = telescope_core::testing::scratch_dir("wait");
        let path = dir.join("over.png");
        image::RgbImage::from_pixel(120, 60, image::Rgb([30, 60, 90])).save(&path).unwrap();
        let decoder = image::ImageReader::open(&path).unwrap().into_decoder().unwrap();
        // 120 x 60 x 4 is 28800 bytes, over half of a 20000 byte limit; the bound is 64 a side
        let img = decode_still(decoder, 64, 20_000).unwrap();
        assert_eq!((img.width(), img.height()), (64, 32));
        assert_eq!(img.to_rgb8().get_pixel(10, 10).0, [30, 60, 90]);
    }

    fn gif(path: &std::path::Path, frames: usize, delay_ms: u32) {
        let file = std::fs::File::create(path).unwrap();
        let mut enc = image::codecs::gif::GifEncoder::new(file);
        enc.set_repeat(image::codecs::gif::Repeat::Infinite).unwrap();
        for i in 0..frames {
            let img = image::RgbaImage::from_pixel(16, 9, image::Rgba([(i * 40) as u8, 0, 0, 255]));
            let delay = image::Delay::from_numer_denom_ms(delay_ms, 1);
            enc.encode_frame(image::Frame::from_parts(img, 0, 0, delay)).unwrap();
        }
    }

    // 8x4, three frames: red 100 ms, blue 300 ms, green 50 ms
    const WAIT_GIF: &[u8] = b"\x47\x49\x46\x38\x39\x61\x08\x00\x04\x00\x81\x00\x00\xff\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x21\xff\x0b\x4e\x45\x54\x53\x43\x41\x50\x45\x32\x2e\x30\x03\x01\x00\x00\x00\x21\xf9\x04\x00\x0a\x00\x00\x00\x2c\x00\x00\x00\x00\x08\x00\x04\x00\x00\x08\x0c\x00\x01\x08\x1c\x48\xb0\xa0\xc1\x83\x04\x03\x02\x00\x21\xf9\x04\x01\x1e\x00\x01\x00\x2c\x00\x00\x00\x00\x08\x00\x04\x00\x81\x00\x00\xff\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08\x0c\x00\x01\x08\x1c\x48\xb0\xa0\xc1\x83\x04\x03\x02\x00\x21\xf9\x04\x01\x05\x00\x01\x00\x2c\x00\x00\x00\x00\x08\x00\x04\x00\x81\x00\xff\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08\x0c\x00\x01\x08\x1c\x48\xb0\xa0\xc1\x83\x04\x03\x02\x00\x3b";
    // 8x4, two frames: red 100 ms, blue 300 ms
    const WAIT_WEBP: &[u8] = b"\x52\x49\x46\x46\x84\x00\x00\x00\x57\x45\x42\x50\x56\x50\x38\x58\x0a\x00\x00\x00\x02\x00\x00\x00\x07\x00\x00\x03\x00\x00\x41\x4e\x49\x4d\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00\x41\x4e\x4d\x46\x28\x00\x00\x00\x00\x00\x00\x00\x00\x00\x07\x00\x00\x03\x00\x00\x64\x00\x00\x02\x56\x50\x38\x4c\x0f\x00\x00\x00\x2f\x07\xc0\x00\x00\x07\x10\xfd\x8f\xfe\x07\x22\xa2\xff\x01\x00\x41\x4e\x4d\x46\x28\x00\x00\x00\x00\x00\x00\x00\x00\x00\x07\x00\x00\x03\x00\x00\x2c\x01\x00\x00\x56\x50\x38\x4c\x0f\x00\x00\x00\x2f\x07\xc0\x00\x00\x07\x10\xd1\xff\xfe\x07\x22\xa2\xff\x01\x00";

    fn wait_gif() -> String {
        let path = telescope_core::testing::scratch_dir("wait").join("wait.gif");
        std::fs::write(&path, WAIT_GIF).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn pixel(picture: &Rgb, y: u32, x: u32) -> [u8; 3] {
        let at = ((y * picture.width + x) * 3) as usize;
        picture.data[at..at + 3].try_into().unwrap()
    }

    #[test]
    fn an_animation_keeps_its_frames_and_timing_fitted_to_the_camera() {
        let frames = load_frames(&own(&wait_gif()), 16, 16);
        let seconds: Vec<f64> = frames.iter().map(|f| (f.1 * 1000.0).round() / 1000.0).collect();
        assert_eq!(seconds, [0.1, 0.3, (MIN_GIF_PERIOD * 1000.0).round() / 1000.0]);
        let red = &frames[0].0;
        assert_eq!((red.width, red.height, red.data.len()), (16, 16, 16 * 16 * 3));
        assert_eq!(pixel(red, 8, 8), [255, 0, 0], "the 8x4 image scaled to fit, centred");
        assert_ne!(pixel(red, 0, 8), [255, 0, 0], "letterboxed above and below");
    }

    // Not in Python's tests, but Qt plays an animated WebP the same way
    #[test]
    fn an_animated_webp_keeps_its_frames_and_timing() {
        let path = telescope_core::testing::scratch_dir("wait").join("wait.webp");
        std::fs::write(&path, WAIT_WEBP).unwrap();
        let frames = load_frames(&own(&path.to_string_lossy()), 16, 16);
        assert_eq!(frames.iter().map(|f| (f.1 * 1000.0).round() / 1000.0).collect::<Vec<_>>(), [0.1, 0.3]);
        assert_eq!(pixel(&frames[0].0, 8, 8), [255, 0, 0]);
        assert!(pixel(&frames[1].0, 8, 8)[2] > 250);
    }

    #[test]
    fn a_long_animation_is_thinned_to_the_memory_budget() {
        let path = wait_gif();
        // Room for two frames of three
        let frames = read_frames(&path, 16, 16, 16 * 16 * 3 * 2, &|rgb| rgb).unwrap();
        assert_eq!(frames.len(), 2);
        let total: f64 = frames.iter().map(|f| f.1).sum();
        assert_eq!((total * 1000.0).round(), ((0.1 + 0.3 + MIN_GIF_PERIOD) * 1000.0).round(), "same loop length");
    }

    // The budget counts what's kept, as vcam's len(frames) * frames[0].nbytes does: half the bytes fit twice the frames
    #[test]
    fn the_budget_counts_the_frames_as_they_are_kept() {
        let half = |rgb: Rgb| Rgb { data: rgb.data[..rgb.data.len() / 2].to_vec(), ..rgb };
        let frames = read_frames(&wait_gif(), 16, 16, 16 * 16 * 3 * 2, &half).unwrap();
        assert_eq!(frames.len(), 3);
    }

    // 41 frames at 1080p: Python keeps 11 as RGB and 21 as the I420 it sends on Linux, one over the budget by its own sums.
    // Here a twelfth of the size each way in a budget as much smaller, which is the same sum
    #[test]
    fn frames_for_the_camera_fit_the_budget_in_the_cameras_format() {
        let path = telescope_core::testing::scratch_dir("wait").join("long.gif");
        gif(&path, 41, 100);
        let path = path.to_string_lossy().into_owned();
        const BUDGET: usize = FRAME_BUDGET / 144;
        let loader: FrameLoader = Arc::new(|p, w, h, convert| Ok(read_frames(p.image.as_deref().unwrap(), w, h, BUDGET, convert).unwrap()));
        let job = ScreenJob {
            deps: Deps { open_camera: Arc::new(|_, _, _, _| Err("none".into())), loader, locked: Arc::new(|| None), filter_probe: None, i420: true, pace: Pace::default(), start: Arc::default() },
            shown: Mutex::new(((160, 90), own(&path), false)), changed: AtomicBool::new(false), watched: AtomicBool::new(false), leaving: AtomicBool::new(false), nudge: Nudge::default(),
        };
        let (fmt, frames) = job.prepare(160, 90).unwrap();
        assert_eq!((fmt, frames.len()), (PixelFormat::I420, 21));
        assert!((frames.iter().map(|f| f.1).sum::<f64>() - 4.1).abs() < 0.05, "the dropped frames' time goes to the ones kept");
        assert_eq!(read_frames(&path, 160, 90, BUDGET, &|rgb| rgb).unwrap().len(), 11);
    }

    // Frames are made in the camera's format as they're prepared
    #[test]
    fn frames_are_prepared_in_the_cameras_format_with_their_timing() {
        let loader: Loader = Arc::new(|_p, w, h| {
            let pic = Rgb { width: w, height: h, data: vec![9; (w * h * 3) as usize] };
            Ok(vec![(pic.clone(), 0.1), (pic, 0.3)])
        });
        let (s, _log, _g) = screen(Setup { loader, ..Setup::default() });
        let (fmt, frames) = s.held.job().prepare(8, 4).unwrap();
        assert_eq!(fmt, PixelFormat::I420);
        assert_eq!(frames.iter().map(|f| f.1).collect::<Vec<_>>(), [0.1, 0.3]);
        assert!(frames.iter().all(|f| f.0.frame().data.len() == 8 * 4 * 3 / 2));
    }

    /// A camera whose check for being outdated is the moment a stop lands: after the feed looked at the stop flag.
    struct StopsDuringCheck(Arc<Stop>, Arc<ScreenJob>);

    impl VideoOutput for StopsDuringCheck {
        fn send(&mut self, _frame: &Frame) -> Result<(), String> {
            Ok(())
        }
        fn size(&self) -> (u32, u32) {
            (4, 4)
        }
        fn device(&self) -> String {
            "fake".into()
        }
        fn outdated(&self) -> bool {
            self.0.set();
            self.1.wake();
            false
        }
    }

    #[test]
    fn a_stop_landing_between_the_check_and_the_wait_still_wakes_a_long_frame() {
        let deps = Deps {
            open_camera: Arc::new(|_, _, _, _| Err("none".into())), loader: Arc::new(|_, _, _, _| Err("none".into())),
            locked: Arc::new(|| None), filter_probe: None, i420: false, pace: Pace { idle: Duration::ZERO, ..Pace::default() }, start: Arc::default(),
        };
        let job = Arc::new(ScreenJob { deps, shown: Mutex::new((DEFAULT_SIZE, Shown::default(), false)), changed: AtomicBool::new(false), watched: AtomicBool::new(true), leaving: AtomicBool::new(false), nudge: Nudge::default() });
        let stop = Arc::new(Stop::default());
        let mut cam = StopsDuringCheck(stop.clone(), job.clone());
        let frames = vec![(Packed::new(&Frame::new(4, 4, PixelFormat::Rgba, vec![0; 64])), 10.0)];
        let started = Instant::now();
        job.feed(&mut cam, &frames, &stop).unwrap();
        assert!(started.elapsed() < Duration::from_secs(5), "slept out the frame's ten seconds");
    }

    #[test]
    fn a_packed_picture_comes_back_the_same_and_costs_little() {
        let picture = rgb_to_i420(&default_screen(1920, 1080).data, 1920, 1080, 3, false);
        let packed = Packed::new(&picture);
        let back = packed.frame();
        assert_eq!((back.width, back.height, back.format), (picture.width, picture.height, picture.format));
        assert!(back.data == picture.data);
        assert!(packed.data.len() * 10 < picture.data.len(), "{} bytes", packed.data.len());
        assert_eq!(packed.nbytes(), picture.data.len(), "the budget counts what it costs while the camera is read");
    }

    #[test]
    fn the_name_goes_under_the_lens_only_where_it_fits() {
        assert!(screen_layout(1920, 1080).2);
        assert!(!screen_layout(80, 60).2);
        let (k, (cx, _), _) = screen_layout(1920, 1080);
        assert_eq!(cx, 960.0);
        assert!((k - (1080.0 * 0.82 / 654.0)).abs() < 1e-4);
    }

    /// Where the lettering is: the (first row, last row, first column, last column) of what differs from the lens alone, in the
    /// rows of the name and then in the rows of the note under it.
    fn lettering(width: u32, height: u32) -> [Option<(usize, usize, usize, usize)>; 2] {
        let full = default_screen(width, height);
        let (k, centre, _) = screen_layout(width, height);
        let mut pm = tiny_skia::Pixmap::new(width, height).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(BG[0], BG[1], BG[2], 255));
        paint_lens(&mut pm, centre, k);
        let top = centre.1 + SCREEN_NAME_TOP * k;
        let (name_from, name_to) = (top as i64 - 5, (top + 74.0 * k) as i64 - 5);
        let mut boxes: [Option<(usize, usize, usize, usize)>; 2] = [None, None];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let i = y * width as usize + x;
                let differs = (0..3).any(|c| (full.data[i * 3 + c] as i32 - pm.data()[i * 4 + c] as i32).abs() > 30);
                let band = if (name_from..name_to).contains(&(y as i64)) { 0 } else if y as f32 > top { 1 } else { continue };
                if differs {
                    let b = boxes[band].get_or_insert((y, y, x, x));
                    *b = (b.0.min(y), b.1.max(y), b.2.min(x), b.3.max(x));
                }
            }
        }
        boxes
    }

    // Measured by painting vcam._default_screen with Qt (Inter Display Bold for the name, Inter for the note): the name's size is
    // the em, so its capital T stands cap-height tall above a baseline `ascent` under the top of the text box
    #[test]
    fn the_lettering_sits_where_qt_puts_it() {
        if telescope_core::text::font_named(&["InterDisplay-Bold.ttf"]).is_none() || telescope_core::text::font_named(&["Inter-Regular.ttf"]).is_none() {
            eprintln!("Inter is not installed: the Qt comparison is skipped");
            return;
        }
        // (size, name rows, name columns, note rows, note columns)
        let qt = [
            ((1280, 720), (564, 610, 526, 753), (623, 641, 550, 728)),
            ((1920, 1080), (847, 917, 791, 1129), (934, 963, 828, 1089)),
        ];
        for ((w, h), name, note) in qt {
            let [got_name, got_note] = lettering(w, h);
            for (what, got, want) in [("name", got_name, name), ("note", got_note, note)] {
                let got = got.unwrap_or_else(|| panic!("no {what} at {w}x{h}"));
                // Qt rounds each glyph advance to whole pixels here (default hinting), which shifts the ends by a pixel or two
                let (close, near) = (|a: usize, b: usize| a.abs_diff(b) <= 1, |a: usize, b: usize| a.abs_diff(b) <= 3);
                assert!(
                    close(got.0, want.0) && close(got.1, want.1) && near(got.2, want.2) && near(got.3, want.3),
                    "{what} at {w}x{h}: rows {}..{} columns {}..{}, Qt has rows {}..{} columns {}..{}",
                    got.0, got.1, got.2, got.3, want.0, want.1, want.2, want.3
                );
            }
        }
    }

    /// The animation's frames as the feed would time them on a made-up clock: each send takes send and each wake from a wait comes late after it. Each frame as (when it was due to start, when its send began), from the first, in ms.
    fn beats(seconds: f64, send: Duration, late: Duration, frames: usize) -> Vec<(f64, f64)> {
        let base = Instant::now();
        let (mut beat, mut now) = (Beat::default(), base);
        let mut out = Vec::new();
        for _ in 0..frames {
            let started = beat.start(now);
            out.push(((started - base).as_secs_f64() * 1000.0, (now - base).as_secs_f64() * 1000.0));
            now += send;
            now += beat.next(started, seconds, now) + late;
        }
        out
    }

    #[test]
    fn a_slow_send_does_not_slow_the_animation() {
        // 100 ms frames: each is due 100 ms after the one before, however long the send takes
        for send in [1, 20, 60, 99] {
            let beats = beats(0.1, Duration::from_millis(send), Duration::ZERO, 50);
            for (k, (due, began)) in beats.iter().enumerate() {
                assert!((due - k as f64 * 100.0).abs() < 0.01, "send {send} ms: frame {k} due at {due} ms");
                assert!((began - due).abs() < 0.01, "send {send} ms: frame {k} began at {began} ms");
            }
        }
    }

    #[test]
    fn timers_waking_a_little_late_do_not_add_up() {
        let beats = beats(1.0 / 15.0, Duration::from_millis(5), Duration::from_millis(2), 150);
        let (due, began) = beats[149];
        assert!((due - 149.0 * 1000.0 / 15.0).abs() < 0.01, "frame 149 due at {due} ms");
        assert!((began - due - 2.0).abs() < 0.01, "and began {} ms after that", began - due);
    }

    #[test]
    fn an_animation_far_behind_starts_over_instead_of_rushing_to_catch_up() {
        // A send taking 130 ms of a 100 ms frame: no frame starts before the one before is out, and none is more than half a frame late
        let beats = beats(0.1, Duration::from_millis(130), Duration::ZERO, 20);
        for pair in beats.windows(2) {
            assert!(pair[1].1 - pair[0].1 >= 130.0 - 0.01, "{pair:?}");
        }
        assert!(beats.iter().all(|(due, began)| began - due <= 50.0 + 0.01), "{beats:?}");
        assert!(beats[19].0 > 19.0 * 100.0, "it plays slower, which is all the camera allows");
    }

    #[test]
    fn a_wake_before_the_frame_is_due_starts_the_next_one_then() {
        let (mut beat, base) = (Beat::default(), Instant::now());
        beat.next(base, 0.1, base + Duration::from_millis(5));
        assert_eq!(beat.start(base + Duration::from_millis(40)), base + Duration::from_millis(40));
        assert_eq!(beat.start(base + Duration::from_millis(100)), base + Duration::from_millis(100));
        assert_eq!(beat.start(base + Duration::from_millis(130)), base + Duration::from_millis(100), "30 ms late is on time");
        assert_eq!(beat.start(base + Duration::from_millis(180)), base + Duration::from_millis(180), "80 ms late is a new start");
        beat.reset();
        assert_eq!(beat.start(base + Duration::from_millis(130)), base + Duration::from_millis(130));
    }

    /// A camera that takes this long over each send and notes when each began.
    struct SlowCam(Duration, Arc<Mutex<Vec<Instant>>>);

    impl VideoOutput for SlowCam {
        fn send(&mut self, _frame: &Frame) -> Result<(), String> {
            self.1.lock().unwrap().push(Instant::now());
            std::thread::sleep(self.0);
            Ok(())
        }
        fn size(&self) -> (u32, u32) {
            (4, 4)
        }
        fn device(&self) -> String {
            "fake".into()
        }
        fn outdated(&self) -> bool {
            false
        }
    }

    /// Plays an animation of frames each showing for seconds through a camera taking send_ms a send, for run_secs; the start of each send, in ms from the first.
    fn play(seconds: f64, send_ms: u64, run_secs: u64) -> Vec<f64> {
        let deps = Deps {
            open_camera: Arc::new(|_, _, _, _| Err("none".into())), loader: Arc::new(|_, _, _, _| Err("none".into())),
            locked: Arc::new(|| None), filter_probe: None, i420: false, pace: Pace::default(), start: Arc::default(),
        };
        let job = Arc::new(ScreenJob { deps, shown: Mutex::new((DEFAULT_SIZE, Shown::default(), false)), changed: AtomicBool::new(false), watched: AtomicBool::new(true), leaving: AtomicBool::new(false), nudge: Nudge::default() });
        let stop = Arc::new(Stop::default());
        let sends = Arc::new(Mutex::new(Vec::new()));
        let frames = vec![(Packed::new(&Frame::new(4, 4, PixelFormat::Rgba, vec![0; 64])), seconds), (Packed::new(&Frame::new(4, 4, PixelFormat::Rgba, vec![0; 64])), seconds)];
        let thread = {
            let (job, stop, sends) = (job.clone(), stop.clone(), sends.clone());
            std::thread::spawn(move || job.feed(&mut SlowCam(Duration::from_millis(send_ms), sends), &frames, &stop).unwrap())
        };
        std::thread::sleep(Duration::from_secs(run_secs));
        stop.set();
        job.wake();
        thread.join().unwrap();
        let sends = sends.lock().unwrap();
        sends.iter().map(|t| t.duration_since(sends[0]).as_secs_f64() * 1000.0).collect()
    }

    #[test]
    #[ignore]
    fn timing_bench_animation_speed() {
        // A 15 fps animation (the slowest a GIF plays) and a 30 fps one, through cameras taking 1, 5, 10 and 20 ms a send
        for seconds in [1.0 / 15.0, 1.0 / 30.0] {
            for send in [1, 5, 10, 20] {
                let at = play(seconds, send, 4);
                let n = at.len() - 1;
                let drift = at[n] - n as f64 * seconds * 1000.0;
                println!("{:.1} fps animation, send {send} ms: played at {:.2} fps, {drift:.0} ms behind its own timeline after {n} frames", 1.0 / seconds, n as f64 / (at[n] / 1000.0));
            }
        }
    }
}
