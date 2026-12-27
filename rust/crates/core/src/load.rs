//! How close the whole chain is to not keeping up, as one percentage: the time or room it needs over the time or room there is, for whichever part is
//! fullest (the connection, the graphics card, the processor, memory). An estimate alone stops at 100. More than that is only said of pictures that really
//! came late or not at all, and by how much. A part that can't be measured here is left out.

use crate::bar::{self, BarStat};
use crate::i18n::{percent, tr, tr_ctx, Fields};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

/// How many seconds one reading is averaged over.
const OVER: usize = 5;
/// Less than this share of the pictures or the time lost says nothing, and neither does all of it in a single second.
const LOST: f32 = 0.03;
/// A stream says nothing in its first seconds.
const SETTLED: u64 = 4;
/// The share of a Wi-Fi link's speed that video can use, until it shows that less gets through.
const USABLE: f32 = 0.5;
/// The least that share is taken to be, and how much of the way back to `USABLE` it goes each second.
const USABLE_LEAST: f32 = 0.02;
const USABLE_BACK: f32 = 1.0 / 90.0;
/// A big picture may take this many pictures' time to come through before the next ones are late.
const BIG_PICTURE: f32 = 2.0;
/// The share of the processor's time there is for pictures that come in bursts: past it some are already late (measured).
const PROCESSOR_USABLE: f32 = 0.9;
/// Pictures that go missing are this computer's doing when one of its parts is at least this full.
const COMPUTER_FULL: f32 = 0.8;
/// How much of the way to a new reading the shown number goes each second.
const RISE: f32 = 0.5;
const FALL: f32 = 0.15;
/// The shown number stands still until it is this far off, in percent.
const STEP: f32 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Connection,
    Card,
    Processor,
    Memory,
}

/// How full one part is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartLoad {
    pub part: Part,
    pub percent: u32,
}

/// What the bar and the Stats card show.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Load {
    /// The fullest part's.
    pub percent: u32,
    pub limit: Part,
    /// Every part that can be measured now, fullest first.
    pub parts: Vec<PartLoad>,
}

impl Part {
    /// Its name in the settings, the same in every language.
    pub fn key(self) -> &'static str {
        match self {
            Part::Connection => "connection",
            Part::Card => "card",
            Part::Processor => "processor",
            Part::Memory => "memory",
        }
    }

    pub fn name(self) -> String {
        match self {
            Part::Connection => tr("Connection"),
            Part::Card => tr("Graphics card"),
            Part::Processor => tr("Processor"),
            Part::Memory => tr("Memory"),
        }
    }

    /// What helps when this part is the one that can't keep up.
    fn help(self) -> String {
        match self {
            Part::Connection => tr("The connection can't carry the video in time. A cable or a lower bitrate helps."),
            Part::Card => tr("The graphics card is too slow for this. Fewer effects or a lower resolution helps."),
            Part::Processor => tr("The processor is too slow for this. Fewer effects or a lower resolution helps."),
            Part::Memory => tr("The computer is out of memory. Closing other programs helps."),
        }
    }
}

impl PartLoad {
    pub fn text(&self) -> String {
        percent(f64::from(self.percent), 0, false)
    }
}

impl Load {
    /// Pictures come later than they should.
    pub fn is_late(&self) -> bool {
        self.percent > 100
    }

    pub fn text(&self) -> String {
        percent(f64::from(self.percent), 0, false)
    }

    /// The readout in the status bar: the tooltip lists every part, the fullest first, and what helps once pictures come late.
    pub fn bar_stat(&self) -> BarStat {
        let parts = self.parts.iter().map(|p| tr("{label}: {value}").field("label", p.part.name()).field("value", p.text()));
        let first = if self.is_late() { self.limit.help() } else { tr("Pictures start to come late at 100%.") };
        let tip = std::iter::once(first).chain(parts).collect::<Vec<_>>().join("\n");
        BarStat { tip, tone: if self.is_late() { "warn".into() } else { String::new() }, ..BarStat::new(bar::LOAD, &tr_ctx("how busy", "Load"), "gauge", &self.text()) }
    }
}

/// What a phone last said about its side.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PhoneSide {
    pub wifi_mbps: Option<f32>,
    pub wifi_band: Option<String>,
    /// The pictures it makes a second.
    pub made_fps: Option<f32>,
    /// The rate it went down to because of the connection.
    pub lowered_fps: Option<f32>,
}

impl PhoneSide {
    /// From a phone's /v1/state.
    pub fn from_state(state: &serde_json::Value) -> PhoneSide {
        let above_zero = |key: &str| state.get(key).and_then(serde_json::Value::as_f64).filter(|n| n.is_finite() && *n > 0.0).map(|n| n as f32);
        PhoneSide {
            wifi_mbps: above_zero("wifi_mbps"),
            wifi_band: state.get("wifi_band").and_then(serde_json::Value::as_str).map(String::from),
            made_fps: above_zero("camera_fps"),
            lowered_fps: above_zero("dynamic_fps"),
        }
    }
}

/// One stream's last second. A need is the share of each second a thread would have to work to make every picture, so it passes 1 when it can't.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Work {
    pub source_id: String,
    /// No picture has come yet, or none since its connection dropped, so there is nothing to measure.
    pub away: bool,
    pub seconds: u64,
    /// The rate asked for.
    pub target_fps: f32,
    pub arrived_fps: f32,
    pub mbps: f32,
    /// The biggest picture, in megabits.
    pub biggest_mbit: f32,
    pub decoder: f32,
    pub decoder_on_card: bool,
    pub steps: f32,
    pub camera: f32,
    /// The share of the steps' and the camera's time that went by on the graphics card or waiting for it.
    pub on_card: f32,
    /// Pictures a second this computer dropped, and ones the connection lost.
    pub shed_fps: f32,
    pub lost_fps: f32,
    /// The share of the second in which a picture was overdue from the connection.
    pub paused: f32,
    /// Seconds since the last picture began to come in. The connection may be ending rather than slow, so they only count once another one came.
    pub waiting: f32,
    /// Over the network, so a phone's Wi-Fi speed says something about it.
    pub network: bool,
    /// None for a source that isn't a phone or hasn't said anything.
    pub phone: Option<PhoneSide>,
    /// The phone said so within this second.
    pub phone_fresh: bool,
}

impl Work {
    /// The pictures a second that should come: what the phone says it makes, up to the rate asked for.
    fn made_fps(&self) -> f32 {
        self.phone.as_ref().and_then(|p| p.made_fps).map_or(self.target_fps, |made| made.min(self.target_fps))
    }

    /// Fewer pictures arrived than that.
    fn is_short(&self) -> bool {
        self.arrived_fps < self.made_fps() * (1.0 - LOST)
    }
}

/// What the app as a whole used in the last second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppWork {
    /// Of all the processor time it may have, 0 to 1.
    pub processor: Option<f32>,
    pub memory_mb: Option<f32>,
    pub memory_available_mb: Option<f32>,
}

/// One number on its way to the screen: quick up, slow down, and still while it hardly moves.
#[derive(Clone, Copy, Debug, Default)]
struct Calm {
    value: f32,
    shown: f32,
}

impl Calm {
    fn at(value: f32) -> Calm {
        Calm { value, shown: value.round() }
    }

    fn next(&mut self, to: f32) {
        self.value += (to - self.value) * if to > self.value { RISE } else { FALL };
        let crossed = (self.shown > 100.0) != (self.value.round() > 100.0);
        if (self.value - self.shown).abs() >= STEP || crossed {
            self.shown = self.value.round();
        }
    }
}

/// A share of something that went missing over the last seconds: nothing while it's hardly any or a single hitch.
fn lost_over(each: impl Iterator<Item = f32>) -> f32 {
    let (mut sum, mut n, mut seconds) = (0.0, 0, 0);
    for lost in each {
        sum += lost.clamp(0.0, 0.95);
        n += 1;
        seconds += u32::from(lost > LOST);
    }
    let mean = sum / n.max(1) as f32;
    if seconds >= 2 && mean > LOST { mean } else { 0.0 }
}

/// The time needed over the time there is when this share of it was lost.
fn late(lost: f32) -> f32 {
    1.0 / (1.0 - lost)
}

/// A stream's last seconds.
#[derive(Default)]
struct Stream {
    kept: VecDeque<Work>,
    /// The phone said it makes more pictures than arrive, after they had become fewer: a camera slows down in the dark well before its phone is asked again.
    short: bool,
}

/// Turns each second's work into the load.
#[derive(Default)]
pub struct Meter {
    streams: BTreeMap<String, Stream>,
    app: VecDeque<AppWork>,
    /// What each Wi-Fi band turned out to carry, as a share of the link speed.
    usable: BTreeMap<String, f32>,
    calm: BTreeMap<Part, Calm>,
}

impl Meter {
    pub fn next(&mut self, works: &[Work], app: AppWork) -> Option<Load> {
        self.streams.retain(|id, _| works.iter().any(|w| !w.away && w.source_id == *id));
        for w in works.iter().filter(|w| !w.away && w.seconds >= SETTLED) {
            let stream = self.streams.entry(w.source_id.clone()).or_default();
            let before = stream.kept.back().is_none_or(|b| b.is_short());
            stream.short = w.is_short() && (stream.short || (before && w.phone_fresh));
            stream.kept.push_back(w.clone());
            if stream.kept.len() > OVER {
                stream.kept.pop_front();
            }
        }
        self.app.push_back(app);
        if self.app.len() > OVER {
            self.app.pop_front();
        }
        if self.streams.is_empty() {
            *self = Meter { usable: std::mem::take(&mut self.usable), ..Meter::default() };
            return None;
        }
        let now = self.parts();
        self.calm.retain(|part, _| now.contains_key(part));
        for (part, value) in now {
            self.calm.entry(part).and_modify(|c| c.next(value * 100.0)).or_insert(Calm::at(value * 100.0));
        }
        let mut parts: Vec<PartLoad> = self.calm.iter().map(|(part, c)| PartLoad { part: *part, percent: c.shown.clamp(0.0, 999.0) as u32 }).collect();
        parts.sort_by_key(|p| std::cmp::Reverse(p.percent));
        let first = parts.first()?;
        Some(Load { percent: first.percent, limit: first.part, parts: parts.clone() })
    }

    /// How full each part is over the last seconds, 1 for full.
    fn parts(&mut self) -> BTreeMap<Part, f32> {
        let mut out: BTreeMap<Part, f32> = BTreeMap::new();
        let mut raise = |part: Part, to: f32| {
            let held = out.entry(part).or_insert(0.0);
            *held = held.max(to);
        };
        let mean = |kept: &VecDeque<Work>, f: &dyn Fn(&Work) -> f32| kept.iter().map(f).sum::<f32>() / kept.len().max(1) as f32;
        let app_mean = |f: &dyn Fn(&AppWork) -> Option<f32>| {
            let known: Vec<f32> = self.app.iter().filter_map(f).collect();
            (!known.is_empty()).then(|| known.iter().sum::<f32>() / known.len() as f32)
        };
        // Each thread works on one picture at a time, so it is as full as the share of the time it's at work
        let (mut worst_shed, mut link_lost) = (0.0f32, 0.0f32);
        // Each phone's share of its band's link speed: on average, and while its biggest picture has to come through in time
        let mut air: BTreeMap<String, Vec<(f32, f32)>> = BTreeMap::new();
        for Stream { kept, short } in self.streams.values() {
            let newest = kept.back().expect("a stream has work");
            let on_card = mean(kept, &|w| w.on_card);
            let (steps, camera) = (mean(kept, &|w| w.steps), mean(kept, &|w| w.camera));
            raise(if newest.decoder_on_card { Part::Card } else { Part::Processor }, mean(kept, &|w| w.decoder).min(1.0));
            // A thread that mostly waits for the card is as full as the card lets it be
            let most_on_card = on_card > 0.5;
            raise(if most_on_card { Part::Card } else { Part::Processor }, steps.max(camera).min(1.0));
            if !most_on_card && on_card > 0.0 {
                raise(Part::Card, (steps * on_card).min(1.0));
            }
            worst_shed = worst_shed.max(lost_over(kept.iter().map(|w| w.shed_fps / w.arrived_fps.max(w.shed_fps).max(1.0))));
            if let Some(phone) = &newest.phone {
                let (asked, made) = (newest.target_fps, newest.made_fps());
                // What each second lost on the link, without its share of the wait for the next picture
                let link = |lost: &dyn Fn(&Work) -> f32| lost_over(kept.iter().rev().enumerate().map(|(ago, w)| lost(w).min(1.0) - (newest.waiting - ago as f32).clamp(0.0, 1.0)));
                let missing = if *short { link(&|w| 1.0 - w.arrived_fps / made.max(1.0)) } else { 0.0 };
                let gone = link(&|w| w.lost_fps / (w.arrived_fps + w.lost_fps).max(1.0));
                let lowered = phone.lowered_fps.filter(|f| *f < asked).map_or(0.0, |f| 1.0 - f / asked);
                link_lost = link_lost.max(missing).max(gone).max(lowered).max(link(&|w| w.paused));
                if let (true, Some(speed)) = (newest.network, phone.wifi_mbps) {
                    let in_time = mean(kept, &|w| w.biggest_mbit) * made.max(1.0) / BIG_PICTURE;
                    air.entry(phone.wifi_band.clone().unwrap_or_default()).or_default().push((mean(kept, &|w| w.mbps) / speed, in_time / speed));
                }
            }
        }
        if let Some(share) = app_mean(&|a| a.processor) {
            raise(Part::Processor, (share / PROCESSOR_USABLE * late(worst_shed)).min(1.0));
        }
        let computer = [Part::Card, Part::Processor].into_iter().filter_map(|p| Some((p, *out.get(&p)?))).max_by(|a, b| a.1.total_cmp(&b.1));
        let mut raise = |part: Part, to: f32| {
            let held = out.entry(part).or_insert(0.0);
            *held = held.max(to);
        };
        if let Some((part, full)) = computer {
            // A computer that is full also takes pictures off the connection late
            let lost = if full >= COMPUTER_FULL { worst_shed.max(std::mem::take(&mut link_lost)) } else { worst_shed };
            // Pictures that come in a bunch after a pause are dropped here for being late there
            if lost > 0.0 && link_lost == 0.0 {
                raise(part, late(lost));
            }
        }
        for (band, phones) in &air {
            let average: f32 = phones.iter().map(|p| p.0).sum();
            let used = &phones.iter().map(|p| average - p.0 + p.1).fold(average, f32::max);
            let usable = self.usable.entry(band.clone()).or_insert(USABLE);
            if link_lost > 0.0 {
                *usable = usable.min(used.max(USABLE_LEAST));
            } else {
                *usable = (*usable + (USABLE - *usable) * USABLE_BACK).max(used.min(USABLE));
            }
            raise(Part::Connection, (used / *usable).min(1.0));
        }
        if link_lost > 0.0 {
            raise(Part::Connection, late(link_lost));
        }
        let (own, available) = (app_mean(&|a| a.memory_mb), app_mean(&|a| a.memory_available_mb));
        if let (Some(own), Some(available)) = (own, available) {
            raise(Part::Memory, own / (own + available).max(1.0));
        }
        out
    }
}

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;
