//! The Stream output plugin: the resolution, frame rate and format of the stream, and the
//! JPEG quality or bitrate the phone sends at. It tells the phone through host.phone_control while a stream runs, and
//! the window reads its format and bitrate from its settings when a stream starts.

use self::trim::Trim;
use telescope_core::i18n::Fields;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use telescope_core::actions;
use telescope_core::event::{Event, PICK_BITRATE, PICK_SIZE};
use telescope_core::host::{Host, OutputChange};
use telescope_core::i18n::{n_, tr};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, StreamInfo};
use telescope_core::settings::{off_default, reset_config};
use telescope_core::ui::{ActionSpec, CardSpec, Issue, IssueAction, IssueDoes, SlintSource, UiEvent, UiSpec, Until};

pub const NAME: &str = "stream_output";
const UI: &str = include_str!("../ui/stream_output.slint");

/// The recommended spot, marked on the slider.
const DEFAULT_QUALITY: i64 = 85;
/// Past about 92 a JPEG roughly doubles in size for no difference anyone sees.
const MAX_QUALITY: i64 = 95;
const DEFAULT_FPS: u32 = 30;
/// The last one is only listed with Overdrive on.
const FPS_CHOICES: [u32; 7] = [15, 24, 25, 30, 48, 60, 120];
/// The most a camera is asked for in its usual mode.
const MAX_USUAL_FPS: u32 = 60;
/// The phone clamps to the same range, and to what its encoder takes; 0 is Auto.
const MAX_BITRATE_MBPS: i64 = 100;
/// One past the top of the slider: Dynamic, as much as the connection carries. -1 in the config and to the phone.
const DYNAMIC_POS: i64 = MAX_BITRATE_MBPS + 1;
const DYNAMIC: i64 = -1;
/// Auto's bitrate, held there even over Wi-Fi, where Auto otherwise follows the connection down.
const STEADY: i64 = -2;

/// What the phone is told for a picked bitrate (Mbps, 0 for Auto or DYNAMIC). While it's to be a fixed one, neither of those follows the connection.
fn bitrate_value(picked: i64, fixed: bool) -> i64 {
    match picked {
        DYNAMIC | 0 if fixed => STEADY,
        DYNAMIC | 0 => picked,
        mbps => mbps * 1_000_000,
    }
}

const BITRATE_TIP: &str = n_("All the way right is Dynamic, which adjusts to your connection.");
const LIGHT_TIP: &str = n_("H.264 or H.265 from the phone's hardware encoder, with much less data than Heavy.");
const HEAVY_TIP: &str = n_("Send every frame as a full JPEG (MJPEG). Sharper in fast motion but uses several times more data than Light.");

const OVERDRIVE_TIP: &str = n_("Get up to 120 fps from the phone's slow motion mode. It probably uses more power, warms the phone up and looks grainier in dim light.");
const OVERDRIVE_LIGHT_TIP: &str = n_("Overdrive only works with Light.");
const HEAVY_LOCKED_TIP: &str = n_("Turn Overdrive off to use Heavy.");

pub const FORMAT_MJPEG: &str = "mjpeg";
pub const FORMAT_H264: &str = "h264";
/// What a source with a picture of its own (LensLink) sends at, as (config value, name).
const QUALITIES: [(&str, &str); 2] = [("balanced", n_("Balanced")), ("maximum", n_("Maximum"))];
const QUALITY_TIP: &str = n_("How much data the phone sends. Balanced is safer on ordinary Wi-Fi.");

const COMMON_ASPECT_RATIOS: [(u32, u32); 2] = [(16, 9), (4, 3)];
const PREFERRED_DEFAULTS: [(u32, u32); 2] = [(1920, 1080), (1280, 720)];
/// The default for a camera from the fifth on with no virtual camera of its own (Host::streams_small).
const SMALL_DEFAULT: (u32, u32) = PREFERRED_DEFAULTS[1];
/// At or under this the signal, not the network, is what holds a stream back.
const WEAK_WIFI_DBM: i64 = -70;
/// How long after a stream starts its settings go to the phone.
const INITIAL_PUSH_MS: u64 = 1500;

// Timer tokens and banner button ids
const T_INITIAL: &str = "initial";
const T_STOP: &str = "stop_encoder";
const A_HEAVY: &str = "switch_heavy";
const A_LIGHT: &str = "switch_light";
const A_DYNAMIC: &str = "switch_dynamic";

/// Why the phone went back from H.264, in the current language.
pub fn codec_error_text(state: &Value) -> String {
    let code = state.get("codec_error_code").and_then(Value::as_str);
    let dim = |k: &str| state.get(k).and_then(Value::as_i64).unwrap_or_default();
    let size = format!("{}x{}", dim("codec_error_width"), dim("codec_error_height"));
    match code {
        Some("h264_unavailable") => tr("H.264 isn't available at {size} on this phone").field("size", &size),
        Some("camera_cant_feed") => tr("The camera can't feed H.264 at {size} on this phone").field("size", &size),
        Some("camera_stopped") => tr("H.264 at {size} stopped the camera on this phone").field("size", &size),
        _ => tr("The phone's H.264 encoder stopped"),
    }
}

pub fn size_label(w: u32, h: u32) -> String {
    format!("{w} × {h}")
}

/// (w, h) from a size_label (or one saved with " x " before the × came in), or None.
pub fn parse_size_label(text: &str) -> Option<(u32, u32)> {
    let text = text.replace(" x ", " × ");
    let (w, h) = text.split_once(" × ")?;
    let (w, h): (i64, i64) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w > 0 && h > 0).then_some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Exact reduction, snapped to a common ratio if within rounding distance (854x480 is 16:9).
pub fn aspect_ratio(w: u32, h: u32) -> (u32, u32) {
    let ratio = w as f64 / h as f64;
    for common in COMMON_ASPECT_RATIOS {
        if (ratio - common.0 as f64 / common.1 as f64).abs() < 0.02 {
            return common;
        }
    }
    let g = gcd(w, h).max(1);
    (w / g, h / g)
}

/// The size nearest wh: its aspect ratio first, then the nearest height, the smaller one on a tie.
pub fn closest_size(wh: (u32, u32), sizes: impl IntoIterator<Item = (u32, u32)>) -> Option<(u32, u32)> {
    let ratio = aspect_ratio(wh.0, wh.1);
    sizes.into_iter().min_by_key(|s| (aspect_ratio(s.0, s.1) != ratio, (s.1 as i64 - wh.1 as i64).abs(), s.0 as u64 * s.1 as u64))
}

/// The two drop-downs that pick the size: shapes, then the sizes of the shape picked.
#[derive(Default)]
struct Sizes {
    ratios: Vec<(u32, u32)>,
    by_ratio: HashMap<(u32, u32), Vec<(u32, u32)>>,
    ar: usize,
    res: Vec<(u32, u32)>,
    res_current: usize,
    enabled: bool,
}

impl Sizes {
    fn listed(&self) -> Vec<(u32, u32)> {
        self.ratios.iter().flat_map(|r| self.by_ratio[r].iter().copied()).collect()
    }
    fn current(&self) -> Option<(u32, u32)> {
        self.res.get(self.res_current).copied()
    }
    fn current_text(&self) -> String {
        self.current().map_or("-".into(), |(w, h)| size_label(w, h))
    }
    fn find_by_label(&self, label: &str) -> Option<(u32, u32)> {
        self.by_ratio.values().flatten().copied().find(|(w, h)| size_label(*w, *h) == label)
    }
    /// Group sizes by aspect ratio, narrowest ratio first.
    fn rebuild(&mut self, sizes: &[(u32, u32)]) {
        let mut by_ratio: HashMap<(u32, u32), Vec<(u32, u32)>> = HashMap::new();
        let mut order = Vec::new();
        for &(w, h) in sizes {
            let r = aspect_ratio(w, h);
            if !by_ratio.contains_key(&r) {
                order.push(r);
            }
            by_ratio.entry(r).or_default().push((w, h));
        }
        order.sort_by(|a, b| (a.0 as f64 / a.1 as f64).total_cmp(&(b.0 as f64 / b.1 as f64)));
        self.ratios = order;
        self.by_ratio = by_ratio;
    }
    /// The sizes of one ratio, largest first, the first one picked.
    fn fill_res(&mut self, ratio: (u32, u32)) {
        let mut sizes = self.by_ratio[&ratio].clone();
        sizes.sort_by_key(|s| std::cmp::Reverse(s.0 as u64 * s.1 as u64));
        self.res = sizes;
        self.res_current = 0;
    }
    /// Point both at wh (the nearest listed size if it isn't listed, the top entry if None).
    fn select(&mut self, wh: Option<(u32, u32)>) {
        if self.ratios.is_empty() {
            return;
        }
        let listed = self.listed();
        let mut wh = wh;
        if let Some(w) = wh {
            if !listed.is_empty() && !listed.contains(&w) {
                wh = closest_size(w, listed.iter().copied());
            }
        }
        let mut ratio = wh.map(|(w, h)| aspect_ratio(w, h));
        if ratio.is_some_and(|r| !self.by_ratio.contains_key(&r)) {
            ratio = None;
            wh = None;
        }
        self.ar = ratio.and_then(|r| self.ratios.iter().position(|x| *x == r)).unwrap_or(0);
        self.fill_res(self.ratios[self.ar]);
        if let Some(w) = wh {
            if let Some(i) = self.res.iter().position(|s| *s == w) {
                self.res_current = i;
            }
        }
    }
    fn clear(&mut self) {
        *self = Sizes::default();
    }
}

/// A source that runs its own picture format (its state says `own_format`): nothing goes to it unless someone picks it.
#[derive(Default)]
struct Own {
    rates: Vec<u32>,
    fps: Option<u32>,
    size: Option<(u32, u32)>,
    quality: Option<&'static str>,
}

/// What someone picked for such a source; kept apart from the phone settings, which are always all there.
#[derive(Clone, Default)]
struct Picks {
    resolution: Option<String>,
    fps: Option<u32>,
    quality: Option<&'static str>,
}

impl Picks {
    fn from_config(cfg: &Value) -> Self {
        let text = |key: &str| cfg.get(key).and_then(Value::as_str);
        Picks {
            resolution: text("own_resolution").and_then(parse_size_label).map(|(w, h)| size_label(w, h)),
            fps: cfg.get("own_fps").and_then(Value::as_u64).and_then(|f| u32::try_from(f).ok()).filter(|f| (1..=240).contains(f)),
            quality: text("phone_quality").and_then(quality_of),
        }
    }

    fn is_empty(&self) -> bool {
        self.resolution.is_none() && self.fps.is_none() && self.quality.is_none()
    }
}

fn quality_of(value: &str) -> Option<&'static str> {
    QUALITIES.iter().map(|(v, _)| *v).find(|v| *v == value)
}

type OverdriveMode = ((u32, u32), Vec<u32>);

/// The sizes and rates a lens has with Overdrive, empty for a phone or lens without it.
fn overdrive_modes(cam: &Value) -> Vec<OverdriveMode> {
    let rates = |m: &Value| m.get("rates").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64)
        .filter_map(|f| u32::try_from(f).ok()).collect::<Vec<_>>();
    cam.get("overdrive").and_then(Value::as_array).into_iter().flatten().filter_map(|m| Some((size_of(m)?, rates(m))))
        .filter(|(_, rates)| !rates.is_empty()).collect()
}

pub struct StreamOutputPlugin {
    own: Option<Own>,
    picks: Picks,
    h264_available: bool,
    /// The stream the panels show while one runs (Python's ctrl).
    stream: Option<String>,
    current_camera_id: Option<Value>,
    sizes: Sizes,
    pending_resolution_text: Option<String>,
    /// Someone picked the size, which the saved one alone doesn't tell: the default is saved as well.
    size_by_hand: bool,
    /// The shown stream runs small unless someone picked a size.
    small: bool,
    had_saved_resolution: bool,
    saved_resolution_text: Option<String>,
    /// The size picked, while only the other format has it and the card shows the nearest one.
    other_format_pick: Option<String>,
    format: &'static str,
    phone_codecs: Vec<String>,
    h264_profile: Option<String>,
    intra_refresh: bool,
    wifi: (Option<String>, Option<i64>, Option<i64>),
    over_usb: bool,
    phone_picked: bool,
    /// Phones paired, as PhonesChanged last said.
    phones: u32,
    h264_sizes: Option<HashSet<(u32, u32)>>,
    good_size: Option<(u32, u32)>,
    wanted_fps: u32,
    camera_max_fps: u32,
    /// Overdrive's switch: the phone's slow motion mode for rates its camera hasn't got otherwise.
    overdrive: bool,
    /// The rate picked while it's on, 0 before the first time; the usual pick (wanted_fps) comes back when it's off.
    overdrive_fps: u32,
    /// The sizes Overdrive has on the current lens and the rates it adds there. None until a phone says.
    overdrive_modes: Option<Vec<OverdriveMode>>,
    /// Whether the phone has it on, as it last said or was told.
    phone_overdrive: bool,
    overdrive_held: Option<bool>,
    /// Every size of the current lens and format, whatever Overdrive leaves of them.
    lens_sizes: Vec<(u32, u32)>,
    fps_current: usize,
    quality: i64,
    bitrate: i64,
    stop_for: Option<Option<String>>,
    /// Adjustments asked for a bitrate that doesn't follow the connection, for now.
    fixed_bitrate: bool,
    /// The shown stream's frame steps or decoder can't keep up, so the slowdown isn't the network's.
    computer_slow: bool,
    /// The stream that is behind while the banner is held back or showing.
    behind: Option<String>,
    /// A smaller size is sent than the one picked, while frames run late (trim.rs).
    trim: Option<trim::Trim>,
    /// What this computer can hold while the size and rate picked are too much for it (pace.rs).
    pace: pace::Pace,
    /// Adjustments asked to keep the picked size and rate, for now.
    trim_held: bool,
    /// What Adjustments asked to keep as it was picked, by camera (CameraPickHeld), shown or not.
    holds: std::collections::BTreeSet<(String, String)>,
    /// What the shown stream's camera fits frames to.
    fit: Option<(u32, u32)>,
    /// This computer crops the picture beyond what the phone does for a zoom, which wants the whole picture.
    zoomed: bool,
    /// Something (Auto framing) moves the view, so how much is cropped changes without a word.
    view_taken: bool,
    /// A photo or a stack of video frames is under way, which belongs to one size.
    still_busy: bool,
    /// Pictures of the video are being stacked, which ends when their size changes.
    one_size: bool,
    /// When Telescope last changed the size itself (monotonic ns).
    trim_at: Option<u64>,
    /// The pick was asked of the phone again after a trim and the phone hasn't shown it yet: the size and when it was sent. Until it does, a size the phone still
    /// reports isn't taken for the pick, and a stream that comes back is asked again.
    restoring: Option<((u32, u32), u64)>,
    /// A trim was undone because the whole picture was wanted: no new one for this pick and camera size until something changes.
    no_retrim: Option<((u32, u32), (u32, u32))>,
}

impl StreamOutputPlugin {
    /// h264_available: whether this computer can decode H.264 (h264_reader.available()).
    pub fn new(h264_available: bool) -> StreamOutputPlugin {
        let mut p = StreamOutputPlugin {
            own: None, picks: Picks::default(), h264_available, stream: None, current_camera_id: None, sizes: Sizes::default(), pending_resolution_text: None, size_by_hand: false, small: false,
            had_saved_resolution: false, saved_resolution_text: None, other_format_pick: None, format: FORMAT_H264, phone_codecs: Vec::new(),
            h264_profile: None, intra_refresh: false, wifi: (None, None, None), over_usb: false,
            phone_picked: true, phones: 0, h264_sizes: None, good_size: None, wanted_fps: DEFAULT_FPS, camera_max_fps: 0,
            overdrive: false, overdrive_fps: 0, overdrive_modes: None, phone_overdrive: false, overdrive_held: None, lens_sizes: Vec::new(),
            fps_current: 3, quality: DEFAULT_QUALITY, bitrate: 0, stop_for: None, fixed_bitrate: false, computer_slow: false, behind: None,
            trim: None, pace: pace::Pace::default(), trim_held: false, holds: Default::default(), fit: None, zoomed: false, view_taken: false, still_busy: false, one_size: false, trim_at: None, restoring: None, no_retrim: None,
        };
        p.show_fps();
        p
    }

    /// The route to stream from: H.264 only when chosen and this computer can decode it.
    pub fn stream_format(&self) -> &'static str {
        if self.format == FORMAT_H264 && self.h264_available { FORMAT_H264 } else { FORMAT_MJPEG }
    }

    fn fps(&self) -> u32 {
        FPS_CHOICES[self.fps_current]
    }

    fn dynamic(&self) -> bool {
        self.bitrate == DYNAMIC_POS
    }

    fn bitrate_bps(&self) -> i64 {
        bitrate_value(if self.dynamic() { DYNAMIC } else { self.bitrate }, self.fixed_bitrate || self.held(PICK_BITRATE))
    }

    /// Until the phone has reported, assume it can: nearly every phone has an encoder, and one without falls back.
    fn h264_offered(&self) -> bool {
        self.h264_available && (self.phone_codecs.is_empty() || self.phone_codecs.iter().any(|c| c == FORMAT_H264))
    }

    /// (width or None, height or None, fps) for the stream worker: the phone picks the size.
    pub fn stream_params(&self) -> (Option<u32>, Option<u32>, u32) {
        (None, None, self.fps())
    }

    /// Whether the size is the small default. It's never saved: the same phone can be one of the first four the next time.
    fn small_by_default(&self) -> bool {
        let default = size_label(PREFERRED_DEFAULTS[0].0, PREFERRED_DEFAULTS[0].1);
        self.small && self.own.is_none() && !self.size_by_hand && self.saved_resolution_text.as_ref().is_none_or(|text| *text == default)
    }

    /// What the phone should open at when a stream starts: the size picked here (if known) and the fps.
    pub fn opening(&self) -> Value {
        let mut out = json!({"fps": self.fps()});
        let text = self.pending_resolution_text.clone().or_else(|| self.saved_resolution_text.clone()).unwrap_or_default();
        let mut wh = if self.small_by_default() { Some(SMALL_DEFAULT) } else { parse_size_label(&text) };
        if self.overdriven() {
            out["overdrive"] = json!(true);
            wh = wh.map(|w| closest_size(w, self.overdrive_sizes()).unwrap_or(w));
        } else if let (Some(w), Some(sizes)) = (wh, self.h264_sizes.as_ref()) {
            if self.stream_format() == FORMAT_H264 && !sizes.is_empty() && !sizes.contains(&w) {
                wh = closest_size(w, sizes.iter().copied()); // picked for Heavy: Light opens at the nearest it can do
            }
        }
        if let Some((w, h)) = wh {
            out["width"] = json!(w);
            out["height"] = json!(h);
        }
        out
    }

    fn send(&self, host: &mut dyn Host, body: &Value) {
        if let Some(sid) = &self.stream {
            host.phone_control(Some(sid), body);
        }
    }

    fn push_initial_settings(&mut self, host: &mut dyn Host) {
        if self.stream.is_some() && self.own.is_none() {
            self.send(host, &json!({"action": "jpeg_quality", "value": self.quality}));
            self.send(host, &json!({"action": "bitrate", "value": self.bitrate_bps()}));
            self.send_rate(host);
        }
    }

    // ── What the card shows ───────────────────────────────────────────────

    fn quality_tip(&self) -> String {
        tr("The dot marks the recommended level. Higher uses a lot more data for little visible difference. Go lower on slow Wi-Fi.")
    }

    fn bitrate_text(&self) -> String {
        if self.dynamic() { tr("Dynamic") } else if self.bitrate > 0 { format!("{} Mbps", self.bitrate) } else { tr("Auto") }
    }

    fn light_tip(&self) -> String {
        if !self.h264_available {
            tr("Light needs FFmpeg, which is missing from this copy of Telescope. Reinstall Telescope to get it back.")
        } else if !self.phone_codecs.is_empty() && !self.phone_codecs.iter().any(|c| c == FORMAT_H264) {
            tr("This phone has no H.264 encoder.")
        } else {
            tr(LIGHT_TIP)
        }
    }

    fn heavy_tip(&self) -> String {
        tr(if self.heavy_locked() { HEAVY_LOCKED_TIP } else { HEAVY_TIP })
    }

    /// The size picked is the phone's and this camera's to offer, so a Reset leaves it.
    const RESET_KEPT: &'static [&'static str] = &["resolution", "size_by_hand"];

    fn reset_shown(&self) -> bool {
        // A source with its own format keeps running as it is, so there is nothing a Reset could put back
        self.own.is_none() && off_default(&self.get_config(), &StreamOutputPlugin::new(self.h264_available).get_config(), Self::RESET_KEPT)
    }

    pub fn props(&self) -> Value {
        let (res_items, ar_items) = if self.sizes.ratios.is_empty() {
            (vec!["-".to_string()], vec!["-".to_string()])
        } else {
            (self.sizes.res.iter().map(|(w, h)| size_label(*w, *h)).collect(),
             self.sizes.ratios.iter().map(|(a, b)| format!("{a}:{b}")).collect())
        };
        let bitrate_tip = tr(BITRATE_TIP);
        let (rates, current) = self.rates();
        let quality = self.own.as_ref().and_then(|own| own.quality).and_then(|q| QUALITIES.iter().position(|(v, _)| *v == q));
        json!({
            "active": self.phones > 0 || !self.phone_picked, "phone-only-hidden": !self.phone_picked && self.own.is_none(),
            "own-format": self.own.is_some(), "phone-quality": quality.map_or(-1, |i| i as i64), "phone-quality-tip": tr(QUALITY_TIP),
            "res-items": res_items, "res-current": self.sizes.res_current, "res-enabled": self.sizes.enabled,
            "ar-items": ar_items, "ar-current": self.sizes.ar, "ar-enabled": self.sizes.enabled,
            "fps-items": rates.iter().map(|f| format!("{f} fps")).collect::<Vec<_>>(), "fps-current": current,
            "fps-gone": rates.iter().map(|f| self.own.is_none() && !self.can_run(*f)).collect::<Vec<_>>(),
            "fps-tip": tr("Frames per second for both the phone's capture and the virtual camera. Lower saves data and battery."),
            "h264": self.stream_format() == FORMAT_H264, "h264-enabled": self.h264_offered(),
            "light-tip": self.light_tip(), "heavy-tip": self.heavy_tip(), "heavy-locked": self.heavy_locked(),
            "overdrive": self.overdrive, "overdrive-shown": self.overdrive_shown(),
            "overdrive-enabled": self.overdrive || self.stream_format() == FORMAT_H264,
            "overdrive-tip": tr(if self.stream_format() == FORMAT_H264 { OVERDRIVE_TIP } else { OVERDRIVE_LIGHT_TIP }),
            "quality": self.quality, "quality-readout": format!("{}%", self.quality), "quality-tip": self.quality_tip(),
            "bitrate": self.bitrate, "bitrate-readout": self.bitrate_text(), "bitrate-tip": bitrate_tip,
            "reset-shown": self.reset_shown(),
        })
    }

    fn render(&self, host: &mut dyn Host) {
        host.set_ui_props("card", &self.props());
    }

    // ── A source with its own format ──────────────────────────────────────

    /// The rates the frame rate choice lists, and the one it shows.
    fn rates(&self) -> (Vec<u32>, usize) {
        match &self.own {
            None => (FPS_CHOICES.into_iter().filter(|f| *f <= MAX_USUAL_FPS || self.overdriven()).collect(), self.fps_current),
            Some(own) => {
                let shown = own.fps.or(self.picks.fps);
                (own.rates.clone(), own.rates.iter().position(|f| Some(*f) == shown).unwrap_or(0))
            }
        }
    }

    /// Sends one thing someone picked. `picked` tells the source apart from a default being pushed.
    fn send_pick(&self, host: &mut dyn Host, mut body: Value) {
        body["picked"] = true.into();
        self.send(host, &body);
    }

    /// Everything picked that the source offers and isn't at. It skips what already matches.
    fn push_picks(&mut self, host: &mut dyn Host) {
        let Some(own) = self.own.as_ref().filter(|_| self.stream.is_some()) else { return };
        let (live, fps, quality) = (own.size, own.fps, own.quality);
        if let Some(wh) = self.picks.resolution.as_deref().and_then(|t| self.sizes.find_by_label(t)) {
            if live != Some(wh) {
                self.sizes.select(Some(wh));
                self.send_pick(host, json!({"action": "resolution", "width": wh.0, "height": wh.1}));
                host.emit(Event::ResolutionChangeRequested { width: wh.0, height: wh.1 });
            }
        }
        let rate = self.picks.fps.filter(|f| fps != Some(*f) && self.own.as_ref().is_some_and(|o| o.rates.contains(f)));
        if let Some(rate) = rate {
            self.send_pick(host, json!({"action": "fps_target", "value": rate}));
        }
        if let Some(q) = self.picks.quality.filter(|q| quality.is_some() && quality != Some(*q)) {
            self.send_pick(host, json!({"action": "phone_quality", "value": q}));
        }
    }

    fn pick_rate(&mut self, host: &mut dyn Host, i: usize) {
        let Some(&rate) = self.own.as_ref().and_then(|own| own.rates.get(i)) else { return };
        self.picks.fps = Some(rate);
        if let Some(own) = &mut self.own {
            own.fps = Some(rate);
        }
        self.send_pick(host, json!({"action": "fps_target", "value": rate}));
        host.schedule_save();
    }

    fn pick_quality(&mut self, host: &mut dyn Host, i: usize) {
        let Some(&(quality, _)) = QUALITIES.get(i) else { return };
        let Some(own) = self.own.as_mut().filter(|own| own.quality.is_some()) else { return };
        own.quality = Some(quality);
        self.picks.quality = Some(quality);
        self.send_pick(host, json!({"action": "phone_quality", "value": quality}));
        host.schedule_save();
    }

    /// Takes in the state of a source with its own format. The first one of a stream gets what was picked for this device.
    fn apply_own(&mut self, host: &mut dyn Host, state: &Value, cam: &Value) {
        let rates: Vec<u32> = state.get("frame_rates").and_then(Value::as_array).into_iter().flatten()
            .filter_map(Value::as_u64).filter_map(|f| u32::try_from(f).ok()).collect();
        let live = dim(state, "stream_width").zip(dim(state, "stream_height"));
        let quality = state.get("phone_quality").and_then(Value::as_str).and_then(quality_of);
        self.own = Some(Own { rates, fps: dim(state, "stream_fps"), size: live, quality });
        let sizes: Vec<(u32, u32)> = cam.get("supportedSizes").and_then(Value::as_array).map(|a| a.iter().filter_map(size_of).collect()).unwrap_or_default();
        let first = self.current_camera_id.is_none();
        if sizes.is_empty() {
            self.sizes.clear();
        } else {
            let listed = self.sizes.listed();
            if first || listed.len() != sizes.len() || !sizes.iter().all(|s| listed.contains(s)) {
                self.sizes.rebuild(&sizes);
                self.sizes.select(live);
                self.sizes.enabled = true;
            } else if live.is_some() && self.sizes.current() != live {
                self.sizes.select(live);
            }
        }
        self.current_camera_id = Some("own".into());
        if first {
            self.push_picks(host);
        }
    }

    // ── Sizes ─────────────────────────────────────────────────────────────

    fn forget_sizes(&mut self) {
        self.h264_sizes = None;
        self.good_size = None;
        self.other_format_pick = None;
        self.camera_max_fps = 0;
        self.overdrive_modes = None;
        self.phone_overdrive = false;
        self.lens_sizes.clear();
        self.show_fps();
        self.sizes.clear();
        // So the next phone's report of the same lens id rebuilds the list
        self.current_camera_id = None;
        self.own = None;
    }

    fn listed_sizes(cam: &Value, field: &str) -> Option<Vec<(u32, u32)>> {
        Some(cam.get(field)?.as_array()?.iter().filter_map(size_of).collect())
    }

    fn default_resolution(&self) -> Option<(u32, u32)> {
        let sixteen_nine = self.sizes.by_ratio.get(&(16, 9));
        for wh in PREFERRED_DEFAULTS {
            if sixteen_nine.is_some_and(|s| s.contains(&wh)) {
                return Some(wh);
            }
        }
        for ratio in [(16, 9), (4, 3)] {
            if let Some(sizes) = self.sizes.by_ratio.get(&ratio).filter(|s| !s.is_empty()) {
                return sizes.iter().copied().max_by_key(|s| s.0 as u64 * s.1 as u64);
            }
        }
        None
    }

    fn apply_camera(&mut self, host: &mut dyn Host, cam: &Value, live: (Option<u32>, Option<u32>)) {
        let mut sizes = Self::listed_sizes(cam, "supportedSizes").unwrap_or_default();
        let light = Self::listed_sizes(cam, "h264Sizes");
        let either: Vec<(u32, u32)> = sizes.iter().chain(light.iter().flatten()).copied().collect();
        self.h264_sizes = light.as_ref().map(|s| s.iter().copied().collect());
        if self.stream_format() == FORMAT_H264 {
            if let Some(light) = light.filter(|s| !s.is_empty()) {
                sizes = light; // a list of its own: it leaves out what Light can't do and can have smaller sizes than Heavy
            }
        }
        if sizes.is_empty() {
            return;
        }
        self.lens_sizes = sizes;
        let id = cam.get("id").cloned();
        if id != self.current_camera_id {
            // Only rebuild on an actual camera change, so it doesn't fight what's picked
            let is_first_bind = self.current_camera_id.is_none();
            self.current_camera_id = id;
            let pick = parse_size_label(&self.picked_text()).filter(|_| self.overdrive && !is_first_bind && self.trim.is_none());
            let listed = self.listed_now();
            self.sizes.rebuild(&listed);
            let small = self.small_by_default();
            let mut target_wh = if small { closest_size(SMALL_DEFAULT, listed) } else { self.pending_resolution_text.as_deref().and_then(|t| self.sizes.find_by_label(t)) };
            if target_wh.is_none() {
                target_wh = pick.filter(|p| self.sizes.listed().contains(p)); // a size the last lens lost to Overdrive
            }
            // A brand-new device with nothing saved gets our own default rather than whatever the phone happened to be at
            let fresh_device = is_first_bind && target_wh.is_none() && !self.had_saved_resolution;
            let mut target = target_wh;
            if !fresh_device && target.is_none() {
                if let (Some(w), Some(h)) = live {
                    target = Some((w, h));
                }
            }
            let force_default = target.is_none();
            if force_default {
                target = self.default_resolution();
            }
            self.sizes.select(target);
            let final_wh = self.sizes.current();
            // Push it whenever it isn't what the phone runs at, or the box would show a size the phone never got
            let live_known = live.0.is_some() && live.1.is_some();
            if final_wh.is_some() && final_wh.map(|(w, h)| (Some(w), Some(h))) != Some(live) && (force_default || live_known) {
                self.on_resolution(host);
            }
            self.sizes.enabled = true;
            if let Some(pending) = self.pending_resolution_text.take().filter(|_| !small) {
                let only_other = target_wh.is_none() && parse_size_label(&pending).is_some_and(|size| either.contains(&size));
                self.other_format_pick = only_other.then_some(pending);
            } else if let Some(pick) = pick.filter(|p| self.overdriven() && self.sizes.current() != Some(*p) && either.contains(p)) {
                self.other_format_pick = Some(size_label(pick.0, pick.1));
            }
        } else if let (Some(w), Some(h)) = live {
            // The phone may still show the size from before a restore it hasn't taken yet: that isn't the pick
            let pending = self.restoring.filter(|(_, at)| telescope_core::time::monotonic_ns().saturating_sub(*at) < trim::RESTORE_GRACE_NS);
            match pending {
                Some((size, _)) if size == (w, h) => self.restoring = None,
                Some(_) => {}
                None if self.sizes.current_text() != size_label(w, h) => self.sizes.select(Some((w, h))),
                None => {}
            }
        }
    }

    /// The person picked the size that is selected now.
    fn size_picked(&mut self, host: &mut dyn Host) {
        self.size_by_hand = true;
        self.on_resolution(host);
    }

    fn on_resolution(&mut self, host: &mut dyn Host) {
        self.end_trim(host); // a size picked now is the new pick
        self.other_format_pick = None;
        self.restoring = None;
        self.no_retrim = None;
        let Some((w, h)) = self.sizes.current() else { return };
        if let Some(live) = self.own.as_ref().map(|own| own.size) {
            self.picks.resolution = Some(size_label(w, h));
            if self.stream.is_some() && live != Some((w, h)) {
                self.send_pick(host, json!({"action": "resolution", "width": w, "height": h}));
                host.emit(Event::ResolutionChangeRequested { width: w, height: h });
            }
            host.schedule_save();
            return;
        }
        if self.stream.is_none() {
            // Picked while stopped: the next start opens at it
            self.saved_resolution_text = Some(self.sizes.current_text());
            self.pending_resolution_text = self.saved_resolution_text.clone();
            host.schedule_save();
            return;
        }
        self.send(host, &json!({"action": "resolution", "width": w, "height": h}));
        host.emit(Event::ResolutionChangeRequested { width: w, height: h });
        if self.show_fps() {
            self.apply_fps(host); // Overdrive has other rates at this size
        }
        host.schedule_save();
    }

    // ── Sending less than was picked ──────────────────────────────────────

    /// Whether the shown camera is to keep to this pick (CameraPickHeld).
    fn held(&self, pick: &str) -> bool {
        self.stream.as_ref().is_some_and(|id| self.holds.contains(&(id.clone(), pick.to_string())))
    }

    fn size_held(&self) -> bool {
        self.trim_held || self.held(PICK_SIZE)
    }

    /// The size was held or let go, for this camera or for all of them.
    fn size_hold_changed(&mut self, host: &mut dyn Host, on: bool) {
        if !on {
            self.no_retrim = None; // asking for trimming again is asking for it now
        } else if std::mem::take(&mut self.pace).level().is_some() {
            if self.show_fps() {
                self.apply_fps(host);
            }
            self.back_from_pace(host);
            self.render(host);
        }
        self.reconsider_size(host);
    }

    /// One camera keeps to what was picked for it from now on, or is adjusted again.
    fn hold_pick(&mut self, host: &mut dyn Host, source_id: &str, pick: &str, on: bool) {
        let hold = (source_id.to_string(), pick.to_string());
        if !(if on { self.holds.insert(hold) } else { self.holds.remove(&hold) }) {
            return;
        }
        let shown = self.stream.as_deref() == Some(source_id);
        if shown && pick == PICK_SIZE {
            self.size_hold_changed(host, on);
        } else if shown && pick == PICK_BITRATE {
            self.send(host, &json!({"action": "bitrate", "value": self.bitrate_bps()}));
        } else if pick == PICK_BITRATE && !self.fixed_bitrate {
            self.send_behind(host, source_id, on);
        }
    }

    /// A phone behind the panels sends at a fixed bitrate or follows its connection again; one with a bitrate of its own isn't told.
    fn send_behind(&self, host: &mut dyn Host, source_id: &str, fixed: bool) {
        let picked = host.device_config(Some(source_id), NAME).get("bitrate_mbps").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        if picked <= 0 {
            host.phone_control(Some(source_id), &json!({"action": "bitrate", "value": bitrate_value(picked, fixed)}));
        }
    }

    /// The size picked, which isn't what the card shows while a smaller one is sent or the format doesn't have it.
    fn picked_text(&self) -> String {
        if let Some(pick) = &self.other_format_pick {
            return pick.clone();
        }
        self.trim.map_or_else(|| self.sizes.current_text(), |t| size_label(t.picked.0, t.picked.1))
    }

    /// The pick is what is sent from now on: whatever was sent in its place is over, and the rate goes back up.
    fn end_trim(&mut self, host: &mut dyn Host) {
        self.end_trim_of(host, self.stream.clone());
    }

    /// The same for a camera whose stream may just have stopped.
    fn end_trim_of(&mut self, host: &mut dyn Host, camera: Option<String>) {
        let paced = std::mem::take(&mut self.pace).level().is_some();
        let trim = self.trim.take();
        if self.show_fps() && self.stream.is_some() {
            self.apply_fps(host);
        }
        if let Some(picked) = trim.map(|t| t.picked).or(self.sizes.current().filter(|_| paced)) {
            self.tell_sent_of(host, camera, picked, picked);
        }
    }

    /// Says what is sent in place of what was picked, for Adjustments.
    fn tell_sent(&self, host: &mut dyn Host, sent: (u32, u32), picked: (u32, u32)) {
        self.tell_sent_of(host, self.stream.clone(), sent, picked);
    }

    fn tell_sent_of(&self, host: &mut dyn Host, camera: Option<String>, sent: (u32, u32), picked: (u32, u32)) {
        let (fps, picked_fps, slow) = (self.fps(), self.usable_fps(None), self.pace.level().is_some());
        let trimmed = sent != picked || fps != picked_fps;
        let ((width, height), (picked_width, picked_height)) = (sent, picked);
        host.emit(Event::StreamSizeTrimmed { trimmed, width, height, picked_width, picked_height, fps, picked_fps, slow });
        if let Some(source_id) = camera {
            host.emit(Event::CameraSizeTrimmed { source_id, trimmed, width, height, picked_width, picked_height, fps, picked_fps, slow });
        }
    }

    /// Works out the size to send. Frames that run late while the camera can't use all of the picture ask the phone for the smallest size that still
    /// fills it, and a computer that can't hold that either (pace) for a smaller one. It goes back up when the camera, a crop or the person wants the
    /// pick, at once. Going down waits for the phone to settle and never repeats for the same pick and camera once it went back up for a crop, so it
    /// can't flap. A photo under way keeps the size it began at.
    fn reconsider_size(&mut self, host: &mut dyn Host) {
        let (Some(_), Some(live)) = (&self.stream, self.sizes.current()) else { return };
        if !self.phone_picked || self.still_busy || self.one_size || self.own.is_some() {
            return;
        }
        let now = telescope_core::time::monotonic_ns();
        let area = |s: (u32, u32)| s.0 as u64 * s.1 as u64;
        let Trim { picked, mut enough } = self.trim.unwrap_or(Trim { picked: live, enough: live });
        if let Some(fit) = self.fit {
            let whole = self.zoomed || self.view_taken || self.size_held();
            let turned = matches!(host.view().rotation, Some(90 | 270));
            let want = if whole { picked } else { trim::smallest_enough(&self.sizes.res, picked, fit, turned).unwrap_or(picked) };
            let settling = self.trim_at.is_some_and(|at| now.saturating_sub(at) < trim::SETTLE_NS);
            if area(want) > area(enough) {
                if whole {
                    self.no_retrim = Some((picked, fit));
                }
                enough = want;
            } else if self.computer_slow && !whole && !settling && self.no_retrim != Some((picked, fit)) {
                enough = want;
            }
        }
        let held = self.pace.level().map(|l| l.size).filter(|size| area(*size) < area(enough));
        let to = held.unwrap_or(enough);
        self.trim = (to != picked).then_some(Trim { picked, enough });
        if to != live {
            self.send_trimmed(host, to, picked, now);
        }
    }

    /// Goes by how the stream does at the size and rate sent now: settles on ones this computer can hold, and back up when there is room.
    fn reconsider_pace(&mut self, host: &mut dyn Host, source: &telescope_core::stats::SourceSnapshot, effort: &telescope_core::effort::EffortSnapshot) {
        let Some(live) = self.sizes.current() else { return };
        if self.stream.is_none() || !self.phone_picked || self.still_busy || self.one_size || self.own.is_some() || self.size_held() {
            return;
        }
        let now = telescope_core::time::monotonic_ns();
        let top = pace::Level { size: self.trim.map_or(live, |t| t.enough), fps: self.usable_fps(None) };
        let delivered = &source.series.delivered_fps;
        let last = &delivered[delivered.len().saturating_sub(3)..];
        let reading = pace::Reading {
            slow: source.out_of_room(effort),
            kept: (last.iter().sum::<f32>() / last.len().max(1) as f32 / source.target_fps.max(1) as f32) as f64,
            busy: source.busy_share(std::thread::available_parallelism().map_or(2, |n| n.get())) as f64,
        };
        let Some(level) = self.pace.read(&pace::levels(&self.sizes.res, top), reading, now) else { return };
        log::info!("Stream: {} x {} at {} fps from now on, {}", level.size.0, level.size.1, level.fps,
                   if reading.slow { "this computer couldn't keep up" } else { "there is room for it" });
        if self.show_fps() {
            self.send_fps(host, true); // a recording or a call goes on, as the camera stays open
        }
        self.reconsider_size(host);
        if self.sizes.current() == Some(live) {
            self.tell_sent(host, live, self.trim.map_or(live, |t| t.picked)); // only the rate changed
        }
        self.render(host);
    }

    fn send_trimmed(&mut self, host: &mut dyn Host, to: (u32, u32), picked: (u32, u32), now: u64) {
        self.sizes.select(Some(to));
        self.send(host, &json!({"action": "resolution", "width": to.0, "height": to.1}));
        host.emit(Event::ResolutionChangeRequested { width: to.0, height: to.1 });
        self.trim_at = Some(now);
        if to == picked {
            self.trim = None;
            self.restoring = Some((picked, now));
        }
        self.tell_sent(host, to, picked);
    }

    /// The phone still has to be at the pick after a restore that may not have arrived (the link was down): sends it again, once.
    fn reassert_pick(&mut self, host: &mut dyn Host) {
        let Some(((w, h), _)) = self.restoring.take() else { return };
        if self.trim.is_none() && self.sizes.res.contains(&(w, h)) {
            self.sizes.select(Some((w, h)));
            self.send(host, &json!({"action": "resolution", "width": w, "height": h}));
            host.emit(Event::ResolutionChangeRequested { width: w, height: h });
        }
    }

    fn back_to_good_size(&mut self, host: &mut dyn Host, state: &Value) -> Option<String> {
        let failed = (dim(state, "stream_width"), dim(state, "stream_height"));
        let good = self.good_size?;
        if (Some(good.0), Some(good.1)) == failed || !self.sizes.res.contains(&good) {
            return None;
        }
        self.sizes.select(Some(good));
        let label = size_label(good.0, good.1);
        self.saved_resolution_text = Some(label.clone());
        self.pending_resolution_text = Some(label.clone());
        self.other_format_pick = None;
        host.schedule_save();
        Some(label)
    }

    // ── Frame rate ────────────────────────────────────────────────────────

    /// The rate picked, for the usual mode or for Overdrive.
    fn picked_fps(&self) -> u32 {
        if self.overdriven() && self.overdrive_fps > 0 { self.overdrive_fps } else { self.wanted_fps }
    }

    /// The picked rate, or the fastest below it that the lens can do and `most` allows.
    fn usable_fps(&self, most: Option<u32>) -> u32 {
        let top = most.unwrap_or(u32::MAX).min(self.picked_fps());
        FPS_CHOICES.iter().copied().filter(|f| *f <= top && self.can_run(*f)).max().unwrap_or(FPS_CHOICES[0])
    }

    /// Shows the rate to use: the usable one, or less while the computer can't hold it. True if that changed it.
    fn show_fps(&mut self) -> bool {
        let before = self.fps_current;
        let use_ = self.usable_fps(self.pace.level().map(|l| l.fps));
        self.fps_current = FPS_CHOICES.iter().position(|f| *f == use_).unwrap_or(3);
        use_ != FPS_CHOICES[before]
    }

    /// Whether the lens can do this rate, in its usual mode or with Overdrive at the size picked.
    fn can_run(&self, fps: u32) -> bool {
        let usual = fps <= MAX_USUAL_FPS && (self.camera_max_fps == 0 || fps <= self.camera_max_fps);
        usual || self.overdriven() && self.overdrive_modes.as_ref().is_none_or(|modes| {
            let size = self.sizes.current().filter(|s| modes.iter().any(|(m, _)| m == s));
            modes.iter().any(|(m, rates)| size.is_none_or(|s| *m == s) && rates.contains(&fps))
        })
    }

    /// Takes in what a lens can do; the sizes come separately (apply_camera).
    fn note_lens_rates(&mut self, host: &mut dyn Host, cam: &Value) {
        let max_fps = cam.get("maxFps").filter(|v| v.is_i64()).and_then(Value::as_i64).filter(|m| *m > 0).map_or(0, |m| m as u32);
        let modes = Some(overdrive_modes(cam));
        if max_fps == self.camera_max_fps && modes == self.overdrive_modes {
            return;
        }
        self.camera_max_fps = max_fps;
        self.overdrive_modes = modes;
        if self.show_fps() {
            self.apply_fps(host); // the picked rate stays saved, for a lens that can do it
        }
    }

    fn apply_fps(&mut self, host: &mut dyn Host) {
        self.send_fps(host, false);
    }

    fn send_fps(&mut self, host: &mut dyn Host, keep_camera: bool) {
        let fps = self.fps();
        // By its id: the panels may be on another camera by the time this is done
        host.update_stream_output(OutputChange { fps: Some(Some(fps)), keep_camera, ..OutputChange::default() }, self.stream.as_deref());
        self.send_rate(host);
    }

    /// A saved rate (older versions took any 5-60) as the closest choice, the lower one on a tie.
    fn nearest_fps(fps: &Value) -> u32 {
        let Some(f) = fps.as_f64().map(|f| f as i64).or_else(|| fps.as_str().and_then(|s| s.trim().parse().ok())) else { return DEFAULT_FPS };
        FPS_CHOICES.iter().copied().filter(|c| *c <= MAX_USUAL_FPS).min_by_key(|c| ((*c as i64 - f).abs(), *c)).unwrap()
    }

    // ── Overdrive ─────────────────────────────────────────────────────────

    /// On, and nothing says this lens hasn't got it. Its rates and sizes are the ones to pick from then.
    fn overdriven(&self) -> bool {
        self.overdrive && self.own.is_none() && self.stream_format() == FORMAT_H264 && self.overdrive_modes.as_ref().is_none_or(|m| !m.is_empty())
    }

    /// The row is there for a lens that has it, and before a lens is known when it's on, to turn it off.
    fn overdrive_shown(&self) -> bool {
        self.own.is_none() && self.overdrive_modes.as_ref().map_or(self.overdrive, |m| !m.is_empty())
    }

    fn heavy_locked(&self) -> bool {
        self.overdriven() && self.overdrive_shown()
    }

    fn overdrive_sizes(&self) -> Vec<(u32, u32)> {
        self.overdrive_modes.iter().flatten().map(|(size, _)| *size).collect()
    }

    /// The sizes to pick from now.
    fn listed_now(&self) -> Vec<(u32, u32)> {
        let fast = if self.overdriven() { self.overdrive_sizes() } else { Vec::new() };
        if fast.is_empty() { self.lens_sizes.clone() } else { fast }
    }

    /// Lists the sizes again after Overdrive went on or off, at the pick or the nearest to it.
    fn relist(&mut self, pick: Option<(u32, u32)>) {
        self.sizes.rebuild(&self.listed_now());
        self.sizes.select(pick);
        self.other_format_pick = pick.filter(|p| self.sizes.current() != Some(*p)).map(|(w, h)| size_label(w, h));
        if self.overdriven() && self.overdrive_fps == 0 {
            let size = self.sizes.current();
            self.overdrive_fps = self.overdrive_modes.iter().flatten().find(|(s, _)| Some(*s) == size)
                .and_then(|(_, rates)| rates.iter().min().copied()).unwrap_or(MAX_USUAL_FPS);
        }
        self.show_fps();
    }

    /// The rate for the phone, with Overdrive's switch and size first when it has to change, so the camera opens once.
    fn send_rate(&mut self, host: &mut dyn Host) {
        let on = self.overdriven() && self.overdrive_shown();
        // On a lens without it the phone's switch does nothing, so it isn't touched for that
        if on && !self.phone_overdrive || !self.overdrive && self.phone_overdrive {
            let mut body = json!({"action": "overdrive", "value": i32::from(on), "fps": self.fps()});
            if let Some((w, h)) = self.sizes.current() {
                body["width"] = json!(w);
                body["height"] = json!(h);
            }
            self.send(host, &body);
            self.phone_overdrive = on;
        }
        self.send(host, &json!({"action": "fps_target", "value": self.fps()}));
    }

    fn set_overdrive(&mut self, host: &mut dyn Host, on: bool) {
        if on == self.overdrive {
            return;
        }
        if on {
            host.clear_issue(Some("overdrive"), None);
        }
        let pick = parse_size_label(&self.picked_text());
        let was = self.sizes.current();
        self.end_trim(host);
        self.overdrive = on;
        self.no_retrim = None;
        if self.sizes.enabled {
            self.relist(pick);
        } else {
            self.show_fps();
        }
        if self.stream.is_some() {
            host.update_stream_output(OutputChange { fps: Some(Some(self.fps())), ..OutputChange::default() }, None);
            if self.overdrive_shown() {
                self.phone_overdrive = !on; // it's sent whatever a state read before this said
            }
            self.send_rate(host);
            if let Some((w, h)) = self.sizes.current().filter(|s| Some(*s) != was) {
                self.restoring = Some(((w, h), telescope_core::time::monotonic_ns())); // the phone still says the old size for a moment
                host.emit(Event::ResolutionChangeRequested { width: w, height: h });
            }
        }
        host.schedule_save();
    }

    /// The phone went back to its usual mode by itself: the switch goes off, so nothing tries again until someone turns it on.
    fn note_overdrive(&mut self, host: &mut dyn Host, state: &Value) {
        if let Some(on) = state.get("overdrive").and_then(Value::as_bool) {
            self.phone_overdrive = on;
        }
        let Some(code) = state.get("overdrive_error_code").and_then(Value::as_str) else { return };
        if !self.phone_overdrive || !self.overdrive {
            return;
        }
        self.set_overdrive(host, false);
        let text = tr(match code {
            "refused" => n_("The phone wouldn't start its slow motion mode."),
            "slow" => n_("The phone's slow motion mode was no faster than the usual one here."),
            "preview" => n_("The phone can't show Preview in its slow motion mode. Close Preview on the phone to use Overdrive again."),
            _ => n_("The picture stopped in the phone's slow motion mode."),
        });
        // The stream starts over at the usual rate right after this, which must not take the reason away
        host.show_issue("overdrive", Issue { title: tr("Overdrive turned off"), text, actions: Vec::new(), kind: "warn".into(),
                                             details: String::new(), tell_dismiss: false }, Until::Cleared);
    }

    // ── Format ────────────────────────────────────────────────────────────

    fn set_format(&mut self, host: &mut dyn Host, fmt: &'static str) {
        if fmt == self.format {
            return;
        }
        self.format = fmt;
        host.schedule_save();
        if !host.is_streaming() {
            host.emit(Event::StreamTransportChanged); // a stream reconnects instead, which says it again
        }
        // The route decides the phone's codec, so switching means reconnecting
        host.reconnect_stream();
    }

    fn wifi_hint(&self) -> String {
        let (band, rssi, _) = &self.wifi;
        if self.over_usb {
            return String::new();
        }
        if rssi.is_some_and(|r| r <= WEAK_WIFI_DBM) {
            return tr("The phone's Wi-Fi signal is weak. Moving it closer to the router or plugging in a cable will help the most.");
        }
        if band.as_deref() == Some("2.4") {
            return tr("The phone is on 2.4 GHz Wi-Fi which is slower and often crowded. A 5 GHz network or a cable will help the most.");
        }
        String::new()
    }

    fn on_stream_behind(&mut self, host: &mut dyn Host, sid: &str, behind: bool) {
        if !self.phone_picked {
            return;
        }
        if !behind {
            self.behind = None;
            host.clear_issue(Some("behind"), None); // only one the panels showed can have been behind
            return;
        }
        if sid != host.focused_source_id().unwrap_or_default() {
            return;
        }
        self.behind = Some(sid.to_string());
        self.show_behind(host);
    }

    /// What can still be picked lower once Dynamic has done its part.
    fn less_to_send(&self) -> String {
        let area = |s: (u32, u32)| s.0 as u64 * s.1 as u64;
        let smaller = |sizes: &[(u32, u32)]| self.sizes.current().is_none_or(|now| sizes.iter().any(|s| area(*s) < area(now)));
        let slower = self.fps_current > 0;
        match (smaller(&self.sizes.res), smaller(&self.sizes.listed()), slower) {
            (true, _, true) => tr("Try a lower resolution or FPS."),
            (true, _, false) => tr("Try a lower resolution."),
            (false, true, _) => tr("Try an aspect ratio with lower resolutions."),
            (false, false, true) => tr("Try a lower FPS."),
            (false, false, false) => tr("The resolution and FPS are already at their lowest."),
        }
    }

    /// The banner for a stream that is behind, unless the computer is the slow part: Adjustments says that, and its advice isn't about the network.
    fn show_behind(&mut self, host: &mut dyn Host) {
        if self.behind.is_none() {
            return;
        }
        if self.computer_slow {
            host.clear_issue(Some("behind"), None);
            return;
        }
        let on_light = self.stream_format() == FORMAT_H264;
        let plugin = |label: String, id: &str| IssueAction { label, does: IssueDoes::Plugin { id: id.into() } };
        let (mut text, action) = if !on_light && self.h264_offered() {
            (tr("Try Light or lower quality."), Some(plugin(tr("Switch to Light"), A_LIGHT)))
        } else if on_light && (self.dynamic() || (self.bitrate == 0 && !self.over_usb)) {
            (self.less_to_send(), None) // Dynamic, or Auto over Wi-Fi, already lowered what it could
        } else if on_light {
            (tr("Try Dynamic or lower quality."), Some(plugin(tr("Switch to Dynamic"), A_DYNAMIC)))
        } else {
            (tr("Try lower quality."), None)
        };
        let hint = self.wifi_hint();
        if !hint.is_empty() {
            text = format!("{hint} {text}");
        }
        host.show_issue("behind", Issue { title: tr("Can't keep up"), text, actions: action.into_iter().collect(), kind: "warn".into(),
                                          details: String::new(), tell_dismiss: false }, Until::Connected);
    }

    /// The shown stream's own numbers: whether the computer is the one falling behind, which turns the network advice off and back on.
    fn on_stats(&mut self, host: &mut dyn Host, snapshot: &telescope_core::stats::Snapshot) {
        let shown = host.focused_source_id().unwrap_or_default();
        let source = snapshot.sources.iter().find(|s| s.source_id == shown);
        let slow = source.is_some_and(|s| s.computer_is_slow());
        if slow != self.computer_slow {
            self.computer_slow = slow;
            self.show_behind(host);
        }
        self.reconsider_size(host);
        if let Some(source) = source {
            self.reconsider_pace(host, source, &snapshot.app.effort);
        }
    }

    fn on_phone_state_inner(&mut self, host: &mut dyn Host, state: &Value) {
        // {} means the state fetch failed, not a phone without H.264 (a phone leaves codecs out when it's only MJPEG)
        let has_cameras = state.get("cameras").is_some();
        let codecs: Vec<String> = if has_cameras {
            let listed: Vec<String> = state.get("codecs").and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|c| c.as_str().map(String::from)).collect()).unwrap_or_default();
            if listed.is_empty() { vec![FORMAT_MJPEG.into()] } else { listed }
        } else {
            self.phone_codecs.clone()
        };
        if !codecs.is_empty() && codecs != self.phone_codecs {
            self.phone_codecs = codecs.clone();
        }
        if has_cameras {
            self.h264_profile = state.get("h264_profile").and_then(Value::as_str).map(String::from);
            self.intra_refresh = state.get("intra_refresh") == Some(&Value::Bool(true));
            self.wifi = (state.get("wifi_band").and_then(Value::as_str).map(String::from),
                         state.get("wifi_rssi").filter(|v| v.is_i64()).and_then(Value::as_i64),
                         state.get("wifi_mbps").filter(|v| v.is_i64()).and_then(Value::as_i64));
        }
        let mut back = None;
        let codec_error = truthy(state.get("codec_error_code"));
        if self.format == FORMAT_H264 && !codecs.is_empty() && !codecs.iter().any(|c| c == FORMAT_H264) {
            // Light is the default, and a phone without an encoder sends nothing on its route: Heavy for this phone
            self.set_format(host, FORMAT_MJPEG);
        } else if self.format == FORMAT_H264 && codec_error && truthy(state.get("codec_unsupported")) {
            // Too much for the phone's encoder at this size or rate: stop and let the choice be made. The stop waits
            // for every plugin to have this state, so none fills its controls back in after it.
            let sid = host.focused_source_id();
            self.stop_for = Some(sid.clone());
            host.schedule(0, T_STOP);
            back = self.back_to_good_size(host, state);
            let mut actions = vec![IssueAction { label: tr("Switch to Heavy"),
                                                 does: IssueDoes::StartAgain { source_id: sid.clone(), before: Some(A_HEAVY.into()) } }];
            let error = codec_error_text(state);
            let text = if let Some(size) = &back {
                actions.insert(0, IssueAction { label: tr("Start at {size}").field("size", size),
                                                does: IssueDoes::StartAgain { source_id: sid, before: None } });
                tr("{error}. The size is set back to {size}, the last size that worked.").field("error", &error).field("size", size)
            } else {
                tr("{error}. Try a lower resolution or FPS, or switch to Heavy.").field("error", &error)
            };
            host.show_issue("encoder", Issue { title: tr("Too much for the phone's H.264 encoder"), text, actions, kind: "warn".into(),
                                               details: String::new(), tell_dismiss: false }, Until::Connected);
        } else if self.format == FORMAT_H264 && codec_error {
            // The phone went back to MJPEG; so does the stream, or it would keep asking for H.264
            host.show_issue("h264", Issue {
                title: tr("Switched to Heavy"),
                text: tr("{error}. You can try Light again in Stream output.").field("error", codec_error_text(state)),
                actions: Vec::new(), kind: "warn".into(), details: String::new(), tell_dismiss: false,
            }, Until::Cleared);
            self.set_format(host, FORMAT_MJPEG);
        }
        let Some(cams) = state.get("cameras").and_then(Value::as_array) else { return };
        let Some(cur) = cams.iter().find(|c| truthy(c.get("current"))) else { return };
        let mut live = (dim(state, "stream_width"), dim(state, "stream_height"));
        if back.is_some() {
            live = (None, None); // the size it failed at isn't the one to show any more
        }
        if state.get("codec").and_then(Value::as_str) == Some(FORMAT_H264) && !codec_error {
            if let (Some(w), Some(h)) = live {
                self.good_size = Some((w, h));
            }
        }
        if state.get("own_format") == Some(&Value::Bool(true)) {
            self.apply_own(host, state, cur);
            return;
        }
        self.own = None;
        self.note_lens_rates(host, cur);
        self.apply_camera(host, cur, live);
        if self.show_fps() {
            self.apply_fps(host); // the size it landed on has other rates with Overdrive
        }
        self.note_overdrive(host, state);
    }

    fn wifi_text(&self) -> String {
        let (band, rssi, mbps) = &self.wifi;
        let parts = [band.as_ref().filter(|b| !b.is_empty()).map(|b| format!("{b} GHz")), rssi.map(|r| format!("{r} dBm")),
                     mbps.filter(|m| *m != 0).map(|m| format!("{m} Mbps link"))];
        parts.into_iter().flatten().collect::<Vec<_>>().join(", ")
    }

    // ── Shortcuts ─────────────────────────────────────────────────────────

    fn choice_spec(id: &str, label: String, options: Vec<(String, String)>, wrap: bool) -> ActionSpec {
        let _ = wrap;
        ActionSpec {
            id: id.into(), label, group: tr("Stream output"),
            params: vec![
                json!({"name": "op", "label": tr("Does"), "kind": "choice", "default": "next",
                       "choices": [["next", tr("Next")], ["previous", tr("Previous")], ["set", tr("Pick")]]}),
                json!({"name": "option", "label": tr("Option"), "kind": "choice", "default": "",
                       "choices": options.iter().map(|(v, s)| json!([v, s])).collect::<Vec<_>>(), "shown_if": ["op", ["set"]]}),
            ],
            repeats: false, on_release: false, current: None, keywords: String::new(),
        }
    }

    fn slider_spec(id: &str, label: String, step: f64, max: f64, suffix: &str, current: i64, has_default: bool) -> ActionSpec {
        let mut ops = vec![json!(["up", tr("Increase by")]), json!(["down", tr("Decrease by")]), json!(["set", tr("Set to")])];
        if has_default {
            ops.push(json!(["reset", tr("Reset to default")]));
        }
        ActionSpec {
            id: id.into(), label, group: tr("Stream output"),
            params: vec![
                json!({"name": "op", "label": tr("Does"), "kind": "choice", "default": "up", "choices": ops}),
                json!({"name": "amount", "label": tr("By"), "kind": "number", "default": step, "minimum": 0, "maximum": max,
                       "suffix": suffix, "shown_if": ["op", ["up", "down"]]}),
                json!({"name": "value", "label": tr("Value"), "kind": "number", "default": null, "maximum": max,
                       "suffix": suffix, "shown_if": ["op", ["set"]]}),
            ],
            repeats: true, on_release: false, current: Some(current as f64), keywords: String::new(),
        }
    }

    /// The option a choice key lands on: (index) of options, or None if nothing changes. enabled says which can be picked.
    fn choice_target(params: &Value, options: &[(String, String)], enabled: &[bool], current: usize, wrap: bool) -> Result<usize, ()> {
        let op = params["op"].as_str().unwrap_or("next");
        if op == "set" {
            let want = params["option"].as_str().unwrap_or("");
            return options.iter().enumerate().position(|(i, (v, s))| enabled[i] && (v == want || s == want)).ok_or(());
        }
        let n = options.len() as i64;
        let step = if op == "next" { 1 } else { -1 };
        let mut i = current as i64;
        for _ in 0..n {
            i += step;
            if !wrap && !(0..n).contains(&i) {
                break;
            }
            i = i.rem_euclid(n);
            if enabled[i as usize] && i as usize != current {
                return Ok(i as usize);
            }
        }
        Err(())
    }

    fn slider_value(params: &Value, current: i64, min: i64, max: i64, default: Option<i64>) -> Option<i64> {
        let new = match params["op"].as_str().unwrap_or("up") {
            "set" => params["value"].as_f64()?.round() as i64,
            "reset" => default.unwrap_or(current),
            op => {
                let steps = params["amount"].as_f64().map_or(0, |a| (a.round() as i64).max(1));
                current + if op == "up" { steps } else { -steps }
            }
        };
        Some(new.clamp(min, max))
    }
}

fn size_of(s: &Value) -> Option<(u32, u32)> {
    let (w, h) = (s.get("width")?.as_i64()?, s.get("height")?.as_i64()?);
    (w > 0 && h > 0).then_some((u32::try_from(w).ok()?, u32::try_from(h).ok()?))
}

fn dim(state: &Value, key: &str) -> Option<u32> {
    state.get(key).filter(|v| v.is_i64()).and_then(Value::as_i64).filter(|v| *v > 0).map(|v| v as u32)
}

/// Python's truthiness for a JSON value.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

impl Plugin for StreamOutputPlugin {
    fn stream_params(&self) -> Option<(Option<u32>, Option<u32>, u32)> {
        Some(StreamOutputPlugin::stream_params(self))
    }
    fn opening(&self) -> Option<telescope_core::link::StreamRequest> {
        let body = StreamOutputPlugin::opening(self);
        let number = |key: &str| body.get(key).and_then(Value::as_u64).unwrap_or(0) as u32;
        Some(telescope_core::link::StreamRequest { width: number("width"), height: number("height"), fps: number("fps"), camera_off: false, h264: false,
                                                  overdrive: body.get("overdrive") == Some(&Value::Bool(true)) })
    }
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Stream output").into(),
            about: n_("Set the resolution, frame rate and format of the stream.").into(),
            when_off: n_("Without the Stream output plugin there's no Stream output card and streams use whatever size and format the phone picks.").into(),
            category: "streaming".into(),
            icon: "broadcast".into(),
            pinned: true,
            in_presets: true,
            device_local: true,
            ..PluginInfo::default()
        }
    }

    fn card(&mut self) -> Option<CardSpec> {
        Some(CardSpec {
            ui: UiSpec { source: SlintSource::Text(UI.into()), component: "StreamOutputCard".into(), props: self.props() },
            region: "left".into(),
        })
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        let before = self.sizes_key();
        self.on_event_inner(host, event);
        self.refresh_if_sizes_moved(host, before);
    }

    fn on_stream_start_began(&mut self, host: &mut dyn Host) {
        self.small = host.focused_source_id().is_some_and(|id| host.streams_small(&id));
    }

    fn on_stream_start(&mut self, host: &mut dyn Host, stream: &StreamInfo) {
        self.small = host.streams_small(&stream.source_id);
        self.stream = Some(stream.source_id.clone());
        let host_part = stream.url.split("://").nth(1).unwrap_or("").split('/').next().unwrap_or("");
        let hostname = host_part.rsplit_once(':').map_or(host_part, |(h, _)| h).trim_matches(['[', ']']);
        self.over_usb = matches!(hostname, "127.0.0.1" | "localhost" | "::1");
        host.schedule(INITIAL_PUSH_MS, T_INITIAL);
    }

    fn on_stream_stop(&mut self, host: &mut dyn Host) {
        host.cancel_schedule(T_INITIAL);
        if self.sizes.current().is_some() && !self.small_by_default() {
            self.saved_resolution_text = Some(self.picked_text());
            // The lens's sizes stay up, so a size can be picked before starting again; the next start opens at it
            self.pending_resolution_text = self.saved_resolution_text.clone();
        }
        if let Some(t) = self.trim {
            self.sizes.select(Some(t.picked)); // the next start opens at the pick, whatever the last one was sent at
        }
        let stopped = self.stream.take();
        self.end_trim_of(host, stopped);
        self.fit = None;
        self.trim_at = None;
        self.restoring = None;
        self.no_retrim = None;
        self.current_camera_id = None;
    }

    fn on_focus_lost(&mut self, host: &mut dyn Host) {
        // The phone streams on behind the other tile and nothing here follows it any more: it goes back to the pick first
        if let Some(t) = self.trim {
            self.send_trimmed(host, t.picked, t.picked, telescope_core::time::monotonic_ns());
        }
        self.end_trim(host);
        self.on_stream_stop(host);
    }

    fn on_phone_state(&mut self, host: &mut dyn Host, state: &Value) {
        let before = self.sizes_key();
        self.on_phone_state_inner(host, state);
        self.render(host);
        self.refresh_if_sizes_moved(host, before);
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        let before = self.sizes_key();
        self.on_ui_inner(host, event);
        self.refresh_if_sizes_moved(host, before);
    }

    fn on_issue_action(&mut self, host: &mut dyn Host, key: &str, id: &str) {
        let before = self.sizes_key();
        self.on_issue_action_inner(host, key, id);
        self.refresh_if_sizes_moved(host, before);
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let ratios: Vec<(String, String)> = self.sizes.ratios.iter().map(|(a, b)| (format!("{a}:{b}"), format!("{a}:{b}"))).collect();
        let sizes: Vec<(String, String)> = self.sizes.res.iter().map(|(w, h)| (format!("{w} x {h}"), size_label(*w, *h))).collect();
        let fps: Vec<(String, String)> = self.rates().0.iter().map(|f| (format!("{f} fps"), format!("{f} fps"))).collect();
        let formats = vec![("Light".to_string(), tr("Light")), ("Heavy".to_string(), tr("Heavy"))];
        let mut out = vec![
            Self::choice_spec("stream.aspect_ratio", tr("Aspect ratio"), ratios, true),
            Self::choice_spec("stream.resolution", tr("Resolution"), sizes, true),
            Self::choice_spec("stream.fps", tr("FPS"), fps, false),
            telescope_core::actions::toggle_action("stream.overdrive", &tr("Overdrive"), &tr("Stream output"), "", &[]),
            Self::choice_spec("stream.format", tr("Format"), formats, true),
            Self::slider_spec("stream.quality", tr("JPEG quality"), 5.0, MAX_QUALITY as f64, "", self.quality, true),
            Self::slider_spec("stream.bitrate", tr("Bitrate"), 1.0, DYNAMIC_POS as f64, " Mbps", self.bitrate, true),
        ];
        if self.own.as_ref().is_some_and(|own| own.quality.is_some()) {
            let qualities = QUALITIES.iter().map(|(v, name)| (v.to_string(), tr(name))).collect();
            out.push(Self::choice_spec("stream.phone_quality", tr("Quality"), qualities, true));
        }
        out
    }

    fn why_not(&mut self, _host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        let light = self.stream_format() == FORMAT_H264;
        match id {
            "stream.aspect_ratio" | "stream.resolution" if !self.sizes.enabled => Some(tr("Not streaming")),
            "stream.format" | "stream.quality" | "stream.bitrate" if self.own.is_some() => Some(tr("Phone only")),
            "stream.format" if params["option"] == "Light" && !self.h264_offered() => Some(self.light_tip()),
            "stream.quality" if light => Some(actions::pick_first(&[&tr("Heavy")])),
            "stream.bitrate" if !light => Some(actions::pick_first(&[&tr("Light")])),
            "stream.format" if params["option"] == "Heavy" && self.heavy_locked() => Some(tr(HEAVY_LOCKED_TIP)),
            "stream.overdrive" if !self.overdrive && !self.overdrive_shown() => Some(tr("This lens has no slow motion mode that's faster than usual")),
            "stream.overdrive" if !self.overdrive && !light => Some(tr(OVERDRIVE_LIGHT_TIP)),
            "stream.fps" if self.own.is_none() => {
                let asked = params["option"].as_str().and_then(|o| o.strip_suffix(" fps")?.parse::<u32>().ok()).filter(|f| !self.can_run(*f))?;
                let most = FPS_CHOICES.into_iter().filter(|f| self.can_run(*f)).max().unwrap_or(FPS_CHOICES[0]);
                if asked < most {
                    return Some(tr("Overdrive doesn't have this rate")); // 48 between the usual ones and 60
                }
                Some(tr("This lens goes up to {n} fps").field("n", if self.overdriven() { most } else { self.camera_max_fps.min(MAX_USUAL_FPS) }))
            }
            _ => None,
        }
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        let before = self.sizes_key();
        let out = self.run_action_inner(host, id, params);
        self.refresh_if_sizes_moved(host, before);
        out
    }

    fn release_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) {
        if id != "stream.overdrive" {
            return;
        }
        if let Some(before) = telescope_core::actions::hold_released(params, &mut self.overdrive_held) {
            let sizes = self.sizes_key();
            self.set_overdrive(host, before);
            self.render(host);
            self.refresh_if_sizes_moved(host, sizes);
        }
    }

    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        use telescope_core::settings::SettingSpec;
        vec![
            SettingSpec::choice("format", "How the phone sends the picture: h264 is Light (much less data), mjpeg is Heavy (every frame a full JPEG)", &[(FORMAT_H264, "Light, H.264 from the phone's encoder"), (FORMAT_MJPEG, "Heavy, a full JPEG for every frame")], FORMAT_H264),
            SettingSpec::switch("overdrive", "Higher frame rates through the phone's slow motion mode, on lenses that have it, for more power and heat", false),
            SettingSpec::number("jpeg_quality", "How sharp the JPEG frames are in Heavy (mjpeg) mode, at the cost of more data", 1.0, MAX_QUALITY as f64, 0, DEFAULT_QUALITY as f64),
            SettingSpec::number("bitrate_mbps", "How much data the phone sends in Light (h264) mode, 0 is Auto and -1 is Dynamic", -1.0, MAX_BITRATE_MBPS as f64, 0, 0.0).unit("Mbps"),
        ]
    }

    fn preset_words(&self, saved: &Value) -> String {
        let size = saved["resolution"].as_str().and_then(parse_size_label).map(|(w, h)| size_label(w, h));
        let fps = saved["fps"].as_u64().map(|fps| format!("{fps} fps"));
        size.into_iter().chain(fps).collect::<Vec<_>>().join(", ")
    }

    /// A preset saved before the phone named its sizes has none, and the phone's own pick is no change.
    fn preset_compare(&self, saved: &mut Value, now: &mut Value) {
        for config in [&mut *saved, &mut *now] {
            if let Some(config) = config.as_object_mut() {
                config.shift_remove("size_by_hand");
            }
        }
        for key in ["resolution", "own_resolution", "own_fps", "phone_quality"] {
            if let (None, Some(now)) = (saved.get(key), now.as_object_mut()) {
                now.shift_remove(key);
            }
        }
    }

    fn get_config(&self) -> Value {
        let mut cfg = json!({
            "fps": self.wanted_fps,
            "jpeg_quality": self.quality,
            "format": self.format,
            "bitrate_mbps": if self.dynamic() { DYNAMIC } else { self.bitrate },
            "overdrive": self.overdrive,
        });
        if self.overdrive_fps > 0 {
            cfg["overdrive_fps"] = json!(self.overdrive_fps);
        }
        let mut saved = self.saved_resolution_text.clone();
        if self.stream.is_some() && self.sizes.current().is_some() && !self.small_by_default() {
            saved = Some(self.picked_text()); // stopped, a pick or preset already set it
        }
        if let Some(text) = saved.filter(|t| !t.is_empty()) {
            // Any other size than the default can only be a pick
            if self.size_by_hand && parse_size_label(&text) == Some(PREFERRED_DEFAULTS[0]) {
                cfg["size_by_hand"] = json!(true);
            }
            cfg["resolution"] = json!(text.replace(" × ", " x ")); // saved the way older versions read it
        }
        if let Some(text) = &self.picks.resolution {
            cfg["own_resolution"] = json!(text.replace(" × ", " x "));
        }
        if let Some(fps) = self.picks.fps {
            cfg["own_fps"] = json!(fps);
        }
        if let Some(quality) = self.picks.quality {
            cfg["phone_quality"] = json!(quality);
        }
        cfg
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        // Always overwrite: the host applies defaults before each device's own config
        let mut res = cfg.get("resolution").and_then(|r| match r {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Null => None,
            Value::Bool(false) => None,
            other if !truthy(Some(other)) => None,
            other => Some(other.to_string()),
        });
        if let Some((w, h)) = res.as_deref().and_then(parse_size_label) {
            res = Some(size_label(w, h));
        }
        self.pending_resolution_text = res.clone();
        self.saved_resolution_text = res.clone();
        self.other_format_pick = None;
        self.had_saved_resolution = res.is_some();
        self.size_by_hand = cfg.get("size_by_hand") == Some(&Value::Bool(true));
        if let Some(fps) = cfg.get("fps").filter(|v| truthy(Some(v))) {
            self.wanted_fps = Self::nearest_fps(fps);
        }
        self.overdrive = cfg.get("overdrive") == Some(&Value::Bool(true));
        self.overdrive_fps = cfg.get("overdrive_fps").and_then(Value::as_u64).and_then(|f| u32::try_from(f).ok()).filter(|f| FPS_CHOICES.contains(f)).unwrap_or(0);
        if let Some(q) = cfg.get("jpeg_quality").filter(|v| truthy(Some(v))) {
            let q = q.as_f64().map(|f| f as i64).or_else(|| q.as_str().and_then(|s| s.parse().ok()))
                .ok_or_else(|| ConfigRejected("jpeg_quality isn't a number".into()))?;
            self.quality = q.clamp(1, MAX_QUALITY);
        }
        self.format = if cfg.get("format").and_then(Value::as_str) == Some(FORMAT_MJPEG) { FORMAT_MJPEG } else { FORMAT_H264 };
        self.show_fps();
        let mbps = match cfg.get("bitrate_mbps") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => 0,
            Some(v) => v.as_f64().map(|f| f as i64).or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                .ok_or_else(|| ConfigRejected("bitrate_mbps isn't a number".into()))?,
        };
        self.bitrate = if mbps == DYNAMIC { DYNAMIC_POS } else { mbps.clamp(0, MAX_BITRATE_MBPS) };
        self.picks = Picks::from_config(cfg);
        Ok(())
    }

    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        let before = self.sizes_key();
        let out = self.apply_preset_inner(host, cfg);
        self.refresh_if_sizes_moved(host, before);
        out
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let fmt = self.stream_format();
        let mut out = vec![
            ("Format".into(), format!("{fmt}{}", if self.format != fmt { " (H.264 chosen)" } else { "" })),
            ("Phone codecs".into(), if self.phone_codecs.is_empty() { "unknown".into() } else { self.phone_codecs.join(", ") }),
            ("Resolution".into(), self.sizes.current_text()),
            ("FPS".into(), format!("{}{}", self.fps(), if self.fps() != self.picked_fps() { format!(" ({} chosen)", self.picked_fps()) } else { String::new() })),
            ("Bitrate".into(), if self.dynamic() { "Dynamic".into() } else if self.bitrate > 0 { format!("{} Mbps", self.bitrate) } else { "Auto".into() }),
        ];
        if self.overdrive {
            out.push(("Overdrive".into(), if self.overdriven() { "on" } else { "on, not on this lens" }.into()));
        }
        if let Some(profile) = self.h264_profile.as_ref().filter(|p| !p.is_empty()) {
            out.push(("H.264 profile".into(), profile.clone()));
            out.push(("H.264 refresh".into(), if self.intra_refresh { "intra refresh" } else { "keyframes" }.into()));
        }
        if self.wifi.0.is_some() || self.wifi.1.is_some() || self.wifi.2.is_some() {
            out.push(("Phone Wi-Fi".into(), self.wifi_text()));
        }
        out
    }
}

impl StreamOutputPlugin {
    /// The sizes and ratios the shortcut choices list, to tell when the shell's copy of the actions is stale.
    fn sizes_key(&self) -> (Vec<(u32, u32)>, Vec<(u32, u32)>, Vec<u32>, bool) {
        (self.sizes.res.clone(), self.sizes.ratios.clone(), self.rates().0, self.own.as_ref().is_some_and(|own| own.quality.is_some()))
    }

    /// The shell lists the actions once and keeps them, so the size choices are asked for again when the sizes move.
    fn refresh_if_sizes_moved(&mut self, host: &mut dyn Host, before: (Vec<(u32, u32)>, Vec<(u32, u32)>, Vec<u32>, bool)) {
        if self.sizes_key() != before {
            host.refresh_actions();
        }
    }

    fn on_ui_inner(&mut self, host: &mut dyn Host, event: &UiEvent) {
        let arg = |i: usize| event.args.get(i).cloned().unwrap_or(Value::Null);
        match event.callback.as_str() {
            "res-picked" => {
                let Some(i) = arg(0).as_u64() else { return };
                if (i as usize) < self.sizes.res.len() {
                    self.sizes.res_current = i as usize;
                    self.size_picked(host);
                }
            }
            "ar-picked" => {
                let Some(i) = arg(0).as_u64().map(|i| i as usize).filter(|i| *i < self.sizes.ratios.len()) else { return };
                self.pick_ratio(host, i);
            }
            "phone-quality-picked" => {
                let Some(i) = arg(0).as_u64() else { return };
                self.pick_quality(host, i as usize);
            }
            "fps-picked" => {
                let Some(i) = arg(0).as_u64().map(|i| i as usize) else { return };
                if self.own.is_some() {
                    self.pick_rate(host, i);
                    self.render(host);
                    return;
                }
                if i >= FPS_CHOICES.len() {
                    return;
                }
                if self.can_run(FPS_CHOICES[i]) {
                    self.pick_fps(host, FPS_CHOICES[i]);
                }
            }
            "overdrive-toggled" => {
                self.set_overdrive(host, arg(0).as_bool() == Some(true));
            }
            "format-picked" => {
                host.clear_issue(Some("h264"), None);
                let fmt = if arg(0).as_bool() == Some(true) || self.heavy_locked() { FORMAT_H264 } else { FORMAT_MJPEG };
                self.set_format(host, fmt);
            }
            "quality-moved" => {
                let Some(q) = arg(0).as_f64() else { return };
                self.set_quality(host, q.round() as i64);
            }
            "bitrate-moved" => {
                let Some(b) = arg(0).as_f64() else { return };
                self.set_bitrate(host, b.round() as i64);
            }
            "reset-clicked" => {
                let cfg = reset_config(&self.get_config(), &StreamOutputPlugin::new(self.h264_available).get_config(), Self::RESET_KEPT);
                if self.apply_preset_inner(host, &cfg).is_ok() {
                    host.schedule_save();
                }
            }
            _ => return,
        }
        self.render(host);
    }


    /// A rate someone picked, which gets its turn even where the computer was sent a lower one.
    fn pick_fps(&mut self, host: &mut dyn Host, fps: u32) {
        *(if self.overdriven() { &mut self.overdrive_fps } else { &mut self.wanted_fps }) = fps;
        let paced = std::mem::take(&mut self.pace).level().is_some();
        self.show_fps();
        self.apply_fps(host);
        if paced {
            self.back_from_pace(host);
        }
        host.schedule_save();
    }

    /// The size goes back up too after a pick, a preset or a hold ended what the computer was sent in its place.
    fn back_from_pace(&mut self, host: &mut dyn Host) {
        self.reconsider_size(host);
        if let Some(live) = self.sizes.current() {
            self.tell_sent(host, live, self.trim.map_or(live, |t| t.picked));
        }
    }

    fn on_issue_action_inner(&mut self, host: &mut dyn Host, _key: &str, id: &str) {
        match id {
            A_HEAVY => self.set_format(host, FORMAT_MJPEG),
            A_LIGHT => {
                host.clear_issue(Some("h264"), None);
                self.set_format(host, FORMAT_H264);
            }
            A_DYNAMIC => self.set_bitrate(host, DYNAMIC_POS),
            _ => return,
        }
        self.render(host);
    }


    fn run_action_inner(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        let said = |label: String, value: String| Some(tr("{label}: {value}").field("label", &label).field("value", &value));
        let out = match id {
            "stream.aspect_ratio" | "stream.resolution" if !self.sizes.enabled => return None,
            "stream.aspect_ratio" => {
                let opts: Vec<(String, String)> = self.sizes.ratios.iter().map(|(a, b)| (format!("{a}:{b}"), format!("{a}:{b}"))).collect();
                match Self::choice_target(params, &opts, &vec![true; opts.len()], self.sizes.ar, true) {
                    Ok(i) => {
                        self.pick_ratio(host, i);
                        said(tr("Aspect ratio"), opts[i].1.clone())
                    }
                    Err(()) if params["op"] == "set" => return None,
                    Err(()) => said(tr("Aspect ratio"), opts.get(self.sizes.ar)?.1.clone()),
                }
            }
            "stream.resolution" => {
                let opts: Vec<(String, String)> = self.sizes.res.iter().map(|(w, h)| (format!("{w} x {h}"), size_label(*w, *h))).collect();
                match Self::choice_target(params, &opts, &vec![true; opts.len()], self.sizes.res_current, true) {
                    Ok(i) => {
                        self.sizes.res_current = i;
                        self.size_picked(host);
                        said(tr("Resolution"), opts[i].1.clone())
                    }
                    Err(()) if params["op"] == "set" => return None,
                    Err(()) => said(tr("Resolution"), opts.get(self.sizes.res_current)?.1.clone()),
                }
            }
            "stream.phone_quality" => {
                let current = self.own.as_ref().and_then(|own| own.quality).and_then(|q| QUALITIES.iter().position(|(v, _)| *v == q))?;
                let opts: Vec<(String, String)> = QUALITIES.iter().map(|(v, name)| (v.to_string(), tr(name))).collect();
                match Self::choice_target(params, &opts, &[true, true], current, true) {
                    Ok(i) => {
                        self.pick_quality(host, i);
                        said(tr("Quality"), opts[i].1.clone())
                    }
                    Err(()) if params["op"] == "set" => return None,
                    Err(()) => said(tr("Quality"), opts[current].1.clone()),
                }
            }
            "stream.format" | "stream.quality" | "stream.bitrate" if self.own.is_some() => return None,
            "stream.fps" if self.own.is_some() => {
                let (rates, current) = self.rates();
                let opts: Vec<(String, String)> = rates.iter().map(|f| (format!("{f} fps"), format!("{f} fps"))).collect();
                match Self::choice_target(params, &opts, &vec![true; opts.len()], current, false) {
                    Ok(i) => {
                        self.pick_rate(host, i);
                        said(tr("FPS"), opts[i].1.clone())
                    }
                    Err(()) if params["op"] == "set" => return None,
                    Err(()) => said(tr("FPS"), opts.get(current)?.1.clone()),
                }
            }
            "stream.fps" => {
                let opts: Vec<(String, String)> = FPS_CHOICES.iter().map(|f| (format!("{f} fps"), format!("{f} fps"))).collect();
                let enabled: Vec<bool> = FPS_CHOICES.iter().map(|f| self.can_run(*f)).collect();
                match Self::choice_target(params, &opts, &enabled, self.fps_current, false) {
                    Ok(i) => {
                        self.pick_fps(host, FPS_CHOICES[i]);
                        said(tr("FPS"), opts[i].1.clone())
                    }
                    Err(()) if params["op"] == "set" => return None,
                    Err(()) => said(tr("FPS"), opts[self.fps_current].1.clone()),
                }
            }
            "stream.overdrive" => {
                // Nothing to turn on for a lens without it or on Heavy, while off always works
                if !self.overdrive && !(self.overdrive_shown() && self.stream_format() == FORMAT_H264) {
                    return None;
                }
                let want = telescope_core::actions::toggle_wanted(params, self.overdrive, &mut self.overdrive_held);
                self.set_overdrive(host, want);
                Some(telescope_core::actions::toggle_text(&tr("Overdrive"), want))
            }
            "stream.format" => {
                let opts = vec![("Light".to_string(), tr("Light")), ("Heavy".to_string(), tr("Heavy"))];
                let enabled = [self.h264_offered(), !self.heavy_locked()];
                let cur = usize::from(self.stream_format() != FORMAT_H264);
                match Self::choice_target(params, &opts, &enabled, cur, true) {
                    Ok(i) => {
                        host.clear_issue(Some("h264"), None);
                        self.set_format(host, if i == 0 { FORMAT_H264 } else { FORMAT_MJPEG });
                        said(tr("Format"), opts[i].1.clone())
                    }
                    Err(()) if params["op"] == "set" => return None,
                    Err(()) => said(tr("Format"), opts[cur].1.clone()),
                }
            }
            "stream.quality" => {
                if self.stream_format() == FORMAT_H264 {
                    return None; // hidden while Light streams
                }
                let q = Self::slider_value(params, self.quality, 1, MAX_QUALITY, Some(DEFAULT_QUALITY))?;
                self.set_quality(host, q);
                said(tr("JPEG quality"), format!("{}%", self.quality))
            }
            "stream.bitrate" => {
                if self.stream_format() != FORMAT_H264 {
                    return None;
                }
                let b = Self::slider_value(params, self.bitrate, 0, DYNAMIC_POS, Some(0))?;
                self.set_bitrate(host, b);
                said(tr("Bitrate"), self.bitrate_text())
            }
            _ => return None,
        };
        self.render(host);
        out
    }


    fn apply_preset_inner(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        let old_format = self.stream_format();
        let picked = self.picks.clone();
        let (was_on, shown) = (self.overdrive, self.sizes.current());
        let paced = std::mem::take(&mut self.pace).level().is_some();
        self.set_config(cfg)?;
        self.size_by_hand |= self.had_saved_resolution; // whoever picks a preset picks its size
        // A preset that says nothing about this device's picture leaves what was picked
        if self.picks.is_empty() {
            self.picks = picked;
        }
        if self.own.is_some() {
            self.push_picks(host);
            self.render(host);
            return Ok(());
        }
        if !self.phone_codecs.is_empty() && !self.phone_codecs.iter().any(|c| c == FORMAT_H264) {
            self.format = FORMAT_MJPEG; // a preset without a format can't ask this phone for Light
        }
        if !was_on && self.overdrive {
            host.clear_issue(Some("overdrive"), None);
        }
        if was_on != self.overdrive && self.sizes.enabled {
            self.relist(self.pending_resolution_text.as_deref().and_then(parse_size_label).or(shown));
            self.pending_resolution_text = self.sizes.current().map(|(w, h)| size_label(w, h));
        }
        let wh = self.pending_resolution_text.as_deref().and_then(|t| self.sizes.find_by_label(t));
        if self.stream.is_none() {
            if wh.is_some() {
                self.sizes.select(wh); // the sizes still up from the last stream show it
            }
            self.render(host);
            return Ok(());
        }
        if self.stream_format() != old_format {
            host.reconnect_stream(); // the new stream picks everything up as it starts
            self.render(host);
            return Ok(());
        }
        self.push_initial_settings(host);
        host.update_stream_output(OutputChange { fps: Some(Some(self.fps())), ..OutputChange::default() }, None);
        if wh.is_some() && wh != shown {
            self.sizes.select(wh);
            let kept = self.other_format_pick.take();
            self.on_resolution(host);
            self.other_format_pick = kept;
        } else if wh.is_some() && self.trim.is_some() {
            // The preset's size is the one being sent now: it becomes the pick, so nothing goes back up to the old one later
            self.end_trim(host);
            host.schedule_save();
        }
        if wh.is_some() {
            self.pending_resolution_text = None;
        }
        if paced {
            self.back_from_pace(host);
        }
        self.render(host);
        Ok(())
    }

    fn on_event_inner(&mut self, host: &mut dyn Host, event: &Event) {
        match event {
            // Changes after a source's first state only come this way, and the card follows what it did with a pick
            Event::PhonePolled { shown: true, state, .. } if self.own.is_some() && state.get("own_format") == Some(&Value::Bool(true)) => {
                let Some(cam) = state.get("cameras").and_then(Value::as_array).and_then(|c| c.iter().find(|c| truthy(c.get("current")))) else { return };
                self.apply_own(host, state, cam);
                self.render(host);
            }
            // Its sizes are the phone's to say in its next state, and nothing is sent for a lens switch
            Event::CameraSwitched { .. } if self.own.is_some() => {}
            Event::PhonePolled { shown: true, state, .. } if self.own.is_none() && state.get("overdrive_error_code").is_some_and(Value::is_string) => {
                self.note_overdrive(host, state);
                self.render(host);
            }
            Event::CameraSwitched { camera } => {
                self.note_lens_rates(host, camera);
                // A lens switch reuses the phone's reader, so the size carries over
                let live = self.sizes.current().map_or((None, None), |(w, h)| (Some(w), Some(h)));
                self.apply_camera(host, camera, live);
                self.render(host);
            }
            Event::DeviceChanged { .. } => {
                self.forget_sizes();
                self.phone_codecs.clear();
                self.h264_profile = None;
                self.intra_refresh = false;
                self.wifi = (None, None, None);
                self.render(host);
            }
            Event::StreamBehind { source_id, behind } => self.on_stream_behind(host, source_id, *behind),
            Event::StatsUpdated { snapshot } => self.on_stats(host, snapshot),
            Event::FixedBitrateRequested { on } => {
                if *on != self.fixed_bitrate {
                    self.fixed_bitrate = *on;
                    let body = json!({"action": "bitrate", "value": self.bitrate_bps()});
                    self.send(host, &body);
                    for s in host.background_streams() {
                        let held = self.holds.contains(&(s.source_id.clone(), PICK_BITRATE.to_string()));
                        self.send_behind(host, &s.source_id, *on || held);
                    }
                }
            }
            Event::StreamSizeHeld { on } => {
                self.trim_held = *on;
                self.size_hold_changed(host, self.size_held());
            }
            Event::CameraPickHeld { source_id, pick, on } => self.hold_pick(host, source_id, pick, *on),
            Event::CameraFit { source_id, width, height } if self.stream.as_deref() == Some(source_id.as_str()) => {
                self.fit = Some((*width, *height));
                self.reconsider_size(host);
            }
            Event::ViewStatus { status } => {
                let zoom = status.get("desktop_zoom").and_then(Value::as_f64).unwrap_or(1.0);
                self.zoomed = zoom > trim::CROP_ABOVE;
                self.reconsider_size(host);
            }
            Event::ViewTaken { owner } => {
                self.view_taken = !owner.is_empty();
                self.reconsider_size(host);
            }
            Event::StillBusyChanged { busy, .. } => {
                self.still_busy = *busy;
                self.reconsider_size(host);
            }
            Event::OneSizeWanted { on } => {
                self.one_size = *on;
                self.reconsider_size(host);
            }
            Event::SourceSelected { source_id } => {
                self.phone_picked = source_id.is_empty();
                self.render(host);
            }
            Event::PhonesChanged { count } => {
                self.phones = *count;
                self.render(host);
            }
            Event::TimerFired { owner, token } if owner == NAME => {
                if token == T_INITIAL {
                    self.push_initial_settings(host);
                    self.reassert_pick(host);
                } else if token == T_STOP {
                    let sid = self.stop_for.take().flatten();
                    host.stop_stream(sid.as_deref());
                }
            }
            _ => {}
        }
    }

    fn pick_ratio(&mut self, host: &mut dyn Host, i: usize) {
        let ratio = self.sizes.ratios[i];
        let current = self.sizes.current();
        self.sizes.ar = i;
        self.sizes.fill_res(ratio);
        if let Some(cur) = current {
            // The size nearest the current height, not the largest: that can be more than the phone's encoder takes
            if let Some(near) = closest_size(cur, self.sizes.by_ratio[&ratio].clone()) {
                self.sizes.res_current = self.sizes.res.iter().position(|s| *s == near).unwrap_or(0);
            }
        }
        self.size_picked(host); // switching shape is itself a resolution change
    }

    fn set_quality(&mut self, host: &mut dyn Host, q: i64) {
        let q = q.clamp(1, MAX_QUALITY);
        if q == self.quality {
            return;
        }
        self.quality = q;
        self.send(host, &json!({"action": "jpeg_quality", "value": q}));
        host.schedule_save();
    }

    fn set_bitrate(&mut self, host: &mut dyn Host, b: i64) {
        let b = b.clamp(0, DYNAMIC_POS);
        if b == self.bitrate {
            return;
        }
        self.bitrate = b;
        self.send(host, &json!({"action": "bitrate", "value": self.bitrate_bps()}));
        host.schedule_save();
    }
}

mod pace;
mod trim;
#[cfg(test)]
mod tests;
