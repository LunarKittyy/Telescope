//! The Wait screen plugin: what the virtual camera shows while nothing streams. The picture itself is drawn and held on
//! the camera by wait_screen.rs; this decides when, at what size and which picture, and holds the settings and the card.
//!
//! Holds the camera from app start to quit except while a stream has it (a stream with the camera off doesn't). The size follows
//! the stream (the Setup canvas, or the size the last stream opened at) so a call that's already watching keeps working when the
//! phone takes over. The extra cameras the Cameras window sets up show it too while nothing streams to them. Another plugin can also ask
//! for it in place of the shown stream's picture (cover_requested on the bus) or of any streams' (streams_cover_requested).

use telescope_core::i18n::Fields;
use crate::convert::rgb_to_i420;
use crate::drawn::Drawn;
use crate::wait_screen::{self, Loader, PictureError, Rgb, DEFAULT_SIZE};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::event::Event;
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, PixelFormat, Touch};
use telescope_core::host::{FileDialog, FileDialogKind, Host, Poster, RequestId};
use telescope_core::i18n::{n_, tr, tr_ctx};
use telescope_core::image::{fit_frame, frame_rgb, soft_patches};
use telescope_core::output::{Held, Outputs, Shown, WaitScreen};
use telescope_core::own_pictures::{full_text, id_of, path_of, Lookup, Missing, OwnPictures};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo};
use telescope_core::start::wait::{screen, SCREENS};
use telescope_core::time::monotonic_ns;
use telescope_core::ui::{SettingsSection, SlintSource, UiEvent, UiSpec};

pub const NAME: &str = "wait_screen";
const UI: &str = include_str!("../ui/wait_screen.slint");
/// The picture in the card is this wide, and as tall as the camera's shape makes it.
const PREVIEW_W: u32 = 384;
/// The copy of the chosen image, next to the config.
const KEPT_PREFIX: &str = "wait_screen-";
/// The tile of the default screen in the window that picks a picture.
const DEFAULT_TILE: &str = "wait:telescope";
/// What the tiles of the others start with, before the screen's id.
const OURS: &str = "wait:";
/// Someone stopped typing the line on it.
const TYPED: &str = "words-typed";
/// How long nobody has to type before the cameras show it.
const TYPING: u64 = 500;
/// The longest line that is kept, which already is small print on every screen.
const LONGEST_LINE: usize = 100;
/// A stand-in that couldn't be made is tried again this long after, not on every frame.
const RETRY: Duration = Duration::from_secs(10);
/// The picture in the card, when it's an animation, moves on.
const TICK: &str = "preview-tick";
/// What a post says when a cover has been made.
const COVER_MADE: &str = "cover-made";
/// What a thread posts when it has read a picture for the card.
const PICTURE_READ: &str = "picture-read";
const LOOKED: &str = "own-pictures-looked";
/// What an extra camera's watch posts, with the slot after it.
const WATCHED_SLOT: &str = "watched:";
/// The formats the pictures can be loaded from, as the file dialog lists them: the ones Qt reads in the Python app that this can too.
pub(crate) const PICKER_FORMATS: &str = "*.bmp *.gif *.ico *.jfif *.jpeg *.jpg *.pbm *.pgm *.png *.ppm *.tga *.webp";

// ── In place of the stream's picture ──────────────────────────────────

/// What a made stand-in is for: a picture at a size, in the format the stream's frames have, mirrored or not.
#[derive(Clone, Debug, PartialEq)]
struct CoverKey {
    size: (u32, u32),
    format: PixelFormat,
    what: Shown,
    mirror: bool,
}

/// The pictures of one stand-in with how long each shows, and how long they take all together.
struct Cover {
    frames: Vec<(Frame, f64)>,
    total: f64,
    /// One of ours, which moves as it does on the camera.
    drawn: Option<Mutex<Drawn>>,
}

impl Cover {
    /// The picture showing `seconds` into the animation, which repeats.
    fn at(&self, seconds: f64) -> Frame {
        if let Some(drawn) = &self.drawn {
            return drawn.lock().unwrap_or_else(|e| e.into_inner()).at(seconds).clone();
        }
        let mut at = if self.total > 0.0 { seconds % self.total } else { 0.0 };
        for (frame, shown) in &self.frames {
            if at < *shown {
                return frame.clone();
            }
            at -= shown;
        }
        self.frames[self.frames.len() - 1].0.clone()
    }
}

/// A stand-in asked for this lately is on a stream now: each frame asks for it.
const SHOWING: Duration = Duration::from_secs(2);

#[derive(Default)]
struct CoverCache {
    /// The stand-ins made and when each was last asked for, the newest last: this picture's last two sizes are kept, and all that streams are showing.
    made: Vec<(CoverKey, Arc<Cover>, Instant)>,
    /// Keys a thread is making pictures for.
    loading: Vec<CoverKey>,
    /// When each key's pictures last couldn't be made.
    failed: Vec<(CoverKey, Instant)>,
}

/// An RGB picture as a frame in the stream's format and mirrored or not; None for a format nothing can be drawn in.
fn picture_in(rgb: &Rgb, format: PixelFormat, mirror: bool) -> Option<Frame> {
    Some(match format {
        PixelFormat::I420 => rgb_to_i420(&rgb.data, rgb.width, rgb.height, 3, mirror),
        PixelFormat::Nv12 => {
            let i420 = rgb_to_i420(&rgb.data, rgb.width, rgb.height, 3, mirror);
            let luma = rgb.width as usize * rgb.height as usize;
            let (y, chroma) = i420.data.split_at(luma);
            let (u, v) = chroma.split_at(chroma.len() / 2);
            let mut data = y.to_vec();
            data.extend(u.iter().zip(v).flat_map(|(u, v)| [*u, *v]));
            Frame::new(rgb.width, rgb.height, PixelFormat::Nv12, data)
        }
        PixelFormat::Rgba => Frame::new(rgb.width, rgb.height, PixelFormat::Rgba, wait_screen::rgba(rgb, mirror)),
        PixelFormat::Bgra => {
            let mut data = wait_screen::rgba(rgb, mirror);
            data.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
            Frame::new(rgb.width, rgb.height, PixelFormat::Bgra, data)
        }
        _ => return None,
    })
}

/// The stand-ins, made on threads of their own: a long animation takes a while to load, and the stream never waits for it.
pub struct Covers {
    loader: Loader,
    /// How long after a stream last asked for a stand-in it still counts as showing it.
    showing: Duration,
    cache: Mutex<CoverCache>,
    /// Told whenever a cover has been made, so a stream that stalled on the stand-in can show it.
    on_made: Mutex<Option<Arc<dyn Poster>>>,
}

impl Covers {
    fn new(loader: Loader) -> Arc<Covers> {
        Arc::new(Covers { loader, showing: SHOWING, cache: Mutex::new(CoverCache::default()), on_made: Mutex::new(None) })
    }

    fn tell_when_made(&self, poster: Arc<dyn Poster>) {
        *self.on_made.lock().unwrap_or_else(|e| e.into_inner()) = Some(poster);
    }

    fn find(&self, key: &CoverKey) -> Option<Arc<Cover>> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.made.iter_mut().find(|(k, ..)| k == key).map(|(_, cover, asked)| {
            *asked = Instant::now();
            cover.clone()
        })
    }

    /// What a stream like this one showed until a moment ago, while what is to be shown now is still being made.
    fn latest(&self, size: (u32, u32), format: PixelFormat) -> Option<Arc<Cover>> {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let showing = |(k, _, asked): &&mut (CoverKey, Arc<Cover>, Instant)| (k.size, k.format) == (size, format) && asked.elapsed() < self.showing;
        cache.made.iter_mut().filter(showing).max_by_key(|(.., asked)| *asked).map(|(_, cover, asked)| {
            *asked = Instant::now();
            cover.clone()
        })
    }

    /// Starts making the pictures for key, unless they are, or are being, or couldn't be a moment ago.
    fn make(self: &Arc<Self>, key: CoverKey) {
        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.made.iter().any(|(k, ..)| *k == key) || cache.loading.contains(&key) {
                return;
            }
            if cache.failed.iter().any(|(k, at)| *k == key && at.elapsed() < RETRY) {
                return;
            }
            cache.loading.push(key.clone());
        }
        let covers = self.clone();
        let spawned = std::thread::Builder::new().name("wait-screen-cover".into()).spawn({
            let key = key.clone();
            move || covers.load(key)
        });
        if let Err(e) = spawned {
            log::warn!("Couldn't start making the wait screen for the stream: {e}");
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.loading.retain(|k| *k != key);
            cache.failed.push((key, Instant::now()));
        }
    }

    fn load(&self, key: CoverKey) {
        let (w, h) = key.size;
        let mut frames = Vec::new();
        match (self.loader)(&key.what, w, h) {
            Ok(pictures) => {
                frames = pictures.iter().filter_map(|(rgb, s)| picture_in(rgb, key.format, key.mirror).map(|f| (f, s.max(0.01)))).collect();
                if frames.is_empty() {
                    log::warn!("The wait screen for the stream came out empty");
                }
            }
            Err(e) => log::error!("Couldn't make the wait screen for the stream: {e}"),
        }
        let frames_empty = frames.is_empty();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if frames_empty {
            cache.failed.retain(|(k, _)| *k != key);
            cache.failed.push((key.clone(), Instant::now()));
        } else {
            let total = frames.iter().map(|(_, s)| s).sum();
            // This picture's other sizes stay for a moment (a stream that changes size comes back), the rest go
            cache.made.retain(|(k, _, asked)| *k != key && (asked.elapsed() < self.showing || k.what == key.what && k.mirror == key.mirror));
            let drawn = key.what.drawn().filter(|screen| screen.pace > 0.0).and_then(|screen| Drawn::new(screen, &key.what.words, key.size, key.format, key.mirror));
            cache.made.push((key.clone(), Arc::new(Cover { frames, total, drawn: drawn.map(Mutex::new) }), Instant::now()));
            while cache.made.len() > 2 {
                let Some(old) = cache.made.iter().position(|(_, _, asked)| asked.elapsed() >= self.showing) else { break };
                cache.made.remove(old);
            }
            cache.failed.retain(|(k, _)| *k != key);
        }
        cache.loading.retain(|k| *k != key);
        let made = !frames_empty;
        drop(cache);
        if made {
            let poster = self.on_made.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(poster) = poster {
                poster.post(COVER_MADE, Value::Null);
            }
        }
    }

    #[cfg(test)]
    fn loading(&self) -> bool {
        !self.cache.lock().unwrap().loading.is_empty()
    }
}

/// The wait screen at the stream's size, as the virtual camera shows it (animations play); soft patches while it's being made.
struct CoverStep {
    covers: Arc<Covers>,
    asked: Arc<Mutex<Asked>>,
    /// Handed out while the shown stream's picture was to be covered, so the stream that has it is covered for as long as that's asked.
    shown: bool,
    patches: Option<Frame>,
    /// The size and format of the last frame that came by here while it was asked for.
    last: Option<((u32, u32), PixelFormat)>,
    /// What the frame on its way was promised when it began, which holds though nobody may ask for it any more.
    promised: Option<Promised>,
}

/// The picture a frame is to be covered with: which one, and the one made for the last frame if there is one.
struct Promised {
    key: CoverKey,
    cover: Option<Arc<Cover>>,
}

/// What is asked for now, which every stream's step reads live: one behind the panels keeps the step it was handed.
#[derive(Default)]
struct Asked {
    /// Who asked for it in place of the shown stream's picture, with their line.
    shown: BTreeMap<String, Option<String>>,
    /// Who asked for it on which streams, with their line.
    streams: BTreeMap<String, (Vec<String>, Option<String>)>,
    what: Shown,
    mirror: bool,
}

impl Asked {
    /// The line someone asked to have on it, if anyone did.
    fn note(&self) -> Option<String> {
        self.shown.values().chain(self.streams.values().map(|(_, note)| note)).flatten().next().cloned()
    }

    fn names(&self, source_id: &str) -> bool {
        self.streams.values().any(|(ids, _)| ids.iter().any(|id| id == source_id))
    }

    fn key(&self, size: (u32, u32), format: PixelFormat) -> CoverKey {
        let mut what = self.what.clone();
        // On someone's own picture there is no place for it
        if let Some(note) = self.note().filter(|_| what.image.is_none()) {
            what.words = note;
        }
        CoverKey { size, format, what, mirror: self.mirror }
    }
}

impl CoverStep {
    fn asked(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl CoverStep {
    /// Whether it's asked for on this stream now.
    fn wanted(&self, source_id: Option<&str>) -> bool {
        let asked = self.asked();
        self.whole(&asked) || source_id.is_some_and(|id| asked.names(id))
    }

    /// Whether it's asked for in place of the shown stream's picture, where nothing else hides that while the wait screen is made.
    fn whole(&self, asked: &Asked) -> bool {
        self.shown && !asked.shown.is_empty()
    }

    /// The first frame that found no wait screen as a few soft patches, so the camera doesn't go dark in between.
    fn patches(&mut self, frame: &Frame) -> Option<Frame> {
        if let Some(patches) = self.patches.as_ref().filter(|p| (p.width, p.height, p.format) == (frame.width, frame.height, frame.format)) {
            return Some(patches.clone());
        }
        let data = soft_patches(frame, frame.width, frame.height).and_then(|soft| frame_rgb(&soft))
            .unwrap_or_else(|| vec![0; frame.width as usize * frame.height as usize * 3]);
        self.patches = picture_in(&Rgb { width: frame.width, height: frame.height, data }, frame.format, false);
        self.patches.clone()
    }
}

impl CpuStep for CoverStep {
    fn hides(&self) -> bool {
        true
    }

    /// A stream asked for by name only counts once its wait screen is made, at the size its last frame had here.
    fn covers(&mut self, source_id: &str) -> bool {
        self.promised = None;
        let (key, whole) = {
            let asked = self.asked();
            let (whole, named) = (self.whole(&asked), asked.names(source_id));
            if !whole && !named {
                return false;
            }
            // Nothing is made at no size, so a first frame finds no picture
            let (size, format) = self.last.unwrap_or(((0, 0), PixelFormat::I420));
            (asked.key(size, format), whole)
        };
        let cover = self.covers.find(&key);
        let covers = whole || cover.is_some();
        self.promised = covers.then_some(Promised { key, cover });
        covers
    }

    fn idle(&self, source_id: Option<&str>, _cut_out: bool) -> bool {
        self.promised.is_none() && !self.wanted(source_id)
    }

    fn touch(&self, ctx: &dyn FrameContext) -> Touch {
        if self.idle(Some(ctx.source_id()), false) { Touch::Nothing } else { Touch::Changes }
    }

    fn process(&mut self, frame: &mut Frame, ctx: &dyn FrameContext) {
        let promised = self.promised.take();
        if promised.is_none() && !self.wanted(Some(ctx.source_id())) {
            return;
        }
        let (size, format) = ((frame.width, frame.height), frame.format);
        self.last = Some((size, format));
        let (key, must) = {
            let asked = self.asked();
            // As it was when the frame began, though nobody may ask for it any more
            let key = promised.as_ref().map_or_else(|| asked.key(size, format), |p| CoverKey { size, format, ..p.key.clone() });
            (key, promised.is_some() || self.whole(&asked))
        };
        let now = monotonic_ns() as f64 / 1e9;
        let picture = match self.covers.find(&key) {
            Some(cover) => {
                self.patches = None;
                cover.at(now)
            }
            None => {
                self.covers.make(key);
                // Hidden already by whoever named this stream, so it doesn't go dark in between
                if !must {
                    return;
                }
                // A frame of another size than the last gets the picture that was made, fitted
                let fitted = promised.and_then(|p| p.cover).map(|c| fit_frame(&c.at(now), frame.width, frame.height)).filter(|f| ((f.width, f.height), f.format) == (size, format));
                let before = || self.covers.latest(size, format).map(|c| c.at(now));
                let Some(picture) = fitted.or_else(before).or_else(|| self.patches(frame)) else { return };
                picture
            }
        };
        let (number, time_ns, capture_ns) = (frame.number, frame.time_ns, frame.capture_ns);
        *frame = picture;
        frame.number = number;
        frame.time_ns = time_ns;
        frame.capture_ns = capture_ns;
    }
}

// ── The plugin ────────────────────────────────────────────────────────

/// A picture read for the card, on a thread of its own as a big one takes a while.
struct PictureRead {
    /// The file somebody picked, which becomes the wait screen only now that it could be read; None for the one it already is.
    picked: Option<String>,
    /// Which read this is: only the latest of its kind counts.
    number: u64,
    /// Why the image picked before this couldn't be used, to say with the picture.
    pick_error: String,
    height: u32,
    pictures: Result<Vec<(Rgb, f64)>, PictureError>,
    /// The copy of a picked one.
    kept: Option<std::io::Result<PathBuf>>,
}

/// path copied to a fresh wait_screen-<id><ext> next to the config. A new name makes the camera reload even for the same file type.
fn keep_copy(folder: &Path, copy: &Copier, path: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let here = path.canonicalize().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    let starts = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(KEPT_PREFIX));
    if starts && here.is_some() && here == folder.canonicalize().ok() {
        return Ok(path.to_path_buf()); // already one of ours
    }
    let extension = path.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
    let dest = folder.join(format!("{KEPT_PREFIX}{}{extension}", random_hex()));
    let part = dest.with_file_name(format!("{}.part", dest.file_name().unwrap_or_default().to_string_lossy()));
    copy(path, &part).and_then(|()| std::fs::rename(&part, &dest)).inspect_err(|_| _ = std::fs::remove_file(&part))?;
    Ok(dest)
}

/// Why a picked image can't be used, as the start of a sentence.
fn picture_problem(e: &PictureError) -> String {
    match e {
        PictureError::File(e) => os_message(e),
        PictureError::TooBig => tr("The image is too big to open"),
        PictureError::Unreadable(_) => tr("Telescope can't read that file as an image"),
    }
}

/// A message for an io error as the system words it ("No space left on device"), without Rust's "(os error 28)".
fn os_message(e: &std::io::Error) -> String {
    telescope_core::system::os_words(e)
}

/// A name nobody else will pick: 16 random hex digits.
fn random_hex() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    format!("{:016x}", hasher.finish())
}

type Copier = Arc<dyn Fn(&Path, &Path) -> std::io::Result<()> + Send + Sync>;

pub struct WaitScreenPlugin {
    outputs: Arc<dyn Outputs>,
    covers: Arc<Covers>,
    /// The folder the chosen image is kept in: next to the config.
    folder: Box<dyn Fn() -> PathBuf + Send>,
    /// Copies a file (fs::copy), which a test can make fail.
    copy: Copier,
    screen: Option<Box<dyn WaitScreen>>,
    /// The extra cameras' screens, kept once made (each registers for driver reloads).
    extras: BTreeMap<u32, Box<dyn WaitScreen>>,
    /// Whether an app reads each extra camera, for the animation on its screen: running while the screen is.
    extra_watches: BTreeMap<u32, Box<dyn Held>>,
    /// The extra cameras nothing streams to.
    idle: Vec<u32>,
    /// Nothing streams to the main camera while others stream to extra ones.
    main_idle: bool,
    /// An app reads the camera, as the window's watch last said.
    watched: bool,
    image_path: Option<String>,
    /// The file image_path is a copy of, whose tile is the one in use.
    image_from: Option<String>,
    /// The pictures opened so far, by the files they came from.
    own: OwnPictures,
    /// Which of them are gone, looked for once the window that picks one is open.
    missing: Missing,
    window_open: bool,
    /// The one of ours in use by its id, None for the logo and name.
    ours: Option<String>,
    /// Someone's line on it.
    words: String,
    /// The file being opened, with the missing one it stands for when that was looked for. A tile's picture is no opened file.
    opening: Option<(String, Option<String>)>,
    /// The missing picture the open dialog looks for.
    finding: Option<String>,
    mirror: bool,
    last_size: Option<(u32, u32)>,
    shut: bool,
    asked: Arc<Mutex<Asked>>,
    /// Someone asked for it in place of the shown stream's picture.
    covering: bool,
    /// What the host was last told of each stream that was ever named.
    told_hiding: BTreeMap<String, bool>,
    /// The file dialog open, if one is.
    picking: Option<RequestId>,
    /// An animation in the card: its pictures, which one shows and which round of ticks this is.
    animation: Vec<(Rgb, f64)>,
    shown_frame: usize,
    /// What the reading threads have finished.
    read: Arc<Mutex<Vec<PictureRead>>>,
    /// The numbers of the last pick and of the last look at the current picture.
    picks: u64,
    looks: u64,
}

/// Our own screens as the window that picks one lists them, the logo and name first.
pub fn our_tiles() -> Vec<Value> {
    let ours = SCREENS.iter().map(|screen| {
        let start = screen.start.map_or_else(String::new, |look| tr("Set Start animation to Wait screen and it turns into {animation} when you start.").field("animation", tr(look.name)));
        json!({"id": format!("{OURS}{}", screen.id), "name": tr(screen.name), "detail": start, "own": false, "missing": false})
    });
    std::iter::once(json!({"id": DEFAULT_TILE, "name": "Telescope", "detail": "", "own": false, "missing": false})).chain(ours).collect()
}

impl WaitScreenPlugin {
    pub fn new(outputs: Arc<dyn Outputs>) -> WaitScreenPlugin {
        let loader: Loader = Arc::new(|what, w, h| Ok(wait_screen::load_frames(what, w, h)));
        WaitScreenPlugin::with_loader(outputs, loader)
    }

    /// loader makes the stand-in's pictures for (path, width, height).
    pub fn with_loader(outputs: Arc<dyn Outputs>, loader: Loader) -> WaitScreenPlugin {
        WaitScreenPlugin {
            outputs,
            covers: Covers::new(loader),
            folder: Box::new(|| telescope_core::config::config_path().parent().map(Path::to_path_buf).unwrap_or_default()),
            copy: Arc::new(|from: &Path, to: &Path| std::fs::copy(from, to).map(|_| ())),
            screen: None,
            extras: BTreeMap::new(),
            extra_watches: BTreeMap::new(),
            idle: Vec::new(),
            main_idle: false,
            watched: false,
            image_path: None,
            image_from: None,
            own: OwnPictures::default(),
            missing: Missing::default(),
            window_open: false,
            ours: None,
            words: String::new(),
            opening: None,
            finding: None,
            mirror: false,
            last_size: None,
            shut: false,
            asked: Arc::default(),
            covering: false,
            told_hiding: BTreeMap::new(),
            picking: None,
            animation: Vec::new(),
            shown_frame: 0,
            read: Arc::default(),
            picks: 0,
            looks: 0,
        }
    }

    /// Where the chosen image is kept, which isn't always the config's folder (tests).
    pub fn keeping_in(mut self, folder: impl Fn() -> PathBuf + Send + 'static) -> WaitScreenPlugin {
        self.folder = Box::new(folder);
        self
    }

    /// How a file of the list is looked for (tests).
    pub fn looking_with(mut self, there: Lookup) -> WaitScreenPlugin {
        self.missing = Missing::looked_up_by(there);
        self
    }

    /// How a file is copied into the folder (tests make it fail).
    pub fn copying_with(mut self, copy: impl Fn(&Path, &Path) -> std::io::Result<()> + Send + Sync + 'static) -> WaitScreenPlugin {
        self.copy = Arc::new(copy);
        self
    }

    pub fn image_path(&self) -> Option<&str> {
        self.image_path.as_deref()
    }

    /// What the cameras show.
    pub fn shown(&self) -> Shown {
        Shown { image: self.image_path.clone(), screen: self.ours.clone(), words: self.words.clone() }
    }

    pub fn mirror(&self) -> bool {
        self.mirror
    }

    // ── Holding the camera ────────────────────────────────────────────

    /// The size the stream opens the camera at: the Setup canvas, else the size the last one opened at.
    pub fn size(&self, host: &dyn Host) -> (u32, u32) {
        match host.canvas_size() {
            (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
            _ => self.last_size.unwrap_or(DEFAULT_SIZE),
        }
    }

    fn show(&mut self, host: &mut dyn Host) {
        if self.shut {
            return;
        }
        self.show_extras(host);
        if host.is_streaming() && host.is_camera_on() && !self.main_idle {
            return;
        }
        let (w, h) = self.size(host);
        if let Some(screen) = &self.screen {
            screen.show(w, h, &self.shown(), self.mirror);
        }
    }

    fn on_idle_outputs(&mut self, host: &mut dyn Host, slots: &[u32]) {
        self.idle = slots.iter().copied().filter(|s| *s != 0).collect();
        for (slot, screen) in &self.extras {
            if !self.idle.contains(slot) {
                screen.make_way();
                if let Some(watch) = self.extra_watches.get(slot) {
                    watch.stop();
                }
            }
        }
        let was_idle = std::mem::replace(&mut self.main_idle, slots.contains(&0));
        if self.main_idle && !was_idle {
            self.show(host);
        } else {
            // This event waits its turn, so the news that a stream was about to take the camera can have come before it
            if was_idle && !self.main_idle && host.is_streaming() {
                if let Some(screen) = self.screen.as_ref().filter(|s| s.running()) {
                    screen.make_way();
                }
            }
            self.show_extras(host);
        }
    }

    fn show_extras(&mut self, host: &mut dyn Host) {
        if self.shut {
            return;
        }
        // A stream to an extra camera keeps one size (the canvas, or the default), so its wait screen does too
        let size = match host.canvas_size() {
            (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
            _ => DEFAULT_SIZE,
        };
        let shown = self.shown();
        for slot in self.idle.clone() {
            if !self.extras.contains_key(&slot) {
                match self.outputs.wait_screen(slot) {
                    Some(screen) => {
                        self.extras.insert(slot, screen);
                    }
                    None => continue,
                }
            }
            self.watch_extra(host, slot);
            self.extras[&slot].show(size.0, size.1, &shown, self.mirror);
        }
    }

    /// Starts telling an extra camera's screen whether an app reads that camera: its animation moves only then.
    fn watch_extra(&mut self, host: &mut dyn Host, slot: u32) {
        if !self.extra_watches.contains_key(&slot) {
            let Some(poster) = host.poster() else { return };
            let token = format!("{WATCHED_SLOT}{slot}");
            let Some(watch) = self.outputs.watch_slot(slot, Box::new(move |watched| poster.post(&token, json!(watched)))) else { return };
            self.extra_watches.insert(slot, watch);
        }
        if let Some(watch) = self.extra_watches.get(&slot) {
            watch.start();
        }
    }

    fn on_extra_watched(&mut self, slot: u32, watched: bool) {
        // A watch that was stopped with its screen can still have one report on its way
        if let Some(screen) = self.extras.get(&slot).filter(|_| self.idle.contains(&slot)) {
            screen.set_watched(watched);
        }
    }

    fn on_watched(&mut self, watched: bool) {
        self.watched = watched;
        if let Some(screen) = &self.screen {
            screen.set_watched(watched);
        }
    }

    // ── In place of the stream's picture ──────────────────────────────

    fn asked(&self) -> std::sync::MutexGuard<'_, Asked> {
        self.asked.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The picture and mirroring as they are now, for the steps streams have.
    fn pass_on_picture(&self) {
        let mut asked = self.asked();
        (asked.what, asked.mirror) = (self.shown(), self.mirror);
    }

    /// Likely the streams' size, and what the decoder makes: ready by the first frame.
    fn make_cover(&self, host: &dyn Host) {
        let key = self.asked().key(self.size(host), PixelFormat::I420);
        self.covers.make(key);
    }

    /// Tells the host which streams are covered. One that was ever named has an answer of its own, which counts before the one for all of them.
    fn tell_hiding(&mut self, host: &mut dyn Host) {
        let named: Vec<String> = self.asked().streams.values().flat_map(|(ids, _)| ids.clone()).collect();
        for id in named.iter().chain(&self.told_hiding.keys().cloned().collect::<Vec<_>>()) {
            let on = self.covering || named.contains(id);
            if self.told_hiding.insert(id.clone(), on) != Some(on) {
                host.set_hiding(NAME, Some(id), on);
            }
        }
        host.set_hiding(NAME, None, self.covering);
    }

    fn on_streams_cover_requested(&mut self, host: &mut dyn Host, owner: &str, streams: &[String], note: Option<&str>) {
        {
            let mut asked = self.asked();
            if streams.is_empty() {
                asked.streams.remove(owner);
            } else {
                asked.streams.insert(owner.to_string(), (streams.to_vec(), note.map(String::from)));
            }
        }
        if !streams.is_empty() {
            self.make_cover(host);
        }
        self.tell_hiding(host);
    }

    fn on_cover_requested(&mut self, host: &mut dyn Host, owner: &str, on: bool, note: Option<&str>) {
        if on {
            self.asked().shown.insert(owner.to_string(), note.map(String::from));
        } else {
            self.asked().shown.remove(owner);
        }
        let covering = !self.asked().shown.is_empty();
        self.covering = covering;
        // At once: a photo about to go must not wait for the stream's steps to be made again to find the picture covered
        self.tell_hiding(host);
        if self.covering {
            self.make_cover(host);
        }
        host.refresh_frame_step();
        host.emit(Event::StreamCovered { covered: self.covering }); // every time, so whoever asked hears back straight away
    }

    // ── The image and Mirror ──────────────────────────────────────────

    /// Show path (kept as a copy next to the config, so moving the original doesn't lose it), or None for the default screen. A
    /// pick that can't be kept leaves the current image alone and says why.
    pub fn set_image(&mut self, host: &mut dyn Host, path: Option<&str>) -> Result<(), String> {
        let kept = path.filter(|p| !p.is_empty()).map(|p| (p, keep_copy(&(self.folder)(), &self.copy, Path::new(p))));
        self.use_kept(host, kept)
    }

    /// set_image with its copy made already: the previous one goes only now that the new one is in place.
    fn use_kept(&mut self, host: &mut dyn Host, kept: Option<(&str, std::io::Result<PathBuf>)>) -> Result<(), String> {
        (self.image_path, self.image_from) = match kept {
            Some((from, Ok(kept))) => {
                if kept != Path::new(from) {
                    self.sweep(&kept);
                }
                (Some(kept.to_string_lossy().into_owned()), Some(from.to_string()))
            }
            Some((_, Err(e))) => {
                log::error!("Couldn't keep a copy of the wait screen image: {e}");
                return Err(os_message(&e));
            }
            None => (None, None),
        };
        self.ours = None;
        self.changed(host);
        Ok(())
    }

    /// Something else is to be seen on every camera that shows it.
    fn changed(&mut self, host: &mut dyn Host) {
        host.schedule_save();
        self.cover_changed(host);
        self.share_start(host);
        self.show(host);
    }

    /// The start animation that carries on from what is shown, for whoever draws one, and the picture itself.
    fn share_start(&self, host: &mut dyn Host) {
        let look = self.shown().drawn().and_then(|screen| screen.start).map(|look| json!(look.id));
        let _ = host.share(NAME, "start", look);
        let _ = host.share(NAME, "picture", Some(json!(self.picked_tile())));
    }

    /// One of ours by its id, or the logo and name.
    fn use_ours(&mut self, host: &mut dyn Host, id: Option<&str>) {
        self.picks += 1;
        (self.image_path, self.image_from, self.ours) = (None, None, id.map(String::from));
        self.changed(host);
        self.refresh(host, "");
    }

    /// The line as it is typed. The cameras get it once nobody has typed for a moment.
    fn type_words(&mut self, host: &mut dyn Host, words: &str) {
        self.words = words.chars().take(LONGEST_LINE).collect();
        host.cancel_schedule(TYPED);
        host.schedule(TYPING, TYPED);
    }

    /// Copies from before: the one `kept` replaces, and wait_screen.<ext> from older versions.
    fn sweep(&self, kept: &Path) {
        let Some(files) = kept.parent().and_then(|folder| std::fs::read_dir(folder).ok()) else { return };
        for old in files.flatten() {
            let name = old.file_name().to_string_lossy().into_owned();
            let ours = name.starts_with(KEPT_PREFIX) || name.starts_with("wait_screen.");
            // One from before the list may be a tile of its own
            let listed = self.own.paths().iter().any(|p| Path::new(p).file_name() == Some(old.file_name().as_os_str()));
            if ours && !listed && old.path() != kept {
                let _ = std::fs::remove_file(old.path());
            }
        }
    }

    fn set_mirror(&mut self, host: &mut dyn Host, on: bool) {
        self.mirror = on;
        host.schedule_save();
        self.cover_changed(host);
        self.show(host);
    }

    /// A stand-in in use is asked for again at the new picture or mirroring.
    fn cover_changed(&mut self, host: &mut dyn Host) {
        self.pass_on_picture();
        if self.covering {
            host.refresh_frame_step();
        }
        if self.covering || !self.asked().streams.is_empty() {
            self.make_cover(host);
        }
    }

    // ── The card ──────────────────────────────────────────────────────

    fn props(&self, host: &dyn Host, pick_error: &str, unreadable: bool, preview: (u32, u32)) -> Value {
        let (w, h) = self.size(host);
        // A short line under the picture, with the sentence as its tooltip
        let (note, detail, kind) = if !pick_error.is_empty() {
            (tr("Couldn't use that image"), tr("{problem}. The current wait screen is still used.").field("problem", pick_error), "status_err")
        } else if unreadable {
            (tr("Couldn't read that image"), tr("The default screen is showing. Choose another image."), "status_err")
        } else {
            (
                tr("Shown at {size}").field("size", format!("{w} \u{d7} {h}")),
                tr("The size the stream opens the camera at. Still images and GIFs work; transparent parts show the dark background."),
                "status_dim",
            )
        };
        json!({
            "preview-width": preview.0, "preview-height": preview.1, "picture-note": note, "picture-detail": detail, "picture-kind": kind,
            "default-enabled": self.shown() != Shown::default(), "mirror-checked": self.mirror,
        })
    }

    /// How tall the picture in the card is, in the camera's shape.
    fn preview_height(&self, host: &dyn Host) -> u32 {
        let (w, h) = self.size(host);
        (PREVIEW_W as f64 * h as f64 / w as f64).round_ties_even().max(1.0) as u32
    }

    /// Redraws the card; pick_error is why the image just chosen couldn't be used, if it couldn't. An own image follows once it's read.
    fn refresh(&mut self, host: &mut dyn Host, pick_error: &str) {
        let height = self.preview_height(host);
        self.show_own(host);
        self.looks += 1;
        match self.image_path.clone() {
            Some(path) => {
                host.set_ui_props("wait-screen", &self.props(host, pick_error, false, (PREVIEW_W, height)));
                self.read_picture(host, path, false, height, pick_error);
            }
            None => self.put_pictures(host, wait_screen::load_frames(&self.shown(), PREVIEW_W, height), height, pick_error, false),
        }
    }

    /// Reads path for the card on a thread, which posts PICTURE_READ.
    fn read_picture(&mut self, host: &mut dyn Host, path: String, picked: bool, height: u32, pick_error: &str) {
        let (number, pick_error) = (if picked { self.picks } else { self.looks }, pick_error.to_string());
        let (read, poster) = (self.read.clone(), host.poster());
        let threaded = poster.is_some();
        let (folder, copy) = ((self.folder)(), self.copy.clone());
        let work = move || {
            // A decoder that panics on a broken file is one that can't read it
            let pictures = std::panic::catch_unwind(|| wait_screen::try_image_frames(&path, PREVIEW_W, height))
                .unwrap_or_else(|_| Err(PictureError::Unreadable("the decoder panicked".into())));
            if let Err(e) = &pictures {
                log::warn!("Wait screen image {path:?} didn't load: {e}");
            }
            let kept = (picked && pictures.is_ok()).then(|| keep_copy(&folder, &copy, Path::new(&path)));
            let done = PictureRead { picked: picked.then_some(path), number, pick_error, height, pictures, kept };
            read.lock().unwrap_or_else(|e| e.into_inner()).push(done);
            if let Some(poster) = poster {
                poster.post(PICTURE_READ, Value::Null);
            }
        };
        if !threaded {
            work();
            self.on_pictures_read(host);
        } else if let Err(e) = std::thread::Builder::new().name("wait-screen-read".into()).spawn(work) {
            log::warn!("Couldn't start reading the wait screen image: {e}");
            host.set_ui_props("wait-screen", &self.props(host, &os_message(&e), false, (PREVIEW_W, height)));
        }
    }

    fn on_pictures_read(&mut self, host: &mut dyn Host) {
        let done = std::mem::take(&mut *self.read.lock().unwrap_or_else(|e| e.into_inner()));
        for read in done {
            let latest = if read.picked.is_some() { self.picks } else { self.looks };
            if self.shut || read.number != latest {
                // Another was picked meanwhile. A picture that is one of the kept copies has no copy of its own
                if let (Some(from), Some(Ok(kept))) = (&read.picked, &read.kept) {
                    if kept != Path::new(from) {
                        let _ = std::fs::remove_file(kept);
                    }
                }
                continue;
            }
            match (read.picked, read.pictures) {
                (None, Ok(pictures)) => self.put_pictures(host, pictures, read.height, &read.pick_error, false),
                (None, Err(_)) => self.put_pictures(host, wait_screen::load_frames(&Shown::default(), PREVIEW_W, read.height), read.height, &read.pick_error, true),
                (Some(path), Ok(pictures)) => match self.use_kept(host, read.kept.map(|kept| (path.as_str(), kept))) {
                    Ok(()) => {
                        self.opened(host, &path);
                        self.looks += 1;
                        self.put_pictures(host, pictures, read.height, "", false);
                    }
                    Err(why) => self.refresh(host, &why),
                },
                (Some(_), Err(e)) => self.refresh(host, &picture_problem(&e)),
            }
        }
    }

    /// Shows these pictures in the card.
    fn put_pictures(&mut self, host: &mut dyn Host, pictures: Vec<(Rgb, f64)>, height: u32, pick_error: &str, unreadable: bool) {
        host.cancel_schedule(TICK);
        self.animation = pictures;
        self.shown_frame = 0;
        host.set_ui_props("wait-screen", &self.props(host, pick_error, unreadable, (PREVIEW_W, height)));
        self.show_frame(host);
        // An animation plays in the card as it does on the camera
        if self.animation.len() > 1 {
            host.schedule((self.animation[0].1 * 1000.0) as u64, TICK);
        }
    }

    fn show_frame(&self, host: &mut dyn Host) {
        if let Some((rgb, _)) = self.animation.get(self.shown_frame) {
            host.set_ui_image("wait-screen", "preview", &Frame::new(rgb.width, rgb.height, PixelFormat::Rgba, wait_screen::rgba(rgb, false)));
        }
    }

    fn tick(&mut self, host: &mut dyn Host) {
        if self.animation.len() < 2 {
            return;
        }
        self.shown_frame = (self.shown_frame + 1) % self.animation.len();
        self.show_frame(host);
        host.schedule((self.animation[self.shown_frame].1 * 1000.0) as u64, TICK);
    }

    /// A file opened in the dialog could be used: it goes on the list.
    fn opened(&mut self, host: &mut dyn Host, path: &str) {
        match self.opening.take() {
            Some((opened, gone)) if opened == path => {
                self.missing.is_there(path);
                match gone {
                    Some(gone) => self.own.found(&gone, path),
                    None => {
                        self.own.add(path);
                    }
                }
                host.schedule_save();
            }
            _ => {}
        }
        self.show_own(host);
        self.look_for_own(host);
    }

    /// Looks which files of the list are gone while someone sees it. Not at any other time: a drive that is off would be asked for nothing.
    fn look_for_own(&mut self, host: &dyn Host) {
        if self.window_open {
            self.missing.look(&self.own, host.poster(), LOOKED);
        }
    }

    /// The tile of what is in use, which may be one that was taken off the list.
    fn picked_tile(&self) -> String {
        let own = self.image_from.as_ref().or(self.image_path.as_ref()).map(|path| id_of(path));
        own.or_else(|| self.shown().drawn().map(|screen| format!("{OURS}{}", screen.id))).unwrap_or_else(|| DEFAULT_TILE.into())
    }

    /// Tells the window that picks a picture what's on the list.
    fn show_own(&self, host: &mut dyn Host) {
        let mut tiles = self.own.tiles(&self.missing);
        for tile in &mut tiles {
            // The copy of a picture from before the list has a name of ours
            if tile["name"].as_str().is_some_and(|n| n.starts_with(KEPT_PREFIX)) {
                tile["name"] = json!(tr("Your picture"));
            }
        }
        tiles.extend(our_tiles());
        host.set_ui_props("wait-screen", &json!({
            "pictures": tiles, "pictures-own": self.own.len(), "pictures-picked": self.picked_tile(), "words": self.words, "takes-words": self.image_path.is_none(),
        }));
    }

    /// A tile was picked: one of the person's own, or the default screen.
    fn pick_tile(&mut self, host: &mut dyn Host, id: &str) {
        self.opening = None;
        match path_of(id) {
            Some(path) => self.pick(host, Some(path)),
            None if id == DEFAULT_TILE => self.use_ours(host, None),
            None => {
                if let Some(screen) = id.strip_prefix(OURS).and_then(screen) {
                    self.use_ours(host, Some(screen.id));
                }
            }
        }
    }

    fn remove_tile(&mut self, host: &mut dyn Host, id: &str) {
        if path_of(id).is_some_and(|path| self.own.remove(path)) {
            host.schedule_save();
            self.show_own(host);
        }
    }

    /// The dialog gave a file: it is used and goes on the list, unless that is full.
    fn open(&mut self, host: &mut dyn Host, path: &str) {
        let gone = self.finding.take();
        if gone.is_none() && !self.own.takes(path) {
            host.set_ui_props("wait-screen", &json!({"picture-note": tr("Couldn't use that image"), "picture-detail": full_text(), "picture-kind": "status_err"}));
            return;
        }
        self.opening = Some((path.to_string(), gone));
        self.pick(host, Some(path));
    }

    fn choose(&mut self, host: &mut dyn Host) {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
        let dialog = FileDialog {
            kind: FileDialogKind::Open,
            title: tr("Choose a wait screen"),
            start: home.to_string_lossy().into_owned(),
            filters: vec![tr("Images ({formats})").field("formats", PICKER_FORMATS)],
        };
        self.picking = host.pick_file(&dialog);
    }

    /// Uses the image at path once it could be read, or the default screen at once.
    fn pick(&mut self, host: &mut dyn Host, path: Option<&str>) {
        let Some(path) = path.filter(|p| !p.is_empty()) else {
            self.words.clear();
            return self.use_ours(host, None);
        };
        self.picks += 1;
        host.set_ui_props("wait-screen", &json!({"picture-note": tr("Opening the image…"), "picture-detail": "", "picture-kind": "status_dim"}));
        let height = self.preview_height(host);
        self.read_picture(host, path.to_string(), true, height, "");
    }
}

impl Plugin for WaitScreenPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Wait screen").into(),
            about: n_("Choose the picture apps see on the virtual camera while nothing is streaming.").into(),
            when_off: n_("Without the Wait screen plugin Wait screen isn't in Settings and between streams apps might see a black picture or nothing at all.").into(),
            category: "on_screen".into(),
            icon: "moon".into(),
            frame_stage: FrameStage::Cover,
            ..Default::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.screen = self.outputs.wait_screen(0);
        if let Some(poster) = host.poster() {
            self.covers.tell_when_made(poster);
        }
        self.pass_on_picture();
        // Its step is always there, and one that never said counts as hiding
        host.set_hiding(NAME, None, false);
    }

    /// Once every plugin's config is in, for the canvas size.
    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.share_start(host);
        self.show(host);
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        *self.asked() = Asked::default();
        self.covering = false;
        self.tell_hiding(host);
        self.shut = true;
        if let Some(screen) = &self.screen {
            screen.stop();
        }
        for screen in self.extras.values() {
            screen.stop();
        }
        for watch in self.extra_watches.values() {
            watch.stop();
        }
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        match event {
            Event::IdleOutputs { slots } => self.on_idle_outputs(host, slots),
            Event::VcamOpened { width, height } => {
                if self.last_size != Some((*width, *height)) {
                    self.last_size = Some((*width, *height));
                    host.schedule_save();
                }
            }
            Event::CoverRequested { owner, on, note } => self.on_cover_requested(host, owner, *on, note.as_deref()),
            Event::StreamsCoverRequested { owner, streams, note } => self.on_streams_cover_requested(host, owner, streams, note.as_deref()),
            Event::CameraWatched { watched } => self.on_watched(*watched),
            Event::Posted { owner, token, data } if owner == NAME && token.starts_with(WATCHED_SLOT) => {
                if let Ok(slot) = token[WATCHED_SLOT.len()..].parse() {
                    self.on_extra_watched(slot, data.as_bool().unwrap_or(false));
                }
            }
            // A stream that stalled while its cover was still being made keeps sending the stand-in until its step is asked for again
            Event::Posted { owner, token, .. } if owner == NAME && token == COVER_MADE => {
                if self.covering {
                    host.refresh_frame_step();
                }
                // One behind the panels is only asked again by being told once more
                let named: Vec<String> = self.told_hiding.iter().filter(|(_, on)| **on).map(|(id, _)| id.clone()).collect();
                named.iter().for_each(|id| host.set_hiding(NAME, Some(id), true));
            }
            Event::Posted { owner, token, .. } if owner == NAME && token == PICTURE_READ => self.on_pictures_read(host),
            Event::Posted { owner, token, data } if owner == NAME && token == LOOKED => {
                let (changed, again) = self.missing.hear(data);
                if changed {
                    self.show_own(host);
                }
                if again {
                    self.look_for_own(host);
                }
            }
            Event::TimerFired { owner, token } if owner == NAME && token == TICK => self.tick(host),
            Event::TimerFired { owner, token } if owner == NAME && token == TYPED => {
                self.changed(host);
                self.refresh(host, "");
            }
            Event::RequestDone { request, ok, data, .. } if self.picking == Some(*request) => {
                self.picking = None;
                match data.get("path").and_then(Value::as_str).filter(|p| *ok && !p.is_empty()) {
                    Some(path) => self.open(host, path),
                    None => self.finding = None,
                }
            }
            _ => {}
        }
    }

    fn on_stream_starting(&mut self, _host: &mut dyn Host) {
        if let Some(screen) = &self.screen {
            screen.make_way();
        }
    }

    fn on_stream_stop(&mut self, host: &mut dyn Host) {
        self.show(host);
    }

    /// At the size the stream had, so an app reading the camera keeps its picture.
    fn on_camera_off(&mut self, host: &mut dyn Host) {
        self.show(host);
    }

    fn frame_step(&mut self) -> Option<FrameStep> {
        Some(FrameStep::Cpu(Box::new(CoverStep { covers: self.covers.clone(), asked: self.asked.clone(), shown: self.covering, patches: None, last: None, promised: None })))
    }

    fn settings_sections(&mut self) -> Vec<SettingsSection> {
        // Built once the settings window first opens; the host has no say here, so its first look is the window's own "shown"
        vec![SettingsSection {
            id: "wait-screen".into(),
            tab: "streaming".into(),
            ui: UiSpec {
                source: SlintSource::Text(UI.into()),
                component: "WaitScreenSettings".into(),
                props: json!({"picture-note": "", "default-enabled": self.image_path.is_some(), "mirror-checked": self.mirror}),
            },
            order: 10,
            tab_title: String::new(),
            keywords: tr_ctx("search", "idle standby placeholder picture image gif black screen frozen not streaming mirror flip custom background logo"),
            footer: None,
        }]
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if event.ui != "wait-screen" {
            return;
        }
        let id = event.args.first().and_then(Value::as_str).unwrap_or_default();
        match event.callback.as_str() {
            "shown" => self.refresh(host, ""),
            "choose-clicked" => {
                self.finding = None;
                self.choose(host);
            }
            "picture-chosen" => self.pick_tile(host, id),
            "picture-sought" => {
                self.finding = path_of(id).map(String::from);
                self.choose(host);
            }
            "pictures-opened" => {
                self.window_open = true;
                self.look_for_own(host);
            }
            "pictures-closed" => self.window_open = false,
            "picture-removed" => self.remove_tile(host, id),
            "words-typed" => self.type_words(host, id),
            "default-clicked" => self.pick(host, None),
            "mirror-toggled" => self.set_mirror(host, event.args.first().and_then(Value::as_bool).unwrap_or(false)),
            _ => {}
        }
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        vec![
            ("Wait screen".into(), if self.image_path.is_some() { "own image" } else { self.shown().drawn().map_or("default", |screen| screen.id) }.into()),
            ("An app is reading the camera".into(), if self.watched { "yes" } else { "no" }.into()),
        ]
    }

    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        vec![telescope_core::settings::SettingSpec::switch("mirror", "Whether the wait screen's picture is mirrored", false)]
    }

    // A mirror switched from outside (the MCP server, a preset) shows at once, as the switch in the window does
    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        let was = self.mirror;
        self.set_config(cfg)?;
        if self.mirror != was {
            host.schedule_save();
            self.cover_changed(host);
            self.show(host);
            host.set_ui_props("wait-screen", &json!({"mirror-checked": self.mirror}));
        }
        Ok(())
    }

    fn get_config(&self) -> Value {
        let mut cfg = json!({"image": self.image_path, "mirror": self.mirror, "last_size": self.last_size.map(|(w, h)| vec![w, h])});
        // Only when they say more than the image does, so settings from before the list stay as they were
        if let Some(from) = &self.image_from {
            cfg["image_from"] = json!(from);
        }
        if let Some(ours) = &self.ours {
            cfg["screen"] = json!(ours);
        }
        if !self.words.trim().is_empty() {
            cfg["words"] = json!(self.words.trim());
        }
        if self.own != OwnPictures::from_json(&json!([self.image_path])) {
            cfg["own_pictures"] = self.own.to_json();
        }
        cfg
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.image_path = cfg.get("image").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
        self.image_from = cfg.get("image_from").and_then(Value::as_str).filter(|s| !s.is_empty() && self.image_path.is_some()).map(String::from);
        self.ours = cfg.get("screen").and_then(Value::as_str).filter(|_| self.image_path.is_none()).and_then(screen).map(|s| s.id.to_string());
        self.words = cfg.get("words").and_then(Value::as_str).unwrap_or_default().chars().take(LONGEST_LINE).collect();
        // The image of someone who had one before there was a list is its first picture
        self.own = OwnPictures::from_json(cfg.get("own_pictures").unwrap_or(&json!([self.image_path])));
        self.mirror = cfg.get("mirror") == Some(&Value::Bool(true));
        let whole = |v: &Value| v.as_i64().filter(|_| v.is_i64() || v.is_u64()).filter(|n| (16..=8192).contains(n)).map(|n| n as u32);
        self.last_size = cfg.get("last_size").and_then(Value::as_array).filter(|a| a.len() == 2)
            .and_then(|a| Some((whole(&a[0])?, whole(&a[1])?)));
        self.pass_on_picture();
        Ok(())
    }
}

#[cfg(test)]
#[path = "wait_screen_plugin_tests.rs"]
mod tests;
