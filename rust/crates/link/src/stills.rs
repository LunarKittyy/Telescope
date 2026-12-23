//! Full-quality photos from the phone: what the lens can take, and taking
//! them into a folder, one shutter at a time per phone, each photo on threads of its own.

use crate::https::{Aborter, Error, PhoneAuth, Request};
use crate::phones::auth_of;
use crate::util::python_json;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::i18n::{n_, tr};
use telescope_core::link::PhoneStills;
use telescope_core::photo::PhotoTransform;
use telescope_core::source::PairedPhone;
use telescope_core::turns::{Turn, Turns};

#[path = "stills/notes.rs"]
mod notes;
use notes::{Note, Notes};

/// The /v1/still this desktop speaks; a phone sends stills: 1 in /v1/state when it takes it.
pub const STILLS_VERSION: i64 = 1;
const CHUNK: usize = 1 << 20;
/// The most one photo file may be, whatever the phone says it is.
const MAX_FILE_BYTES: u64 = 1 << 30;
/// The most files one photo may be: twice what a burst of 60 with a RAW next to each picture comes to.
const MAX_PHOTO_FILES: usize = 240;
/// The most they may come to together. A RAW and a JPEG at 200 megapixels are about half a gigabyte.
const MAX_PHOTO_BYTES: u64 = 32 << 30;
const MAX_REPLY: usize = 1 << 20;
/// The most pictures one request may be said to take: the card lists every count up to it, so a nonsense number from a phone can't be taken at its word.
const MAX_BURST: i64 = 1000;
/// How often a download's watcher looks at the clock, the stop flag and whether the stream is still the same.
const WATCH_EVERY: Duration = Duration::from_millis(25);

/// How long things may take; tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct Timings {
    pub poll: Duration,
    pub request: Duration,
    /// Between reads of one file, not for all of it.
    pub file: Duration,
    /// The phone not answering for this long ends the photo. A file that keeps failing to come over gets as long.
    pub lost_after: Duration,
    /// A photo nobody hears the end of is given up on after this.
    pub longest: Duration,
    /// A photo whose status doesn't move for this long (plus its exposures) is given up on.
    pub stall: Duration,
    /// A phone that says it's busy is asked again for this long.
    pub busy: Duration,
    /// How long until photos left on the phone are tried again.
    pub collect: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings { poll: Duration::from_millis(400), request: Duration::from_secs(10), file: Duration::from_secs(30),
                  lost_after: Duration::from_secs(30), longest: Duration::from_secs(15 * 60), stall: Duration::from_secs(45),
                  busy: Duration::from_secs(5), collect: Duration::from_secs(30) }
    }
}

/// Why a photo didn't happen, in the desktop's language; the phone's English for codes this desktop doesn't know.
pub fn reason_text(code: &str, english: &str) -> String {
    let known = match code {
        "unsupported" => "This phone's camera can't take that photo.",
        "bad_option" => "The phone didn't accept those photo settings.",
        "not_ready" => "The phone isn't ready for photos yet. Try again in a moment.",
        "busy" => "The phone is already taking a photo.",
        "full" => n_("The phone has no room for the photo. Free up some space on it and try again."),
        "camera_off" => "The phone's camera is off.",
        "interrupted" => "The photo was stopped before it finished.",
        "timeout" => "The phone took too long to take the photo.",
        "failed" => "The phone couldn't take the photo.",
        "lost" => "Lost the phone while it was taking the photo.",
        "dropped" => "The phone cancelled the photo, possibly because its stream stopped.",
        "save" => "Telescope couldn't save the photo.",
        "too_much" => n_("The phone sent too much for one photo. The files that came first are saved."),
        "hidden" => "No photo was taken while part of the picture is hidden.",
        "no_photos" => "This phone can't take photos from Telescope. Update the app on the phone.",
        _ if english.is_empty() => "The phone couldn't take the photo.",
        _ => return english.to_string(),
    };
    tr(known)
}

/// Python's int(value or 0): None for what int() refuses.
fn py_int(value: Option<&Value>) -> Option<i64> {
    match value {
        None | Some(Value::Null) => Some(0),
        Some(Value::Bool(b)) => Some(*b as i64),
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Some(Value::String(s)) if s.is_empty() => Some(0),
        Some(Value::String(s)) => s.trim().parse().ok(),
        Some(_) => None,
    }
}

fn size(raw: &Map<String, Value>, w: &str, h: &str) -> Option<(i64, i64)> {
    let (width, height) = (py_int(raw.get(w))?, py_int(raw.get(h))?);
    (width > 0 && height > 0).then_some((width, height))
}

/// What the lens a stream is on can take, from the phone's /v1/state. Anything not here isn't offered.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StillCaps {
    pub formats: Vec<String>,
    /// The largest JPEG.
    pub size: Option<(i64, i64)>,
    /// The maximum resolution sensor mode's JPEG, when it's bigger.
    pub max_res: Option<(i64, i64)>,
    pub max_res_raw: bool,
    pub extensions: Vec<String>,
    /// Long exposures up to this; 0 = no manual exposure.
    pub exposure_max_ns: i64,
    pub bracketing: bool,
    pub focus_bracketing: bool,
    pub noise_reduction_hq: bool,
    pub sharpening_hq: bool,
    pub hot_pixel_hq: bool,
    pub distortion: bool,
    pub burst_max: i64,
    /// The fastest shutter, in nanoseconds; 0 when the phone doesn't say (older phones).
    pub exposure_min_ns: i64,
    /// The most photos in an exposure bracket and the most EV a photo may be from the middle: what the phone says, else what older phones take.
    pub bracket_max: i64,
    pub ev_max: i64,
    /// The most steps of a focus bracket.
    pub focus_steps_max: i64,
    /// The nearest the lens focuses, in diopters (the lens's minFocusDistance); 0 without manual focus.
    pub focus_near_max: f64,
    /// One focus distance for a photo (`focus_diopters`); false on an older phone.
    pub focus_distance: bool,
    /// The ISO the lens takes, from the current camera entry; 0 when it didn't say.
    pub iso_min: i64,
    pub iso_max: i64,
    /// (mode, (width, height)) for the maker's modes that said their size.
    pub extension_sizes: Vec<(String, (i64, i64))>,
}

impl StillCaps {
    /// The size a photo in this mode comes out at; a maker's mode that didn't say is taken at the plain size.
    pub fn size_for(&self, mode: &str) -> Option<(i64, i64)> {
        if mode == "max_res" && self.max_res.is_some() {
            return self.max_res;
        }
        self.extension_sizes.iter().find(|(m, _)| m == mode).map(|(_, s)| *s).or(self.size)
    }

    /// The current lens's, or None when the phone or this lens can't take photos (or hasn't said yet).
    pub fn from_state(state: Option<&Value>) -> Option<StillCaps> {
        let state = state?.as_object()?;
        if py_int(state.get("stills"))? < STILLS_VERSION {
            return None;
        }
        let current = state.get("cameras").and_then(Value::as_array).into_iter().flatten()
            .filter_map(Value::as_object).find(|c| c.get("current").is_some_and(truthy))?;
        let raw = current.get("stills")?.as_object()?;
        let words = |key: &str| -> Vec<String> {
            raw.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
        };
        let number = |key: &str| py_int(raw.get(key)).map_or(0, |n| n.max(0));
        let flag = |key: &str| raw.get(key) == Some(&Value::Bool(true));
        let mut formats = words("formats");
        if !formats.iter().any(|f| f == "jpeg") {
            formats.insert(0, "jpeg".into());
        }
        let extension_sizes = raw.get("extensionSizes").and_then(Value::as_object).into_iter().flatten()
            .filter_map(|(m, v)| Some((m.clone(), size(v.as_object()?, "width", "height")?))).collect();
        // A phone that says how many photos a bracket may have also takes the wider spread of EV that goes with them
        let wide = raw.contains_key("bracketMax");
        let near = current.get("minFocusDistance").and_then(Value::as_f64).filter(|d| d.is_finite() && *d > 0.0);
        let iso = |key: &str| py_int(current.get(key)).map_or(0, |n| n.max(0));
        Some(StillCaps {
            iso_min: iso("isoMin"), iso_max: iso("isoMax"),
            exposure_min_ns: number("exposureMinNs"),
            bracket_max: if wide { number("bracketMax").clamp(2, 100) } else { 9 },
            ev_max: if wide { 12 } else { 6 },
            focus_steps_max: if raw.contains_key("focusStepsMax") { number("focusStepsMax").clamp(2, 100) } else { 30 },
            focus_near_max: if flag("focusBracketing") || flag("focusDistance") { near.unwrap_or(0.0) } else { 0.0 },
            focus_distance: flag("focusDistance") && near.is_some(),
            formats, size: size(raw, "width", "height"), max_res: size(raw, "maxResWidth", "maxResHeight"),
            max_res_raw: flag("maxResRaw"), extensions: words("extensions"), extension_sizes,
            exposure_max_ns: number("exposureMaxNs"), bracketing: flag("bracketing"), focus_bracketing: flag("focusBracketing"),
            noise_reduction_hq: flag("noiseReductionHq"), sharpening_hq: flag("sharpeningHq"), hot_pixel_hq: flag("hotPixelHq"),
            distortion: flag("distortionCorrection"), burst_max: number("burstMax").clamp(1, MAX_BURST),
        })
    }
}

fn truthy(v: &Value) -> bool {
    crate::session_client::truthy(Some(v))
}

/// How a photo is getting on: the phone's state ("waiting", "capturing", "done", "failed"), and what's saved.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StillProgress {
    pub state: String,
    pub shots: i64,
    pub taken: i64,
    pub countdown_ms: i64,
    /// The phone paused the video to take it.
    pub paused: bool,
    pub saved: Vec<String>,
}

/// How a photo ended. files: the paths it saved, in the order taken (some even when it failed later).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StillResult {
    pub ok: bool,
    pub files: Vec<String>,
    pub code: String,
    /// In the desktop's language.
    pub error: String,
    /// The photo's id, when the phone still has some of it to fetch later.
    pub kept: Option<String>,
}

impl StillResult {
    pub fn failed(code: &str, english: &str, files: &[String]) -> StillResult {
        StillResult { ok: false, files: files.to_vec(), code: code.into(), error: reason_text(code, english), kept: None }
    }
}

fn split_ext(name: &str) -> (&str, Option<&str>) {
    match name.rsplit_once('.') {
        Some((stem, ext)) => (stem, Some(ext)),
        None => (name, None),
    }
}

/// folder/name, or name with (2), (3) and so on before its extension when that's taken.
pub fn free_path(folder: &Path, name: &str) -> PathBuf {
    let (stem, ext) = split_ext(name);
    let mut path = folder.join(name);
    let mut n = 2;
    let part = |p: &Path| p.with_file_name(format!("{}.part", p.file_name().unwrap_or_default().to_string_lossy()));
    while path.exists() || part(&path).exists() {
        path = folder.join(match ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        });
        n += 1;
    }
    path
}

/// A free name for name in folder, taken by creating it empty so another photo saving at the same time can't.
pub fn reserve_path(folder: &Path, name: &str) -> std::io::Result<PathBuf> {
    for _ in 0..1000 {
        let path = free_path(folder, name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other(format!("no free name for {name}")))
}

/// The most characters a file name from the phone keeps, extension included.
const MAX_NAME: usize = 120;
/// The longest extension kept when a long name is cut: a longer one isn't one.
const MAX_EXT: usize = 16;

/// Names Windows won't make a file of, with or without an extension.
fn is_device_name(stem: &str) -> bool {
    let up = stem.to_ascii_uppercase();
    matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|p| up.strip_prefix(p).is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9'])))
}

/// A free name for file `name` of a photo whose files are `listed`, taken by creating it empty. A RAW and its JPEG share a name before the
/// extension, so one that has to be numbered because the folder has the other kind already takes the number for both (`chosen` has what
/// the files of this photo settled on).
fn reserve_for_photo(folder: &Path, name: &str, listed: &[String], chosen: &mut HashMap<String, String>) -> std::io::Result<PathBuf> {
    let (stem, ext) = split_ext(name);
    let ext = ext.unwrap_or("");
    let exts: Vec<&str> = listed.iter().map(|n| split_ext(n)).filter(|(s, _)| *s == stem).map(|(_, e)| e.unwrap_or("")).chain([ext]).collect();
    for _ in 0..1000 {
        let using = chosen.get(stem).cloned().unwrap_or_else(|| telescope_core::names::free_stem(folder, stem, &exts));
        let path = folder.join(telescope_core::names::with_ext(&using, ext));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => {
                chosen.insert(stem.to_string(), using);
                return Ok(path);
            }
            // Taken since: look for a name again, with the whole photo in mind
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                chosen.remove(stem);
            }
            Err(e) => return Err(e),
        }
    }
    reserve_path(folder, name)
}

/// A file name from the phone, kept to plain characters and no folders, to a length every drive takes (the extension is kept) and never a
/// name Windows keeps for a device.
pub fn safe_name(name: &str, index: usize) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    let cleaned: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || "_.()-".contains(c) { c } else { '_' }).collect();
    let cleaned = cleaned.trim_matches('.');
    if cleaned.is_empty() {
        return format!("photo_{}.jpg", index + 1);
    }
    let mut name = cleaned.to_string();
    if name.len() > MAX_NAME {
        let (stem, ext) = split_ext(cleaned);
        let ext = ext.filter(|e| e.len() < MAX_EXT).map(|e| format!(".{e}")).unwrap_or_default();
        name = format!("{}{ext}", cleaned_stem(stem, MAX_NAME - ext.len()));
    }
    // A device name is the part before the first dot, whatever follows
    let (first, rest) = name.split_once('.').map_or((name.as_str(), ""), |(first, _)| (first, &name[first.len()..]));
    if is_device_name(first) {
        name = format!("{first}_{rest}");
    }
    name
}

/// `stem` cut to `len` characters, with no dot left at its end.
fn cleaned_stem(stem: &str, len: usize) -> &str {
    stem[..stem.len().min(len)].trim_end_matches('.')
}

/// The exposure as a Duration; a value that can't be one (NaN, negative, absurdly long) is clamped rather than panicking.
fn exposure_duration(seconds: f64) -> Duration {
    Duration::from_secs_f64(if seconds.is_nan() { 0.0 } else { seconds.clamp(0.0, 1e9) })
}

/// How long the sensor is open in all for a photo with these /v1/still options (0 for the video's exposure).
pub fn exposure_seconds(options: &Value) -> f64 {
    let float = |key: &str| match options.get(key) {
        None | Some(Value::Null) => Some(0.0),
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) if s.is_empty() => Some(0.0),
        Some(Value::String(s)) => s.trim().parse().ok(),
        Some(Value::Bool(b)) => Some(*b as i64 as f64),
        Some(_) => None,
    };
    let (Some(exposure_ns), Some(count), Some(steps)) = (float("exposure_ns"), py_int(options.get("count")), py_int(options.get("focus_steps"))) else {
        return 0.0;
    };
    let bracket = match options.get("bracket_ev") {
        Some(Value::String(s)) => s.split(',').filter(|p| !p.trim().is_empty()).count(),
        _ => 0,
    }.max(1);
    (exposure_ns / 1e9).max(0.0) * count.max(1) as f64 * bracket as f64 * steps.max(1) as f64
}

type Progress = Box<dyn Fn(StillProgress) + Send>;
type Alive = Box<dyn Fn() -> bool + Send>;
/// Runs before each file download: false fails it (tests, to stand in for a disk that won't take it).
pub type BeforeFetch = Arc<dyn Fn() -> bool + Send + Sync>;

/// Why a request failed, as far as the photo cares.
enum Failure {
    Http(u16),
    Other(String),
}

impl Failure {
    fn text(&self) -> String {
        match self {
            Failure::Http(code) => format!("HTTP Error {code}"),
            Failure::Other(e) => e.clone(),
        }
    }
}

/// How a file's download ended.
enum Fetch {
    Saved(PathBuf),
    /// Asked for before the phone had it.
    NotYet,
    /// The connection dropped: worth another try.
    Lost(String),
    /// Trying again won't help; why, as reason_text's code.
    Failed(&'static str),
}

/// What cut a download short.
enum Cut {
    NotYet,
    Network(String),
    Disk(String),
    /// More came than the file has.
    TooBig,
    /// Hidden, stopped or out of time, which the caller looks up itself.
    Ended,
}

fn disk(e: std::io::Error) -> Cut {
    Cut::Disk(e.to_string())
}

/// Takes photos on a stream's phone and saves them, one shutter at a time per phone.
#[derive(Clone, Default)]
pub struct Stills {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    /// Who shoots on each phone, and who waits to.
    turns: Turns,
    /// Telescope is quitting.
    quit: AtomicBool,
    /// The photos on their way now, by id.
    active: Mutex<HashSet<String>>,
    /// The phones whose left photos are being fetched now, by source id.
    collecting: Mutex<HashSet<String>>,
    notes: Notes,
    downloads: Downloads,
    /// Source id: the newest whole /v1/state from its phone.
    states: Mutex<HashMap<String, Value>>,
    timings: Mutex<Timings>,
    before_fetch: Mutex<Option<BeforeFetch>>,
}

/// How many files come over from one phone at once, whatever photos they belong to: the phone has room for two computers doing that.
const DOWNLOADS: usize = 4;

/// The files coming over now, by phone.
#[derive(Default)]
struct Downloads(Mutex<HashMap<String, usize>>, Condvar);

struct Download<'a>(&'a Downloads, String);

impl Downloads {
    /// Waits for room as long as `go_on` says to; None when it gave up.
    fn start(&self, phone: &str, go_on: impl Fn() -> bool) -> Option<Download<'_>> {
        let mut under_way = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while under_way.get(phone).is_some_and(|n| *n >= DOWNLOADS) {
            under_way = self.1.wait_timeout(under_way, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
            if !go_on() {
                return None;
            }
        }
        *under_way.entry(phone.into()).or_default() += 1;
        Some(Download(self, phone.into()))
    }
}

impl Drop for Download<'_> {
    fn drop(&mut self) {
        let mut under_way = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = under_way.get_mut(&self.1) {
            *n -= 1;
        }
        self.0.1.notify_all();
    }
}

fn key(source_id: Option<&str>) -> String {
    source_id.unwrap_or("").to_string()
}

impl Stills {
    pub fn new() -> Stills {
        Stills::default()
    }

    /// Keeps where each photo on its way belongs in this file, so one left on the phone is saved there after a restart too.
    pub fn keep_notes_in(&self, file: PathBuf) {
        self.inner.notes.keep_in(file);
    }

    pub fn set_timings(&self, timings: Timings) {
        *self.inner.timings.lock().unwrap() = timings;
    }

    pub fn set_before_fetch(&self, hook: Option<BeforeFetch>) {
        *self.inner.before_fetch.lock().unwrap() = hook;
    }

    pub fn note_state(&self, source_id: Option<&str>, state: &Value) {
        if state.get("cameras").is_some() {
            self.inner.states.lock().unwrap().insert(key(source_id), state.clone());
        }
    }

    /// The stream moved to another lens: its stored state says so, so caps describes that lens.
    pub fn note_lens(&self, source_id: Option<&str>, cam: &Value) {
        let mut states = self.inner.states.lock().unwrap();
        let Some(state) = states.get_mut(&key(source_id)).and_then(Value::as_object_mut) else { return };
        let (Some(cam), Some(id)) = (cam.as_object(), cam.get("id")) else { return };
        let mut cameras: Vec<Value> = state.get("cameras").and_then(Value::as_array).cloned().unwrap_or_default().into_iter().map(|c| match c {
            Value::Object(mut m) if m.get("id") == Some(id) => {
                m.extend(cam.clone());
                m.insert("current".into(), Value::Bool(true));
                Value::Object(m)
            }
            Value::Object(mut m) => {
                m.insert("current".into(), Value::Bool(false));
                Value::Object(m)
            }
            other => other,
        }).collect();
        if !cameras.iter().any(|c| c.get("current").is_some_and(truthy)) {
            let mut added = cam.clone();
            added.insert("current".into(), Value::Bool(true));
            cameras.push(Value::Object(added));
        }
        state.insert("cameras".into(), Value::Array(cameras));
    }

    pub fn caps(&self, source_id: Option<&str>) -> Option<StillCaps> {
        StillCaps::from_state(self.inner.states.lock().unwrap().get(&key(source_id)))
    }

    /// Whether that phone's shutter is taken: a photo is being shot there or waits to be.
    pub fn busy(&self, source_id: Option<&str>) -> bool {
        self.inner.turns.busy(&key(source_id))
    }

    /// Starts a photo against the stream's base ("https://host:port/v1"), after the ones asked for before it; false when too many wait there.
    #[allow(clippy::too_many_arguments)]
    pub fn take(&self, source_id: Option<&str>, base: &str, auth: PhoneAuth, options: Map<String, Value>, folder: PathBuf,
                on_done: Box<dyn FnOnce(StillResult) + Send>, on_progress: Option<Progress>, alive: Option<Alive>) -> bool {
        self.take_unless_hidden(source_id, base, auth, options, folder, on_done, on_progress, alive, None)
    }

    /// `take` that reads `hidden` on the photo's thread right before the request goes to the phone: set, it ends as "hidden" and the phone is never asked.
    #[allow(clippy::too_many_arguments)]
    pub fn take_unless_hidden(&self, source_id: Option<&str>, base: &str, auth: PhoneAuth, options: Map<String, Value>, folder: PathBuf,
                              on_done: Box<dyn FnOnce(StillResult) + Send>, on_progress: Option<Progress>, alive: Option<Alive>,
                              hidden: Option<Arc<AtomicBool>>) -> bool {
        let source = key(source_id);
        let Some(turn) = self.inner.turns.join(&source) else { return false };
        let (inner, base) = (self.inner.clone(), base.to_string());
        std::thread::Builder::new().name("still".into()).spawn(move || {
            let id = crate::util::random_hex(8);
            inner.active.lock().unwrap().insert(id.clone());
            let photo = Photo::new(&inner, &base, &auth, &id, hidden.as_deref(), alive, on_progress);
            let mut end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| photo.take(&source, options, folder, turn)))
                .unwrap_or_else(|_| End::over("failed", "", &[], Then::Keep));
            if !end.result.ok {
                photo.settle(&end.then);
            }
            let open = inner.notes.open(&id);
            if matches!(end.then, Then::Keep) && !open {
                end.then = Then::Forget;
            }
            if open && !end.result.ok {
                end.result.kept = Some(id.clone());
                log::info!("Photo {id} stays on the phone: {}", end.result.error);
                end.result.error = tr(match end.result.code.as_str() {
                    "save" => n_("Couldn't save the photo here. It's kept on the phone."),
                    "interrupted" | "timeout" => n_("Stopped early. What the phone took comes over later."),
                    _ => n_("The photo is kept on the phone and comes over later."),
                });
            }
            // Told first: the phone hearing that it can let go is nothing to wait for
            on_done(end.result);
            photo.settle(&end.then);
            photo.finish(end.then);
            inner.active.lock().unwrap().remove(&id);
        }).is_ok()
    }

    /// Fetches the photos this phone still has for this computer into the folders they were meant for, again every so often while one can't be saved.
    /// `on_saved` hears the plugin that asked for a photo and its files. Nothing happens while that is already going on for the phone.
    pub fn collect(&self, source_id: Option<&str>, base: &str, auth: PhoneAuth, alive: impl Fn() -> bool + Send + Sync + 'static,
                   on_saved: impl Fn(&str, StillResult) + Send + 'static) {
        let source = key(source_id);
        if !self.inner.collecting.lock().unwrap().insert(source.clone()) {
            return;
        }
        let (inner, base, alive) = (self.inner.clone(), base.to_string(), Arc::new(alive));
        let going = Going(self.inner.clone(), source.clone());
        let spawned = std::thread::Builder::new().name("left-photos".into()).spawn(move || {
            let _going = going;
            let on = || alive() && !inner.quit.load(Ordering::SeqCst);
            while on() {
                let Ok(again) = collect_once(&inner, &source, &base, &auth, &alive, &on_saved) else { return };
                if !again {
                    return;
                }
                let until = Instant::now() + inner.timings.lock().unwrap().collect;
                while on() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(100).min(until - Instant::now()));
                }
            }
        });
        if let Err(e) = spawned {
            log::warn!("Couldn't look for photos left on the phone: {e}");
        }
    }

    /// A photo that ended as `kept` isn't wanted after all: its phone deletes what it has, or stops taking it. When it doesn't hear that now
    /// it does the next time it streams, and the photo isn't fetched meanwhile.
    pub fn let_go(&self, source_id: Option<&str>, base: &str, auth: PhoneAuth, id: &str) {
        self.inner.notes.over(id, &key(source_id));
        let (inner, base, id) = (self.inner.clone(), base.to_string(), id.to_string());
        let _ = std::thread::Builder::new().name("still-forget".into()).spawn(move || {
            Photo::new(&inner, &base, &auth, &id, None, None, None).finish(Then::Forget);
        });
    }

    /// `path` stands in for the photo asked for as `_request` until it comes.
    pub fn stand_in(&self, request: u64, path: &Path) {
        self.inner.notes.stand_in(request, path);
    }

    /// Ends every photo here; what the phones still have stays there for the next time.
    pub fn shutdown(&self) {
        self.inner.quit.store(true, Ordering::SeqCst);
    }
}

/// A phone's left photos are being fetched for as long as this lives.
struct Going(Arc<Inner>, String);

impl Drop for Going {
    fn drop(&mut self) {
        self.0.collecting.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
    }
}

/// One round over the photos a phone has left; whether another one is worth it later. An error ends it for good.
fn collect_once(inner: &Arc<Inner>, source: &str, base: &str, auth: &PhoneAuth, alive: &Arc<impl Fn() -> bool + Send + Sync + 'static>,
                on_saved: &impl Fn(&str, StillResult)) -> Result<bool, ()> {
    let look = Photo::new(inner, base, auth, "", None, None, None);
    // Read before the phone's list, so a photo asked for in between isn't taken for a lost one
    let mine = inner.active.lock().unwrap().clone();
    let listed = match look.request("/still", None) {
        Ok(listed) => listed,
        Err(Failure::Http(_)) => return Err(()),
        Err(Failure::Other(_)) => return Ok(true),
    };
    let ids: Vec<String> = listed.get("photos").and_then(Value::as_array).into_iter().flatten()
        .filter_map(|p| p.get("id")?.as_str()).filter(|id| is_id(id)).map(String::from).collect();
    inner.notes.only(source, |id| ids.iter().any(|i| i == id) || mine.contains(id) || inner.active.lock().unwrap().contains(id));
    let mut again = false;
    for id in ids {
        if mine.contains(&id) || !inner.active.lock().unwrap().insert(id.clone()) {
            again = true;
            continue;
        }
        let going = alive.clone();
        let photo = Photo::new(inner, base, auth, &id, None, Some(Box::new(move || going())), None);
        if let Some(mut note) = inner.notes.get(&id) {
            if note.source != source {
                // Never written down here, or lost: from now on it has a note like any other
                note.source = source.into();
                inner.notes.put(&id, note.clone());
            }
            if note.done {
                again |= !photo.finish(Then::Forget);
            } else {
                let owner = note.owner.clone();
                let before = note.got.len();
                let longest = look.timings().longest;
                let stand_in = note.stand_in.clone();
                let mut end = match std::fs::create_dir_all(&note.folder) {
                    // One the phone is still taking may be a long exposure
                    Ok(()) => photo.follow(note, longest, None),
                    Err(e) => End::over("save", &e.to_string(), &[], Then::Keep),
                };
                photo.settle(&end.then);
                if matches!(end.then, Then::Forget) {
                    take_its_place(stand_in, before == 0, &mut end.result.files);
                }
                if !end.result.files.is_empty() {
                    log::info!("Fetched {} files of a photo the phone still had ({before} were here)", end.result.files.len());
                    on_saved(&owner, end.result);
                }
                again |= !photo.finish(end.then);
            }
        }
        inner.active.lock().unwrap().remove(&id);
    }
    Ok(again)
}

/// Photos that came late replace the video's picture that stood in for them, unless someone changed it: a JPEG takes its name, anything else its place.
fn take_its_place(stand_in: Option<notes::StandIn>, all_new: bool, files: &mut [String]) {
    let Some(stand_in) = stand_in.filter(|s| !files.is_empty() && s.untouched()) else { return };
    match files {
        [file] if all_new && Path::new(file.as_str()).extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg")) => match std::fs::rename(&*file, &stand_in.path) {
            Ok(()) => *file = stand_in.path.to_string_lossy().into_owned(),
            Err(e) => log::info!("The late photo keeps its own name: {e}"),
        },
        _ => drop(std::fs::remove_file(&stand_in.path)),
    }
}

/// An id the phone could have been given: it goes into addresses as it is.
fn is_id(id: &str) -> bool {
    (1..=32).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// What becomes of the phone's copy once a photo ended here.
enum Then {
    /// Everything is here, or nothing of it may be: the phone deletes it.
    Forget,
    /// The phone has more than is here, which is fetched later. Its note stays open.
    Keep,
    /// The phone never had it, or has nothing any more.
    Nothing,
}

struct End {
    result: StillResult,
    then: Then,
}

impl End {
    fn over(code: &str, english: &str, files: &[String], then: Then) -> End {
        End { result: StillResult::failed(code, english, files), then }
    }
}

/// One photo on its way.
struct Photo<'a> {
    inner: &'a Inner,
    base: &'a str,
    auth: &'a PhoneAuth,
    id: &'a str,
    hidden: Option<&'a AtomicBool>,
    /// It was hidden at some moment, and a picture taken then stays unseen however soon the cover went again.
    covered: AtomicBool,
    /// Behind locks so the threads fetching its files can use them too.
    alive: Mutex<Option<Alive>>,
    on_progress: Mutex<Option<Progress>>,
}

/// How many files come over side by side: the second one is connected and under way by the time the first is in.
const LANES: usize = 2;

/// Where a photo stands, shared by the thread that asks how it's going and the ones fetching its files.
#[derive(Default)]
struct Board {
    /// The phone's list of files, and whether no more will come.
    listed: Vec<Map<String, Value>>,
    whole: bool,
    status: Map<String, Value>,
    /// The next file nobody fetches yet.
    next: usize,
    saved: BTreeMap<usize, String>,
    bytes: u64,
    /// Files coming over right now.
    loading: usize,
    /// When something last came from the phone, and when a file first failed to come over.
    moved: Option<Instant>,
    failing: Option<Instant>,
    /// Why the photo is over before all of it is here.
    end: Option<&'static str>,
    /// The name each file name of this photo is saved under, so a RAW and its JPEG share one.
    names: HashMap<String, String>,
    aborters: Vec<Aborter>,
}

impl Board {
    fn all_here(&self) -> bool {
        self.whole && self.saved.len() >= self.listed.len()
    }

    fn files(&self) -> Vec<String> {
        self.saved.values().filter(|path| !path.is_empty()).cloned().collect()
    }
}

struct Shared {
    board: Mutex<Board>,
    news: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The photo is over: whoever still waits for something hears it.
    fn end(&self, why: &'static str) {
        let mut board = self.lock();
        board.end.get_or_insert(why);
        self.news.notify_all();
    }

    /// Lets go of this request too when the photo ends.
    fn watch(&self, a: Aborter) {
        let mut board = self.lock();
        if board.end.is_some() { a.abort(); }
        // The ones that are over don't pile up over a long exposure
        board.aborters.retain(Aborter::open);
        board.aborters.push(a);
    }

    /// Lets go of every request still open.
    fn hang_up(&self) {
        for a in self.lock().aborters.drain(..) {
            a.abort();
        }
    }
}

impl<'a> Photo<'a> {
    fn new(inner: &'a Inner, base: &'a str, auth: &'a PhoneAuth, id: &'a str, hidden: Option<&'a AtomicBool>, alive: Option<Alive>, on_progress: Option<Progress>) -> Photo<'a> {
        Photo { inner, base, auth, id, hidden, covered: AtomicBool::new(false), alive: Mutex::new(alive), on_progress: Mutex::new(on_progress) }
    }

    fn timings(&self) -> Timings {
        *self.inner.timings.lock().unwrap()
    }

    fn stopped(&self) -> bool {
        self.inner.quit.load(Ordering::SeqCst)
    }

    fn is_hidden(&self) -> bool {
        if self.hidden.is_some_and(|h| h.load(Ordering::SeqCst)) && !self.covered.swap(true, Ordering::SeqCst) {
            // Written down at once: Telescope may not get to the end of it
            self.inner.notes.over(self.id, "");
        }
        self.covered.load(Ordering::SeqCst)
    }

    fn alive(&self) -> bool {
        self.alive.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_none_or(|a| a())
    }

    /// Why nothing more of the photo is wanted here, if so.
    fn over(&self) -> Option<&'static str> {
        // Quitting reads as a plain failure; nobody is left to read it
        if self.is_hidden() { Some("hidden") } else if self.stopped() { Some("failed") } else if !self.alive() { Some("interrupted") } else { None }
    }

    fn wait(&self, t: Duration) {
        let until = Instant::now() + t;
        while !self.stopped() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20).min(until - Instant::now()));
        }
    }

    fn request(&self, path: &str, body: Option<&Value>) -> Result<Map<String, Value>, Failure> {
        self.request_watched(path, body, &|_| {})
    }

    fn request_watched(&self, path: &str, body: Option<&Value>, watched: &dyn Fn(Aborter)) -> Result<Map<String, Value>, Failure> {
        let url = format!("{}{path}", self.base);
        let text = body.map(python_json);
        let timeout = self.timings().request;
        let req = match &text {
            Some(text) => Request::post(&url, text.as_bytes(), timeout),
            None => Request::get(&url, timeout),
        };
        let mut resp = self.auth.open_any(req.watched(watched)).map_err(|e| Failure::Other(e.to_string()))?;
        let raw = resp.read_capped(MAX_REPLY).map_err(|e| Failure::Other(e.to_string()))?;
        if !(200..300).contains(&resp.status) {
            return Err(Failure::Http(resp.status));
        }
        match serde_json::from_slice::<Value>(&raw) {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Err(Failure::Other("not a JSON object".into())),
            Err(e) => Err(Failure::Other(e.to_string())),
        }
    }

    /// Writes down how the photo ended, before anyone hears of it.
    fn settle(&self, then: &Then) {
        match then {
            Then::Keep => {}
            Then::Nothing => self.inner.notes.drop(self.id),
            Then::Forget => self.inner.notes.over(self.id, ""),
        }
    }

    /// Tells the phone what to do with its copy. The note goes once it has confirmed that it deleted it; false when it still has something for later.
    fn finish(&self, then: Then) -> bool {
        match then {
            Then::Keep => false,
            Then::Nothing => true,
            Then::Forget => match self.request("/still", Some(&json!({"action": "forget", "id": self.id}))) {
                Ok(_) => {
                    self.inner.notes.drop(self.id);
                    true
                }
                Err(e) => {
                    log::debug!("The phone didn't hear that photo {} can go: {}", self.id, e.text());
                    false
                }
            },
        }
    }

    /// Waits for its turn, asks the phone for the photo and fetches it.
    fn take(&self, source: &str, options: Map<String, Value>, folder: PathBuf, turn: Turn) -> End {
        let not_taken = |code: &str, english: &str| End::over(code, english, &[], Then::Nothing);
        let exposure = exposure_duration(exposure_seconds(&Value::Object(options.clone())));
        let mut body = options;
        let transform = body.remove("_photo_transform").and_then(|v| serde_json::from_value::<PhotoTransform>(v).ok());
        let lens_ratio = body.remove("_photo_lens_ratio").and_then(|v| v.as_f64()).unwrap_or(1.0);
        let owner = body.remove("_owner").and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        let request = body.remove("_request").and_then(|v| v.as_u64()).unwrap_or(0);
        let note = Note { source: source.into(), owner, folder: folder.clone(), transform, lens_ratio, request, ..Note::default() };
        // From here on its note is only ever marked as over or, once the phone doesn't have it, dropped
        self.inner.notes.put(self.id, note.clone());
        if !turn.wait(|| self.over().is_none()) {
            return not_taken(self.over().unwrap_or("interrupted"), "");
        }
        // The last look before the phone is asked: a picture that went hidden since the photo was asked for stays untaken
        if self.is_hidden() {
            return not_taken("hidden", "");
        }
        // Before the phone is asked: a photo it takes (a long exposure, a burst) for a folder that can't be made has nowhere to go
        if let Err(e) = std::fs::create_dir_all(&folder) {
            log::warn!("Can't make the photo folder {}: {e}", folder.display());
            return not_taken("save", "");
        }
        body.remove("use_zoom");
        body.insert("action".into(), json!("take"));
        body.insert("id".into(), json!(self.id));
        let body = Value::Object(body);
        let asked = Instant::now();
        let answer = loop {
            let answer = self.request("/still", Some(&body));
            // The photo before it can take the phone a moment to put away, and another computer may be taking one
            let busy = answer.as_ref().is_ok_and(|a| a.get("code").is_some_and(|c| c == "busy"));
            if !busy || asked.elapsed() > self.timings().busy || self.over().is_some() {
                break answer;
            }
            self.wait(Duration::from_millis(50));
        };
        let mut heard = true;
        match answer {
            Ok(started) if started.get("ok").is_some_and(truthy) => {}
            Ok(refused) => {
                let code = refused.get("code").filter(|c| truthy(c)).map(py_str).unwrap_or_else(|| "failed".into());
                return not_taken(&code, &refused.get("error").filter(|e| truthy(e)).map(py_str).unwrap_or_default());
            }
            Err(Failure::Http(404)) => return not_taken("no_photos", ""),
            Err(e @ Failure::Http(..)) => return not_taken("failed", &e.text()),
            // The request may have got there without its answer coming back: the phone knows
            Err(e) => {
                heard = false;
                log::info!("No answer to a photo, asking whether it's being taken: {}", e.text());
            }
        }
        let end = self.follow(note, exposure, Some(turn));
        if !heard && end.result.code == "dropped" { not_taken("lost", "") } else { end }
    }

    /// Fetches a photo's files as the phone gets them done, until all of it is here. `turn` is given up as soon as the phone stopped shooting.
    fn follow(&self, note: Note, exposure: Duration, turn: Option<Turn>) -> End {
        let shared = Shared { board: Mutex::default(), news: Condvar::new() };
        let patience = self.timings().longest + exposure;
        let mut why = std::thread::scope(|scope| {
            for _ in 0..LANES {
                scope.spawn(|| {
                    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.fetch_files(&shared, &note, patience)));
                    if ran.is_err() {
                        shared.end("failed");
                    }
                });
            }
            // Sees a cover or a stop whatever the others wait for, and ends that wait
            scope.spawn(|| while shared.lock().end.is_none() {
                match self.over() {
                    Some(why) => {
                        shared.end(why);
                        shared.hang_up();
                    }
                    None => std::thread::sleep(WATCH_EVERY),
                }
            });
            let why = self.watch(&shared, exposure, turn);
            shared.end("over");
            shared.hang_up();
            why
        });
        let board = shared.board.into_inner().unwrap_or_else(|e| e.into_inner());
        // A cover that landed as the last file was saved
        if why != "hidden" && !board.all_here() && self.is_hidden() {
            why = "hidden";
        }
        let files = board.files();
        let mut got = note.got.clone();
        got.extend(board.saved.keys().filter_map(|n| phone_name(board.listed.get(*n)?)));
        let missing = board.listed.iter().filter_map(phone_name).any(|name| !got.contains(&name));
        let english = board.status.get("error").filter(|e| truthy(e)).map(py_str).unwrap_or_default();
        match why {
            "" => End { result: StillResult { ok: true, files, code: String::new(), error: String::new(), kept: None }, then: Then::Forget },
            // The phone says how its part went wrong, and all it has is here
            "phone" => {
                let code = board.status.get("code").filter(|c| truthy(c)).map(py_str).unwrap_or_else(|| "failed".into());
                End::over(&code, &english, &files, Then::Forget)
            }
            "hidden" | "too_much" | "too_big" => End::over(if why == "too_big" { "failed" } else { why }, "", &files, Then::Forget),
            "dropped" => End::over(why, "", &files, Then::Nothing),
            // It got nowhere on the phone and left nothing there
            "timeout" if !missing => End::over(why, "", &files, Then::Forget),
            _ => End::over(why, "", &files, Then::Keep),
        }
    }

    /// Asks the phone how the photo is getting on until it's over; why it ended ("" when all of it is here).
    fn watch(&self, shared: &Shared, exposure: Duration, mut turn: Option<Turn>) -> &'static str {
        let t = self.timings();
        let (begun, mut heard) = (Instant::now(), Instant::now());
        let (stall_after, longest) = (t.stall + exposure, t.longest + exposure);
        shared.lock().moved = Some(begun);
        let (mut last, mut rev): (Option<Value>, Option<i64>) = (None, None);
        loop {
            if let Some(why) = self.over() {
                return why;
            }
            // Once the phone is done only the files are waited for, unless one doesn't come: then the phone may not have the photo any more
            {
                let mut board = shared.lock();
                if board.whole && board.end.is_none() && !board.all_here() {
                    board = shared.news.wait_timeout(board, WATCH_EVERY).unwrap_or_else(|e| e.into_inner()).0;
                }
                if let Some(end) = board.end {
                    return end;
                }
                if board.all_here() {
                    return if board.status.get("state").is_some_and(|s| s == "failed") { "phone" } else { "" };
                }
                if board.whole && board.failing.is_none() {
                    continue;
                }
            }
            let asked = Instant::now();
            let path = rev.map_or_else(|| format!("/still?id={}", self.id), |rev| format!("/still?id={}&rev={rev}", self.id));
            let status = match self.request_watched(&path, None, &|a| shared.watch(a)) {
                Ok(status) => status,
                Err(e) => {
                    if self.over().is_some() {
                        continue;
                    }
                    if matches!(e, Failure::Http(404)) {
                        return "dropped"; // the phone let go of it, or was never asked
                    }
                    if heard.elapsed() > t.lost_after && shared.lock().loading == 0 {
                        return "lost";
                    }
                    self.wait(t.poll);
                    continue;
                }
            };
            heard = Instant::now();
            let state = status.get("state").and_then(Value::as_str).unwrap_or("").to_string();
            let files: Vec<Map<String, Value>> = status.get("files").and_then(Value::as_array).into_iter().flatten().filter_map(|f| f.as_object().cloned()).collect();
            let countdown = if state == "waiting" { status.get("countdown_ms").cloned().unwrap_or(Value::Null) } else { Value::Null };
            let now = json!([state, status.get("taken"), files.len(), countdown]);
            let new = last.as_ref() != Some(&now);
            last = Some(now);
            let whole = state == "done" || state == "failed";
            let saved = shared.lock().files();
            self.report(&status, saved); // before the downloads, which can take a while for a batch of RAW files
            if whole {
                drop(turn.take()); // the next photo can be taken while this one comes over
            }
            let next_rev = status.get("rev").and_then(Value::as_i64);
            // A phone that holds the answer until there's news is asked again at once
            let held = next_rev.is_some() && (next_rev != rev || asked.elapsed() > t.poll);
            rev = next_rev;
            let stuck = {
                let mut board = shared.lock();
                if new || board.loading > 0 {
                    board.moved = Some(Instant::now());
                }
                (board.listed, board.whole, board.status) = (files, whole, status);
                shared.news.notify_all();
                !whole && (begun.elapsed() > longest || board.moved.is_some_and(|m| m.elapsed() > stall_after))
            };
            if stuck {
                log::warn!("Photo {} got nowhere on the phone ({state}), giving up on it", self.id);
                return "timeout";
            }
            if whole || !held {
                let board = shared.lock();
                if board.end.is_none() && !board.all_here() {
                    drop(shared.news.wait_timeout(board, t.poll));
                }
            }
        }
    }

    fn report(&self, status: &Map<String, Value>, saved: Vec<String>) {
        if let Some(progress) = self.on_progress.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let int = |key: &str| py_int(status.get(key)).unwrap_or(0);
            progress(StillProgress {
                state: status.get("state").filter(|s| truthy(s)).map(py_str).unwrap_or_default(), shots: int("shots").max(1), taken: int("taken"),
                countdown_ms: int("countdown_ms"), paused: status.get("paused").is_some_and(truthy), saved,
            });
        }
    }

    /// Fetches one file after the other that nobody else is on. The next one is asked for before it's there, so the phone sends it the moment it is.
    fn fetch_files(&self, shared: &Shared, note: &Note, patience: Duration) {
        let t = self.timings();
        loop {
            let n = {
                let mut board = shared.lock();
                board.next += 1;
                board.next - 1
            };
            // Ahead of the phone at first, then only once it says the file is there. What's here already isn't asked for at all
            let mut early = note.got.is_empty();
            loop {
                {
                    let mut board = shared.lock();
                    while board.end.is_none() && !early && !board.whole && board.listed.len() <= n {
                        board = shared.news.wait_timeout(board, Duration::from_millis(500)).unwrap_or_else(|e| e.into_inner()).0;
                    }
                    if board.end.is_some() || board.whole && board.listed.len() <= n {
                        return;
                    }
                    if let Some(name) = board.listed.get(n).and_then(phone_name).filter(|name| note.got.contains(name)) {
                        log::debug!("{name} is here already");
                        board.saved.insert(n, String::new());
                        shared.news.notify_all();
                        break;
                    }
                    if n >= MAX_PHOTO_FILES || board.bytes >= MAX_PHOTO_BYTES {
                        drop(board);
                        // The ones before it are still coming over
                        self.after_the_others(shared, n);
                        log::warn!("Photo {} is more than a photo can be, leaving the rest", self.id);
                        return shared.end("too_much");
                    }
                }
                let Some(download) = self.inner.downloads.start(self.base, || shared.lock().end.is_none()) else { return };
                let got = self.fetch(shared, n, note, patience, early);
                drop(download);
                match got {
                    Fetch::Saved(path) => {
                        // On the disk before the phone may ever hear that it's here
                        if let Err(e) = std::fs::OpenOptions::new().write(true).open(&path).and_then(|f| f.sync_all()) {
                            log::debug!("Couldn't flush a photo: {e}");
                        }
                        let name = shared.lock().listed.get(n).and_then(phone_name);
                        if let Some(name) = name {
                            self.inner.notes.got(self.id, name);
                        }
                        let (status, saved) = {
                            let mut board = shared.lock();
                            board.bytes += std::fs::metadata(&path).map_or(0, |m| m.len());
                            board.saved.insert(n, path.to_string_lossy().into_owned());
                            board.failing = None;
                            board.moved = Some(Instant::now());
                            shared.news.notify_all();
                            (board.status.clone(), board.files())
                        };
                        self.report(&status, saved);
                        break;
                    }
                    Fetch::NotYet => early = false,
                    // Asked for ahead: whether it can be had is seen once it's there
                    Fetch::Lost(_) if early && shared.lock().listed.len() <= n => early = false,
                    Fetch::Lost(e) => {
                        if self.over().is_some() || shared.lock().end.is_some() {
                            return;
                        }
                        if shared.lock().failing.get_or_insert_with(Instant::now).elapsed() > t.lost_after {
                            return shared.end("lost");
                        }
                        log::info!("Photo {} didn't come over, trying again: {e}", self.id);
                        early = false;
                        self.wait(t.poll);
                    }
                    Fetch::Failed(why) => return shared.end(why),
                }
            }
        }
    }

    /// Waits until every file before n is saved, or the photo is over.
    fn after_the_others(&self, shared: &Shared, n: usize) {
        let mut board = shared.lock();
        while board.end.is_none() && board.saved.len() < n && self.over().is_none() {
            board = shared.news.wait_timeout(board, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// File n of the photo into its folder under the phone's name (made free). A picture that is hidden before the file is saved is left unsaved.
    /// `early` asks for a file the phone may not have yet, which it then holds the answer for.
    fn fetch(&self, shared: &Shared, n: usize, note: &Note, patience: Duration, early: bool) -> Fetch {
        let deadline = Instant::now() + patience;
        let aborter: Mutex<Option<Aborter>> = Mutex::new(None);
        // Set when the download was cut because the picture went hidden
        let cut = AtomicBool::new(false);
        let covered = || self.is_hidden() && { cut.store(true, Ordering::SeqCst); true };
        // What this download holds on the disk until it's whole
        let mut held: Option<(PathBuf, PathBuf)> = None;
        let mut size_cap = MAX_FILE_BYTES;
        let _loading = Loading::default();
        let mut download = |loading: &Loading| -> Result<PathBuf, Cut> {
            let wait = if early { "&wait=1" } else { "" };
            let url = format!("{}/still/file?id={}&n={n}{wait}", self.base, self.id);
            let watched = |a: Aborter| {
                shared.watch(a.clone());
                *aborter.lock().unwrap_or_else(|e| e.into_inner()) = Some(a);
            };
            let mut resp = match self.auth.open(Request::get(&url, self.timings().file).watched(&watched)) {
                Ok(resp) => resp,
                Err(Error::Http(404)) if early => return Err(Cut::NotYet),
                Err(e) => return Err(Cut::Network(e.to_string())),
            };
            loading.start(shared);
            // The phone's list says what the file is, and comes at about the same time
            let (info, listed) = {
                let mut board = shared.lock();
                while board.listed.len() <= n && !board.whole && board.end.is_none() && Instant::now() < deadline {
                    board = shared.news.wait_timeout(board, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
                }
                let Some(info) = board.listed.get(n).cloned() else { return Err(Cut::Ended) };
                (info, board.listed.clone())
            };
            if covered() {
                return Err(Cut::Ended);
            }
            let hook = self.inner.before_fetch.lock().unwrap().clone();
            if hook.is_some_and(|h| !h()) {
                return Err(Cut::Disk("a test said so".into()));
            }
            let name_of = |i: usize, info: &Map<String, Value>| safe_name(&info.get("name").filter(|v| truthy(v)).map(py_str).unwrap_or_default(), i);
            let all: Vec<String> = listed.iter().enumerate().map(|(i, f)| name_of(i, f)).collect();
            let path = reserve_for_photo(&note.folder, &all[n], &all, &mut shared.lock().names).map_err(disk)?;
            let part = path.with_file_name(format!("{}.part", path.file_name().unwrap_or_default().to_string_lossy()));
            held = Some((part.clone(), path.clone()));
            let size = info.get("size").filter(|v| v.is_i64() || v.is_u64()).and_then(Value::as_u64);
            // What the phone says the file is, never more than a photo can be; the whole download gets as long as a photo does
            size_cap = size.map_or(MAX_FILE_BYTES, |s| s.min(MAX_FILE_BYTES));
            let mut out = std::fs::File::create(&part).map_err(disk)?;
            let mut buf = vec![0u8; CHUNK];
            let mut have = 0u64;
            loop {
                if self.over().is_some() || shared.lock().end.is_some() || Instant::now() > deadline {
                    covered();
                    return Err(Cut::Ended);
                }
                let k = resp.read(&mut buf).map_err(|e| Cut::Network(e.to_string()))?;
                if k == 0 {
                    break;
                }
                have += k as u64;
                if have > size_cap {
                    return Err(Cut::TooBig);
                }
                out.write_all(&buf[..k]).map_err(disk)?;
            }
            drop(out);
            if let Some(size) = size.filter(|size| have != *size) {
                return Err(Cut::Network(format!("got {have} of {size} bytes")));
            }
            // The last look before the photo is kept
            if covered() {
                return Err(Cut::Ended);
            }
            if let Some(transform) = &note.transform {
                let ratio = info.get("lens_ratio").and_then(Value::as_f64).unwrap_or(note.lens_ratio);
                telescope_core::photo::apply_file_or_keep(&part, &transform.for_lens(ratio));
            }
            covered();
            promote(&part, &path, &cut).map_err(Cut::Disk)?;
            Ok(path)
        };
        // A read can sit inside one chunk-size line for as long as bytes trickle in, so the limits are enforced from outside by closing the socket
        let (done, finished) = std::sync::mpsc::channel::<()>();
        let got = std::thread::scope(|scope| {
            let (aborter, cut) = (&aborter, &cut);
            scope.spawn(move || {
                while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = finished.recv_timeout(WATCH_EVERY) {
                    let hidden = self.is_hidden();
                    if hidden {
                        cut.store(true, Ordering::SeqCst);
                    }
                    if hidden || self.over().is_some() || Instant::now() > deadline {
                        if let Some(a) = aborter.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                            a.abort();
                            return;
                        }
                    }
                }
            });
            let got = download(&_loading);
            drop(done);
            got
        });
        _loading.stop(shared);
        let e = match got {
            Ok(path) => return Fetch::Saved(path),
            Err(e) => e,
        };
        if let Some((part, path)) = &held {
            let _ = std::fs::remove_file(part);
            let _ = std::fs::remove_file(path);
        }
        if cut.load(Ordering::SeqCst) {
            return Fetch::Failed("hidden");
        }
        match e {
            Cut::NotYet => Fetch::NotYet,
            Cut::Disk(e) => {
                log::warn!("Couldn't save a photo: {e}");
                Fetch::Failed("save")
            }
            Cut::TooBig => {
                log::warn!("A photo is more than the {size_cap} bytes it should be");
                Fetch::Failed("too_big")
            }
            // The watcher closing the connection at the deadline reads as a dropped one
            _ if Instant::now() > deadline => {
                log::warn!("A photo took too long to come over");
                Fetch::Failed("timeout")
            }
            Cut::Network(e) => Fetch::Lost(e),
            Cut::Ended => Fetch::Lost("over".into()),
        }
    }
}

/// Counts a file as coming over while it does.
#[derive(Default)]
struct Loading(std::cell::Cell<bool>);

impl Loading {
    fn start(&self, shared: &Shared) {
        self.0.set(true);
        shared.lock().loading += 1;
    }

    fn stop(&self, shared: &Shared) {
        if self.0.replace(false) {
            shared.lock().loading -= 1;
        }
    }
}

/// The name the phone gave a file.
fn phone_name(info: &Map<String, Value>) -> Option<String> {
    info.get("name").and_then(Value::as_str).map(String::from)
}

/// A finished download becomes the photo, unless `cut` says the picture went hidden (set by the watcher thread at any moment): looked at
/// before the rename, and again after it, where a cut that raced the rename takes the file back out.
fn promote(part: &Path, path: &Path, cut: &AtomicBool) -> Result<(), String> {
    promote_with(part, path, cut, &|| {})
}

/// `promote` with something that runs between the rename and the second look, which is where a watcher can cut in.
fn promote_with(part: &Path, path: &Path, cut: &AtomicBool, between: &dyn Fn()) -> Result<(), String> {
    if cut.load(Ordering::SeqCst) {
        return Err("hidden".into());
    }
    std::fs::rename(part, path).map_err(|e| e.to_string())?;
    between();
    if cut.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(path);
        return Err("hidden".into());
    }
    Ok(())
}

/// str(value) as Python would print a JSON value.
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

impl PhoneStills for Stills {
    fn note_state(&self, source_id: Option<&str>, state: &Value) {
        Stills::note_state(self, source_id, state);
    }

    fn note_lens(&self, source_id: Option<&str>, camera: &Value) {
        Stills::note_lens(self, source_id, camera);
    }

    fn caps(&self, source_id: Option<&str>) -> Option<Value> {
        Stills::caps(self, source_id).and_then(|c| serde_json::to_value(c).ok())
    }

    fn busy(&self, source_id: Option<&str>) -> bool {
        Stills::busy(self, source_id)
    }

    fn take(&self, source_id: Option<&str>, stream_base: &str, phone: &PairedPhone, options: &Value, folder: &str,
            on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>, alive: Box<dyn Fn() -> bool + Send>) -> bool {
        let options = options.as_object().cloned().unwrap_or_default();
        Stills::take(self, source_id, stream_base, auth_of(phone), options, PathBuf::from(folder),
                     Box::new(move |r| on_done(serde_json::to_value(r).unwrap_or(Value::Null))),
                     Some(Box::new(move |p| on_progress(serde_json::to_value(p).unwrap_or(Value::Null)))), Some(alive))
    }

    fn take_unless_hidden(&self, source_id: Option<&str>, stream_base: &str, phone: &PairedPhone, options: &Value, folder: &str,
                          on_progress: Box<dyn Fn(Value) + Send>, on_done: Box<dyn FnOnce(Value) + Send>, alive: Box<dyn Fn() -> bool + Send>,
                          hidden: Arc<AtomicBool>) -> bool {
        let options = options.as_object().cloned().unwrap_or_default();
        Stills::take_unless_hidden(self, source_id, stream_base, auth_of(phone), options, PathBuf::from(folder),
                                   Box::new(move |r| on_done(serde_json::to_value(r).unwrap_or(Value::Null))),
                                   Some(Box::new(move |p| on_progress(serde_json::to_value(p).unwrap_or(Value::Null)))), Some(alive), Some(hidden))
    }

    fn collect(&self, source_id: Option<&str>, stream_base: &str, phone: &PairedPhone, alive: Box<dyn Fn() -> bool + Send + Sync>,
               on_saved: Box<dyn Fn(&str, Value) + Send>) {
        Stills::collect(self, source_id, stream_base, auth_of(phone), alive, move |owner, r| on_saved(owner, serde_json::to_value(r).unwrap_or(Value::Null)));
    }

    fn let_go(&self, stream_base: &str, phone: &PairedPhone, id: &str) {
        Stills::let_go(self, Some(&phone.id), stream_base, auth_of(phone), id);
    }

    fn stand_in(&self, request: u64, path: &Path) {
        Stills::stand_in(self, request, path);
    }

    fn shutdown(&self) {
        Stills::shutdown(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::https::testing::{serve, Seen, Server};
    use std::sync::mpsc;

    fn full() -> Value {
        json!({"formats": ["jpeg", "heic", "ultrahdr", "raw"], "width": 4080, "height": 3072, "maxResWidth": 8160,
               "maxResHeight": 6144, "maxResRaw": true, "extensions": ["night", "hdr"], "exposureMaxNs": 30_000_000_000i64,
               "bracketing": true, "focusBracketing": true, "noiseReductionHq": true, "sharpeningHq": true,
               "hotPixelHq": true, "distortionCorrection": true, "burstMax": 60})
    }

    fn state_with(stills: Value, version: Option<i64>, current: bool) -> Value {
        let mut state = json!({"cameras": [{"id": "0", "current": !current}, {"id": "2", "current": current, "stills": stills}]});
        if let Some(v) = version {
            state["stills"] = json!(v);
        }
        state
    }

    fn caps(stills: Value) -> Option<StillCaps> {
        StillCaps::from_state(Some(&state_with(stills, Some(1), true)))
    }

    #[test]
    fn a_phone_that_says_its_limits_gets_them_and_an_older_one_keeps_the_old_ones() {
        let old = caps(full()).unwrap();
        assert_eq!((old.bracket_max, old.ev_max, old.focus_steps_max, old.exposure_min_ns, old.focus_near_max), (9, 6, 30, 0, 0.0));
        let mut newer = full();
        newer["bracketMax"] = json!(15);
        newer["focusStepsMax"] = json!(100);
        newer["exposureMinNs"] = json!(125_000);
        let mut state = state_with(newer, Some(1), true);
        state["cameras"][1]["minFocusDistance"] = json!(10.0);
        let c = StillCaps::from_state(Some(&state)).unwrap();
        assert_eq!((c.bracket_max, c.ev_max, c.focus_steps_max, c.exposure_min_ns, c.focus_near_max), (15, 12, 100, 125_000, 10.0));
        // a limit that makes no sense is fitted
        let mut odd = full();
        odd["bracketMax"] = json!(1000);
        odd["focusStepsMax"] = json!(0);
        let c = caps(odd).unwrap();
        assert_eq!((c.bracket_max, c.focus_steps_max), (100, 2));
    }

    #[test]
    fn one_focus_for_a_photo_needs_the_phone_to_say_so() {
        let mut state = state_with(full(), Some(1), true);
        state["cameras"][1]["minFocusDistance"] = json!(10.0);
        assert!(!StillCaps::from_state(Some(&state)).unwrap().focus_distance, "an older phone");
        state["cameras"][1]["stills"]["focusDistance"] = json!(true);
        let c = StillCaps::from_state(Some(&state)).unwrap();
        assert!(c.focus_distance && c.focus_near_max == 10.0);
        state["cameras"][1]["minFocusDistance"] = json!(0.0);
        assert!(!StillCaps::from_state(Some(&state)).unwrap().focus_distance, "a fixed-focus lens");
    }

    #[test]
    fn the_lens_says_its_iso_range() {
        let mut state = state_with(full(), Some(1), true);
        state["cameras"][1]["isoMin"] = json!(50);
        state["cameras"][1]["isoMax"] = json!(3200);
        let c = StillCaps::from_state(Some(&state)).unwrap();
        assert_eq!((c.iso_min, c.iso_max), (50, 3200));
        assert_eq!((caps(full()).unwrap().iso_min, caps(full()).unwrap().iso_max), (0, 0));
    }

    #[test]
    fn the_current_lens_says_what_it_takes() {
        let c = caps(full()).unwrap();
        assert_eq!(c.formats, ["jpeg", "heic", "ultrahdr", "raw"]);
        assert_eq!((c.size, c.max_res, c.max_res_raw), (Some((4080, 3072)), Some((8160, 6144)), true));
        assert_eq!((c.extensions.clone(), c.exposure_max_ns), (vec!["night".to_string(), "hdr".into()], 30_000_000_000));
        assert!(c.bracketing && c.focus_bracketing && c.distortion && c.burst_max == 60);
    }

    #[test]
    fn a_makers_mode_says_its_own_size_and_an_older_phone_falls_back_to_the_plain_one() {
        let mut stills = full();
        stills["extensionSizes"] = json!({"night": {"width": 3840, "height": 2160}, "hdr": {"width": "x"}, "bokeh": 5});
        let c = caps(stills).unwrap();
        assert_eq!((c.size_for("night"), c.size_for("hdr")), (Some((3840, 2160)), Some((4080, 3072))));
        assert_eq!((c.size_for("normal"), c.size_for("max_res")), (Some((4080, 3072)), Some((8160, 6144))));
        let older = caps(full()).unwrap();
        assert!(older.extension_sizes.is_empty() && older.size_for("night") == Some((4080, 3072)));
    }

    #[test]
    fn an_older_phone_or_a_lens_without_photos_takes_none() {
        assert!(StillCaps::from_state(Some(&state_with(full(), None, true))).is_none());
        assert!(StillCaps::from_state(Some(&state_with(full(), Some(0), true))).is_none());
        assert!(StillCaps::from_state(Some(&state_with(Value::Null, Some(1), true))).is_none());
        assert!(StillCaps::from_state(Some(&state_with(full(), Some(1), false))).is_none());
        assert!(StillCaps::from_state(Some(&json!({}))).is_none() && StillCaps::from_state(None).is_none());
    }

    #[test]
    fn odd_values_fall_back_to_the_least_it_can_do() {
        let c = caps(json!({"formats": "raw", "width": "x", "burstMax": -3, "maxResRaw": "yes"})).unwrap();
        assert!(c.formats == ["jpeg"] && c.size.is_none() && c.burst_max == 1 && !c.max_res_raw);
        assert!(c.max_res.is_none() && c.extensions.is_empty() && c.exposure_max_ns == 0);
    }

    #[test]
    fn a_burst_size_nobody_could_take_is_kept_to_a_list_the_card_can_show() {
        let c = caps(json!({"burstMax": 4_000_000_000_000i64})).unwrap();
        assert_eq!(c.burst_max, 1000);
    }

    #[test]
    fn a_name_already_taken_gets_a_number() {
        let dir = telescope_core::testing::scratch_dir("stills-names");
        assert_eq!(free_path(&dir, "IMG_1.jpg"), dir.join("IMG_1.jpg"));
        std::fs::write(dir.join("IMG_1.jpg"), b"x").unwrap();
        assert_eq!(free_path(&dir, "IMG_1.jpg"), dir.join("IMG_1 (2).jpg"));
        std::fs::write(dir.join("IMG_1 (2).jpg.part"), b"x").unwrap();
        assert_eq!(free_path(&dir, "IMG_1.jpg"), dir.join("IMG_1 (3).jpg"));
        assert_eq!(free_path(&dir, "notes"), dir.join("notes"));
    }

    #[test]
    fn names_from_the_phone_stay_in_the_folder() {
        assert_eq!(safe_name("../../etc/passwd", 0), "passwd");
        assert_eq!(safe_name("IMG_20261026_142501_01.dng", 0), "IMG_20261026_142501_01.dng");
        assert_eq!(safe_name("a b<c>.jpg", 0), "a_b_c_.jpg");
        assert_eq!(safe_name("IMG 1.jpg", 0), "IMG_1.jpg");
        assert_eq!(safe_name("", 2), "photo_3.jpg");
        assert_eq!(safe_name("...", 0), "photo_1.jpg");
    }

    #[test]
    fn names_windows_wont_make_a_file_of_are_changed() {
        for reserved in ["CON.jpg", "nul.dng", "Com1.jpg", "LPT9.jpg", "aux", "PRN.tar.gz"] {
            let name = safe_name(reserved, 0);
            assert!(name != reserved && name.ends_with(&reserved[reserved.find('.').unwrap_or(reserved.len())..]), "{reserved} became {name}");
        }
        assert_eq!(safe_name("CON.jpg", 0), "CON_.jpg");
        assert_eq!(safe_name("CONSOLE.jpg", 0), "CONSOLE.jpg");
        assert_eq!(safe_name("COM10.jpg", 0), "COM10.jpg");
        assert_eq!(safe_name("IMG_1.", 0), "IMG_1");
    }

    #[test]
    fn a_long_name_is_cut_before_its_extension_not_through_it() {
        let name = safe_name(&format!("{}.dng", "a".repeat(300)), 0);
        assert!(name.len() <= 120 && name.ends_with(".dng"), "{name}");
        assert!(name.starts_with("aaaa"));
        let no_ext = safe_name(&"b".repeat(300), 0);
        assert_eq!(no_ext.len(), 120);
    }

    #[test]
    fn a_raw_and_its_jpeg_share_a_name_when_the_name_of_one_is_taken() {
        for taken in ["IMG_1.jpg", "IMG_1.dng"] {
            let dir = telescope_core::testing::scratch_dir("stills-pair").join("Photos");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(taken), b"old").unwrap();
            let phone = Phone { files: vec![("IMG_1.jpg".into(), b"jpeg".repeat(10)), ("IMG_1.dng".into(), b"dng!".repeat(10))], ..Phone::default() };
            let (r, _, _) = take(phone, &dir);
            assert!(r.ok, "{r:?}");
            assert_eq!(names(&r.files), ["IMG_1 (2).jpg", "IMG_1 (2).dng"], "with {taken} there already");
            assert_eq!(std::fs::read(dir.join(taken)).unwrap(), b"old");
        }
    }

    #[test]
    fn photos_that_share_a_name_with_nothing_else_keep_their_own() {
        let dir = telescope_core::testing::scratch_dir("stills-unpaired").join("Photos");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("IMG_1.jpg"), b"old").unwrap();
        let phone = Phone { files: vec![("IMG_1.jpg".into(), b"jpeg".repeat(10)), ("IMG_2.jpg".into(), b"jpeg".repeat(10))], ..Phone::default() };
        let (r, _, _) = take(phone, &dir);
        assert_eq!(names(&r.files), ["IMG_1 (2).jpg", "IMG_2.jpg"]);
    }

    #[test]
    fn reasons_are_worded_here_and_unknown_ones_keep_the_phones_english() {
        assert_eq!(reason_text("busy", "whatever"), "The phone is already taking a photo.");
        assert_eq!(reason_text("new_code", "Something new"), "Something new");
        assert_eq!(reason_text("new_code", ""), "The phone couldn't take the photo.");
        assert_eq!(reason_text("interrupted", "The lens changed during the photo"), "The photo was stopped before it finished.");
    }

    #[test]
    fn reserving_a_name_takes_it_for_this_photo() {
        let dir = telescope_core::testing::scratch_dir("stills-reserve");
        let (first, second) = (reserve_path(&dir, "IMG_1.jpg").unwrap(), reserve_path(&dir, "IMG_1.jpg").unwrap());
        assert_eq!((first.file_name().unwrap(), second.file_name().unwrap()), ("IMG_1.jpg".as_ref(), "IMG_1 (2).jpg".as_ref()));
        assert!(first.exists() && second.exists());
    }

    #[test]
    fn a_long_exposure_gets_its_exposure_on_top_of_the_stall_time() {
        assert_eq!(exposure_seconds(&json!({"format": "jpeg"})), 0.0);
        assert_eq!(exposure_seconds(&json!({"exposure_ns": 30_000_000_000i64})), 30.0);
        assert_eq!(exposure_seconds(&json!({"exposure_ns": 2_000_000_000i64, "count": 2, "bracket_ev": "-1,0,1"})), 12.0);
        assert_eq!(exposure_seconds(&json!({"exposure_ns": "x"})), 0.0);
        assert_eq!(exposure_duration(f64::NAN), Duration::ZERO);
        assert_eq!(exposure_duration(-1.0), Duration::ZERO);
        assert_eq!(exposure_duration(1e28), Duration::from_secs(1_000_000_000));
    }

    /// /v1/still as the phone serves it: a photo that takes a couple of polls and leaves the files given.
    #[derive(Clone)]
    struct Phone {
        files: Vec<(String, Vec<u8>)>,
        lens_ratio: Option<f64>,
        polls: i64,
        start: Option<Value>,
        fail: Option<String>,
        missing: bool,
        unreachable: bool,
        dropped: bool,
        early: bool,
        listed: bool,
        /// It answers, but not to being told to forget a photo; how often that happened.
        deaf: bool,
        unheard: usize,
        posts: Vec<Value>,
        forgotten: Vec<String>,
    }

    impl Default for Phone {
        fn default() -> Self {
            Phone { files: vec![("IMG_1.jpg".into(), b"jpeg".repeat(100)), ("IMG_2.dng".into(), b"dng!".repeat(5000))], lens_ratio: None, polls: 2,
                    start: None, fail: None, missing: false, unreachable: false, dropped: false, early: false, listed: false, deaf: false, unheard: 0,
                    posts: Vec::new(), forgotten: Vec::new() }
        }
    }

    fn answer(phone: &Mutex<Phone>, req: &Seen) -> (u16, String, Vec<u8>) {
        let json = |code: u16, v: Value| (code, "application/json".to_string(), v.to_string().into_bytes());
        let mut p = phone.lock().unwrap();
        assert_eq!(req.auth.as_deref(), Some("Bearer token"));
        if req.method == "POST" {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            if p.missing {
                return json(404, json!({"error": "Not Found"}));
            }
            if body["action"] == "forget" {
                assert!(p.posts.iter().any(|post| post["id"] == body["id"]));
                if p.deaf {
                    p.unheard += 1;
                    return json(503, json!({"error": "gone"}));
                }
                p.forgotten.push("abc".into());
                return json(200, json!({"ok": true}));
            }
            p.posts.push(body);
            return json(200, p.start.clone().unwrap_or(json!({"ok": true})));
        }
        if req.path.starts_with("/v1/still/file") {
            let n: usize = req.path.split('&').find_map(|p| p.strip_prefix("n=")).unwrap().parse().unwrap();
            let ready = if p.polls <= 0 { p.files.len() } else { usize::from(p.early && p.listed) };
            return if n < ready { (200, "image/jpeg".into(), p.files[n].1.clone()) } else { json(404, json!({"error": "Not Found"})) };
        }
        if req.path == "/v1/still" {
            let left: Vec<Value> = if p.forgotten.is_empty() { p.posts.iter().map(|post| json!({"id": post["id"], "state": "done"})).collect() } else { Vec::new() };
            return json(200, json!({"photos": left}));
        }
        if p.unreachable {
            return json(503, json!({"error": "gone"}));
        }
        if p.dropped && p.polls <= 1 {
            return json(404, json!({"error": "Not Found"}));
        }
        p.polls -= 1;
        p.listed = true;
        let done = p.polls <= 0;
        let all: Vec<Value> = p.files.iter().map(|(k, v)| {
            let mut info = json!({"name": k, "size": v.len(), "type": "image/jpeg"});
            if let Some(ratio) = p.lens_ratio { info["lens_ratio"] = json!(ratio); }
            info
        }).collect();
        let files: Vec<Value> = if done { all } else if p.early { all.into_iter().take(1).collect() } else { Vec::new() };
        let state = if done { if p.fail.is_some() { "failed" } else { "done" } } else { "capturing" };
        let mut body = json!({"id": "abc", "state": state, "shots": 2, "taken": if done { 2 } else { 1 }, "files": files});
        if let (Some(code), true) = (&p.fail, done) {
            body["code"] = json!(code);
            body["error"] = json!("English");
        }
        json(200, body)
    }

    fn phone(p: Phone) -> (Server, Arc<Mutex<Phone>>) {
        let state = Arc::new(Mutex::new(p));
        let s = state.clone();
        (serve(None, Arc::new(move |req| answer(&s, req))), state)
    }

    /// Waits until nothing goes on any more: the phone hears what becomes of its copy after the photo was reported.
    fn settled(stills: &Stills) {
        let until = Instant::now() + Duration::from_secs(10);
        while !(stills.inner.active.lock().unwrap().is_empty() && stills.inner.collecting.lock().unwrap().is_empty()) {
            assert!(Instant::now() < until, "still going");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn quick() -> Timings {
        Timings { poll: Duration::from_millis(20), ..Timings::default() }
    }

    fn take_with(stills: &Stills, server: &Server, folder: &Path, options: Value, alive: Option<Alive>) -> (StillResult, Vec<StillProgress>) {
        let (tx, rx) = mpsc::channel();
        let progress = Arc::new(Mutex::new(Vec::new()));
        let seen = progress.clone();
        assert!(stills.take(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""),
                            options.as_object().unwrap().clone(), folder.to_path_buf(), Box::new(move |r| tx.send(r).unwrap()),
                            Some(Box::new(move |p| seen.lock().unwrap().push(p))), alive));
        let result = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let progress = progress.lock().unwrap().clone();
        (result, progress)
    }

    fn take(p: Phone, folder: &Path) -> (StillResult, Vec<StillProgress>, Phone) {
        let stills = Stills::new();
        stills.set_timings(quick());
        let (server, state) = phone(p);
        let (r, progress) = take_with(&stills, &server, folder, json!({"format": "jpeg", "raw": 1}), None);
        settled(&stills);
        let p = state.lock().unwrap().clone();
        (r, progress, p)
    }

    fn names(files: &[String]) -> Vec<String> {
        files.iter().map(|f| Path::new(f).file_name().unwrap().to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_photo_of_too_many_files_keeps_the_first_ones() {
        let dir = telescope_core::testing::scratch_dir("stills-many").join("Photos");
        let files = (0..MAX_PHOTO_FILES + 5).map(|n| (format!("IMG_{n}.jpg"), b"x".to_vec())).collect();
        let (r, _, p) = take(Phone { files, ..Phone::default() }, &dir);
        assert_eq!((r.ok, r.code.as_str(), r.files.len()), (false, "too_much", MAX_PHOTO_FILES));
        assert!(r.files.iter().all(|f| Path::new(f).is_file()));
        assert_eq!(p.forgotten, ["abc"]);
    }

    #[test]
    fn a_photo_is_saved_file_by_file_and_the_phone_forgets_it() {
        let dir = telescope_core::testing::scratch_dir("stills-take").join("Photos");
        let (r, progress, p) = take(Phone::default(), &dir);
        assert!(r.ok, "{r:?}");
        assert_eq!(names(&r.files), ["IMG_1.jpg", "IMG_2.dng"]);
        assert_eq!(std::fs::read(dir.join("IMG_2.dng")).unwrap(), b"dng!".repeat(5000));
        assert_eq!(p.posts, vec![json!({"format": "jpeg", "raw": 1, "action": "take", "id": p.posts[0]["id"]})]);
        assert!(is_id(p.posts[0]["id"].as_str().unwrap()));
        assert_eq!(p.forgotten, ["abc"]);
        assert_eq!((progress[0].state.as_str(), progress.last().unwrap().state.as_str()), ("capturing", "done"));
        assert_eq!(progress.last().unwrap().saved, r.files);
        assert!(!std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".part")));
    }

    #[test]
    fn a_photo_whose_picture_went_hidden_before_the_request_leaves_never_asks_the_phone() {
        let dir = telescope_core::testing::scratch_dir("stills-hidden");
        let stills = Stills::new();
        stills.set_timings(quick());
        let (server, _) = phone(Phone::default());
        let go = |hidden: bool| {
            let (tx, rx) = mpsc::channel();
            assert!(stills.take_unless_hidden(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""),
                                              json!({"format": "jpeg"}).as_object().unwrap().clone(), dir.clone(), Box::new(move |r| tx.send(r).unwrap()),
                                              None, None, Some(Arc::new(AtomicBool::new(hidden)))));
            rx.recv_timeout(Duration::from_secs(10)).unwrap()
        };
        let r = go(true);
        assert!(!r.ok && r.code == "hidden" && r.files.is_empty(), "{r:?}");
        assert!(server.seen.lock().unwrap().is_empty(), "the phone was never asked");
        assert!(!stills.busy(Some("phone-1")), "and it's free for the next");
        assert!(go(false).ok, "not hidden: taken as usual");
    }

    /// A photo taken with a flag that reads `hidden`, the way a guarded burst is.
    fn take_guarded(stills: &Stills, server: &Server, folder: &Path, hidden: Arc<AtomicBool>, on_progress: Option<Progress>) -> StillResult {
        let (tx, rx) = mpsc::channel();
        assert!(stills.take_unless_hidden(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""),
                                          json!({"format": "jpeg"}).as_object().unwrap().clone(), folder.to_path_buf(),
                                          Box::new(move |r| tx.send(r).unwrap()), on_progress, None, Some(hidden)));
        rx.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    #[test]
    fn a_burst_whose_picture_goes_hidden_part_way_keeps_what_was_saved_and_drops_the_rest() {
        let dir = telescope_core::testing::scratch_dir("stills-hidden-burst");
        let stills = Stills::new();
        stills.set_timings(quick());
        let (server, state) = phone(Phone { early: true, ..Phone::default() });
        let hidden = Arc::new(AtomicBool::new(false));
        let (cover, covered, begun) = (hidden.clone(), hidden.clone(), AtomicBool::new(false));
        // The second one comes over beside the first, so it's held back until the cover is there
        stills.set_before_fetch(Some(Arc::new(move || {
            let until = Instant::now() + Duration::from_secs(5);
            while begun.load(Ordering::SeqCst) && !covered.load(Ordering::SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
            begun.store(true, Ordering::SeqCst);
            true
        })));
        // The first shot is saved; the cover lands while the phone is still on the second
        let on_progress: Progress = Box::new(move |p| {
            if !p.saved.is_empty() {
                cover.store(true, Ordering::SeqCst);
            }
        });
        let r = take_guarded(&stills, &server, &dir, hidden, Some(on_progress));
        assert!(!r.ok && r.code == "hidden", "{r:?}");
        assert_eq!(names(&r.files), ["IMG_1.jpg"]);
        let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left, ["IMG_1.jpg"], "the second shot was never saved");
        settled(&stills);
        assert_eq!(state.lock().unwrap().forgotten, ["abc"], "the phone lets go of the rest");
    }

    #[test]
    fn a_shot_whose_picture_goes_hidden_while_it_downloads_is_not_saved() {
        let dir = telescope_core::testing::scratch_dir("stills-hidden-shot");
        let stills = Stills::new();
        stills.set_timings(quick());
        let hidden = Arc::new(AtomicBool::new(false));
        let cover = hidden.clone();
        // After the file was asked for and before it is kept
        stills.set_before_fetch(Some(Arc::new(move || {
            cover.store(true, Ordering::SeqCst);
            true
        })));
        let (server, state) = phone(Phone::default());
        let r = take_guarded(&stills, &server, &dir, hidden, None);
        assert!(!r.ok && r.code == "hidden" && r.files.is_empty(), "{r:?}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no file and no partial one");
        settled(&stills);
        assert_eq!(state.lock().unwrap().forgotten, ["abc"]);
    }

    #[test]
    fn a_download_the_watcher_cut_is_never_promoted_to_a_photo() {
        let dir = telescope_core::testing::scratch_dir("stills-promote");
        let (part, path) = (dir.join("a.jpg.part"), dir.join("a.jpg"));
        let cut = AtomicBool::new(false);
        std::fs::write(&part, b"x").unwrap();
        promote(&part, &path, &cut).unwrap();
        assert!(path.is_file() && !part.exists());
        // Cut before the rename: the part stays where the caller removes it, and no photo appears
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&part, b"x").unwrap();
        cut.store(true, Ordering::SeqCst);
        assert_eq!(promote(&part, &path, &cut), Err("hidden".to_string()));
        assert!(!path.exists());
        // Cut by the watcher right after the rename won: the photo is taken back out
        cut.store(false, Ordering::SeqCst);
        std::fs::write(&part, b"x").unwrap();
        let raced = || {
            assert!(path.is_file(), "the rename had won");
            cut.store(true, Ordering::SeqCst);
        };
        assert_eq!(promote_with(&part, &path, &cut, &raced), Err("hidden".to_string()));
        assert!(!path.exists() && !part.exists());
    }

    #[test]
    fn the_take_body_goes_out_as_python_writes_it() {
        let dir = telescope_core::testing::scratch_dir("stills-body");
        let stills = Stills::new();
        stills.set_timings(quick());
        let (server, _) = phone(Phone::default());
        take_with(&stills, &server, &dir, json!({"format": "jpeg", "raw": 1}), None);
        let first = server.seen.lock().unwrap()[0].clone();
        assert_eq!(String::from_utf8(first.body).unwrap().split(", \"id\": ").next().unwrap(), r#"{"format": "jpeg", "raw": 1, "action": "take""#);
    }

    #[test]
    fn received_jpegs_are_transformed_before_saving_and_raw_bytes_are_kept() {
        let dir = telescope_core::testing::scratch_dir("stills-transforms");
        let jpeg = include_bytes!("../../media/fixtures/jpeg/cv2_64x48.jpg").to_vec();
        let raw = b"II*\0unchanged RAW sensor data".to_vec();
        let p = Phone { files: vec![("photo.jpg".into(), jpeg.clone()), ("photo.dng".into(), raw.clone())], lens_ratio: Some(2.0), ..Phone::default() };
        let stills = Stills::new();
        stills.set_timings(quick());
        let (server, _) = phone(p);
        let transform = telescope_core::photo::PhotoTransform { flip_h: true, rotation: 90, zoom: 4.0, ..Default::default() };
        let expected = dir.join("expected.jpg");
        std::fs::write(&expected, &jpeg).unwrap();
        telescope_core::photo::apply_file(&expected, &transform.for_lens(2.0)).unwrap();
        let expected_bytes = std::fs::read(&expected).unwrap();
        std::fs::remove_file(&expected).unwrap();
        let (result, _) = take_with(&stills, &server, &dir, json!({"format": "jpeg", "raw": 1, "desktop_transforms": true,
            "use_zoom": true, "_photo_transform": transform, "_photo_lens_ratio": 3.0}), None);
        assert!(result.ok, "{result:?}");
        assert_eq!(result.files.len(), 2);
        assert_eq!(std::fs::read(&result.files[0]).unwrap(), expected_bytes);
        assert_eq!(std::fs::read(&result.files[1]).unwrap(), raw);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no original or partial copy");
        let body: Value = serde_json::from_slice(&server.seen.lock().unwrap()[0].body).unwrap();
        assert!(body.get("_photo_transform").is_none() && body.get("use_zoom").is_none() && body.get("_photo_lens_ratio").is_none());
        assert_eq!(body["desktop_transforms"], true);
    }

    #[test]
    fn files_with_the_same_name_dont_overwrite_earlier_photos() {
        let dir = telescope_core::testing::scratch_dir("stills-same");
        std::fs::write(dir.join("IMG_1.jpg"), b"older").unwrap();
        let (r, _, _) = take(Phone::default(), &dir);
        assert!(r.files[0].ends_with("IMG_1 (2).jpg") && std::fs::read(dir.join("IMG_1.jpg")).unwrap() == b"older");
    }

    #[test]
    fn a_refusal_is_worded_from_its_code() {
        let p = Phone { start: Some(json!({"ok": false, "code": "unsupported", "error": "This lens can't save HEIC"})), ..Phone::default() };
        let (r, _, _) = take(p, &telescope_core::testing::scratch_dir("stills-refused"));
        assert!(!r.ok && r.code == "unsupported" && r.error.contains("can't take that photo"));
    }

    #[test]
    fn a_photo_that_failed_on_the_phone_keeps_what_was_saved() {
        let p = Phone { fail: Some("interrupted".into()), files: vec![("IMG_1.jpg".into(), b"x".to_vec())], ..Phone::default() };
        let (r, _, p) = take(p, &telescope_core::testing::scratch_dir("stills-failed"));
        assert!(!r.ok && r.code == "interrupted" && r.files.len() == 1);
        assert_eq!(p.forgotten, ["abc"]);
    }

    #[test]
    fn an_older_phone_without_photos() {
        let (r, _, _) = take(Phone { missing: true, ..Phone::default() }, &telescope_core::testing::scratch_dir("stills-old"));
        assert_eq!(r.code, "no_photos");
    }

    #[test]
    fn presses_while_a_photo_is_being_taken_each_get_theirs() {
        let dir = telescope_core::testing::scratch_dir("stills-line");
        let stills = Stills::new();
        stills.set_timings(quick());
        // A phone that says it's busy while it shoots, like the real one
        let shooting = Arc::new(Mutex::new((0, None::<Instant>)));
        let s = shooting.clone();
        let server = serve(None, Arc::new(move |req: &Seen| {
            let json = |v: Value| (200, "application/json".to_string(), v.to_string().into_bytes());
            let mut s = s.lock().unwrap();
            let shoots = s.1.is_some_and(|since| since.elapsed() < Duration::from_millis(40));
            if req.method == "POST" {
                if serde_json::from_slice::<Value>(&req.body).unwrap()["action"] == "forget" {
                    return json(json!({"ok": true}));
                }
                if shoots {
                    return json(json!({"ok": false, "code": "busy"}));
                }
                *s = (s.0 + 1, Some(Instant::now()));
                return json(json!({"ok": true}));
            }
            if req.path.starts_with("/v1/still/file") {
                return if shoots || !req.path.contains("n=0") { (404, "text/plain".into(), Vec::new()) } else { (200, "image/jpeg".into(), vec![s.0; 9]) };
            }
            json(if shoots { json!({"state": "capturing", "files": []}) } else { json!({"state": "done", "files": [{"name": "IMG_1.jpg", "size": 9}]}) })
        }));
        let base = format!("{}/v1", server.base(false));
        let (tx, rx) = mpsc::channel();
        let ask = || {
            let tx = tx.clone();
            stills.take(Some("phone-1"), &base, PhoneAuth::new("token", ""), Map::new(), dir.clone(), Box::new(move |r| tx.send(r).unwrap()), None, None)
        };
        assert!((0..5).all(|_| ask()));
        assert!(stills.busy(Some("phone-1")) && !stills.busy(Some("phone-2")));
        let all: Vec<StillResult> = (0..5).map(|_| rx.recv_timeout(Duration::from_secs(20)).unwrap()).collect();
        assert!(all.iter().all(|r| r.ok && r.files.len() == 1), "{all:?}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 5);
        assert!(!stills.busy(Some("phone-1")));
        // Too many at once are refused, not forgotten about
        assert_eq!((0..20).filter(|_| ask()).count(), telescope_core::turns::MAX_WAITING + 1);
    }

    #[test]
    fn a_photo_left_on_the_phone_is_saved_where_it_belongs_after_a_restart() {
        let dir = telescope_core::testing::scratch_dir("stills-left");
        let (photos, notes) = (dir.join("Photos"), dir.join("notes.json"));
        let (server, state) = phone(Phone { files: (1..=3).map(|n| (format!("IMG_{n}.jpg"), vec![n; 50])).collect(), polls: 1, ..Phone::default() });
        let first = Stills::new();
        first.keep_notes_in(notes.clone());
        first.set_timings(quick());
        // Room for one file only
        let room = Arc::new(std::sync::atomic::AtomicUsize::new(1));
        first.set_before_fetch(Some(Arc::new(move || room.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok())));
        let (r, _) = take_with(&first, &server, &photos, json!({"format": "jpeg", "_owner": "phototrap"}), None);
        settled(&first);
        assert!(r.code == "save" && r.files.len() <= 1, "{r:?}");
        drop(first);

        let next = Stills::new();
        next.keep_notes_in(notes.clone());
        next.set_timings(quick());
        let (tx, rx) = mpsc::channel();
        next.collect(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""), || true, move |owner, r| tx.send((owner.to_string(), r)).unwrap());
        let (owner, late) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        settled(&next);
        assert!(owner == "phototrap" && late.ok && late.files.len() == 3 - r.files.len(), "{late:?}");
        let mut there: Vec<Vec<u8>> = std::fs::read_dir(&photos).unwrap().flatten().map(|f| std::fs::read(f.path()).unwrap()).collect();
        there.sort();
        assert_eq!(there, (1..=3).map(|n| vec![n; 50]).collect::<Vec<_>>(), "each one once");
        assert_eq!(state.lock().unwrap().forgotten, ["abc"]);
        assert!(!std::fs::read_to_string(&notes).unwrap().contains("phototrap"), "nothing to remember any more");
    }

    /// Whatever is on this phone is unwanted: a Telescope that starts anew leaves it there, and has it deleted as soon as the phone hears that.
    fn stays_unwanted(server: &Server, state: &Mutex<Phone>, notes: &Path, photos: &Path) {
        assert!(state.lock().unwrap().forgotten.is_empty());
        state.lock().unwrap().polls = 0; // all of it is there to be had
        let next = Stills::new();
        next.keep_notes_in(notes.into());
        next.set_timings(Timings { collect: Duration::from_millis(20), ..quick() });
        let unheard = state.lock().unwrap().unheard;
        next.collect(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""), || true, |_, r| panic!("fetched {r:?}"));
        let until = Instant::now() + Duration::from_secs(10);
        while state.lock().unwrap().unheard < unheard + 2 {
            assert!(Instant::now() < until, "the phone isn't told again");
            std::thread::sleep(Duration::from_millis(5));
        }
        state.lock().unwrap().deaf = false;
        settled(&next);
        assert_eq!(state.lock().unwrap().forgotten, ["abc"]);
        assert_eq!(std::fs::read_dir(photos).unwrap().count(), 0, "nothing of it was saved");
        assert!(!std::fs::read_to_string(notes).unwrap().contains("phone-1"), "nothing to remember any more");
    }

    #[test]
    fn a_hidden_photo_is_never_fetched_even_when_the_phone_didnt_hear_that_it_can_go() {
        let dir = telescope_core::testing::scratch_dir("stills-hidden-left");
        let (photos, notes) = (dir.join("Photos"), dir.join("notes.json"));
        let (server, state) = phone(Phone { polls: 1000, deaf: true, ..Phone::default() });
        let stills = Stills::new();
        stills.keep_notes_in(notes.clone());
        // Looks at the phone too rarely to see the short cover on its own
        stills.set_timings(Timings { poll: Duration::from_millis(600), ..quick() });
        let hidden = Arc::new(AtomicBool::new(false));
        let ((tx, rx), (seen, looked)) = (mpsc::channel(), mpsc::channel());
        let seen = Mutex::new(seen);
        assert!(stills.take_unless_hidden(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""), Map::new(), photos.clone(),
                                          Box::new(move |r| tx.send(r).unwrap()), Some(Box::new(move |_| drop(seen.lock().unwrap().send(())))), None, Some(hidden.clone())));
        looked.recv_timeout(Duration::from_secs(10)).unwrap();
        hidden.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        hidden.store(false, Ordering::SeqCst);
        let r = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(r.code == "hidden" && r.files.is_empty() && r.kept.is_none(), "{r:?}");
        settled(&stills);
        stays_unwanted(&server, &state, &notes, &photos);
    }

    /// A photo that ends early, and `cancel` in the moment its end is told.
    fn cancelled(name: &str, deaf: bool, cancel: impl FnOnce(&Stills, &str, &str, &Mutex<Phone>) + Send + 'static) -> (Server, Arc<Mutex<Phone>>, PathBuf, PathBuf) {
        let dir = telescope_core::testing::scratch_dir(name);
        let (photos, notes) = (dir.join("Photos"), dir.join("notes.json"));
        let (server, state) = phone(Phone { polls: 1000, deaf, ..Phone::default() });
        let stills = Arc::new(Stills::new());
        stills.keep_notes_in(notes.clone());
        stills.set_timings(quick());
        let base = format!("{}/v1", server.base(false));
        let on = Arc::new(AtomicBool::new(true));
        let (stop, alive) = (on.clone(), on.clone());
        let (theirs, to, there) = (stills.clone(), base.clone(), state.clone());
        assert!(stills.take(Some("phone-1"), &base, PhoneAuth::new("token", ""), Map::new(), photos.clone(),
                            Box::new(move |r| cancel(&theirs, &to, &r.kept.unwrap(), &there)),
                            Some(Box::new(move |_| stop.store(false, Ordering::SeqCst))), Some(Box::new(move || alive.load(Ordering::SeqCst)))));
        settled(&stills);
        (server, state, notes, photos)
    }

    #[test]
    fn a_cancelled_photo_is_never_fetched_even_when_the_phone_didnt_hear_that_it_can_go() {
        let (server, state, notes, photos) = cancelled("stills-cancel-left", true, |stills, base, id, _| stills.let_go(Some("phone-1"), base, PhoneAuth::new("token", ""), id));
        stays_unwanted(&server, &state, &notes, &photos);
    }

    #[test]
    fn nothing_is_written_down_again_for_a_photo_its_phone_has_deleted() {
        let (_server, state, notes, _) = cancelled("stills-cancel-race", false, |stills, base, id, phone| {
            stills.let_go(Some("phone-1"), base, PhoneAuth::new("token", ""), id);
            let until = Instant::now() + Duration::from_secs(10);
            // The phone has heard and the note is gone before the photo's own thread gets any further
            while phone.lock().unwrap().forgotten.is_empty() || stills.inner.notes.open(id) || std::fs::read_to_string(stills.inner.notes.file()).unwrap().contains(id) {
                assert!(Instant::now() < until, "the note stays");
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        assert_eq!(state.lock().unwrap().forgotten, ["abc"]);
        assert!(!std::fs::read_to_string(&notes).unwrap().contains("phone-1"));
    }

    /// What is in the folder once a photo of these files came late, with a picture standing in for it that `then` can touch meanwhile.
    fn after_a_late_one(name: &str, files: &[&str], then: impl FnOnce(&Path)) -> (Vec<(String, Vec<u8>)>, StillResult) {
        let dir = telescope_core::testing::scratch_dir(name);
        let (photos, notes) = (dir.join("Photos"), dir.join("notes.json"));
        std::fs::create_dir_all(&photos).unwrap();
        let (server, _) = phone(Phone { files: files.iter().map(|f| (f.to_string(), b"full".to_vec())).collect(), polls: 1, ..Phone::default() });
        let stills = Stills::new();
        stills.keep_notes_in(notes.clone());
        stills.set_timings(quick());
        stills.set_before_fetch(Some(Arc::new(|| false)));
        let stand_in = photos.join("IMG_press.jpg");
        std::fs::write(&stand_in, b"small one").unwrap();
        stills.stand_in(7, &stand_in);
        let (r, _) = take_with(&stills, &server, &photos, json!({"format": "jpeg", "_request": 7}), None);
        settled(&stills);
        assert!(r.kept.is_some(), "{r:?}");
        then(&stand_in);

        let next = Stills::new();
        next.keep_notes_in(notes);
        next.set_timings(quick());
        let (tx, rx) = mpsc::channel();
        next.collect(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""), || true, move |_, r| tx.send(r).unwrap());
        let late = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        settled(&next);
        let mut there: Vec<(String, Vec<u8>)> = std::fs::read_dir(&photos).unwrap().flatten().map(|f| (f.file_name().to_string_lossy().into_owned(), std::fs::read(f.path()).unwrap())).collect();
        there.sort();
        (there, late)
    }

    #[test]
    fn a_late_photo_takes_the_place_of_the_picture_that_stood_in_for_it() {
        let full = |name: &str| (name.to_string(), b"full".to_vec());
        let (there, late) = after_a_late_one("stills-late-jpeg", &["IMG_1.jpg"], |_| {});
        assert_eq!((there, names(&late.files)), (vec![full("IMG_press.jpg")], vec!["IMG_press.jpg".to_string()]));
        let (there, _) = after_a_late_one("stills-late-raw", &["IMG_1.dng"], |_| {});
        assert_eq!(there, [full("IMG_1.dng")]);
        let (there, _) = after_a_late_one("stills-late-burst", &["IMG_1.jpg", "IMG_2.jpg"], |_| {});
        assert_eq!(there, [full("IMG_1.jpg"), full("IMG_2.jpg")]);
    }

    #[test]
    fn a_picture_someone_edited_or_moved_meanwhile_is_left_alone() {
        let full = |name: &str| (name.to_string(), b"full".to_vec());
        let (there, _) = after_a_late_one("stills-late-edited", &["IMG_1.jpg"], |p| std::fs::write(p, b"cropped").unwrap());
        assert_eq!(there, [full("IMG_1.jpg"), ("IMG_press.jpg".to_string(), b"cropped".to_vec())]);
        let (there, _) = after_a_late_one("stills-late-moved", &["IMG_1.jpg"], |p| std::fs::remove_file(p).unwrap());
        assert_eq!(there, [full("IMG_1.jpg")]);
    }

    #[test]
    fn many_photos_on_their_way_share_a_few_downloads() {
        let stills = Stills::new();
        stills.set_timings(quick());
        let (now, most) = (Arc::new(std::sync::atomic::AtomicUsize::new(0)), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        let (here, peak) = (now.clone(), most.clone());
        let server = serve(None, Arc::new(move |req| {
            let json = |v: Value| (200, "application/json".to_string(), v.to_string().into_bytes());
            if req.path.starts_with("/v1/still/file") {
                peak.fetch_max(here.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(60)); // slow Wi-Fi
                here.fetch_sub(1, Ordering::SeqCst);
                return (200, "image/jpeg".into(), vec![1; 9]);
            }
            json(if req.method == "POST" { json!({"ok": true}) } else {
                json!({"state": "done", "files": (0..4).map(|n| json!({"name": format!("IMG_{n}.jpg"), "size": 9})).collect::<Vec<_>>()})
            })
        }));
        let (dir, base) = (telescope_core::testing::scratch_dir("stills-shared"), format!("{}/v1", server.base(false)));
        let (tx, rx) = mpsc::channel();
        for _ in 0..6 {
            let tx = tx.clone();
            assert!(stills.take(Some("phone-1"), &base, PhoneAuth::new("token", ""), Map::new(), dir.clone(), Box::new(move |r| tx.send(r).unwrap()), None, None));
        }
        assert!((0..6).all(|_| rx.recv_timeout(Duration::from_secs(20)).unwrap().ok));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 24);
        assert!((3..=DOWNLOADS).contains(&most.load(Ordering::SeqCst)), "{most:?} at once");
    }

    #[test]
    fn a_photo_whose_answer_got_lost_is_still_fetched() {
        let stills = Stills::new();
        stills.set_timings(quick());
        let (server, state) = phone(Phone::default());
        let first = Arc::new(AtomicBool::new(true));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (port, behind) = (listener.local_addr().unwrap().port(), server.port);
        std::thread::spawn(move || {
            for mut here in listener.incoming().flatten() {
                let mut there = std::net::TcpStream::connect(("127.0.0.1", behind)).unwrap();
                let (mut rest, mut to) = (here.try_clone().unwrap(), there.try_clone().unwrap());
                std::thread::spawn(move || std::io::copy(&mut rest, &mut to));
                // The phone hears it and answers, and the answer goes nowhere
                if first.swap(false, Ordering::SeqCst) {
                    let _ = std::io::copy(&mut there, &mut std::io::sink());
                } else {
                    let _ = std::io::copy(&mut there, &mut here);
                }
                let _ = here.shutdown(std::net::Shutdown::Both);
            }
        });
        let through = Server { port, seen: server.seen.clone() };
        let (r, _) = take_with(&stills, &through, &telescope_core::testing::scratch_dir("stills-unanswered"), json!({"format": "jpeg"}), None);
        assert!(r.ok && r.files.len() == 2, "{r:?}");
        assert_eq!(state.lock().unwrap().posts.len(), 1);
    }

    #[test]
    fn a_folder_that_cant_be_made_fails_cleanly() {
        let dir = telescope_core::testing::scratch_dir("stills-blocked");
        std::fs::write(dir.join("file"), "not a folder").unwrap();
        let (r, _, p) = take(Phone::default(), &dir.join("file").join("Photos"));
        assert!(!r.ok && r.code == "save");
        // The phone is never asked for a photo that has nowhere to go
        assert!(p.posts.is_empty() && p.forgotten.is_empty(), "{:?}", p.posts);
    }

    #[test]
    fn a_file_that_cant_be_saved_stays_on_the_phone() {
        let stills = Stills::new();
        stills.set_timings(quick());
        stills.set_before_fetch(Some(Arc::new(|| false)));
        let (server, state) = phone(Phone::default());
        let (r, _) = take_with(&stills, &server, &telescope_core::testing::scratch_dir("stills-nosave"), json!({"format": "jpeg"}), None);
        settled(&stills);
        assert_eq!((r.code.as_str(), r.kept.as_deref()), ("save", state.lock().unwrap().posts[0]["id"].as_str()));
        assert!(r.error.contains("kept on the phone"), "{}", r.error);
        assert!(state.lock().unwrap().forgotten.is_empty());
    }

    /// The phone behind a connection that closes part way through a file: `drops` tells for the nth try at one, and whether it's the photo's first file, whether it does.
    fn shaky(server: &Server, drops: impl Fn(usize, bool) -> bool + Send + 'static) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (port, behind) = (listener.local_addr().unwrap().port(), server.port);
        std::thread::spawn(move || {
            let mut files = 0;
            for mut here in listener.incoming().flatten() {
                let mut there = std::net::TcpStream::connect(("127.0.0.1", behind)).unwrap();
                let mut asked = [0u8; 4096];
                let n = here.read(&mut asked).unwrap_or(0);
                let has = |what: &[u8]| asked[..n].windows(what.len()).any(|w| w == what);
                let (is_file, is_first) = (has(b"/still/file"), has(b"&n=0"));
                files += usize::from(is_file);
                let _ = there.write_all(&asked[..n]);
                if !is_file {
                    let (mut rest, mut to) = (here.try_clone().unwrap(), there.try_clone().unwrap());
                    std::thread::spawn(move || std::io::copy(&mut rest, &mut to));
                }
                let most = if is_file && drops(files, is_first) { 300 } else { u64::MAX };
                let _ = std::io::copy(&mut there.take(most), &mut here);
                let _ = here.shutdown(std::net::Shutdown::Both);
            }
        });
        port
    }

    #[test]
    fn a_burst_whose_wifi_drops_is_saved_whole_once_it_is_back_and_given_up_on_if_it_isnt() {
        let run = |name: &str, lost_after: Duration, drops: fn(usize, bool) -> bool| {
            let stills = Stills::new();
            stills.set_timings(Timings { lost_after, ..quick() });
            let (server, state) = phone(Phone { files: (1..=3).map(|n| (format!("IMG_{n}.jpg"), vec![n; 5000])).collect(), ..Phone::default() });
            let through = Server { port: shaky(&server, drops), seen: server.seen.clone() };
            let dir = telescope_core::testing::scratch_dir(name);
            let (r, _) = take_with(&stills, &through, &dir, json!({"format": "jpeg"}), None);
            settled(&stills);
            let mut there: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
            there.sort();
            let p = state.lock().unwrap().clone();
            (r, dir, there, p)
        };
        // Two tries at a file are cut, then it comes over whole
        let (r, dir, there, p) = run("stills-hiccup", Duration::from_secs(30), |n, _| n == 2 || n == 3);
        assert!(r.ok, "{r:?}");
        assert_eq!(there, ["IMG_1.jpg", "IMG_2.jpg", "IMG_3.jpg"]);
        assert_eq!(std::fs::read(dir.join("IMG_2.jpg")).unwrap(), vec![2; 5000]);
        assert_eq!((p.posts.len(), p.forgotten), (1, vec!["abc".to_string()]));

        let (r, _, there, p) = run("stills-gone", Duration::from_millis(300), |_, first| !first);
        assert_eq!((r.code.as_str(), r.files.len()), ("lost", 1));
        assert_eq!(there, names(&r.files), "no half files");
        assert!(r.kept.is_some() && p.forgotten.is_empty(), "the phone keeps the rest");
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_stops_taking_files_ends_the_photo_at_once() {
        use std::os::unix::fs::PermissionsExt;
        let dir = telescope_core::testing::scratch_dir("stills-readonly");
        let stills = Stills::new();
        stills.set_timings(quick());
        let locked = dir.clone();
        stills.set_before_fetch(Some(Arc::new(move || std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).is_ok())));
        let (server, state) = phone(Phone::default());
        let started = Instant::now();
        let (r, _) = take_with(&stills, &server, &dir, json!({"format": "jpeg"}), None);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        if r.ok {
            return; // root writes anywhere
        }
        assert!(r.code == "save" && r.error.contains("Couldn't save"), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        settled(&stills);
        assert!(r.kept.is_some() && state.lock().unwrap().forgotten.is_empty());
    }

    #[test]
    fn progress_is_reported_before_the_downloads() {
        let stills = Stills::new();
        stills.set_timings(quick());
        let order = Arc::new(Mutex::new(Vec::<String>::new()));
        let o = order.clone();
        stills.set_before_fetch(Some(Arc::new(move || {
            o.lock().unwrap().push("fetch".into());
            true
        })));
        let (server, _) = phone(Phone { polls: 1, ..Phone::default() });
        let (tx, rx) = mpsc::channel();
        let o = order.clone();
        assert!(stills.take(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""), Map::new(),
                            telescope_core::testing::scratch_dir("stills-order"), Box::new(move |_| tx.send(()).unwrap()),
                            Some(Box::new(move |p| o.lock().unwrap().push(format!("progress {}", p.saved.len())))), None));
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let order = order.lock().unwrap();
        assert_eq!((order[0].as_str(), order[1].as_str(), order.last().unwrap().as_str()), ("progress 0", "fetch", "progress 2"), "{order:?}");
    }

    fn timed(p: Phone, timings: Timings, options: Value, alive: Option<Alive>) -> (StillResult, Vec<StillProgress>, Phone) {
        let stills = Stills::new();
        stills.set_timings(timings);
        let (server, state) = phone(p);
        let (r, progress) = take_with(&stills, &server, &telescope_core::testing::scratch_dir("stills-timed"), options, alive);
        settled(&stills);
        let p = state.lock().unwrap().clone();
        (r, progress, p)
    }

    #[test]
    fn a_phone_that_stops_answering_keeps_the_photo() {
        let (r, _, p) = timed(Phone { unreachable: true, ..Phone::default() }, Timings { lost_after: Duration::ZERO, ..quick() }, json!({}), None);
        assert_eq!(r.code, "lost");
        assert!(r.kept.is_some() && p.forgotten.is_empty());
    }

    #[test]
    fn a_photo_the_phone_let_go_of_ends_at_once() {
        let (r, progress, _) = timed(Phone { dropped: true, ..Phone::default() }, Timings { lost_after: Duration::from_secs(60), ..quick() }, json!({}), None);
        assert!(r.code == "dropped" && r.error.contains("cancelled") && progress.len() == 1);
    }

    #[test]
    fn a_photo_that_never_ends_is_given_up_on_and_forgotten() {
        let (r, _, p) = timed(Phone { polls: 1000, ..Phone::default() }, Timings { longest: Duration::ZERO, ..quick() }, json!({}), None);
        assert_eq!(r.code, "timeout");
        assert_eq!(p.forgotten, ["abc"]);
    }

    /// A phone that answers every request with a canned status and sends the photo file as a chunked body that never ends; counts what it sent.
    fn endless_phone(advertised: Option<u64>, pace: Duration) -> (u16, Arc<std::sync::atomic::AtomicU64>) {
        phone_that_drips(advertised, pace, false)
    }

    /// With `in_extension` the file's first chunk-size line gets a never-ending extension, a byte per `pace`, instead of chunks.
    fn phone_that_drips(advertised: Option<u64>, pace: Duration, in_extension: bool) -> (u16, Arc<std::sync::atomic::AtomicU64>) {
        use std::io::{BufRead, BufReader};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let sent = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counted = sent.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let counted = counted.clone();
                std::thread::spawn(move || {
                    let mut conn = conn;
                    let mut line = String::new();
                    let mut reader = BufReader::new(conn.try_clone().unwrap());
                    let _ = reader.read_line(&mut line);
                    let mut length = 0usize;
                    loop {
                        let mut h = String::new();
                        if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                            break;
                        }
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = v.trim().parse().unwrap_or(0);
                        }
                    }
                    let _ = std::io::copy(&mut reader.by_ref().take(length as u64), &mut std::io::sink());
                    if line.contains("/v1/still/file") {
                        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: image/jpeg\r\nTransfer-Encoding: chunked\r\n\r\n");
                        if in_extension {
                            let _ = conn.write_all(b"1;");
                            for _ in 0..400 {
                                if conn.write_all(b"a").is_err() {
                                    return;
                                }
                                std::thread::sleep(pace);
                            }
                            return;
                        }
                        let chunk = vec![b'x'; 1 << 20];
                        for _ in 0..64 {
                            let head = format!("{:x}\r\n", chunk.len());
                            if conn.write_all(head.as_bytes()).and_then(|_| conn.write_all(&chunk)).and_then(|_| conn.write_all(b"\r\n")).is_err() {
                                return;
                            }
                            counted.fetch_add(chunk.len() as u64, Ordering::SeqCst);
                            if !pace.is_zero() {
                                std::thread::sleep(pace);
                            }
                        }
                        return;
                    }
                    let size = advertised.map_or(String::new(), |n| format!(", \"size\": {n}"));
                    let body = if line.starts_with("POST") {
                        r#"{"ok": true, "id": "abc"}"#.to_string()
                    } else {
                        format!(r#"{{"id": "abc", "state": "done", "shots": 1, "taken": 1, "files": [{{"name": "big.jpg"{size}}}]}}"#)
                    };
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = conn.write_all(head.as_bytes()).and_then(|_| conn.write_all(body.as_bytes()));
                });
            }
        });
        (port, sent)
    }

    fn take_from(port: u16, timings: Timings) -> StillResult {
        take_from_alive(port, timings, None)
    }

    fn take_from_alive(port: u16, timings: Timings, alive: Option<Alive>) -> StillResult {
        let stills = Stills::new();
        stills.set_timings(timings);
        let (tx, rx) = mpsc::channel();
        let folder = telescope_core::testing::scratch_dir("stills-endless");
        assert!(stills.take(Some("phone-1"), &format!("http://127.0.0.1:{port}/v1"), PhoneAuth::new("token", ""), Map::new(), folder.clone(),
                            Box::new(move |r| tx.send(r).unwrap()), None, alive));
        let r = rx.recv_timeout(Duration::from_secs(20)).unwrap();
        let left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().filter(|e| e.metadata().map(|m| m.len() > 0).unwrap_or(false)).collect();
        assert!(left.is_empty(), "left behind: {left:?}");
        r
    }

    #[test]
    fn a_file_longer_than_the_phone_said_is_dropped_not_downloaded_forever() {
        let (port, sent) = endless_phone(Some(1000), Duration::ZERO);
        let r = take_from(port, quick());
        assert_eq!(r.code, "failed");
        std::thread::sleep(Duration::from_millis(300));
        assert!(sent.load(Ordering::SeqCst) < 32 << 20, "sent {}", sent.load(Ordering::SeqCst));
    }

    #[test]
    fn a_download_that_trickles_forever_runs_out_of_time() {
        let (port, _) = endless_phone(None, Duration::from_millis(50));
        let started = Instant::now();
        let r = take_from(port, Timings { longest: Duration::from_millis(400), ..quick() });
        assert_eq!(r.code, "timeout");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_chunk_line_that_never_ends_runs_out_of_time() {
        let (port, _) = phone_that_drips(None, Duration::from_millis(25), true);
        let started = Instant::now();
        let r = take_from(port, Timings { longest: Duration::from_millis(300), ..quick() });
        assert_eq!(r.code, "timeout");
        assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());
    }

    #[test]
    fn a_chunk_line_that_never_ends_is_dropped_when_the_stream_goes() {
        let (port, _) = phone_that_drips(None, Duration::from_millis(25), true);
        let began = Instant::now();
        let alive: Alive = Box::new(move || began.elapsed() < Duration::from_millis(300));
        let r = take_from_alive(port, Timings { longest: Duration::from_secs(60), ..quick() }, Some(alive));
        assert_eq!(r.code, "interrupted");
        assert!(began.elapsed() < Duration::from_secs(5), "took {:?}", began.elapsed());
    }

    #[test]
    fn a_photo_stopped_on_quit_stays_on_the_phone() {
        let stills = Stills::new();
        stills.set_timings(quick());
        let (server, state) = phone(Phone { polls: 1000, ..Phone::default() });
        let (polled_tx, polled_rx) = mpsc::channel();
        let polled_tx = Mutex::new(polled_tx);
        let (tx, rx) = mpsc::channel();
        assert!(stills.take(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""), Map::new(),
                            telescope_core::testing::scratch_dir("stills-quit"), Box::new(move |r| tx.send(r).unwrap()),
                            Some(Box::new(move |_| { let _ = polled_tx.lock().unwrap().send(()); })), None));
        polled_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        stills.shutdown();
        let r = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        settled(&stills);
        assert_eq!(r.code, "failed");
        assert!(r.kept.is_some() && state.lock().unwrap().forgotten.is_empty());
    }

    #[test]
    fn a_photo_that_stops_moving_on_the_phone_is_given_up_on_and_forgotten() {
        let (r, progress, p) = timed(Phone { polls: 1000, ..Phone::default() }, Timings { stall: Duration::from_millis(500), ..quick() }, json!({}), None);
        assert!(r.code == "timeout" && (r.error.contains("too long") || r.kept.is_some()));
        assert_eq!(p.forgotten, ["abc"]);
        assert_eq!(progress.last().unwrap().state, "capturing");
    }

    #[test]
    fn a_slow_download_doesnt_count_as_the_photo_standing_still() {
        let stills = Stills::new();
        stills.set_timings(Timings { stall: Duration::from_millis(500), ..quick() });
        // A big RAW over Wi-Fi
        stills.set_before_fetch(Some(Arc::new(|| {
            std::thread::sleep(Duration::from_millis(800));
            true
        })));
        let (server, _) = phone(Phone { polls: 2, early: true, ..Phone::default() });
        let (r, _) = take_with(&stills, &server, &telescope_core::testing::scratch_dir("stills-slow"), json!({"format": "jpeg"}), None);
        assert!(r.ok && r.files.len() == 2, "{r:?}");
    }

    #[test]
    fn a_long_exposure_batch_gets_its_exposures_on_top_of_the_longest_wait() {
        let (r, _, _) = timed(Phone { polls: 2, ..Phone::default() }, Timings { longest: Duration::ZERO, ..quick() },
                              json!({"format": "jpeg", "exposure_ns": 5_000_000_000i64}), None);
        assert!(r.ok && r.files.len() == 2);
    }

    #[test]
    fn cancelling_a_long_photo_tells_the_phone_to_forget_it() {
        let stills = Stills::new();
        stills.set_timings(quick());
        let (server, state) = phone(Phone { polls: 1000, ..Phone::default() });
        let alive = Arc::new(AtomicBool::new(true));
        let running = alive.clone();
        let (progress_tx, progress_rx) = mpsc::channel();
        let progress_tx = Mutex::new(progress_tx);
        let (tx, rx) = mpsc::channel();
        assert!(stills.take(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""),
                            json!({"format": "jpeg", "exposure_ns": 30_000_000_000i64}).as_object().unwrap().clone(),
                            telescope_core::testing::scratch_dir("stills-cancel"), Box::new(move |r| tx.send(r).unwrap()),
                            Some(Box::new(move |_| { let _ = progress_tx.lock().unwrap().send(()); })),
                            Some(Box::new(move || running.load(Ordering::SeqCst)))));
        progress_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        alive.store(false, Ordering::SeqCst);
        let result = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(result.code, "interrupted");
        assert!(result.files.is_empty());
        stills.let_go(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""), &result.kept.unwrap());
        let until = Instant::now() + Duration::from_secs(5);
        while state.lock().unwrap().forgotten.is_empty() {
            assert!(Instant::now() < until, "the phone never heard");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_photo_whose_stream_restarts_ends_as_interrupted_at_once() {
        let stills = Stills::new();
        stills.set_timings(Timings { lost_after: Duration::from_secs(60), ..quick() });
        let (server, state) = phone(Phone { polls: 1000, ..Phone::default() });
        let streaming = Arc::new(AtomicBool::new(true));
        let on = streaming.clone();
        let (polled_tx, polled_rx) = mpsc::channel();
        let polled_tx = Mutex::new(polled_tx);
        let (tx, rx) = mpsc::channel();
        assert!(stills.take(Some("phone-1"), &format!("{}/v1", server.base(false)), PhoneAuth::new("token", ""),
                            json!({"format": "heic"}).as_object().unwrap().clone(), telescope_core::testing::scratch_dir("stills-restart"),
                            Box::new(move |r| tx.send(r).unwrap()), Some(Box::new(move |_| { let _ = polled_tx.lock().unwrap().send(()); })),
                            Some(Box::new(move || on.load(Ordering::SeqCst)))));
        polled_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        streaming.store(false, Ordering::SeqCst);
        // The old stream's server went with it
        state.lock().unwrap().unreachable = true;
        let r = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(r.code == "interrupted" && r.error.contains("comes over later"));
    }

    #[test]
    fn a_restart_while_the_phone_cant_be_reached_is_still_interrupted_not_lost() {
        let (r, _, _) = timed(Phone { unreachable: true, ..Phone::default() }, Timings { lost_after: Duration::ZERO, ..quick() },
                              json!({}), Some(Box::new(|| false)));
        assert_eq!(r.code, "interrupted");
    }

    #[test]
    fn a_lens_switch_moves_what_caps_describes() {
        let stills = Stills::new();
        stills.note_state(Some("p"), &state_with(full(), Some(1), false));
        assert!(stills.caps(Some("p")).is_none());
        stills.note_lens(Some("p"), &json!({"id": "2"}));
        assert_eq!(stills.caps(Some("p")).unwrap().burst_max, 60);
        stills.note_state(Some("p"), &json!({"stills": 1}));
        assert!(stills.caps(Some("p")).is_some());
    }
}
