//! Adjustments: what Telescope changes by itself to cope, said out loud and undoable. It keeps the list of adjustments in effect now (effects
//! stepped down, Auto framing following faces, effects moved to the processor, Dynamic lowering the bitrate or frame rate, the phone's heat cap,
//! decoding on the processor, H.264 for a phone whose H.265 failed)
//! for the chip in the header bar, shows a banner when the computer can't keep up even with the effects as light as they go, and has the switches
//! in Settings. It reads stats and the phone's state and acts through the host and events, never through another plugin. What it learns of the
//! computer (busiest programs, load) is used live: never logged, saved or sent.
//! What belongs to one camera (its bitrate, rate, heat and size, and what was asked to stay as picked) is kept by its source id for every camera that
//! streams. The effects, the graphics card and decoding belong to the computer.

use crate::titles::plugin_title;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use telescope_core::controls::{switch, Controls};
use telescope_core::effort::EffortSnapshot;
use telescope_core::event::{Event, PICK_BITRATE, PICK_SIZE};
use telescope_core::host::{Host, PluginLook, RunningCamera};
use telescope_core::i18n::{and_list, n_, n_ctx, number, tr, tr_ctx, Fields};
use telescope_core::media::{hardware_decode_choice, hardware_decode_default, DecodingStatus, Media};
use telescope_core::monitor::{likely_cause, Cause, SystemReading};
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::source::is_phone_id;
use telescope_core::stats::{BalanceSnapshot, NamedTiming, Route, Snapshot, SourceSnapshot, SHED_BEHIND};
use telescope_core::time::monotonic_ns;
use telescope_core::ui::{Issue, IssueAction, IssueDoes, SlintSource, UiEvent, UiSpec, Until};

pub const NAME: &str = "adjustments";
const UI: &str = concat!(include_str!("../ui/parts.slint"), "\n", include_str!("../ui/adjustments.slint"));
const BANNER: &str = telescope_core::ui::LIVE_ONLY_BANNERS[0];
/// The banner that says once that the stream was made lighter.
const LIGHTER: &str = "lighter_stream";
/// Its button that goes back to what was picked.
const A_PICKED: &str = "use_picked";
/// Being behind says nothing for this long after the stream was made lighter: the readings still show the time before.
const SETTLES_NS: u64 = 20_000_000_000;
/// A stream's first seconds, and the ones after its size changed, say little about whether the computer keeps up.
const STARTS_NS: u64 = 10_000_000_000;
/// The banner's button that switches Hardware acceleration on.
const A_CARD: &str = "hardware_on";
/// Dynamic has lowered the bitrate when it is under this share of the highest it has been this stream.
const LOWERED_BELOW: f64 = 0.8;
/// A cost under this many ms a frame isn't worth a tag.
const WORTH_NAMING_MS: f32 = 0.5;
/// How many costs the list shows.
const COSTS_SHOWN: usize = 2;
/// How many seconds of frames the banner clears on, once they keep up.
const KEPT_UP_SECONDS: usize = 3;
const KEPT_UP_SHARE: f32 = 0.02;
/// A dismissed banner comes back when this much more of the frames are shed than when it was closed.
const WORSE_BY: f32 = 0.15;
/// A dismissed banner is forgotten after this long without falling behind, so the next episode shows it again.
const QUIET_NS: u64 = 120_000_000_000;
/// A phone nobody has heard from for this long is asked how it does, sooner while the list is open. Monitoring asks more often than the first.
const ASK_AFTER_NS: u64 = 20_000_000_000;
const ASK_AFTER_OPEN_NS: u64 = 5_000_000_000;
/// How long a line that is over stays in the open list, folding away, and the timer that ends it. By the window's clock, which the fold runs on too.
const FOLDS_MS: u64 = 700;
const FOLDED: &str = "folded";

/// What a closed banner remembers: the cause it was about and how bad it was, so only something clearly worse brings it back.
#[derive(Clone, Debug, PartialEq)]
pub struct Dismissal {
    pub cause: String,
    pub shed: f32,
}

/// Names a cause for comparing, so another program or another kind of cause counts as a different one.
pub fn cause_key(cause: Option<&Cause>) -> String {
    match cause {
        Some(Cause::OtherApp { name, .. }) => format!("app:{name}"),
        Some(Cause::GpuBusy { name }) => format!("gpu:{}", name.as_deref().unwrap_or("")),
        Some(Cause::BatterySaver) => "battery-saver".into(),
        Some(Cause::OnBattery) => "on-battery".into(),
        Some(Cause::LowMemory) => "memory".into(),
        Some(Cause::TelescopeItself) => "self".into(),
        None => "unknown".into(),
    }
}

/// Whether a closed banner stays closed: the cause is the same and it isn't clearly worse.
pub fn stays_dismissed(was: &Dismissal, cause: &str, shed: f32) -> bool {
    was.cause == cause && shed < was.shed + WORSE_BY
}

/// Which automatic system an adjustment belongs to, in the order one camera's list has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Effects,
    Heads,
    Balance,
    Bitrate,
    FrameRate,
    Heat,
    Decoding,
    StreamSize,
    /// A smaller size or a lower rate than the ones picked, which this computer can hold.
    Lighter,
    /// The same for a camera that matters less than the main one, so that one stays smooth.
    ForMain,
    /// H.264 where H.265 would look better, because that went badly with this phone.
    Format,
}

/// What a person can do about one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Override {
    /// For this run of the app.
    KeepFull,
    KeepBodies,
    KeepOnCard,
    FixedBitrate,
    /// The saved switch.
    TurnOff,
    /// The saved switch for following the computer's power saving.
    TurnOffPower,
    OpenVideoSettings,
    /// For this run of the app.
    KeepPickedSize,
    TryH265,
}

/// Why it is in effect, with what the text needs.
#[derive(Clone, Debug, PartialEq)]
pub enum Reason {
    FramesLate,
    PowerSaving,
    /// The computer itself says it is saving power (battery saver, a power-saver profile).
    ComputerSavesPower,
    CardBusy(Option<String>),
    FollowsConnection { mbps: f64 },
    SlowConnection { fps: i64 },
    PhoneHot { fps: i64 },
    CardTooSlow,
    /// Frames ran late and the camera fits them to less than the size picked: the size sent and the one picked.
    SizeNotUsed { sent: (u32, u32), picked: (u32, u32) },
    TooMuch(Sent),
    /// Lighter so the main camera stays smooth.
    ForMain(Sent),
    /// What went wrong with H.265, as the code H265Rests came with.
    H265(String),
}

/// What Stream output sends in place of what was picked (StreamSizeTrimmed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sent {
    pub size: (u32, u32),
    pub fps: u32,
    pub picked: (u32, u32),
    pub picked_fps: u32,
    /// The computer couldn't hold the pick.
    pub slow: bool,
    /// It is lighter so the main camera stays smooth.
    pub for_main: bool,
}

impl Sent {
    fn text(size: (u32, u32), fps: u32) -> String {
        tr("{size} at {fps} fps").field("size", format!("{} × {}", size.0, size.1)).field("fps", fps)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The camera it is about, None for the computer.
    pub camera: Option<String>,
    pub kind: Kind,
    pub reason: Reason,
    pub overrides: Vec<Override>,
}

impl Item {
    fn new(camera: Option<&str>, kind: Kind, reason: Reason, overrides: Vec<Override>) -> Item {
        Item { camera: camera.map(String::from), kind, reason, overrides }
    }

    /// Its line's name, which a click brings back: a list that changed meanwhile can't put the click on another row.
    fn key(&self) -> String {
        format!("{}/{:?}", self.camera.as_deref().unwrap_or_default(), self.kind)
    }
}

/// The switches in Settings: whether each automatic system works. All on is how it comes.
fn switches() -> Controls {
    Controls::new(NAME, n_("Automatic adjustments"), n_("Switch off any of the automatic changes Telescope makes for a smoother stream."), "sliders", vec![
        switch("effects", n_("Lighter effects"), true).icon("sparkle").tip(n_("Allow heavy effects such as Background and Auto framing to work less often while frames run late."))
            .keywords(n_ctx("search", "effects step down quality lag late frames background auto framing")),
        switch("heads", n_("Framing by face"), true).icon("framing").tip(n_("While effects are lighter, let Auto framing find your face rather than your body. That costs a fraction as much and only happens at Head or Chest with Show hands off."))
            .keywords(n_ctx("search", "auto framing face head body tracking power saving lighter effects processor battery")),
        switch("power", n_("Lighter effects when saving power"), true).icon("battery").tip(n_("Start Background and Auto framing at Power-saving level while the computer is in battery saver or a power-saver mode. Telescope only looks at this while a stream runs and doesn't keep or send it."))
            .keywords(n_ctx("search", "battery saver power saver profile mode laptop effects power saving")),
        switch("balance", n_("Effects off a busy graphics card"), true).icon("chip").tip(n_("Let effects that can run on either the graphics card or the processor use the processor while the card is busy, for example during a game."))
            .keywords(n_ctx("search", "gpu graphics card busy game balance processor cpu move effects")),
        switch("dynamic", n_("Dynamic bitrate"), true).icon("gauge").tip(n_("Let the phone lower the bitrate and frame rate when the connection is slow and Bitrate is set to Auto or Dynamic."))
            .keywords(n_ctx("search", "dynamic bitrate frame rate fps connection wifi slow lower")),
        switch("stream_size", n_("Smaller stream size"), true).icon("gauge").tip(n_("Let Telescope ask a phone for a smaller picture or a lower frame rate while frames run late or the network can't carry every camera."))
            .keywords(n_ctx("search", "stream size resolution frame rate fps 4k 1080p 720p smaller lower lighter decode slow late frames")),
    ]).resets(n_("Switch every automatic adjustment back on."))
    .in_settings("video", 10, "streaming", tr_ctx("search", "automatic adjustments adjusting lag stutter choppy falling behind slow computer old pc frames late step down lighter effects power saving dynamic bitrate frame rate stream size resolution 4k"))
}

/// What the phone's state says about its own adjustments.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Phone {
    pub dynamic_fps: Option<i64>,
    pub heat_fps: Option<i64>,
    pub bitrate_bps: Option<f64>,
    /// The highest bitrate seen this stream, which Dynamic starts from, or all of Auto's.
    pub peak_bps: f64,
    /// The bitrate is low enough that H.265 would look better.
    pub h265_helps: bool,
    /// Auto follows the connection now, which it does over Wi-Fi.
    pub auto_follows: bool,
}

impl Phone {
    pub fn from_state(state: &Value, before: Phone) -> Phone {
        let whole = |key: &str| state.get(key).and_then(Value::as_f64).filter(|n| *n > 0.0).map(|n| n as i64);
        let bitrate_bps = state.get("bitrate").and_then(Value::as_f64).filter(|n| *n > 0.0);
        let auto = state.get("auto_bitrate").and_then(Value::as_f64).filter(|n| *n > 0.0);
        let peak_bps = auto.unwrap_or_else(|| before.peak_bps.max(bitrate_bps.unwrap_or(0.0)));
        let h265_helps = state.get("h265_helps") == Some(&Value::Bool(true));
        Phone { dynamic_fps: whole("dynamic_fps"), heat_fps: whole("heat_fps"), bitrate_bps, peak_bps, h265_helps, auto_follows: auto.is_some() }
    }
}

/// What the computer's rows are made from.
#[derive(Clone, Debug, Default)]
pub struct Computer {
    pub effort: EffortSnapshot,
    pub balance: BalanceSnapshot,
    /// The busiest other program on the graphics card, when the monitor was asked and could tell.
    pub busiest_gpu: Option<String>,
    pub decoding_slow: bool,
}

/// What one camera's rows are made from.
#[derive(Clone, Debug, Default)]
pub struct Camera {
    pub phone: Phone,
    /// Its bitrate follows the connection (Dynamic, or Auto over Wi-Fi), and nothing has asked for a fixed one.
    pub dynamic_in_use: bool,
    /// Stream output sends less than what was picked.
    pub trimmed: Option<Sent>,
    /// Why this phone doesn't get H.265 for now.
    pub h265_rests: Option<String>,
}

/// What the computer adjusted for every camera.
fn computer_items(seen: &Computer) -> Vec<Item> {
    let mut out = Vec::new();
    let e = &seen.effort;
    // The level comes from stepping down only while that is above what Power-saving effects and the computer's power saving ask for
    let stepping = e.auto && !e.held && e.auto_level > e.floor.max(e.machine_floor);
    let why = if stepping {
        Reason::FramesLate
    } else if e.machine_floor > e.floor {
        Reason::ComputerSavesPower
    } else {
        Reason::PowerSaving
    };
    if e.level > 0 {
        let overrides = match why {
            Reason::FramesLate => vec![Override::KeepFull, Override::TurnOff],
            Reason::ComputerSavesPower => vec![Override::KeepFull, Override::TurnOffPower],
            _ => Vec::new(),
        };
        out.push(Item::new(None, Kind::Effects, why.clone(), overrides));
    }
    // Faces are followed only for lighter effects, so the 2 s tail after the level is back at 0 isn't listed with a reason it no longer has
    if e.heads && e.level > 0 {
        out.push(Item::new(None, Kind::Heads, why, vec![Override::KeepBodies, Override::TurnOff]));
    }
    if !seen.balance.on_card && !seen.balance.pinned {
        out.push(Item::new(None, Kind::Balance, Reason::CardBusy(seen.busiest_gpu.clone()), vec![Override::KeepOnCard, Override::TurnOff]));
    }
    if seen.decoding_slow {
        out.push(Item::new(None, Kind::Decoding, Reason::CardTooSlow, vec![Override::OpenVideoSettings]));
    }
    out
}

/// What was adjusted for one camera. An undo in its row reaches this camera through `Item::camera`.
fn camera_items(id: &str, seen: &Camera) -> Vec<Item> {
    let mut out = Vec::new();
    let mut add = |kind, reason, overrides| out.push(Item::new(Some(id), kind, reason, overrides));
    let p = &seen.phone;
    if seen.dynamic_in_use {
        if let Some(now) = p.bitrate_bps.filter(|b| p.peak_bps > 0.0 && *b < p.peak_bps * LOWERED_BELOW) {
            add(Kind::Bitrate, Reason::FollowsConnection { mbps: now / 1e6 }, vec![Override::FixedBitrate, Override::TurnOff]);
        }
    }
    // The phone takes the lower of the two, which is the one it reports
    match (p.heat_fps, p.dynamic_fps) {
        (Some(fps), _) => add(Kind::Heat, Reason::PhoneHot { fps }, Vec::new()),
        (None, Some(fps)) if seen.dynamic_in_use => add(Kind::FrameRate, Reason::SlowConnection { fps }, vec![Override::FixedBitrate, Override::TurnOff]),
        _ => {}
    }
    if let Some(sent) = seen.trimmed {
        let (kind, reason) = if sent.for_main { (Kind::ForMain, Reason::ForMain(sent)) } else if sent.slow { (Kind::Lighter, Reason::TooMuch(sent)) } else { (Kind::StreamSize, Reason::SizeNotUsed { sent: sent.size, picked: sent.picked }) };
        add(kind, reason, vec![Override::KeepPickedSize, Override::TurnOff]);
    }
    // With plenty of bits nobody misses H.265
    if let Some(why) = seen.h265_rests.as_ref().filter(|_| p.h265_helps) {
        add(Kind::Format, Reason::H265(why.clone()), vec![Override::TryH265]);
    }
    out
}

/// The adjustments in effect now, in the order they are listed: camera by camera with the shown one first, then the computer's. One camera alone
/// has them in one list.
pub fn items(computer: &Computer, cameras: &[(String, Camera)], alone: bool) -> Vec<Item> {
    let mut all: Vec<Item> = cameras.iter().flat_map(|(id, seen)| camera_items(id, seen)).chain(computer_items(computer)).collect();
    if alone {
        all.sort_by_key(|item| item.kind);
    }
    all
}

/// Whether the banner for major trouble shows: the stream sheds a tenth of its frames for a few seconds (and stops once frames keep up) while the
/// effects are already as light as they go, or can't get lighter because stepping down is off or held. A decoder that can't keep up shows it at
/// once, since lighter effects don't help that.
pub fn falling_behind(showing: bool, source: Option<&SourceSnapshot>, effort: &EffortSnapshot) -> bool {
    let Some(source) = source else { return false };
    if source.decoder_is_slow() {
        return true;
    }
    if !effort.at_the_limit() {
        return false;
    }
    if showing {
        source.shed_share(KEPT_UP_SECONDS).is_some_and(|share| share > KEPT_UP_SHARE)
    } else {
        source.computer_is_slow()
    }
}

/// One effect's cost per frame, in ms.
#[derive(Clone, Debug, PartialEq)]
pub struct Cost {
    pub name: String,
    pub ms: f32,
}

/// What each running effect costs a frame, dearest first: each plugin's frame step on the camera it costs most on, and each vision model's runs.
pub fn costs(sources: &[&SourceSnapshot], models: &[NamedTiming], looks: &[PluginLook]) -> Vec<Cost> {
    let steps = sources.iter().flat_map(|s| &s.plugins).map(|t| Cost { name: plugin_title(&t.name, looks), ms: t.timing.mean_ms });
    let models = models.iter().map(|t| Cost { name: model_name(&t.name), ms: t.timing.mean_ms });
    let mut all: Vec<Cost> = steps.chain(models).filter(|c| c.ms >= WORTH_NAMING_MS).collect();
    all.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    let mut named = BTreeSet::new();
    all.retain(|c| named.insert(c.name.clone()));
    all
}

fn model_name(model: &str) -> String {
    match model {
        "mask" => tr("Person mask"),
        "cutout" => tr("Cutout"),
        "people" => tr("People tracking"),
        other => other.to_string(),
    }
}

/// "Smooth at 30 fps" or "Behind at 24 fps": whether a stream gets every frame through, and the status kind to draw it in.
pub fn status_line(source: &SourceSnapshot) -> (String, &'static str) {
    let behind = source.shed_share(3).is_some_and(|share| share > SHED_BEHIND) || (source.target_fps > 0 && source.now.delivered_fps > 0.0 && source.now.delivered_fps < source.target_fps as f32 * 0.85);
    if behind {
        (tr("Behind at {n} fps").field("n", number(source.now.delivered_fps as f64, 0, false)), "warn")
    } else {
        (tr("Smooth at {n} fps").field("n", source.target_fps.max(source.now.delivered_fps.round() as u32)), "ok")
    }
}

/// What can't keep up with the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlowPart {
    Effects,
    /// card_off: a graphics card could decode this stream and Hardware acceleration is off. h265: every slow one decodes H.265 on the processor.
    Decoder { card_off: bool, h265: bool },
}

/// Whether Light always stays in H.264, so nothing is missed.
fn h265_never(host: &dyn Host) -> bool {
    host.plugin_config("setup").is_some_and(|c| c.get("h265") == Some(&json!("never")))
}

/// Whether a graphics card could decode this stream and Hardware acceleration is off.
fn card_is_off(host: &dyn Host, source: &SourceSnapshot, status: &DecodingStatus) -> bool {
    let setup = host.plugin_config("setup");
    let on = hardware_decode_choice(setup.as_ref()).unwrap_or_else(|| hardware_decode_default(cfg!(target_os = "linux"), status.hardware_device.as_deref()));
    // A plugin's own feed may be kept off the card on purpose, and Heavy has no H.264 decoder running
    let could = status.hardware_device.is_some() && !status.hardware_failed && status.backends == ["processor"] && source.link.route != Route::Local;
    could && !on && host.has_plugin("setup")
}

/// The banner: the likely cause in one sentence and what helps in another. `cameras` names the ones behind while several stream.
pub fn behind_issue(slow: SlowPart, cause: Option<&Cause>, dearest_effect: Option<&str>, cameras: &[String]) -> Issue {
    let title = if cameras.is_empty() { tr("Telescope is falling behind") } else { tr("Telescope is falling behind on {cameras}").field("cameras", and_list(cameras)) };
    let issue = |text: String, actions: Vec<IssueAction>| Issue { title: title.clone(), text, actions, kind: "warn".into(), details: String::new(), tell_dismiss: true };
    // A card that another program keeps busy is no help
    if matches!(slow, SlowPart::Decoder { card_off: true, .. }) && !matches!(cause, Some(Cause::GpuBusy { .. })) {
        let switch_on = IssueAction { label: tr("Switch on"), does: IssueDoes::Plugin { id: A_CARD.into() } };
        return issue(tr("Decoding the video is too much for the processor. Hardware acceleration can help."), vec![switch_on]);
    }
    if slow != SlowPart::Effects && matches!(cause, None | Some(Cause::TelescopeItself)) {
        if matches!(slow, SlowPart::Decoder { h265: true, .. }) {
            return issue(tr("The video is in H.265, which this computer decodes on the processor. Switch the app or camera to H.264 or try a lower resolution or FPS."), Vec::new());
        }
        return issue(tr("Try a lower resolution or FPS."), Vec::new());
    }
    let (cause_text, help) = match cause {
        Some(Cause::OtherApp { name, .. }) => (tr("{name} is using most of the processor.").field("name", name.clone()), tr("Closing it will help the most.")),
        Some(Cause::GpuBusy { name: Some(name) }) => (tr("{name} is keeping the graphics card busy.").field("name", name.clone()), tr("Closing it will help the most.")),
        Some(Cause::GpuBusy { name: None }) => (tr("Another program is keeping the graphics card busy."), tr("Closing it will help the most.")),
        Some(Cause::BatterySaver) => (tr("Battery saver is slowing the computer down."), tr("Turning it off will help.")),
        Some(Cause::OnBattery) => (tr("The computer is running on battery."), tr("Plugging it in will help.")),
        Some(Cause::LowMemory) => (tr("The computer is low on memory."), tr("Closing other programs will help.")),
        Some(Cause::TelescopeItself) | None => {
            let cause_text = if cause.is_some() { tr("Telescope's own effects are using most of the computer.") } else { tr("The computer is too slow for the effects in use.") };
            let help = match dearest_effect {
                Some(name) => tr("Turning off {name} will help the most.").field("name", name.to_string()),
                None => tr("Turning off an effect or lowering the frame rate will help."),
            };
            (cause_text, help)
        }
    };
    issue(format!("{cause_text} {help}"), Vec::new())
}

/// The one time the person is told that a stream was made lighter. `lighter` has each camera with its name, blank while one streams alone.
fn lighter_issue(lighter: &[(String, Sent)], card_off: bool) -> Issue {
    let (title, mut text) = match lighter {
        [(name, sent)] => {
            let smaller = sent.size != sent.picked;
            let title = match (name.is_empty(), smaller) {
                (true, true) => tr("Smaller picture for now: {sent}"),
                (true, false) => tr("Lower frame rate for now: {sent}"),
                (false, true) => tr("Smaller picture from {camera} for now: {sent}"),
                (false, false) => tr("Lower frame rate from {camera} for now: {sent}"),
            };
            (title.field("camera", name.clone()).field("sent", Sent::text(sent.size, sent.fps)),
             tr("This computer can't keep up with the {picked} you picked. The stream returns to it once there is room. Use what I picked switches to it now, even if the video stutters.")
                .field("picked", Sent::text(sent.picked, sent.picked_fps)))
        }
        several => {
            let names: Vec<String> = several.iter().map(|(name, _)| name.clone()).collect();
            (tr("Lighter streams for now: {cameras}").field("cameras", and_list(&names)),
             tr("This computer can't keep up with what you picked for them. They return to it once there is room. Use what I picked switches to it now, even if the video stutters."))
        }
    };
    let mut actions = vec![IssueAction { label: tr("Use what I picked"), does: IssueDoes::Plugin { id: A_PICKED.into() } }];
    if card_off {
        text = format!("{text} {}", tr("Hardware acceleration can help."));
        actions.insert(0, IssueAction { label: tr("Switch on"), does: IssueDoes::Plugin { id: A_CARD.into() } });
    }
    Issue { title, text, actions, kind: "info".into(), details: String::new(), tell_dismiss: true }
}

// ── What the texts say ──────────────────────────────────────────────────────

fn name_of(kind: Kind) -> String {
    match kind {
        Kind::Effects => tr("Lighter effects"),
        Kind::Heads => tr("Framing by face"),
        Kind::Balance => tr("Effects on the processor"),
        Kind::Bitrate => tr("Lower bitrate"),
        Kind::FrameRate | Kind::Heat => tr("Lower frame rate"),
        Kind::Decoding => tr("Decoding on the processor"),
        Kind::StreamSize => tr("Smaller stream size"),
        Kind::Lighter | Kind::ForMain => tr("Lighter stream"),
        Kind::Format => tr("H.264 in place of H.265"),
    }
}

fn why_of(reason: &Reason) -> String {
    match reason {
        Reason::FramesLate => tr("Frames were running late"),
        Reason::PowerSaving => tr("Power-saving effects is on"),
        Reason::ComputerSavesPower => tr("The computer is saving power"),
        Reason::CardBusy(Some(name)) => tr("{name} is using the graphics card").field("name", name.clone()),
        Reason::CardBusy(None) => tr("The graphics card is busy"),
        Reason::FollowsConnection { mbps } => tr("The connection is slow: {n} Mbps").field("n", number(*mbps, 1, false)),
        Reason::SlowConnection { fps } => tr("The connection is slow: {n} fps").field("n", *fps),
        Reason::PhoneHot { fps } => tr("The phone is hot: {n} fps").field("n", *fps),
        Reason::CardTooSlow => tr("The graphics card was too slow"),
        Reason::H265(why) => match why.as_str() {
            "card" => tr("The graphics card couldn't decode the phone's H.265"),
            "computer_slow" => tr("This computer was too slow for H.265"),
            "late" | "slow" | "reorders" => tr("The phone's H.265 encoder was too slow"),
            _ => tr("The phone's H.265 encoder stopped working"),
        },
        Reason::SizeNotUsed { sent, .. } => tr("Frames ran late: {size}").field("size", format!("{} × {}", sent.0, sent.1)),
        Reason::TooMuch(s) => tr("{sent}, too slow for more").field("sent", Sent::text(s.size, s.fps)),
        Reason::ForMain(s) => tr("{sent}, for the main camera").field("sent", Sent::text(s.size, s.fps)),
    }
}

/// The row's tooltip: what the adjustment is, under the reason in full when the row has no room for all of it.
fn row_tip(item: &Item) -> String {
    let about = row_tip_of(item.kind);
    let Reason::SizeNotUsed { sent, picked } = &item.reason else { return about };
    let full = tr("Frames ran late and the camera can't use more than {sent}, picked {picked}")
        .field("sent", format!("{} × {}", sent.0, sent.1)).field("picked", format!("{} × {}", picked.0, picked.1));
    format!("{full}\n{about}")
}

/// The tooltip's sentence for the row itself.
fn row_tip_of(kind: Kind) -> String {
    match kind {
        Kind::Effects => tr("Heavy effects work less often while frames run late or the computer is saving power."),
        Kind::Heads => tr("Finding your face costs a fraction of finding your body. Auto framing uses your body again when it finds no face or sees several people."),
        Kind::Balance => tr("Effects that can run on either the graphics card or the processor moved to the processor because the card is busy. They move back when it has room."),
        Kind::Bitrate => tr("Dynamic lowers how much video the phone sends when the connection can't carry more."),
        Kind::FrameRate => tr("Dynamic lowers the frame rate when the connection is too slow for the one asked for."),
        Kind::Heat => tr("The phone lowers its frame rate when it gets hot to protect itself. There is no way to override that."),
        Kind::Decoding => tr("The processor is decoding for a while because the graphics card was too slow."),
        Kind::StreamSize => tr("The phone sends the smallest picture that still fills the virtual camera, which is easier for this computer to decode. It moves up to the picked size when you zoom in or use Auto framing."),
        Kind::Format => tr("H.265 would look better at this bitrate. This phone gets it again a day after the first failure, a week after the second and then once a month."),
        Kind::Lighter => tr("This computer couldn't keep up with the size and frame rate you picked. The phone sends a lighter stream until there is room for them again."),
        Kind::ForMain => tr("When the computer or the network can't carry every camera, the ones no app reads and small ones in a layout get smaller first."),
    }
}

/// A button's (icon, name, tooltip sentence).
fn override_text(kind: Kind, o: Override) -> (&'static str, String, String) {
    match o {
        Override::KeepFull => ("sparkle", tr("Use full quality"), tr("Runs effects at full quality until you close Telescope, even while frames run late.")),
        Override::KeepBodies => ("framing", tr("Follow your body"), tr("Auto framing follows your body until you close Telescope, even while effects are lighter.")),
        Override::KeepOnCard => ("chip", tr("Use graphics card"), tr("Runs effects on the graphics card until you close Telescope, even while it is busy.")),
        Override::FixedBitrate => ("lock", tr("Use a fixed bitrate"), tr("Makes the phone send at a steady bitrate until you close Telescope, even on a slow connection.")),
        Override::OpenVideoSettings => ("sliders", tr("Open Video settings"), tr("Hardware acceleration is set there.")),
        Override::TurnOffPower => ("power", tr("Turn this off"), tr("Stops Telescope lightening effects when the computer is saving power, until you switch it back on under Video in Settings.")),
        Override::KeepPickedSize if matches!(kind, Kind::Lighter | Kind::ForMain) => ("lock", tr("Use what I picked"), tr("Sends the size and frame rate you picked until you close Telescope, even while frames run late.")),
        Override::KeepPickedSize => ("lock", tr("Use the size I picked"), tr("Sends the size you picked until you close Telescope, even while frames run late.")),
        Override::TryH265 => ("repeat", tr("Try again"), tr("Uses H.265 with this phone again within a few seconds.")),
        Override::TurnOff => ("power", tr("Turn this off"), match kind {
            Kind::Effects => tr("Stops Telescope lightening effects when frames run late, until you switch it back on under Video in Settings."),
            Kind::Heads => tr("Stops Auto framing following your face to save effort, until you switch it back on under Video in Settings."),
            Kind::Balance => tr("Stops Telescope moving effects to the processor when the graphics card is busy, until you switch it back on under Video in Settings."),
            Kind::StreamSize | Kind::Lighter | Kind::ForMain => tr("Stops Telescope asking phones for a smaller picture or a lower frame rate, until you switch it back on under Video in Settings."),
            _ => tr("Stops Dynamic lowering the bitrate or frame rate, until you switch it back on under Video in Settings."),
        }),
    }
}

/// A row of the list as the chip's component takes it. `name` is its camera's while several stream.
fn row_json(item: &Item, name: Option<&str>) -> Value {
    let mut row = json!({"key": item.key(), "here": true, "name": name_of(item.kind), "why": why_of(&item.reason), "tip": row_tip(item)});
    for (side, o) in ["a", "b"].into_iter().zip(&item.overrides) {
        let (icon, label, mut tip) = override_text(item.kind, *o);
        if name.is_some() && *o == Override::TurnOff {
            tip = format!("{tip} {}", tr("This counts for every camera."));
        }
        row[format!("{side}-icon")] = json!(icon);
        // Read out, two cameras' buttons would sound the same
        row[format!("{side}-says")] = json!(name.filter(|_| *o != Override::TurnOff).map_or_else(|| label.clone(), |name| format!("{label}, {name}")));
        row[format!("{side}-label")] = json!(label);
        row[format!("{side}-tip")] = json!(tip);
    }
    row
}

/// The line above a camera's rows, with how its stream does.
fn heading_json(camera: &RunningCamera, status: Option<&Status>) -> Value {
    let (text, kind) = status.cloned().unwrap_or_default();
    json!({"key": format!("{}/", camera.source_id), "here": true, "heading": true, "name": camera.name, "icon": camera.icon, "system": camera.system, "colour": camera.colour, "why": text, "kind": kind})
}

/// A cost's tag as the chip's list shows it: the effect and what a frame spends on it.
fn cost_json(c: &Cost) -> Value {
    let ms = if c.ms < 10.0 { number(c.ms as f64, 1, false) } else { number(c.ms as f64, 0, false) };
    json!({"name": tr("{name} {ms} ms").field("name", c.name.clone()).field("ms", ms), "tip": tr("What {name} adds to every frame").field("name", c.name.clone())})
}

/// How a stream does, and the status kind to draw it in.
type Status = (String, &'static str);

/// What is known of one camera while it streams.
#[derive(Debug, Default)]
struct Live {
    phone: Phone,
    /// The stream its phone's readings belong to.
    session: Option<u64>,
    /// When its phone was last heard from or asked.
    heard: u64,
    /// Behind the panels: its saved bitrate is Dynamic. Kept, as asking for it reads the settings file.
    dynamic: bool,
    /// What Stream output sends in place of the pick, while it does.
    trimmed: Option<Sent>,
    /// The banner about that has been shown for this stream.
    said_lighter: bool,
    /// The stream dropped and is looking for its way back.
    lost: bool,
    /// It falls behind now, shown or not.
    behind: bool,
    /// A graphics card could decode it and Hardware acceleration is off.
    card_off: bool,
    /// The last reading had it.
    measured: bool,
    /// How it does by that reading, None while it is lost.
    status: Option<Status>,
}

pub struct AdjustmentsPlugin {
    media: Arc<dyn Media>,
    /// Saved: whether each automatic system works.
    switches: Controls,
    /// For this run of the app, about the computer.
    held_full: bool,
    held_bodies: bool,
    held_card: bool,
    /// For this run of the app: the picks each camera keeps (PICK_SIZE, PICK_BITRATE), whether it streams now or not.
    held: BTreeSet<(String, &'static str)>,
    /// The phones that don't get H.265 for now and why, whether they stream now or not.
    h265_rests: BTreeMap<String, String>,
    /// What the switches last asked of every camera, so a repeat says nothing.
    told_fixed: bool,
    told_size: bool,
    /// The cameras that stream now, the shown one first, and what is known of each.
    running: Vec<RunningCamera>,
    cameras: BTreeMap<String, Live>,
    computer: Computer,
    costs: Vec<Cost>,
    /// When a stream was last made lighter (or heavier again), which makes room for all of them.
    lightened: Option<u64>,
    /// When a picture last changed its size or came back, after the first time of several close together.
    changed: Option<(u64, u64)>,
    /// The cameras the banner about that names, and the banner as it was last shown.
    lighter: Vec<String>,
    shown_lighter: Option<Issue>,
    /// The falling behind banner as it was last shown, so the same one isn't shown again every second.
    shown: Option<Issue>,
    rows: Vec<Item>,
    /// The list's lines as last drawn: the rows, the headings and whether each is over and folding away.
    lines: Vec<(Value, bool)>,
    /// The banner the person closed, kept while the same trouble goes on.
    dismissed: Option<Dismissal>,
    /// When frames last stopped falling behind, while a dismissal is remembered.
    quiet_since: Option<u64>,
    /// The share of frames shed at the last reading while behind.
    last_shed: f32,
    list_open: bool,
    window_shown: bool,
    asking: bool,
    /// The banner's cause, as of the last reading.
    last_cause: Option<Cause>,
}

impl AdjustmentsPlugin {
    pub fn new(media: Arc<dyn Media>) -> AdjustmentsPlugin {
        AdjustmentsPlugin {
            media, switches: switches(), held_full: false, held_bodies: false, held_card: false, held: BTreeSet::new(), h265_rests: BTreeMap::new(), told_fixed: false, told_size: false,
            running: Vec::new(), cameras: BTreeMap::new(), computer: Computer::default(), costs: Vec::new(), lightened: None, changed: None, lighter: Vec::new(), shown_lighter: None, shown: None,
            rows: Vec::new(), lines: Vec::new(), dismissed: None, quiet_since: None, last_shed: 0.0, list_open: false, window_shown: true, asking: false, last_cause: None,
        }
    }

    // ── What the host is told ──────────────────────────────────────────

    fn apply_all(&mut self, host: &mut dyn Host) {
        host.set_effects_step_down(self.switches.on("effects"));
        host.set_effects_follow_power(self.switches.on("power"));
        host.hold_effects_full(self.held_full);
        self.apply_heads(host);
        self.apply_card(host);
        let (fixed, size) = (!self.switches.on("dynamic"), !self.switches.on("stream_size"));
        if fixed != std::mem::replace(&mut self.told_fixed, fixed) {
            host.emit(Event::FixedBitrateRequested { on: fixed });
        }
        if size != std::mem::replace(&mut self.told_size, size) {
            host.emit(Event::StreamSizeHeld { on: size });
        }
    }

    fn apply_heads(&self, host: &mut dyn Host) {
        host.allow_heads(self.switches.on("heads") && !self.held_bodies);
    }

    fn apply_card(&self, host: &mut dyn Host) {
        host.keep_steps_on_card(self.held_card || !self.switches.on("balance"));
    }

    /// One camera keeps to its pick until Telescope closes.
    fn hold(&mut self, host: &mut dyn Host, camera: Option<&str>, pick: &'static str) {
        let Some(id) = camera else { return };
        if self.held.insert((id.into(), pick)) {
            host.emit(Event::CameraPickHeld { source_id: id.into(), pick: pick.into(), on: true });
        }
    }

    fn do_override(&mut self, host: &mut dyn Host, camera: Option<&str>, kind: Kind, o: Override) {
        match o {
            Override::KeepFull => {
                self.held_full = true;
                host.hold_effects_full(true);
            }
            Override::TurnOffPower => {
                self.switch_off(host, "power");
            }
            Override::KeepBodies => {
                self.held_bodies = true;
                self.apply_heads(host);
            }
            Override::KeepOnCard => {
                self.held_card = true;
                self.apply_card(host);
            }
            Override::FixedBitrate => self.hold(host, camera, PICK_BITRATE),
            Override::KeepPickedSize => self.hold(host, camera, PICK_SIZE),
            Override::TryH265 => {
                if let Some(id) = camera {
                    host.emit(Event::H265Again { source_id: id.into() });
                }
            }
            Override::OpenVideoSettings => host.open_settings("video"),
            Override::TurnOff => self.switch_off(host, match kind {
                Kind::Effects => "effects",
                Kind::Heads => "heads",
                Kind::Balance => "balance",
                Kind::StreamSize | Kind::Lighter | Kind::ForMain => "stream_size",
                _ => "dynamic",
            }),
        }
    }

    fn switch_off(&mut self, host: &mut dyn Host, key: &str) {
        self.switches.set(key, json!(false));
        self.switches.show(host);
        self.apply_all(host);
        host.schedule_save();
    }

    // ── The cameras ────────────────────────────────────────────────────

    /// Takes in which cameras stream now. One that stopped is forgotten, except for what it was asked to keep.
    fn sync_cameras(&mut self, host: &dyn Host) {
        self.running = host.running_cameras();
        self.cameras.retain(|id, _| self.running.iter().any(|c| c.source_id == *id));
        for camera in &self.running {
            self.cameras.entry(camera.source_id.clone()).or_insert_with(|| Live { heard: monotonic_ns(), ..Live::default() });
        }
        self.lighter.retain(|id| self.cameras.contains_key(id));
    }

    /// A camera started or stopped, or the panels moved to another.
    fn cameras_changed(&mut self, host: &mut dyn Host) {
        self.sync_cameras(host);
        if self.running.is_empty() {
            return self.stopped(host);
        }
        for id in self.cameras.keys().cloned().collect::<Vec<_>>() {
            self.read_bitrate(host, &id);
        }
        self.show_lighter(host);
        self.refresh(host);
    }

    fn set_lost(&mut self, host: &mut dyn Host, id: &str, lost: bool) {
        self.sync_cameras(host);
        if self.cameras.get_mut(id).is_some_and(|camera| std::mem::replace(&mut camera.lost, lost) != lost) {
            self.refresh(host);
        }
    }

    fn phone_says(&mut self, host: &mut dyn Host, id: &str, session: Option<u64>, state: &Value) {
        self.sync_cameras(host);
        let Some(camera) = self.cameras.get_mut(id) else { return };
        // The highest bitrate belongs to one stream
        if camera.session.is_some() && session.is_some() && camera.session != session {
            camera.phone = Phone::default();
        }
        camera.session = session.or(camera.session);
        camera.phone = Phone::from_state(state, camera.phone);
        camera.heard = monotonic_ns();
        self.read_bitrate(host, id);
    }

    /// Asks the phones that nothing else asks (Monitoring does while it is on), and only while somebody can see the answer.
    fn ask_phones(&mut self, host: &mut dyn Host, now: u64) {
        if !self.window_shown {
            return;
        }
        let after = if self.list_open { ASK_AFTER_OPEN_NS } else { ASK_AFTER_NS };
        for (id, camera) in self.cameras.iter_mut().filter(|(id, camera)| is_phone_id(id) && !camera.lost) {
            if now.saturating_sub(camera.heard) >= after {
                camera.heard = now;
                host.request_phone_state(Some(id));
            }
        }
    }

    /// A camera's name for a banner, blank while it streams alone.
    fn name_in_banner(&self, id: &str) -> String {
        self.running.iter().find(|c| c.source_id == id && self.running.len() > 1).map(|c| c.name.clone()).unwrap_or_default()
    }

    // ── What the readings make of it ───────────────────────────────────

    fn is_dynamic(config: Option<Value>) -> bool {
        config.and_then(|c| c.get("bitrate_mbps").and_then(Value::as_f64)) == Some(-1.0)
    }

    fn dynamic_in_use(&self, host: &dyn Host, id: &str) -> bool {
        let shown = host.focused_source_id().is_some_and(|shown| shown == id);
        let follows = self.cameras.get(id).is_some_and(|c| c.phone.auto_follows);
        let chosen = follows || if shown { Self::is_dynamic(host.plugin_config("stream_output")) } else { self.cameras.get(id).is_some_and(|c| c.dynamic) };
        chosen && !self.told_fixed && !self.held.contains(&(id.to_string(), PICK_BITRATE))
    }

    /// Reads what bitrate is saved for a camera the panels don't show.
    fn read_bitrate(&mut self, host: &dyn Host, id: &str) {
        if host.focused_source_id().is_some_and(|shown| shown == id) {
            return;
        }
        if let Some(camera) = self.cameras.get_mut(id) {
            camera.dynamic = Self::is_dynamic(Some(host.device_config(Some(id), "stream_output")));
        }
    }

    fn on_stats(&mut self, host: &mut dyn Host, snapshot: &Snapshot) {
        self.on_stats_at(host, snapshot, monotonic_ns());
    }

    fn on_stats_at(&mut self, host: &mut dyn Host, snapshot: &Snapshot, now: u64) {
        self.sync_cameras(host);
        self.show_lighter(host);
        let system: Option<&SystemReading> = snapshot.app.system.as_ref();
        let decoding = self.media.decoding_status();
        self.computer = Computer {
            effort: snapshot.app.effort.clone(),
            balance: snapshot.app.balance.clone(),
            busiest_gpu: system.and_then(|s| s.gpu_busiest.first().map(|p| p.name.clone())),
            decoding_slow: decoding.hardware_slow,
        };
        let was_behind = self.any_behind();
        // The whole computer feels a start, and it's judged anew after. A banner that's up stays while it's true
        let new = snapshot.sources.iter().any(|s| s.seconds < STARTS_NS / 1_000_000_000);
        let starting = self.shown.is_none() && (new || self.just_changed(now));
        let (mut sources, mut behind, mut slow_decoders, mut shed) = (Vec::new(), Vec::new(), Vec::new(), 0.0f32);
        for RunningCamera { source_id, .. } in &self.running {
            let Some(camera) = self.cameras.get_mut(source_id) else { continue };
            let source = snapshot.sources.iter().find(|s| s.source_id == *source_id);
            camera.measured = source.is_some();
            let source = source.filter(|_| !camera.lost);
            camera.status = source.map(status_line);
            camera.behind = falling_behind(camera.behind && !starting, source, &self.computer.effort);
            camera.card_off = source.is_some_and(|s| card_is_off(host, s, &decoding));
            let Some(source) = source else { continue };
            sources.push(source);
            if camera.behind {
                behind.push(source_id.clone());
                slow_decoders.extend(Some(source).filter(|s| s.decoder_is_slow()));
                shed = shed.max(source.shed_share(KEPT_UP_SECONDS).unwrap_or(0.0));
            }
        }
        self.costs = costs(&sources, &snapshot.app.models, &host.plugin_looks());
        if !behind.is_empty() {
            self.quiet_since = None;
            let cause = system.and_then(likely_cause);
            let read = system.is_some();
            if cause.is_some() || read || !was_behind {
                self.last_cause = cause;
            }
            self.last_shed = shed;
            let key = cause_key(self.last_cause.as_ref());
            // Until the computer has been read there is no cause to compare, so only clearly worse frames bring it back
            let back = |was: &Dismissal| if read { !stays_dismissed(was, &key, shed) } else { shed >= was.shed + WORSE_BY };
            if self.dismissed.as_ref().is_some_and(back) {
                self.dismissed = None;
            }
            // The stream gets lighter by itself first, which is the better answer while it helps
            let settling = self.lightened.is_some_and(|at| now.saturating_sub(at) < SETTLES_NS);
            if self.dismissed.is_none() && !starting && (self.shown.is_some() || !settling) {
                let slow = if slow_decoders.is_empty() { SlowPart::Effects } else {
                    let card_off = behind.iter().any(|id| self.cameras[id].card_off);
                    SlowPart::Decoder { card_off, h265: slow_decoders.iter().all(|s| s.h265_on_processor) }
                };
                // One banner for all of them, as they have the one computer in common
                let names: Vec<String> = behind.iter().map(|id| self.name_in_banner(id)).filter(|name| !name.is_empty()).collect();
                let issue = behind_issue(slow, self.last_cause.as_ref(), self.costs.first().map(|c| c.name.as_str()), &names);
                if self.shown.as_ref() != Some(&issue) {
                    host.show_issue(BANNER, issue.clone(), Until::Cleared);
                    self.shown = Some(issue);
                }
            }
        } else {
            if self.shown.take().is_some() {
                host.clear_issue(Some(BANNER), None);
            }
            self.last_cause = None;
            if self.dismissed.is_some() {
                let since = *self.quiet_since.get_or_insert(now);
                if now.saturating_sub(since) >= QUIET_NS {
                    self.dismissed = None;
                    self.quiet_since = None;
                }
            }
        }
        self.sync_wants(host);
        self.ask_phones(host, now);
        if self.window_shown {
            self.refresh(host);
        }
    }

    fn picture_changed(&mut self, now: u64) {
        let first = self.changed.filter(|(_, last)| now.saturating_sub(*last) < STARTS_NS).map_or(now, |(first, _)| first);
        self.changed = Some((first, now));
    }

    /// Not for much longer when the sizes keep changing, or a computer that never keeps up would go unsaid.
    fn just_changed(&self, now: u64) -> bool {
        self.changed.is_some_and(|(first, last)| now.saturating_sub(last) < STARTS_NS && now.saturating_sub(first) < 2 * STARTS_NS)
    }

    fn any_behind(&self) -> bool {
        self.cameras.values().any(|c| c.behind)
    }

    fn on_sent(&mut self, host: &mut dyn Host, id: &str, sent: Option<Sent>, now: u64) {
        self.sync_cameras(host);
        let Some(camera) = self.cameras.get_mut(id) else { return };
        if sent.or(camera.trimmed).is_some_and(|s| s.slow) || camera.trimmed.is_some_and(|s| s.slow) {
            self.lightened = Some(now);
        }
        camera.trimmed = sent;
        // The main camera is as it was, which needs no banner
        let slow = sent.is_some_and(|s| s.slow && !s.for_main);
        if !slow {
            self.lighter.retain(|other| other != id);
        } else if !std::mem::replace(&mut camera.said_lighter, true) {
            self.lighter.push(id.into()); // once a stream, then only kept right while it is up
        }
        self.show_lighter(host);
        if slow && self.shown.take().is_some() {
            host.clear_issue(Some(BANNER), None);
        }
    }

    /// The banner about lighter streams: one for all the cameras it is about, gone once there are none.
    fn show_lighter(&mut self, host: &mut dyn Host) {
        let about: Vec<(String, Sent)> = self.lighter.iter().filter_map(|id| Some((self.name_in_banner(id), self.cameras.get(id)?.trimmed?))).collect();
        let card_off = self.lighter.iter().any(|id| self.cameras.get(id).is_some_and(|c| c.card_off));
        let issue = (!about.is_empty()).then(|| lighter_issue(&about, card_off));
        if issue == self.shown_lighter {
            return;
        }
        match &issue {
            Some(issue) => host.show_issue(LIGHTER, issue.clone(), Until::Cleared),
            None => host.clear_issue(Some(LIGHTER), None),
        }
        self.shown_lighter = issue;
    }

    /// The monitor and the per-step times are only read while the banner shows or the list is open.
    fn sync_wants(&mut self, host: &mut dyn Host) {
        let want = self.any_behind() || self.list_open;
        if want != self.asking {
            self.asking = want;
            host.want_system(NAME, want);
            host.want_stats(NAME, want);
        }
    }

    // ── The list ───────────────────────────────────────────────────────

    /// Works the rows out again and draws them.
    fn refresh(&mut self, host: &mut dyn Host) {
        let h265_never = h265_never(host);
        let known = |c: &&RunningCamera| self.cameras.get(&c.source_id).is_some_and(|c| c.measured);
        let cameras: Vec<(String, Camera)> = self.running.iter().filter(known).map(|c| {
            let (id, live) = (c.source_id.clone(), &self.cameras[&c.source_id]);
            let seen = Camera { phone: live.phone, dynamic_in_use: self.dynamic_in_use(host, &id), trimmed: live.trimmed, h265_rests: self.h265_rests.get(&id).filter(|_| !h265_never).cloned() };
            (id, if live.lost { Camera::default() } else { seen })
        }).collect();
        self.rows = if cameras.is_empty() { Vec::new() } else { items(&self.computer, &cameras, self.running.len() == 1) };
        self.draw(host);
        host.set_ui_props("header", &self.header_props());
    }

    /// The rows as lines with a heading over each camera's and the computer's while several stream. A line that is over stays a moment, folding away.
    fn draw(&mut self, host: &mut dyn Host) {
        let several = self.running.len() > 1;
        let mut lines: Vec<(Value, bool)> = Vec::new();
        let mut under = None;
        for item in &self.rows {
            let camera = self.running.iter().find(|c| Some(&c.source_id) == item.camera.as_ref()).filter(|_| several);
            if several && under.as_ref() != Some(&item.camera) {
                under = Some(item.camera.clone());
                lines.push((camera.map_or_else(|| json!({"key": "/", "here": true, "heading": true, "name": tr("All cameras")}),
                                               |c| heading_json(c, self.cameras.get(&c.source_id).and_then(|c| c.status.as_ref()))), false));
            }
            lines.push((row_json(item, camera.map(|c| c.name.as_str())), false));
        }
        let mut before: Option<Value> = None;
        for (mut line, over) in std::mem::take(&mut self.lines) {
            let key = line["key"].clone();
            if lines.iter().all(|(l, _)| l["key"] != key) {
                if !self.list_open {
                    continue;
                }
                if !over {
                    host.schedule(FOLDS_MS, FOLDED);
                }
                line["here"] = json!(false);
                let at = before.and_then(|before| lines.iter().position(|(l, _)| l["key"] == before)).map_or(0, |i| i + 1);
                lines.insert(at, (line, true));
            }
            before = Some(key);
        }
        self.lines = lines;
    }

    fn header_props(&self) -> Value {
        let n = self.rows.len();
        let several = self.running.len() > 1;
        let (status, status_kind) = self.running.first().filter(|_| !several).and_then(|c| self.cameras.get(&c.source_id)?.status.clone()).unwrap_or_default();
        let concerned: Vec<String> = self.running.iter().filter(|c| several && self.rows.iter().any(|item| item.camera.as_ref() == Some(&c.source_id))).map(|c| c.name.clone()).collect();
        json!({
            "shown": n > 0,
            "text": tr("Adjusting · {n}").field("n", n),
            "short-text": n.to_string(),
            "reserve": [tr("Adjusting · {n}").field("n", 88)],
            "tip": tr("Automatic adjustments"),
            "tip-detail": if concerned.is_empty() {
                tr("Open the list to see what Telescope has adjusted for a smoother stream and to undo any of it.")
            } else {
                tr("Telescope has adjusted {cameras} for smoother streams. Open the list to see how and to undo any of it.").field("cameras", and_list(&concerned))
            },
            "rows": self.lines.iter().map(|(line, _)| line).collect::<Vec<_>>(),
            "status": status, "status-kind": status_kind,
            "costs": self.costs.iter().take(COSTS_SHOWN).map(cost_json).collect::<Vec<_>>(),
        })
    }

    /// Nothing is running any more: the list empties, the banners go and nothing is asked for.
    fn stopped(&mut self, host: &mut dyn Host) {
        self.running.clear();
        self.cameras.clear();
        self.lighter.clear();
        self.costs.clear();
        self.lightened = None;
        self.show_lighter(host);
        if self.shown.take().is_some() {
            host.clear_issue(Some(BANNER), None);
        }
        self.dismissed = None;
        self.quiet_since = None;
        self.last_cause = None;
        self.sync_wants(host);
        self.refresh(host);
    }
}

impl Plugin for AdjustmentsPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Adjustments").into(),
            about: n_("Lists the changes Telescope makes for a smoother stream, with a button to undo each one.").into(),
            when_off: n_("Telescope still lowers effects, frame rate and bitrate as before.").into(),
            category: "extras".into(),
            cards_like: "streaming".into(),
            icon: "sliders".into(),
            header_side: "right".into(),
            ..Default::default()
        }
    }

    fn card_controls_mut(&mut self) -> Option<&mut Controls> {
        Some(&mut self.switches)
    }

    fn card_controls(&self) -> Option<&Controls> {
        Some(&self.switches)
    }

    /// Not for tools outside the window.
    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        Vec::new()
    }

    fn header_widget(&mut self) -> Option<UiSpec> {
        Some(UiSpec { source: SlintSource::Text(UI.into()), component: "AdjustmentsChip".into(), props: self.header_props() })
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.apply_all(host);
        self.switches.show(host);
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        // Nothing this plugin held stays held without it
        host.hold_effects_full(false);
        host.allow_heads(true);
        host.keep_steps_on_card(false);
        host.set_effects_step_down(true);
        host.set_effects_follow_power(false);
        host.want_system(NAME, false);
        host.want_stats(NAME, false);
        if std::mem::take(&mut self.told_fixed) {
            host.emit(Event::FixedBitrateRequested { on: false });
        }
        if std::mem::take(&mut self.told_size) {
            host.emit(Event::StreamSizeHeld { on: false });
        }
        for (source_id, pick) in std::mem::take(&mut self.held) {
            host.emit(Event::CameraPickHeld { source_id, pick: pick.into(), on: false });
        }
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        match event {
            Event::StatsUpdated { snapshot } => self.on_stats(host, snapshot),
            Event::CameraSizeTrimmed { source_id, trimmed, width, height, picked_width, picked_height, fps, picked_fps, slow, for_main } => {
                let sent = Sent { size: (*width, *height), fps: *fps, picked: (*picked_width, *picked_height), picked_fps: *picked_fps, slow: *slow, for_main: *for_main };
                self.on_sent(host, source_id, trimmed.then_some(sent), monotonic_ns());
            }
            Event::TimerFired { token, .. } if token == FOLDED => {
                self.lines.retain(|(_, over)| !over);
                host.set_ui_props("header", &self.header_props());
            }
            Event::H265Rests { source_id, why } => {
                if why.is_empty() {
                    self.h265_rests.remove(source_id);
                } else {
                    self.h265_rests.insert(source_id.clone(), why.clone());
                }
            }
            Event::StreamStopped => self.stopped(host),
            Event::DeviceChanged { .. } | Event::StreamsChanged { .. } => self.cameras_changed(host),
            Event::StreamLost { source_id } => self.set_lost(host, source_id, true),
            Event::StreamConnected { source_id } => {
                self.picture_changed(monotonic_ns());
                self.set_lost(host, source_id, false);
            }
            Event::FrameSizeChanged { .. } => self.picture_changed(monotonic_ns()),
            Event::WindowShown { shown } => {
                self.window_shown = *shown;
                self.refresh(host);
            }
            // A stream's first state, and then the polls, which are how Dynamic's and the heat's changes get here
            Event::StreamState { source_id, state } => self.phone_says(host, source_id, None, state),
            Event::PhonePolled { source_id, session, state, .. } => self.phone_says(host, source_id, Some(*session), state),
            _ => {}
        }
    }

    fn on_issue_action(&mut self, host: &mut dyn Host, key: &str, id: &str) {
        // The cameras the banner is about, the shown one last: a stream that reconnects takes the panels with it
        let mut about: Vec<String> = if key == LIGHTER { std::mem::take(&mut self.lighter) } else {
            self.cameras.iter().filter(|(_, c)| c.behind && c.card_off).map(|(id, _)| id.clone()).collect()
        };
        about.retain(|id| self.cameras.contains_key(id));
        about.sort_by_key(|id| Some(id) == host.focused_source_id().as_ref());
        if key == LIGHTER {
            self.show_lighter(host);
            if id == A_PICKED {
                for camera in &about {
                    self.do_override(host, Some(camera), Kind::Lighter, Override::KeepPickedSize);
                }
            }
        }
        if (key == BANNER || key == LIGHTER) && id == A_CARD {
            let mut setup = host.plugin_config("setup").unwrap_or_else(|| json!({}));
            setup["hw_decode"] = json!(true);
            host.apply_preset("setup", &setup);
            host.schedule_save();
            // The decoder is picked when a stream connects
            for camera in &about {
                host.reconnect_source(camera);
            }
        }
        if key == BANNER && id == "dismiss" {
            self.dismissed = Some(Dismissal { cause: cause_key(self.last_cause.as_ref()), shed: self.last_shed });
            self.shown = None;
            host.clear_issue(Some(BANNER), None);
        }
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        match (event.ui.as_str(), event.callback.as_str()) {
            ("header", "opened") => {
                self.list_open = true;
                self.sync_wants(host);
                self.ask_phones(host, monotonic_ns());
            }
            ("header", "closed") => {
                self.list_open = false;
                self.sync_wants(host);
                self.refresh(host);
            }
            ("header", "override-clicked") => {
                let key = event.args.first().and_then(Value::as_str).unwrap_or_default();
                let which = event.args.get(1).and_then(Value::as_u64).unwrap_or(u64::MAX) as usize;
                // A camera that stopped since the list was drawn takes its undo with it
                self.sync_cameras(host);
                let item = self.rows.iter().find(|item| item.key() == key && item.camera.as_ref().is_none_or(|id| self.cameras.contains_key(id))).cloned();
                if let Some((item, o)) = item.and_then(|item| item.overrides.get(which).copied().map(|o| (item, o))) {
                    self.do_override(host, item.camera.as_deref(), item.kind, o);
                }
                self.refresh(host);
            }
            _ => {
                if self.switches.on_ui(host, event).is_some() {
                    self.apply_all(host);
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "adjustments_tests.rs"]
mod tests;

