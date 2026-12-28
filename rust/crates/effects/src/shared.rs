//! What both cards need: reading numbers out of saved settings the way Python's float() does, and knowing when to dim until a
//! phone is paired.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use telescope_core::frame::{Frame, FrameContext};
use telescope_core::event::Event;
use telescope_core::host::{Host, Poster};
use telescope_core::media::Media;
use telescope_core::py;
pub use telescope_core::controls::Paired;
use telescope_core::time::monotonic_ns;

/// The person mask of this frame as a picture of its own size, when the stream has one that fits.
pub(crate) fn mask_of(ctx: &dyn FrameContext, frame: &Frame) -> Option<crate::imgops::Gray> {
    let m = mask_shared(ctx, frame)?;
    Some(crate::imgops::Gray { w: frame.width as usize, h: frame.height as usize, data: m.to_vec() })
}

/// The mask made at w x h in the first place, for a step that only looks at a small picture: the full-size one is never built or copied.
pub(crate) fn mask_small(ctx: &dyn FrameContext, frame: &Frame, w: usize, h: usize) -> Option<crate::imgops::Gray> {
    let m = ctx.person_mask_at(frame, w, h)?;
    (m.len() == w * h).then(|| crate::imgops::Gray { w, h, data: m.to_vec() })
}

/// The same mask without copying it. The vision service hands out one Arc for as long as the mask hasn't changed, so a step can
/// tell an unchanged mask by `Arc::ptr_eq` and keep what it worked out from it (holding the Arc, so the address can't be reused).
pub(crate) fn mask_shared(ctx: &dyn FrameContext, frame: &Frame) -> Option<Arc<Vec<u8>>> {
    let m = ctx.person_mask(frame)?;
    (m.len() == (frame.width * frame.height) as usize).then_some(m)
}

/// Cut-out demand by stream and owner, shared with frame steps so requests take effect without rebuilding them.
#[derive(Clone, Default)]
pub struct Wanted(Arc<Mutex<HashMap<String, HashSet<String>>>>);

impl Wanted {
    /// Legacy requests share an owner; built-in consumers use set_by.
    pub fn set(&self, source_id: &str, on: bool) -> (bool, bool) {
        self.set_by("", source_id, on)
    }

    /// Updates one owner's request, returning whether aggregate demand changed and whether all streams are unwanted.
    pub fn set_by(&self, owner: &str, source_id: &str, on: bool) -> (bool, bool) {
        let mut set = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let before = set.contains_key(source_id);
        if on {
            set.entry(source_id.to_string()).or_default().insert(owner.to_string());
        } else if let Some(owners) = set.get_mut(source_id) {
            owners.remove(owner);
            if owners.is_empty() {
                set.remove(source_id);
            }
        }
        (before != set.contains_key(source_id), set.is_empty())
    }

    pub fn has(&self, source_id: &str) -> bool {
        self.0.lock().is_ok_and(|set| set.contains_key(source_id))
    }

    pub fn any(&self) -> bool {
        self.0.lock().is_ok_and(|set| !set.is_empty())
    }
}

/// Reads a picture file (a PNG, JPEG, WebP or BMP) into a frame. The binary makes one from its Media.
pub type PictureReader = Arc<dyn Fn(&str) -> Result<Frame, String> + Send + Sync>;

/// pictures.read_picture: a file's picture through this Media, or why not.
pub fn picture_reader(media: Arc<dyn Media>) -> PictureReader {
    Arc::new(move |path| media.decode_picture(&std::fs::read(path).map_err(|e| e.to_string())?))
}

/// How long settings wait for a file they name. Windows takes 20 s to give up on a network drive that's away, and the window waits with it.
pub(crate) const FILE_WAIT: Duration = Duration::from_millis(300);

/// What `read` gives, on a thread that is waited for this long at most. None when it takes longer, and `later` then gets it there. One that panics or has no thread gives the default.
pub(crate) fn read_soon<T: Default + Send + 'static>(name: &str, wait: Duration, read: impl FnOnce() -> T + Send + 'static, later: impl FnOnce(T) + Send + 'static) -> Option<T> {
    // Nothing is kept in the channel, so what comes too late for it isn't lost
    let (hand, taken) = mpsc::sync_channel(0);
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_or_default();
        if let Err(mpsc::SendError(got)) = hand.send(got) {
            later(got);
        }
    });
    if let Err(e) = spawned {
        log::warn!("Couldn't start reading a saved file: {e}");
    }
    if wait.is_zero() {
        return None;
    }
    match taken.recv_timeout(wait) {
        Ok(got) => Some(got),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
        Err(mpsc::RecvTimeoutError::Disconnected) => Some(T::default()),
    }
}

/// How a file stays known while a stream uses it: what hands it out again, for as long as somebody has it.
type Lend<T> = Box<dyn Fn() -> Option<T> + Send>;

struct LateFile<T> {
    path: String,
    reading: bool,
    /// The cameras that need it, while it's read.
    waiting: Vec<String>,
    /// What came, until those cameras have it: None for one that can't be read.
    came: Option<Option<T>>,
    lend: Lend<T>,
}

/// The files cameras behind the panels need, shared by a plugin and its copies. A copy never waits for one, since the window would wait with it: a thread
/// reads it and posts to the plugin, which has that camera's picture made again.
pub(crate) struct LateFiles<T> {
    files: Arc<Mutex<Vec<LateFile<T>>>>,
    lend: fn(&T) -> Lend<T>,
    pub poster: Option<Arc<dyn Poster>>,
    /// The camera of the copy that has this. None in the plugin itself.
    camera: Option<String>,
}

const LATE_READ: &str = "late_read";
const LATE_DONE: &str = "late_done";
/// So many files stay known.
const LATE_KEPT: usize = 4;

impl<T> Clone for LateFiles<T> {
    fn clone(&self) -> Self {
        LateFiles { files: self.files.clone(), lend: self.lend, poster: self.poster.clone(), camera: self.camera.clone() }
    }
}

impl<T: Clone + Send + 'static> LateFiles<T> {
    pub fn new(lend: fn(&T) -> Lend<T>) -> LateFiles<T> {
        LateFiles { files: Arc::default(), lend, poster: None, camera: None }
    }

    /// The same for a copy at this camera.
    pub fn at(&self, camera: &str) -> LateFiles<T> {
        LateFiles { camera: Some(camera.into()), ..self.clone() }
    }

    pub fn is_copy(&self) -> bool {
        self.camera.is_some()
    }

    fn lock(files: &Mutex<Vec<LateFile<T>>>) -> std::sync::MutexGuard<'_, Vec<LateFile<T>>> {
        files.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What is in the file (None: it can't be read), or None while it's still read, which the camera hears of.
    pub fn get(&self, path: &str, read: impl FnOnce() -> Option<T> + Send + 'static) -> Option<Option<T>> {
        let (Some(poster), Some(camera)) = (self.poster.clone(), self.camera.clone()) else { return Some(read()) };
        let mut files = Self::lock(&self.files);
        if let Some(at) = files.iter().position(|f| f.path == path) {
            let file = &mut files[at];
            if file.reading {
                if !file.waiting.contains(&camera) {
                    file.waiting.push(camera);
                }
                return None;
            }
            if let Some(known) = file.came.clone().or_else(|| (file.lend)().map(Some)) {
                return Some(known);
            }
            files.remove(at);
        }
        files.push(LateFile { path: path.into(), reading: true, waiting: vec![camera], came: None, lend: Box::new(|| None) });
        drop(files);
        let (files, lend, file) = (self.files.clone(), self.lend, path.to_string());
        let spawned = std::thread::Builder::new().name("late-file".into()).spawn(move || {
            let came = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_or_default();
            let mut cameras = Vec::new();
            if let Some(f) = Self::lock(&files).iter_mut().find(|f| f.path == file) {
                f.reading = false;
                f.lend = came.as_ref().map_or_else(|| Box::new(|| None) as Lend<T>, lend);
                f.came = Some(came);
                cameras = std::mem::take(&mut f.waiting);
            }
            cameras.into_iter().for_each(|camera| poster.post(LATE_READ, json!({"camera": camera})));
        });
        if let Err(e) = spawned {
            log::warn!("Couldn't start reading a saved file: {e}");
            Self::lock(&self.files).retain(|f| f.path != path);
            return Some(None);
        }
        None
    }

    /// The plugin has this file itself, so a copy doesn't read it again.
    pub fn know(&self, path: &str, it: &T) {
        let mut files = Self::lock(&self.files);
        if self.is_copy() || path.is_empty() || files.iter().any(|f| f.path == path && f.reading) {
            return;
        }
        files.retain(|f| f.path != path);
        files.push(LateFile { path: path.into(), reading: false, waiting: Vec::new(), came: None, lend: (self.lend)(it) });
        while files.len() > LATE_KEPT {
            let Some(oldest) = files.iter().position(|f| !f.reading) else { break };
            files.remove(oldest);
        }
    }

    /// For the plugin's own on_event.
    pub fn on_event(&self, host: &mut dyn Host, name: &str, event: &Event) {
        match event {
            Event::Posted { owner, token, data } if owner == name && token == LATE_READ => {
                host.redo_elsewhere(data["camera"].as_str().unwrap_or(""));
                host.schedule(2000, LATE_DONE);
            }
            // The streams have it by now. One that couldn't be read is tried again the next time
            Event::TimerFired { owner, token } if owner == name && token == LATE_DONE => Self::lock(&self.files).retain_mut(|f| {
                f.came = None;
                f.reading || (f.lend)().is_some()
            }),
            _ => {}
        }
    }
}

/// Known for as long as a stream's step holds it.
pub(crate) fn while_used<T: Send + Sync + 'static>(it: &Arc<T>) -> Lend<Arc<T>> {
    let used = Arc::downgrade(it);
    Box::new(move || used.upgrade())
}

/// The same for a frame, by its pixels.
pub(crate) fn frame_while_used(frame: &Frame) -> Lend<Frame> {
    let (used, mut rest) = (Arc::downgrade(&frame.data), frame.clone());
    rest.data = Arc::default();
    Box::new(move || {
        let mut frame = rest.clone();
        frame.data = used.upgrade()?;
        Some(frame)
    })
}

/// Known until others take its place, for what no step holds.
pub(crate) fn kept<T: Send + Sync + 'static>(it: &Arc<T>) -> Lend<Arc<T>> {
    let it = it.clone();
    Box::new(move || Some(it.clone()))
}

/// A reader for a plugin made without a Media: every picture fails to open.
pub fn no_pictures() -> PictureReader {
    Arc::new(|_| Err("no picture reader".into()))
}

/// A card's properties with more of them added, which win over the first.
pub(crate) fn with_props(mut props: Value, more: Value) -> Value {
    if let (Value::Object(all), Value::Object(more)) = (&mut props, more) {
        all.extend(more);
    }
    props
}

/// The stream on the main virtual camera, and its size once that's known.
pub(crate) fn main_stream(host: &dyn Host) -> (Option<String>, Option<(u32, u32)>) {
    host.stream_on_camera(0).map_or((None, None), |(id, w, h)| (Some(id), w.zip(h).filter(|&(w, h)| w > 0 && h > 0)))
}

/// A small copy of a picture for a control to show: at most this many columns wide.
pub(crate) fn thumb_of(rgb: &crate::cpu::Rgb, columns: usize) -> Frame {
    let small = crate::scopes::shrink(rgb, columns);
    let mut data = Vec::with_capacity(small.w * small.h * 4);
    for p in small.data.as_chunks::<3>().0 {
        data.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    Frame::new(small.w as u32, small.h as u32, telescope_core::frame::PixelFormat::Rgba, data)
}

/// The same for a frame, empty when it can't be read.
pub(crate) fn picture_thumb(frame: &Frame, columns: usize) -> Frame {
    match crate::cpu::Rgb::from_frame(frame) {
        Some(rgb) => thumb_of(&rgb, columns),
        None => Frame::new(0, 0, telescope_core::frame::PixelFormat::Rgba, Vec::new()),
    }
}

/// A colour as "#rrggbb".
pub fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// A hue, saturation and brightness (each 0 to 1, the hue going once round the wheel) as a colour's red, green, blue.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let (h, s, v) = (h.clamp(0.0, 1.0), s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    // the red end and the violet end are one colour: 1.0 is the same as 0.0
    let sector = (h * 6.0) % 6.0;
    let (i, f) = (sector.floor(), sector - sector.floor());
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i as u8 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    [r, g, b].map(|c| (c * 255.0).round() as u8)
}

/// A colour's hue, saturation and brightness, each 0 to 1. A grey has no hue and a black no saturation either: `keep` is what
/// they get then, so the pad's handle stays where the person left it when they drag to a corner.
pub fn rgb_to_hsv(rgb: [u8; 3], keep: (f32, f32)) -> (f32, f32, f32) {
    let [r, g, b] = rgb.map(|c| c as f32 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let delta = max - min;
    if max <= 0.0 {
        return (keep.0, keep.1, 0.0);
    }
    let s = delta / max;
    if delta <= 0.0 {
        return (keep.0, s, max);
    }
    let sector = if max == r { ((g - b) / delta).rem_euclid(6.0) } else if max == g { (b - r) / delta + 2.0 } else { (r - g) / delta + 4.0 };
    (sector / 6.0, s, max)
}

/// A colour typed as hex, with or without a leading "#", in any case and with spaces round it: "#rrggbb", the short "#rgb", or either
/// with an alpha on the end ("#rrggbbaa", "#rgba"), which is dropped. Anything else is None.
pub fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text).trim();
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let pair = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
    let one = |i: usize| u8::from_str_radix(&digits[i..i + 1], 16).ok().map(|n| n * 17);
    match digits.len() {
        6 | 8 => Some([pair(0)?, pair(2)?, pair(4)?]),
        3 | 4 => Some([one(0)?, one(1)?, one(2)?]),
        _ => None,
    }
}

/// A saved number held to lo..hi; the default for anything that isn't one (and for NaN). A hand-edited or damaged value
/// becomes the default instead of breaking every frame.
pub fn number_in(value: Option<&Value>, default: f64, lo: f64, hi: f64) -> f64 {
    match value.and_then(py::float) {
        Some(v) if !v.is_nan() => v.clamp(lo, hi),
        _ => default,
    }
}

/// secrets.token_urlsafe(18): 24 characters of the URL-safe alphabet, the token in a link to a page this computer serves.
pub(crate) fn new_token() -> String {
    use base64::Engine;
    use ring::rand::SecureRandom;
    let mut bytes = [0u8; 18];
    if ring::rand::SystemRandom::new().fill(&mut bytes).is_err() {
        // No randomness from the system: the clock and the process make a link nobody could guess from outside the house
        let seed = monotonic_ns() ^ ((std::process::id() as u64) << 32);
        bytes.iter_mut().enumerate().for_each(|(i, b)| *b = (seed.rotate_left(i as u32 * 7) >> 3) as u8);
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// A link's token as a plugin takes it back from its settings: 16 to 64 characters of the URL-safe alphabet.
pub(crate) fn token_ok(token: &str) -> bool {
    (16..=64).contains(&token.chars().count()) && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// hmac.compare_digest
pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cut_out_requests_are_idempotent_and_independent_by_owner_and_stream() {
        for (first, second) in [("composite", "spout_send"), ("spout_send", "composite")] {
            let wanted = Wanted::default();
            let step = wanted.clone();
            assert_eq!(wanted.set_by(first, "phone", true), (true, false));
            assert_eq!(wanted.set_by(first, "phone", true), (false, false));
            assert_eq!(wanted.set_by(second, "phone", true), (false, false));
            wanted.set_by(first, "other", true);
            assert_eq!(wanted.set_by(first, "phone", false), (false, false));
            assert!(step.has("phone"));
            assert_eq!(wanted.set_by(second, "phone", false), (true, false));
            assert!(!step.has("phone"));
            assert!(step.has("other"));
            assert_eq!(wanted.set_by(first, "other", false), (true, true));
            assert!(!step.any());
        }
    }

    #[test]
    fn a_saved_number_is_held_to_its_range() {
        assert_eq!(number_in(Some(&json!(99)), 1.0, 0.0, 2.0), 2.0);
        assert_eq!(number_in(Some(&json!("hot")), 1.0, 0.0, 2.0), 1.0);
        assert_eq!(number_in(None, 1.0, 0.0, 2.0), 1.0);
        assert_eq!(number_in(Some(&json!("nan")), 1.0, 0.0, 2.0), 1.0);
    }

    #[test]
    fn every_colour_comes_back_from_the_pad_unchanged() {
        // a colour as the pad's three numbers and back is the colour it was
        for r in (0..=255).step_by(15) {
            for g in (0..=255).step_by(17) {
                for b in (0..=255).step_by(15) {
                    let rgb = [r as u8, g as u8, b as u8];
                    let (h, s, v) = rgb_to_hsv(rgb, (0.0, 0.0));
                    assert_eq!(hsv_to_rgb(h, s, v), rgb, "{rgb:?} through {h} {s} {v}");
                }
            }
        }
    }

    #[test]
    fn the_pad_and_the_strip_make_the_colours_they_show() {
        assert_eq!(hsv_to_rgb(0.0, 1.0, 1.0), [255, 0, 0]);
        assert_eq!(hsv_to_rgb(1.0 / 3.0, 1.0, 1.0), [0, 255, 0]);
        assert_eq!(hsv_to_rgb(2.0 / 3.0, 1.0, 1.0), [0, 0, 255]);
        assert_eq!(hsv_to_rgb(1.0, 1.0, 1.0), [255, 0, 0], "the strip's two ends are one colour");
        assert_eq!(hsv_to_rgb(0.4, 0.0, 1.0), [255, 255, 255]);
        assert_eq!(hsv_to_rgb(0.4, 1.0, 0.0), [0, 0, 0]);
        assert_eq!(hsv_to_rgb(0.5, 0.5, 0.5), [64, 128, 128]);
    }

    #[test]
    fn a_grey_or_a_black_keeps_the_hue_and_saturation_it_had() {
        assert_eq!(rgb_to_hsv([128, 128, 128], (0.7, 0.9)), (0.7, 0.0, 128.0 / 255.0));
        assert_eq!(rgb_to_hsv([0, 0, 0], (0.7, 0.9)), (0.7, 0.9, 0.0));
        assert_eq!(rgb_to_hsv([255, 0, 0], (0.7, 0.9)), (0.0, 1.0, 1.0));
    }

    #[test]
    fn typed_hex_is_read_loosely() {
        assert_eq!(parse_hex("#1E2228"), Some([0x1e, 0x22, 0x28]));
        assert_eq!(parse_hex(" 1e2228 "), Some([0x1e, 0x22, 0x28]));
        assert_eq!(parse_hex("#f80"), Some([0xff, 0x88, 0x00]));
        for bad in ["", "#", "12345", "1234567", "gg0000", "#12 456", "é12345"] {
            assert_eq!(parse_hex(bad), None, "{bad:?}");
        }
    }
}

#[cfg(test)]
mod small_mask_tests {
    use super::*;

    /// Has a mask only at the size asked for, and notes the sizes.
    struct Small(Mutex<Vec<(usize, usize)>>);

    impl FrameContext for Small {
        fn source_id(&self) -> &str {
            ""
        }
        fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
            self.0.lock().unwrap().push((0, 0));
            None
        }
        fn person_mask_at(&self, _frame: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
            self.0.lock().unwrap().push((w, h));
            Some(Arc::new(vec![200; w * h]))
        }
        fn colour_preview(&self, frame: &Frame) -> Frame {
            frame.clone()
        }
    }

    #[test]
    fn a_small_mask_is_made_small_and_the_full_size_one_is_never_asked_for() {
        let ctx = Small(Mutex::new(Vec::new()));
        let frame = Frame::dark(1920, 1080, telescope_core::frame::PixelFormat::I420);
        let m = mask_small(&ctx, &frame, 160, 90).unwrap();
        assert_eq!((m.w, m.h, m.data.len(), m.data[0]), (160, 90, 160 * 90, 200));
        assert_eq!(*ctx.0.lock().unwrap(), [(160, 90)]);
    }

    /// Hands out the same Arc at each size, as the vision service's cache does.
    struct Cached(Vec<((usize, usize), Arc<Vec<u8>>)>);

    impl FrameContext for Cached {
        fn source_id(&self) -> &str {
            ""
        }
        fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
            self.person_mask_at(frame, frame.width as usize, frame.height as usize)
        }
        fn person_mask_at(&self, _frame: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
            self.0.iter().find(|(size, _)| *size == (w, h)).map(|(_, m)| m.clone())
        }
        fn colour_preview(&self, frame: &Frame) -> Frame {
            frame.clone()
        }
    }

    #[test]
    #[ignore = "timing bench: cargo test --release -p telescope-effects --lib auto_grade_mask_cost -- --ignored --nocapture"]
    fn auto_grade_mask_cost() {
        for (w, h) in [(1920usize, 1080usize), (3840, 2160)] {
            let (sw, sh) = (160, 90);
            let ctx = Cached(vec![((w, h), Arc::new(vec![180; w * h])), ((sw, sh), Arc::new(vec![180; sw * sh]))]);
            let frame = Frame::dark(w as u32, h as u32, telescope_core::frame::PixelFormat::I420);
            let time = |f: &dyn Fn()| {
                f();
                let t = std::time::Instant::now();
                for _ in 0..50 {
                    f();
                }
                t.elapsed().as_secs_f64() * 1000.0 / 50.0
            };
            let old = time(&|| { std::hint::black_box(mask_of(&ctx, &frame).map(|m| m.shrink(sw, sh))); });
            let new = time(&|| { std::hint::black_box(mask_small(&ctx, &frame, sw, sh)); });
            println!("auto grade mask {w}x{h}: old {old:.3} ms, new {new:.3} ms a measured frame");
        }
    }
}
