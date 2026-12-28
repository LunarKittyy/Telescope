//! The Chroma key plugin: a green or blue screen, or a colour picked on the preview, swapped for a colour or
//! a picture. The matte is a shader (chroma_key.wgsl) that looks colours up in the same three tables Python builds (`key_tables`,
//! handed over as a texture), so the picture is the one OpenCV makes. Picking the screen's colour needs the frame the key sees, which
//! no shader can hand back: while a pick runs the key steps aside for a CPU step that keeps the newest frame, as Python's process_frame
//! does (keying waits while its own pick runs, so the screen shows to click on).

use crate::chroma_matte;
use crate::cpu::{rgb_at, Rgb};
use crate::shared::{frame_while_used, hex, hsv_to_rgb, no_pictures, parse_hex, read_soon, rgb_to_hsv, with_props, LateFiles, Paired, PictureReader, Wanted, FILE_WAIT};
use serde_json::{json, Map, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};
use telescope_core::actions::{self, Choice, SliderSpec};
use telescope_core::config::clamped_int;
use telescope_core::event::Event;
use telescope_core::frame::{Alpha, CpuStep, Frame, FrameContext, FrameStage, FrameStep, PixelFormat, ShaderStep, Touch};
use telescope_core::host::{FileDialog, FileDialogKind, Host, PickKind, Poster, RequestId};
use telescope_core::i18n::{n_, tr};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, Switched};
use telescope_core::settings::{off_default, reset_config};
use telescope_core::ui::{ActionSpec, CardSpec, SlintSource, UiEvent, UiSpec};

pub const NAME: &str = "chroma_key";
/// The owner of the pipette's pick on the preview, apart from the screen's own so keying doesn't step aside for it.
const BACKDROP_OWNER: &str = "chroma_key.backdrop";
const UI: &str = concat!(include_str!("../ui/parts.slint"), "\n", include_str!("../ui/chroma_key.slint"));
const WGSL: &str = include_str!("chroma_key.wgsl");

/// The screens to pick from, as (saved name, shown name, the colour as B, G, R). Picked has the colour picked on the preview.
pub const SCREENS: [(&str, &str, Option<[u8; 3]>); 3] = [("green", n_("Green"), Some([60, 180, 50])), ("blue", n_("Blue"), Some([190, 80, 20])), ("picked", n_("Picked"), None)];
pub const BACKGROUNDS: [(&str, &str); 2] = [("colour", n_("Colour")), ("picture", n_("Picture"))];
const PICTURES: &str = n_("Pictures (*.png *.jpg *.jpeg *.webp *.bmp)");
/// B, G, R: a dark neutral behind you
pub const DEFAULT_COLOUR: [u8; 3] = [40, 34, 30];
/// Spill comes off colours up to about 60 degrees of hue from the screen's, fading out towards there.
const SPILL_SPREAD: f32 = 0.5;
/// A picked colour is the median of a square this far around the click, at the stream's size.
const SAMPLE: i64 = 4;
/// A picked colour with less colour than this (out of about 128) can't be keyed: grey, white, black.
const MIN_CHROMA: f64 = 12.0;
/// tolerance, softness, spill: their saved names and defaults
const SLIDERS: [(&str, i64); 3] = [("tolerance", 40), ("softness", 30), ("spill", 60)];
const SLIDER_TIPS: [&str; 3] = [n_("Higher values remove more shades of the screen colour."), n_("How soft the edge around you is."), n_("Remove the screen's colour from your edges and skin.")];

/// (Cb, Cr) of a B, G, R colour, centred on 0, as cv2.cvtColor's fixed-point BGR2YCrCb makes them.
pub fn chroma_of(bgr: [u8; 3]) -> (f64, f64) {
    let (b, g, r) = (bgr[0] as i32, bgr[1] as i32, bgr[2] as i32);
    let y = (b * 1868 + g * 9617 + r * 4899 + (1 << 13)) >> 14;
    // saturated to a byte, as OpenCV does: a pure red would reach 256
    let cr = (((r - y) * 11682 + (128 << 14) + (1 << 13)) >> 14).clamp(0, 255);
    let cb = (((b - y) * 9241 + (128 << 14) + (1 << 13)) >> 14).clamp(0, 255);
    (cb as f64 - 128.0, cr as f64 - 128.0)
}

/// Whether a colour has enough colour in it to key on.
pub fn keyable(bgr: [u8; 3]) -> bool {
    let (cb, cr) = chroma_of(bgr);
    cb.hypot(cr) >= MIN_CHROMA
}

/// The three lookup tables, each 65536 long and indexed by Cr << 8 | Cb: how much of a pixel with that colour is kept (255
/// for all of it), and its Cr and Cb once the screen's spill is taken out.
#[derive(Clone, Debug, PartialEq)]
pub struct Tables {
    pub alpha: Vec<u8>,
    pub cr: Vec<u8>,
    pub cb: Vec<u8>,
}

fn table(v: f32) -> u8 {
    v.round_ties_even().clamp(0.0, 255.0) as u8
}

/// key_tables: tolerance, softness and spill are 0..100.
pub fn key_tables(key_bgr: [u8; 3], tolerance: i64, softness: i64, spill: i64) -> Tables {
    let (kcb, kcr) = chroma_of(key_bgr);
    let reach = kcb.hypot(kcr).max(MIN_CHROMA);
    // 0.1 + tolerance / 100 * 0.8, and a pixel this close to the screen's colour goes
    let inner = (reach * (0.1 + tolerance as f64 / 100.0 * 0.8)) as f32;
    // and from there on it fades back in
    let width = (reach * (0.02 + softness as f64 / 100.0 * 0.6)) as f32;
    let (ux, uy) = ((kcb / reach) as f32, (kcr / reach) as f32);
    let (kcb, kcr) = (kcb as f32, kcr as f32);
    let spill = spill as f32 / 100.0;
    let (mut alpha, mut out_cr, mut out_cb) = (vec![0u8; 65536], vec![0u8; 65536], vec![0u8; 65536]);
    for ri in 0..256usize {
        let cr = ri as f32 - 128.0;
        for bi in 0..256usize {
            let cb = bi as f32 - 128.0;
            let distance = (cb - kcb).hypot(cr - kcr);
            let a = ((distance - inner) / width).clamp(0.0, 1.0);
            let along = cb * ux + cr * uy;
            let length = cb.hypot(cr);
            let cos = if length > 1e-3 { along / length.max(1e-3) } else { 0.0 };
            let near = ((cos - SPILL_SPREAD) / (1.0 - SPILL_SPREAD)).clamp(0.0, 1.0);
            let take = along.max(0.0) * near * spill;
            let i = ri * 256 + bi;
            alpha[i] = table(a * 255.0);
            out_cr[i] = table(cr - take * uy + 128.0);
            out_cb[i] = table(cb - take * ux + 128.0);
        }
    }
    Tables { alpha, cr: out_cr, cb: out_cb }
}

impl Tables {
    /// The tables as the 256 x 256 picture the shader reads: red = alpha, green = Cr, blue = Cb.
    pub fn texture(&self) -> Frame {
        let mut data = Vec::with_capacity(65536 * 4);
        for i in 0..65536 {
            data.extend_from_slice(&[self.alpha[i], self.cr[i], self.cb[i], 255]);
        }
        Frame::new(256, 256, PixelFormat::Rgba, data)
    }
}

/// sample(): the colour around (u, v) of a frame (0..1) as B, G, R, as a median so a stray pixel doesn't decide it.
pub fn sample(frame: &Frame, u: f64, v: f64) -> [u8; 3] {
    let (w, h) = (frame.width as i64, frame.height as i64);
    let at = |t: f64, n: i64| ((t * (n - 1) as f64).round_ties_even() as i64).clamp(0, n - 1);
    let (x, y) = (at(u, w), at(v, h));
    let mut channels: [Vec<u8>; 3] = Default::default();
    for py in (y - SAMPLE).max(0)..(y + SAMPLE + 1).min(h) {
        for px in (x - SAMPLE).max(0)..(x + SAMPLE + 1).min(w) {
            if let Some(rgb) = rgb_at(frame, px as usize, py as usize) {
                for c in 0..3 {
                    channels[c].push(rgb[2 - c]);
                }
            }
        }
    }
    let median = |v: &mut Vec<u8>| {
        v.sort_unstable();
        match v.len() {
            0 => 0,
            n if n % 2 == 1 => v[n / 2],
            n => ((v[n / 2 - 1] as u16 + v[n / 2] as u16) / 2) as u8,
        }
    };
    [median(&mut channels[0]), median(&mut channels[1]), median(&mut channels[2])]
}

/// What the key sees while its pick runs, kept for the click to read.
struct Tap(Arc<Mutex<Option<Frame>>>);

impl CpuStep for Tap {
    fn touch(&self, _ctx: &dyn FrameContext) -> Touch {
        Touch::Reads
    }

    fn process(&mut self, frame: &mut Frame, _ctx: &dyn FrameContext) {
        // A clone shares the pixels, and a later step that changes them gets a copy of its own
        *self.0.lock().unwrap() = Some(frame.clone());
    }
}

/// Cuts the person out for the streams that want it: gives the picture the key's matte as its alpha, worked out from the picture as it is before the key runs. It runs in the stage before the key's own, so the matte is the one of the clean picture and nothing else is changed.
struct Cut {
    tables: Arc<Tables>,
    wanted: Wanted,
}

impl CpuStep for Cut {
    fn idle(&self, source_id: Option<&str>, _cut_out: bool) -> bool {
        source_id.is_some_and(|id| !self.wanted.has(id))
    }

    fn touch(&self, ctx: &dyn FrameContext) -> Touch {
        if self.wanted.has(ctx.source_id()) { Touch::Reads } else { Touch::Nothing }
    }

    fn process(&mut self, frame: &mut Frame, ctx: &dyn FrameContext) {
        // the first producer to attach one is the one used
        if frame.alpha().is_some() || !self.wanted.has(ctx.source_id()) {
            return;
        }
        let Some(rgb) = Rgb::from_frame(frame) else { return };
        let data = chroma_matte::cut_out(&rgb.data, (rgb.w, rgb.h), &self.tables);
        // the colour already has the screen's replacement in it, so it isn't multiplied by the matte
        frame.set_alpha(Arc::new(Alpha::new(frame.width, frame.height, data, false)));
    }

    fn keeps_geometry(&self) -> bool {
        true
    }
}

/// A saved colour: three whole numbers 0..255 in a list.
fn bgr(value: Option<&Value>) -> Option<[u8; 3]> {
    let list = value?.as_array().filter(|l| l.len() == 3)?;
    let mut out = [0u8; 3];
    for (o, c) in out.iter_mut().zip(list) {
        let n = c.as_i64().or_else(|| c.as_u64().and_then(|u| i64::try_from(u).ok()))?;
        *o = u8::try_from(n).ok()?;
    }
    Some(out)
}

/// What the baked tables were made from: the key colour and the sliders.
type TablesKey = (String, [i64; 3]);

/// A read of the picture that has finished: which read it was, for what path, and what came of it.
type Landed = (u64, String, Option<Frame>);

/// Posted by the thread that read the picture.
const POST_PICTURE: &str = "picture_read";

#[derive(Clone)]
pub struct ChromaKeyPlugin {
    on: bool,
    screen: &'static str,
    /// B, G, R picked on the preview
    picked: Option<[u8; 3]>,
    colour: [u8; 3],
    /// The colour as the pad and the strip left it (hue, saturation, brightness), so a grey keeps its hue
    hsv: (f32, f32, f32),
    sliders: [i64; 3],
    background: &'static str,
    picture_path: String,
    /// The picture in full, kept only while it's what's behind you (it can be 4K); the card and the thumb need no more.
    picture: Option<Frame>,
    /// Whether the picture could be read when it was chosen or loaded.
    has_picture: bool,
    picture_problem: String,
    /// The picture's small copy for the Choose control, and whether the card has it yet.
    thumb: Option<Frame>,
    thumb_sent: bool,
    /// What the last pick said: a short word, and the sentence for its tooltip.
    status: Option<(String, String)>,
    paired: Paired,
    held: Option<bool>,
    /// Keying waits while the screen's colour is picked, so the screen shows to click on.
    picking: bool,
    last: Arc<Mutex<Option<Frame>>>,
    reader: PictureReader,
    /// Where a read of the saved picture is done: on a thread, with the host's poster to say it landed.
    poster: Option<Arc<dyn Poster>>,
    late: LateFiles<Frame>,
    /// Which read counts: the newest one started, and whether it's still out.
    read_gen: u64,
    reading: bool,
    /// The read that's out is the first look at a saved picture, which is taken to be there until it says otherwise.
    looking: bool,
    /// The picture couldn't be read when it was wanted; no more tries until the path changes or the key goes off and on.
    read_failed: bool,
    landed: Arc<Mutex<Vec<Landed>>>,
    asked: Option<RequestId>,
    /// set_config has no host: the card hears the settings with the next hook that has one.
    pending: bool,
    cached: Option<(TablesKey, Arc<Tables>)>,
    /// The cached tables as the shader's picture: the same one each time the step is made, so the pipeline sees the same step (a new one there makes a dark frame)
    keys: Option<(Arc<Tables>, Frame)>,
    /// The streams whose cut-out is wanted (Event::CutOutWantedBy), which the step that makes it reads
    wanted: Wanted,
    /// What the host was last told with set_hiding: None until it has been.
    told_hiding: Option<bool>,
    /// A new camera's settings or the shown camera changed: what it hides is told again even if it matches what was told last.
    retell_hiding: bool,
}

impl Default for ChromaKeyPlugin {
    fn default() -> Self {
        ChromaKeyPlugin::new()
    }
}

impl ChromaKeyPlugin {
    pub fn new() -> ChromaKeyPlugin {
        ChromaKeyPlugin::with_reader(no_pictures())
    }

    /// With the reader that turns a picture file into a frame (shared::picture_reader of the app's Media).
    pub fn with_reader(reader: PictureReader) -> ChromaKeyPlugin {
        ChromaKeyPlugin {
            on: false,
            screen: "green",
            picked: None,
            colour: DEFAULT_COLOUR,
            hsv: rgb_to_hsv([DEFAULT_COLOUR[2], DEFAULT_COLOUR[1], DEFAULT_COLOUR[0]], (0.0, 0.0)),
            sliders: [SLIDERS[0].1, SLIDERS[1].1, SLIDERS[2].1],
            background: "colour",
            picture_path: String::new(),
            picture: None,
            has_picture: false,
            picture_problem: String::new(),
            thumb: None,
            thumb_sent: true,
            status: None,
            paired: Paired::default(),
            held: None,
            picking: false,
            last: Arc::new(Mutex::new(None)),
            reader,
            poster: None,
            late: LateFiles::new(frame_while_used),
            read_gen: 0,
            reading: false,
            looking: false,
            read_failed: false,
            landed: Arc::new(Mutex::new(Vec::new())),
            asked: None,
            pending: true,
            cached: None,
            keys: None,
            wanted: Wanted::default(),
            told_hiding: None,
            retell_hiding: false,
        }
    }

    pub fn is_on(&self) -> bool {
        self.on
    }

    /// The screen's colour as B, G, R; None while Picked has nothing picked.
    fn key_colour(&self) -> Option<[u8; 3]> {
        if self.screen == "picked" {
            return self.picked;
        }
        SCREENS.iter().find(|(k, ..)| *k == self.screen).and_then(|(.., bgr)| *bgr)
    }

    fn screen_index(&self) -> usize {
        SCREENS.iter().position(|(k, ..)| *k == self.screen).unwrap_or(0)
    }

    // ── What the card shows ───────────────────────────────────────────

    fn fixed_props() -> Value {
        json!({
            "switch-name": tr("Chroma key"),
            "switch-help": tr("Replace the green or blue screen behind you."),
            "slider-tips": SLIDER_TIPS.iter().map(|t| tr(t)).collect::<Vec<_>>(),
            "colour-tip": tr("Pick the colour that goes behind you."),
            "pipette-tip": tr("Pick from the preview"),
            "picture-choose-tip": tr("Pick the picture that goes behind you."),
        })
    }

    fn all_props(&self) -> Value {
        let picked_tip = if self.picked.is_some() { tr("The colour picked from the preview. Click to pick again.") } else { String::new() };
        let text = self.status_text();
        let (r, g, b) = (self.colour[2], self.colour[1], self.colour[0]);
        json!({
            "active": self.paired.on(),
            "on": self.on,
            "screen": self.screen_index(),
            "screen-tip": picked_tip,
            "has-picked": self.picked.is_some(),
            "picked-colour": hex(self.picked.map_or([128, 128, 128], |p| [p[2], p[1], p[0]])),
            "slider-value": self.sliders,
            "slider-text": self.sliders.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
            "behind": BACKGROUNDS.iter().position(|(k, _)| *k == self.background).unwrap_or(0),
            "backdrop-colour": hex([r, g, b]),
            "screen-colour": hex(self.key_colour().map_or([128, 128, 128], |k| [k[2], k[1], k[0]])),
            "colour-h": self.hsv.0,
            "colour-s": self.hsv.1,
            "colour-v": self.hsv.2,
            "colour-hex": hex([r, g, b]),
            "channel-value": [r, g, b],
            "picture-text": file_name(&self.picture_path),
            "has-picture": self.has_picture,
            "picture-problem": self.picture_problem,
            "picture-tip": self.picture_path,
            "reset-shown": self.reset_shown(),
            "status": text,
            "status-detail": self.status.as_ref().map(|s| s.1.clone()).unwrap_or_default(),
            "status-kind": if self.status_text().is_empty() { "status_dim" } else { "status_warn" },
        })
    }

    /// What the status line says: a message from the last pick, else the note about the picture.
    fn status_text(&self) -> String {
        self.status.as_ref().map(|s| s.0.clone()).unwrap_or_default()
    }

    /// Tells the host when the screen starts or stops being keyed out, without waiting for the stream's steps to be made again.
    fn report_hiding(&mut self, host: &mut dyn Host) {
        let hiding = self.on && !self.picking && self.key_colour().is_some();
        if self.retell_hiding || self.told_hiding != Some(hiding) {
            self.retell_hiding = false;
            self.told_hiding = Some(hiding);
            host.set_hiding(NAME, None, hiding);
            // Background reads it to leave a wanted cut-out to the key instead of switching its blur on
            let _ = host.share(NAME, "keying", Some(json!(hiding)));
        }
    }

    fn show(&mut self, host: &mut dyn Host) {
        self.report_hiding(host);
        let mut props = self.all_props();
        props["status"] = json!(self.status_text());
        host.set_ui_props("card", &props);
        if !self.thumb_sent {
            self.thumb_sent = true;
            let empty = Frame::new(0, 0, telescope_core::frame::PixelFormat::Rgba, Vec::new());
            host.set_ui_image("card", "picture-thumb", self.thumb.as_ref().unwrap_or(&empty));
        }
    }

    /// The card's own switch is not part of its Reset.
    const RESET_KEPT: &'static [&'static str] = &["on"];

    fn reset_shown(&self) -> bool {
        off_default(&self.get_config(), &ChromaKeyPlugin::new().get_config(), Self::RESET_KEPT)
    }

    fn reset(&mut self, host: &mut dyn Host) {
        let cfg = reset_config(&self.get_config(), &ChromaKeyPlugin::new().get_config(), Self::RESET_KEPT);
        if self.set_config(&cfg).is_ok() {
            self.pending = false;
            self.changed(host);
        }
    }

    fn catch_up(&mut self, host: &mut dyn Host) {
        if self.pending {
            self.pending = false;
            self.status = None;
            self.show(host);
        }
    }

    /// _changed: everything the settings decide has to be shown, kept and handed to the stream again.
    fn changed(&mut self, host: &mut dyn Host) {
        self.status = None;
        self.settle_picture();
        self.show(host);
        host.schedule_save();
        host.refresh_frame_step();
    }

    // ── Handlers ──────────────────────────────────────────────────────

    fn set_on(&mut self, host: &mut dyn Host, on: bool) {
        self.on = on;
        self.changed(host);
    }

    fn set_screen(&mut self, host: &mut dyn Host, screen: &'static str) {
        // Nothing picked yet: stay on what it was until one comes in
        if screen == "picked" && self.picked.is_none() {
            self.show(host);
            self.pick(host);
            return;
        }
        self.screen = screen;
        self.changed(host);
        if screen == "picked" {
            // after changed, whose status would hide why a pick couldn't start
            self.pick(host);
        }
    }

    fn pick(&mut self, host: &mut dyn Host) {
        if !host.pick_on_preview(NAME, PickKind::Point, None, &tr("Click the screen behind you on the preview. Esc cancels.")) {
            self.status = Some((tr("Not streaming"), tr("Start streaming to pick the screen's colour on the preview.")));
            self.show(host);
        }
    }

    fn picked_point(&mut self, host: &mut dyn Host, pick: &telescope_core::host::Pick) {
        // The key's own input at the spot clicked: shown is already mapped back past later warps (Desk mode), and this frame comes
        // before anything later changes colours, unlike the preview's picture
        let kept = self.last.lock().unwrap().clone();
        let (frame, at) = if let (Some(frame), Some(at)) = (kept, pick.shown.first()) {
            (frame, *at)
        } else if let (Some(shown), Some(at)) = (&pick.picture, pick.in_picture.first()) {
            (shown.clone(), *at)
        } else {
            return;
        };
        let colour = sample(&frame, at[0] as f64, at[1] as f64);
        if !keyable(colour) {
            self.status = Some((tr("No colour there"), tr("That spot has hardly any colour. Click the screen itself.")));
            self.show(host);
            return;
        }
        self.picked = Some(colour);
        self.screen = "picked";
        self.changed(host);
    }

    /// The backdrop colour as a B, G, R: the pad's numbers, or a colour that came from somewhere else and keeps the hue a grey had.
    fn set_colour(&mut self, host: &mut dyn Host, bgr: [u8; 3]) {
        self.colour = bgr;
        self.hsv = rgb_to_hsv([bgr[2], bgr[1], bgr[0]], (self.hsv.0, self.hsv.1));
        self.changed(host);
    }

    fn pick_backdrop(&mut self, host: &mut dyn Host) {
        if !host.pick_on_preview(BACKDROP_OWNER, PickKind::Point, None, &tr("Click a colour on the preview. Esc cancels.")) {
            self.status = Some((tr("Not streaming"), tr("Start streaming to pick a colour on the preview.")));
            self.show(host);
        }
    }

    fn picked_backdrop(&mut self, host: &mut dyn Host, pick: &telescope_core::host::Pick) {
        // What the preview showed, so the colour is the one that was clicked
        let (Some(shown), Some(at)) = (&pick.picture, pick.in_picture.first()) else { return };
        let bgr = sample(shown, at[0] as f64, at[1] as f64);
        self.set_colour(host, bgr);
    }

    fn set_background(&mut self, host: &mut dyn Host, background: &'static str) {
        self.background = background;
        self.changed(host);
    }

    fn choose_picture(&mut self, host: &mut dyn Host) {
        let start = Path::new(&self.picture_path).parent().filter(|p| !self.picture_path.is_empty() && !p.as_os_str().is_empty())
            .map_or_else(|| std::env::home_dir().unwrap_or_default().display().to_string(), |p| p.display().to_string());
        let dialog = FileDialog { kind: FileDialogKind::Open, title: tr("Choose a picture"), start, filters: vec![tr(PICTURES)] };
        self.asked = host.pick_file(&dialog);
    }

    fn read_picture(&self) -> Option<Frame> {
        if self.picture_path.is_empty() {
            return None;
        }
        (self.reader)(&self.picture_path).ok().filter(|f| f.width > 0 && f.height > 0)
    }

    /// Reads the picture for the card (its thumb and whether it opens); settle_picture decides whether it stays in full.
    fn load_picture(&mut self, path: &str) {
        self.picture_path = path.to_string();
        let picture = self.read_picture();
        self.take_picture(picture);
    }

    /// The same for the settings' picture, on a thread that is only waited for a moment: the rest comes with picture_landed.
    fn load_saved_picture(&mut self, path: &str) {
        if self.late.is_copy() {
            // settle_picture gets it, if it's shown at all
            self.picture_path = path.to_string();
            self.take_picture(None);
            (self.has_picture, self.picture_problem) = (!path.is_empty(), String::new());
            return;
        }
        let Some(poster) = self.poster.clone().filter(|_| !path.is_empty()) else { return self.load_picture(path) };
        self.picture_path = path.to_string();
        self.take_picture(None);
        let (gen, reader, landed, file, late) = (self.read_gen, self.reader.clone(), self.landed.clone(), path.to_string(), path.to_string());
        let read = move || reader(&file).ok().filter(|f| f.width > 0 && f.height > 0);
        let later = move |frame| {
            landed.lock().unwrap().push((gen, late, frame));
            poster.post(POST_PICTURE, json!({"gen": gen}));
        };
        match read_soon("chroma-key-picture", FILE_WAIT, read, later) {
            Some(frame) => self.take_picture(frame),
            None => {
                self.has_picture = true;
                self.picture_problem = String::new();
                self.reading = true;
                self.looking = true;
            }
        }
    }

    /// What reading picture_path gave.
    fn take_picture(&mut self, picture: Option<Frame>) {
        self.picture = picture;
        self.has_picture = self.picture.is_some();
        self.thumb = self.picture.as_ref().map(|p| crate::shared::picture_thumb(p, 96));
        self.thumb_sent = false;
        self.picture_problem = if !self.picture_path.is_empty() && !self.has_picture { tr("Can't open that picture") } else { String::new() };
        self.read_failed = false;
        // a read still out was for the old path
        self.read_gen += 1;
        self.reading = false;
        self.looking = false;
    }

    /// Reads the picture for the stream on a thread; false when there's nowhere to post the result.
    fn read_on_thread(&mut self) -> bool {
        let Some(poster) = self.poster.clone() else { return false };
        self.read_gen += 1;
        let (gen, path, reader, landed) = (self.read_gen, self.picture_path.clone(), self.reader.clone(), self.landed.clone());
        let spawned = std::thread::Builder::new().name("chroma-key-picture".into()).spawn(move || {
            let frame = reader(&path).ok().filter(|f| f.width > 0 && f.height > 0);
            landed.lock().unwrap().push((gen, path, frame));
            poster.post(POST_PICTURE, json!({"gen": gen}));
        });
        self.reading = spawned.is_ok();
        spawned.is_ok()
    }

    /// A read finished: keep it if it's still the one wanted, else drop it.
    fn picture_landed(&mut self, host: &mut dyn Host) {
        let done: Vec<Landed> = std::mem::take(&mut *self.landed.lock().unwrap());
        let Some((_, _, frame)) = done.into_iter().find(|(gen, path, _)| *gen == self.read_gen && *path == self.picture_path) else { return };
        if self.looking {
            self.take_picture(frame);
            self.settle_picture();
            self.show(host);
            host.refresh_frame_step();
            return;
        }
        if !std::mem::take(&mut self.reading) || !self.has_picture || !(self.on && self.background == "picture") {
            return;
        }
        match frame {
            Some(frame) => {
                self.picture = Some(frame);
                host.refresh_frame_step();
            }
            None => self.picture_unreadable(host),
        }
    }

    fn picture_unreadable(&mut self, host: &mut dyn Host) {
        self.read_failed = true;
        self.picture_problem = tr("Can't open that picture");
        self.show(host);
    }

    /// The full picture is held only while the key is on with a picture behind you, and read again when it's wanted.
    fn settle_picture(&mut self) {
        if !self.has_picture || self.looking {
            return;
        }
        if !(self.on && self.background == "picture") {
            self.picture = None;
            // a read still out is for a time that's gone, and the next switching on may try again
            self.read_gen += 1;
            self.reading = false;
            self.read_failed = false;
        } else if self.late.is_copy() {
            // The colour is behind until the file is read
            let (reader, path) = (self.reader.clone(), self.picture_path.clone());
            self.picture = self.late.get(&self.picture_path, move || reader(&path).ok().filter(|f| f.width > 0 && f.height > 0)).flatten();
        } else if self.picture.is_none() && !self.reading && !self.read_failed && !self.read_on_thread() {
            self.picture = self.read_picture();
            if self.picture.is_none() {
                self.read_failed = true;
                self.picture_problem = tr("Can't open that picture");
            }
        }
    }

    // ── The stream ────────────────────────────────────────────────────

    fn tables(&mut self, key: [u8; 3]) -> Arc<Tables> {
        let id = (format!("{key:?}"), self.sliders);
        if let Some((cached, tables)) = &self.cached {
            if *cached == id {
                return tables.clone();
            }
        }
        let tables = Arc::new(key_tables(key, self.sliders[0], self.sliders[1], self.sliders[2]));
        self.cached = Some((id, tables.clone()));
        tables
    }

    /// The tables for key as the shader's picture, made once for each set of tables.
    fn keys_texture(&mut self, key: [u8; 3]) -> Frame {
        let tables = self.tables(key);
        if let Some((made_from, texture)) = &self.keys {
            if Arc::ptr_eq(made_from, &tables) {
                return texture.clone();
            }
        }
        let texture = tables.texture();
        self.keys = Some((tables, texture.clone()));
        texture
    }
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

impl Plugin for ChromaKeyPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Chroma key").into(),
            about: n_("Swap a green or blue screen behind you for a colour or a picture, with no download.").into(),
            category: "look".into(),
            icon: "eyedropper".into(),
            optional: true,
            in_presets: true,
            // the screen behind you is only in that camera's picture
            device_local: true,
            frame_stage: FrameStage::Background,
            ..Default::default()
        }
    }

    fn copy(&self, camera: &str) -> Option<Box<dyn Plugin>> {
        Some(Box::new(ChromaKeyPlugin { picking: false, last: Arc::default(), landed: Arc::default(), poster: None, late: self.late.at(camera), ..self.clone() }))
    }

    fn setup(&mut self, host: &mut dyn Host) {
        host.set_ui_props("card", &ChromaKeyPlugin::fixed_props());
        self.poster = host.poster();
        self.late.poster = self.poster.clone();
        self.show(host);
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        if self.told_hiding.take() == Some(true) {
            host.set_hiding(NAME, None, false);
        }
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        // The panels moved to another camera: the host holds this plugin's report per camera, so it hears again
        if matches!(event, Event::SourceShown { .. }) {
            self.retell_hiding = true;
        }
        self.catch_up(host);
        if self.retell_hiding {
            self.report_hiding(host);
        }
        if let Some(on) = self.paired.hear(event) {
            host.set_ui_props("card", &json!({"active": on}));
        }
        self.late.on_event(host, NAME, event);
        match event {
            Event::CutOutWanted { source_id, on } => {
                if self.wanted.set(source_id, *on).0 && self.on {
                    host.refresh_frame_step();
                }
            }
            Event::CutOutWantedBy { owner, source_id, on } => {
                if self.wanted.set_by(owner, source_id, *on).0 && self.on {
                    host.refresh_frame_step();
                }
            }
            Event::PreviewPickChanged { owner } => {
                let picking = owner == NAME;
                if picking != self.picking {
                    self.picking = picking;
                    if picking {
                        *self.last.lock().unwrap() = None;
                    }
                    self.report_hiding(host);
                    host.refresh_frame_step();
                }
            }
            Event::Posted { owner, token, .. } if owner == NAME && token == POST_PICTURE => self.picture_landed(host),
            Event::PreviewPicked { owner, pick: Some(pick) } if owner == NAME => self.picked_point(host, pick),
            Event::PreviewPicked { owner, pick: Some(pick) } if owner == BACKDROP_OWNER => self.picked_backdrop(host, pick),
            Event::RequestDone { request, ok, data, .. } if self.asked == Some(*request) => {
                self.asked = None;
                if let (true, Some(path)) = (*ok, data.get("path").and_then(Value::as_str)) {
                    self.load_picture(path);
                    if self.picture_problem.is_empty() {
                        self.background = "picture";
                    }
                    self.changed(host);
                }
            }
            _ => {}
        }
    }

    fn switched_on(&self) -> Option<Switched> {
        Some(self.on.into())
    }

    fn set_switched_on(&mut self, host: &mut dyn Host, on: bool, _was: &Value) {
        self.set_on(host, on);
    }

    fn card(&mut self) -> Option<CardSpec> {
        let props = with_props(ChromaKeyPlugin::fixed_props(), self.all_props());
        Some(CardSpec { ui: UiSpec { source: SlintSource::Text(UI.into()), component: "ChromaKeyCard".into(), props }, region: "right".into() })
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if event.ui != "card" {
            return;
        }
        self.catch_up(host);
        let n = |i: usize| event.args.get(i).and_then(Value::as_f64).unwrap_or(0.0);
        match event.callback.as_str() {
            "switch-toggled-by-hand" => self.set_on(host, event.args.first().and_then(Value::as_bool).unwrap_or(false)),
            "screen-picked" => {
                if let Some((screen, ..)) = SCREENS.get(n(0) as usize) {
                    self.set_screen(host, screen);
                }
            }
            "reset-clicked" => self.reset(host),
            "slider-moved" => {
                let i = (n(0) as usize).min(2);
                self.sliders[i] = (n(1).round() as i64).clamp(0, 100);
                self.changed(host);
            }
            "background-picked" => {
                if let Some((background, _)) = BACKGROUNDS.get(n(0) as usize) {
                    self.set_background(host, background);
                }
            }
            "colour-moved" => {
                let unit = |i: usize| n(i).clamp(0.0, 1.0) as f32;
                self.hsv = (unit(0), unit(1), unit(2));
                let [r, g, b] = hsv_to_rgb(self.hsv.0, self.hsv.1, self.hsv.2);
                self.colour = [b, g, r];
                self.changed(host);
            }
            "hex-typed" => {
                let typed = event.args.first().and_then(Value::as_str).and_then(parse_hex);
                match typed {
                    Some([r, g, b]) => self.set_colour(host, [b, g, r]),
                    // the box goes back to the colour it had
                    None => self.show(host),
                }
            }
            "channel-typed" => {
                let typed = event.args.get(1).and_then(Value::as_str).and_then(|t| t.trim().parse::<i64>().ok());
                match typed {
                    Some(value) => {
                        let mut colour = self.colour;
                        colour[2 - (n(0) as usize).min(2)] = value.clamp(0, 255) as u8;
                        self.set_colour(host, colour);
                    }
                    None => self.show(host),
                }
            }
            "pipette-clicked" => self.pick_backdrop(host),
            "picture-clicked" => self.choose_picture(host),
            _ => {}
        }
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let group = tr("Chroma key");
        let screens: Vec<(&str, String)> = SCREENS.iter().map(|(k, t, _)| (*k, tr(t))).collect();
        let spec = SliderSpec { id: "chroma_key.tolerance", label: &tr("Chroma key tolerance"), group: &group, keywords: "", minimum: 0.0, maximum: 100.0, step: 5.0, decimals: 0, suffix: "", has_default: true };
        vec![
            actions::toggle_action("chroma_key.on", &tr("Chroma key"), &group, "", &[]),
            actions::choice_action("chroma_key.screen", &tr("Chroma key screen"), &group, "", &screens),
            actions::slider_action(&spec, self.sliders[0] as f64),
        ]
    }

    fn why_not(&mut self, _host: &mut dyn Host, _id: &str, _params: &Value) -> Option<String> {
        self.paired.why()
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        self.catch_up(host);
        // The card is dimmed until a phone is paired, and its shortcuts have nothing to do
        if !self.paired.on() {
            return None;
        }
        match id {
            "chroma_key.on" => {
                let want = actions::toggle_wanted(params, self.on, &mut self.held);
                if want != self.on {
                    self.set_on(host, want);
                }
                Some(actions::toggle_text(&tr("Chroma key"), want))
            }
            "chroma_key.screen" => {
                let shown: Vec<String> = SCREENS.iter().map(|(_, t, _)| tr(t)).collect();
                let options: Vec<Choice> = SCREENS.iter().zip(&shown).map(|((k, ..), s)| Choice { value: k, shown: s, enabled: true }).collect();
                let (said, pick) = actions::choice_target(params, &options, Some(self.screen_index()), true)?;
                if pick {
                    self.set_screen(host, SCREENS[said].0);
                }
                Some(actions::slider_text(&tr("Chroma key screen"), &shown[said]))
            }
            "chroma_key.tolerance" => {
                let target = actions::slider_target(params, self.sliders[0], 1.0, 0, 100, Some(SLIDERS[0].1))?;
                self.sliders[0] = target;
                self.changed(host);
                Some(actions::slider_text(&tr("Chroma key tolerance"), &target.to_string()))
            }
            _ => None,
        }
    }

    fn release_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) {
        if id != "chroma_key.on" {
            return;
        }
        if let Some(before) = actions::hold_released(params, &mut self.held) {
            // Nobody let go of a key that is lost, and going off would show the room
            if before != self.on && self.paired.on() && (before || params["lost"] != true) {
                self.set_on(host, before);
            }
        }
    }

    fn frame_step(&mut self) -> Option<FrameStep> {
        if self.picking {
            return Some(FrameStep::Cpu(Box::new(Tap(self.last.clone()))));
        }
        if !self.on {
            return None;
        }
        let key = self.key_colour()?;
        self.settle_picture();
        if let (Some(picture), "picture") = (&self.picture, self.background) {
            self.late.know(&self.picture_path, picture);
        }
        let keys = self.keys_texture(key);
        // One stand-in for every step, for the same reason as the keys
        static NO_PICTURE: std::sync::LazyLock<Frame> = std::sync::LazyLock::new(|| Frame::new(1, 1, PixelFormat::Rgba, vec![0, 0, 0, 255]));
        let (picture, size, use_picture) = match (&self.picture, self.background) {
            (Some(p), "picture") => (p.clone(), [p.width as f32, p.height as f32], 1.0),
            _ => (NO_PICTURE.clone(), [1.0, 1.0], 0.0),
        };
        let [b, g, r] = self.colour;
        let behind = (use_picture == 1.0).then(|| picture.clone());
        let on_planes = chroma_matte::OnPlanes::new(self.tables(key), [r, g, b], behind);
        Some(FrameStep::Either(ShaderStep {
            keeps_geometry: false,
            wgsl: WGSL.into(),
            uniforms: json!({"backdrop": [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, use_picture], "picture": size, "pass_sizes": [2]}),
            textures: vec![("keys".into(), keys), ("picture".into(), picture)],
        }, Box::new(on_planes)))
    }

    // Always there while keying: it does nothing until a cut-out is wanted, and a request for an unfocused stream finds it already built
    fn staged_frame_steps(&mut self) -> Vec<(FrameStage, FrameStep)> {
        let Some(key) = self.key_colour().filter(|_| self.on && !self.picking) else { return Vec::new() };
        let tables = self.tables(key);
        vec![(FrameStage::Reading, FrameStep::Cpu(Box::new(Cut { tables, wanted: self.wanted.clone() })))]
    }

    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        use telescope_core::settings::SettingSpec;
        vec![
            SettingSpec::switch("on", "Whether the screen colour is removed from the picture", false),
            SettingSpec::choice("screen", "Which screen colour is removed", &[("green", "A green screen"), ("blue", "A blue screen")], "green"),
            SettingSpec::number("tolerance", "How many shades of the screen colour are removed", 0.0, 100.0, 0, 40.0),
            SettingSpec::number("softness", "How soft the edge around you is", 0.0, 100.0, 0, 30.0),
            SettingSpec::number("spill", "How much of the screen's colour is taken off your edges and skin", 0.0, 100.0, 0, 60.0),
            SettingSpec::choice("background", "What shows where the screen was", &[("colour", "The colour chosen on the card"), ("picture", "The picture chosen on the card")], "colour"),
        ]
    }

    fn get_config(&self) -> Value {
        let mut cfg = Map::new();
        cfg.insert("on".into(), json!(self.on));
        cfg.insert("screen".into(), json!(self.screen));
        cfg.insert("picked".into(), self.picked.map_or(Value::Null, |p| json!(p)));
        for (i, (name, _)) in SLIDERS.iter().enumerate() {
            cfg.insert((*name).into(), json!(self.sliders[i]));
        }
        cfg.insert("background".into(), json!(self.background));
        cfg.insert("colour".into(), json!(self.colour));
        cfg.insert("picture".into(), json!(self.picture_path));
        Value::Object(cfg)
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        let empty = Value::Object(Map::new());
        let cfg = if cfg.is_object() { cfg } else { &empty };
        self.picked = bgr(cfg.get("picked")).filter(|p| keyable(*p));
        let screen = cfg.get("screen").and_then(Value::as_str).and_then(|s| SCREENS.iter().find(|(k, ..)| *k == s)).map_or("green", |(k, ..)| *k);
        self.screen = if screen == "picked" && self.picked.is_none() { "green" } else { screen };
        self.colour = bgr(cfg.get("colour")).unwrap_or(DEFAULT_COLOUR);
        self.hsv = rgb_to_hsv([self.colour[2], self.colour[1], self.colour[0]], (self.hsv.0, self.hsv.1));
        let picture = cfg.get("picture").and_then(Value::as_str).unwrap_or("").to_string();
        self.background = cfg.get("background").and_then(Value::as_str).and_then(|b| BACKGROUNDS.iter().find(|(k, _)| *k == b)).map_or("colour", |(k, _)| *k);
        self.on = cfg.get("on") == Some(&Value::Bool(true));
        self.load_saved_picture(&picture);
        self.settle_picture();
        for (i, (name, default)) in SLIDERS.iter().enumerate() {
            self.sliders[i] = clamped_int(cfg.get(*name).unwrap_or(&Value::Null), *default, 0, 100);
        }
        self.status = None;
        // once, with the whole of it: the next hook with a host shows it
        self.pending = true;
        self.retell_hiding = true;
        Ok(())
    }

    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.set_config(cfg)?;
        self.catch_up(host);
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        vec![("Chroma key".into(), format!("{}, {} screen, {} behind", if self.on { "on" } else { "off" }, self.screen, self.background))]
    }
}

#[cfg(test)]
#[path = "chroma_key_tests.rs"]
mod tests;
