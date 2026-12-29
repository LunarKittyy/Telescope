//! Every stream together: how much each picture matters, what each phone is sent in place of its pick, and one phone after the other brought to the plan
//! (pace.rs). The shown stream's own size and rate stay with the card.

use super::pace::{self, Level};
use super::{dim, overdrive_modes, size_label, trim, truthy, OverdriveMode, StreamOutputPlugin, FORMAT_MJPEG, PICK_SIZE};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use telescope_core::event::Event;
use telescope_core::host::{Host, OutputChange};
use telescope_core::stats::{Snapshot, SourceSnapshot};

const S: u64 = 1_000_000_000;
/// A stream that starts is taken as it is for this long: who reads it isn't known at once.
const NEW_NS: u64 = 15 * S;
/// How long a picture has to matter more before that counts, and less: layouts and scenes that come and go resize no phones.
const RISE_NS: u64 = 3 * S;
const FALL_NS: u64 = 20 * S;
/// What a picture weighs that only the panels show, next to 1 for a camera an app reads.
const ONLY_SHOWN: f32 = 0.5;
/// What tells the shown stream and the main one from others that weigh the same.
const SHOWN_FIRST: f32 = 0.01;
const MAIN_FIRST: f32 = 0.005;
/// The seconds a stream's arrivals are judged over, and the share of its rate under which the network is too full, as the worker's warning has it.
const ARRIVALS: usize = 4;
const BEHIND: f64 = 0.85;
/// The seconds a stream's rate is taken over, and the share of its best that still is smooth.
const RATED: usize = 3;
const SMOOTH: f32 = 0.97;
/// A phone that seems behind is asked this often how many pictures it makes: in the dark or when hot that is less than what was asked for.
const ASK_NS: u64 = 5 * S;

/// How much a picture matters, without following every change.
#[derive(Clone, Copy, Debug)]
struct Weight {
    began: u64,
    held: f32,
    /// Since when it has been more than what is held, and since when less with the most in that time.
    more: Option<u64>,
    less: Option<(u64, f32)>,
}

impl Weight {
    fn new(value: f32, now: u64) -> Weight {
        Weight { began: now, held: value, more: None, less: None }
    }

    fn take(&mut self, value: f32, now: u64) {
        if now.saturating_sub(self.began) < NEW_NS || value == self.held {
            (self.held, self.more, self.less) = (value, None, None);
        } else if value > self.held {
            self.less = None;
            if now.saturating_sub(*self.more.get_or_insert(now)) >= RISE_NS {
                (self.held, self.more) = (value, None);
            }
        } else {
            self.more = None;
            let (since, most) = self.less.get_or_insert((now, value));
            *most = most.max(value);
            // Only which of two alike comes first
            let wait = if self.held - *most < 2.0 * SHOWN_FIRST { RISE_NS } else { FALL_NS };
            if now.saturating_sub(*since) >= wait {
                (self.held, self.less) = (*most, None);
            }
        }
    }
}

/// What a phone is sent and what was picked for it.
#[derive(Clone, Copy, Debug)]
pub struct Sent {
    pub picked: Level,
    pub now: Level,
    /// It was sent something in place of the pick at some point, so a new connection is told again.
    pub changed: bool,
}

/// What a phone last said about the pictures it makes.
#[derive(Clone, Copy, Debug)]
struct Makes {
    asked: u64,
    fps: Option<f64>,
    /// Dynamic lowered the rate, which it only does for the network.
    held_back: bool,
}

#[derive(Clone, Default)]
pub struct Others {
    /// Which streams' pictures each plugin puts in which stream's, and how big (Event::PicturesUsed).
    used: HashMap<String, (String, BTreeMap<String, f32>)>,
    weights: HashMap<String, Weight>,
    /// The streams that run, least important first, with what they weigh.
    order: Vec<(String, f32)>,
    /// The phones behind the panels that were shown or sent something else.
    pub sent: HashMap<String, Sent>,
    makes: HashMap<String, Makes>,
    /// How tall each stream's camera is.
    fits: HashMap<String, u32>,
    /// What was last said of each phone that is lighter (Event::CameraSizeTrimmed), and whether that is for the main one's sake.
    told: HashMap<String, (Level, Level, bool)>,
    /// A camera's pick was held or let go, so what each is sent is worked out anew.
    pub replan: bool,
}

impl Others {
    /// Whether streams other than this one run.
    pub fn next_to(&self, id: &str) -> bool {
        self.order.iter().any(|(other, _)| other != id)
    }

    /// Whether this phone runs behind the panels at less than its pick.
    pub fn lighter(&self, id: &str) -> bool {
        self.sent.get(id).is_some_and(|s| s.now != s.picked)
    }

    /// Whether other streams' pictures are drawn into this one's: it sets the pace for all of them.
    fn carries(&self, id: &str) -> bool {
        self.used.values().any(|(into, _)| into == id)
    }

    pub fn forget(&mut self, id: &str) {
        self.told.remove(id);
        self.sent.remove(id);
        self.weights.remove(id);
        self.order.retain(|(other, _)| other != id);
    }

    pub fn hear(&mut self, event: &Event) {
        match event {
            Event::PicturesUsed { owner, into, shares } => {
                if shares.is_empty() {
                    self.used.remove(owner);
                } else {
                    self.used.insert(owner.clone(), (into.clone(), shares.clone()));
                }
            }
            Event::CameraFit { source_id, width, height } => {
                self.fits.insert(source_id.clone(), *width.min(height));
            }
            Event::PhonePolled { source_id, state, .. } => {
                if let Some(makes) = self.makes.get_mut(source_id) {
                    makes.fps = state.get("camera_fps").and_then(Value::as_f64).filter(|f| *f > 0.0);
                    makes.held_back = state.get("dynamic_fps").and_then(Value::as_i64).is_some_and(|f| f > 0);
                }
            }
            _ => {}
        }
    }

    /// What a stream's picture weighs now: 1 for a camera an app reads, less for one only the panels show, and its share of a picture it is part of.
    fn weight(&self, id: &str, sources: &[SourceSnapshot], shown: &str) -> f32 {
        let seen = |id: &str| match sources.iter().find(|s| s.source_id == id).map(|s| s.camera_read) {
            None => 0.0,
            Some(Some(false)) => if id == shown { ONLY_SHOWN } else { 0.0 },
            Some(_) => 1.0,
        };
        let parts = self.used.values().filter_map(|(into, shares)| Some(shares.get(id)? * if into.is_empty() { 1.0 } else { seen(into) }));
        parts.fold(if self.carries(id) { 0.0 } else { seen(id) }, f32::max)
    }

    /// Takes in who runs and how much each matters: true if the order or a weight that counts is another one.
    fn weigh(&mut self, sources: &[SourceSnapshot], shown: &str, now: u64) -> bool {
        let running = |id: &String| sources.iter().any(|s| s.source_id == *id);
        self.weights.retain(|id, _| running(id));
        self.sent.retain(|id, _| running(id));
        self.makes.retain(|id, _| running(id));
        self.fits.retain(|id, _| running(id));
        for s in sources {
            let first = if s.source_id == shown { SHOWN_FIRST } else { 0.0 } + if s.slot == 0 { MAIN_FIRST } else { 0.0 };
            let value = self.weight(&s.source_id, sources, shown) + first;
            self.weights.entry(s.source_id.clone()).or_insert_with(|| Weight::new(value, now)).take(value, now);
        }
        let mut order: Vec<(String, f32)> = self.weights.iter().map(|(id, w)| (id.clone(), w.held)).collect();
        order.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)));
        let moved = order != self.order;
        self.order = order;
        moved
    }

    /// Whether this phone's pictures don't get here though it makes them, which is the network. It is asked how many it makes when that isn't known.
    fn network_full(&mut self, host: &mut dyn Host, s: &SourceSnapshot, now: u64) -> bool {
        let arrived = &s.series.received_fps;
        if arrived.len() < ARRIVALS || s.link.route == telescope_core::stats::Route::Usb {
            return false;
        }
        let last = &arrived[arrived.len() - ARRIVALS..];
        let mean = last.iter().sum::<f32>() as f64 / ARRIVALS as f64;
        // Nothing at all is a dropped link or a camera that is off
        if last.contains(&0.0) || mean >= s.target_fps as f64 * BEHIND {
            self.makes.remove(&s.source_id);
            return false;
        }
        let makes = self.makes.get(&s.source_id).copied();
        if makes.is_none_or(|m| now.saturating_sub(m.asked) >= ASK_NS) {
            host.request_phone_state(Some(&s.source_id));
            self.makes.insert(s.source_id.clone(), Makes { asked: now, ..makes.unwrap_or(Makes { asked: now, fps: None, held_back: false }) });
        }
        makes.is_some_and(|m| m.held_back || m.fps.is_some_and(|fps| mean < fps * BEHIND))
    }
}

/// A phone that can be sent something else now.
struct Phone {
    id: String,
    /// What was picked, or all of it the camera can use, and what it is sent.
    top: Level,
    now: Level,
    listed: Vec<(u32, u32)>,
    /// The fastest its lens goes in its usual mode (0 if that isn't known), and what its slow motion mode adds while that may run.
    usual: u32,
    fast: Vec<OverdriveMode>,
    busy: bool,
    /// Someone asked for what was picked, whatever that does.
    held: bool,
}

impl Phone {
    /// Whether its lens has this rate at this size.
    fn can(&self, level: &Level) -> bool {
        self.usual == 0 || level.fps <= self.usual || self.fast.iter().any(|(size, rates)| *size == level.size && rates.contains(&level.fps))
    }
}

impl StreamOutputPlugin {
    /// The phones that run, least important first. Sources with a format of their own aren't touched.
    fn phones(&self, host: &dyn Host, sources: &[SourceSnapshot]) -> Vec<Phone> {
        self.others.order.iter().filter_map(|(id, _)| {
            let source = sources.iter().find(|s| s.source_id == *id)?;
            let held = self.trim_held || self.holds.contains(&(id.clone(), PICK_SIZE.to_string()));
            if self.stream.as_ref() == Some(id) {
                let live = self.sizes.current().filter(|_| self.phone_picked && self.own.is_none())?;
                let top = Level { size: self.trim.map_or(live, |t| t.enough), fps: self.usable_fps(None) };
                let fast = self.overdrive_modes.clone().filter(|_| self.overdriven()).unwrap_or_default();
                return Some(Phone { id: id.clone(), top, now: Level { size: live, fps: self.fps() }, listed: self.sizes.res.clone(), usual: self.camera_max_fps, fast, busy: !self.still_busy.is_empty() || self.one_size, held });
            }
            let state = host.phone_state(Some(id)).filter(|_| telescope_core::source::is_phone_id(id))?;
            let cam = state.get("cameras")?.as_array()?.iter().find(|c| truthy(c.get("current")))?;
            if truthy(state.get("own_format")) {
                return None;
            }
            let runs = Level { size: dim(&state, "stream_width").zip(dim(&state, "stream_height"))?, fps: source.target_fps.max(1) };
            let sent = self.others.sent.get(id).copied().unwrap_or(Sent { picked: runs, now: runs, changed: false });
            let heavy = state.get("codec").and_then(Value::as_str) == Some(FORMAT_MJPEG);
            let field = if heavy { "supportedSizes" } else { "h264Sizes" };
            // While its slow motion mode may run, the phone only takes the sizes that has at the picked rate
            let fast = if !heavy && truthy(state.get("overdrive")) { overdrive_modes(cam) } else { Vec::new() };
            let slow_motion = fast.iter().filter(|(_, rates)| rates.contains(&sent.picked.fps)).map(|(size, _)| *size).collect();
            let sizes = Some(slow_motion).filter(|s: &Vec<_>| !s.is_empty()).or_else(|| Self::listed_sizes(cam, field)).filter(|s| !s.is_empty()).or_else(|| Self::listed_sizes(cam, "supportedSizes"))?;
            let shape = super::aspect_ratio(sent.picked.size.0, sent.picked.size.1);
            let listed = sizes.into_iter().filter(|s| super::aspect_ratio(s.0, s.1) == shape).collect();
            let usual = cam.get("maxFps").and_then(Value::as_u64).unwrap_or(0) as u32;
            Some(Phone { id: id.clone(), top: sent.picked, now: sent.now, listed, usual, fast, busy: host.still_busy(Some(id)), held })
        }).collect()
    }

    /// Goes by how all streams do as they are sent now: settles on sizes and rates this computer and the network carry, what matters least first, and back up when
    /// there is room. At most one phone is sent something else at a time.
    pub(super) fn reconsider_pace(&mut self, host: &mut dyn Host, snapshot: &Snapshot, now: u64) {
        let sources = &snapshot.sources;
        let shown = self.stream.clone().unwrap_or_default();
        let ran = self.others.order.len();
        let moved = self.others.weigh(sources, &shown, now);
        let alone = sources.len() == 1;
        let phones = self.phones(host, sources);
        if phones.is_empty() || alone && phones[0].busy {
            self.tell_others(host);
            return;
        }
        // Alone behind the panels, a phone has what was picked for it
        let unseen_alone = alone && phones[0].id != shown;
        if self.trim_held || unseen_alone {
            self.pace = pace::Pace::default();
            self.next_phone(host, &phones, now);
            return;
        }
        if ran > 0 && self.others.order.len() > ran {
            self.pace.touch(now); // one that starts is slow at first
        }
        let tall = self.others.fits.values().copied().max().unwrap_or(1080);
        let weighs = |id: &str| self.others.order.iter().find(|(other, _)| other == id).map_or(0.0, |(_, w)| *w);
        let main = self.others.order.last().map(|(id, _)| id.clone()).unwrap_or_default();
        let choices: Vec<pace::Phone> = phones.iter().map(|p| {
            // Without what only puts it in order
            let share = (weighs(&p.id) - 2.0 * SHOWN_FIRST).clamp(0.0, 1.0) as f64;
            let (mut levels, unseen) = if p.held {
                (vec![p.top], false)
            } else if p.id == main {
                (pace::levels(&p.listed, p.top), false) // it goes down as one that is alone does
            } else {
                pace::levels_for(&p.listed, p.top, share, tall)
            };
            if p.id != main && self.others.carries(&p.id) {
                // The picture made of several is drawn once for each of its frames
                levels.iter_mut().for_each(|l| l.fps = p.top.fps);
                levels.dedup();
            }
            levels.retain(|l| *l == p.top || p.can(l));
            pace::Phone { id: p.id.clone(), levels, unseen }
        }).collect();
        let (plans, before_main) = pace::plans(&choices, phones.last().is_some_and(|p| p.id == main));
        if std::mem::take(&mut self.others.replan) || moved {
            self.pace.follow(&plans, now);
        }
        if self.next_phone(host, &phones, now) {
            return;
        }
        let effort = &snapshot.app.effort;
        let stuck = sources.iter().any(|s| s.source_id == main && s.out_of_room(effort));
        // Alone there is nothing to go lighter first, so the effects do and the network is left to its banner
        let slow = stuck || !alone && sources.iter().any(|s| s.computer_is_slow() || self.others.network_full(host, s, now));
        let strained = !alone && sources.iter().any(|s| s.source_id == main && loses_some(s));
        let reading = pace::Reading { strained, ..self.reading(sources, &phones, slow, alone) };
        if self.pace.read(&plans, before_main, stuck, &reading, now) {
            log::info!("Streams: {} from now on, {}", phones.iter().map(|p| {
                let level = self.pace.level(&p.id).unwrap_or(p.top);
                format!("{} at {} fps", size_label(level.size.0, level.size.1), level.fps)
            }).collect::<Vec<_>>().join(", "), if slow { "they couldn't all keep up" } else { "there is room for it" });
            self.next_phone(host, &phones, now);
        }
    }

    fn reading(&self, sources: &[SourceSnapshot], phones: &[Phone], slow: bool, alone: bool) -> pace::Reading {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        let (mut asked, mut got, mut busy) = (0.0, 0.0, pace::Busy::default());
        for s in sources {
            // A camera nobody reads gets a picture a second, however many are ready for it
            let through = if s.camera_read == Some(false) && !alone { &s.series.decoded_fps } else { &s.series.delivered_fps };
            let last = &through[through.len().saturating_sub(3)..];
            let kept = last.iter().sum::<f32>() / last.len().max(1) as f32 / s.target_fps.max(1) as f32;
            if let Some(phone) = phones.iter().find(|p| p.id == s.source_id) {
                asked += phone.now.cost();
                got += phone.now.cost() * kept.min(1.0) as f64;
            }
            let (whole, thread) = s.busy_shares(cores);
            busy.whole += whole as f64;
            busy.each.insert(s.source_id.clone(), thread as f64);
        }
        pace::Reading { slow, kept: got / f64::max(asked, 1.0), busy, strained: false }
    }

    /// Brings the next phone to the plan, the ones that go down first: true while one was sent something. One that takes a photo waits until it has it.
    fn next_phone(&mut self, host: &mut dyn Host, phones: &[Phone], now: u64) -> bool {
        let to = |p: &Phone| self.pace.level(&p.id).unwrap_or(p.top);
        let mut due: Vec<(&Phone, Level)> = phones.iter().map(|p| (p, to(p))).filter(|(p, to)| !p.busy && *to != p.now).collect();
        due.sort_by_key(|(p, to)| to.cost() > p.now.cost());
        let next = due.first().map(|(p, to)| (p.id.clone(), p.top, p.now, *to));
        if let Some((id, top, was, to)) = &next {
            self.pace.touch(now);
            if self.stream.as_ref() == Some(id) {
                self.send_shown(host, (to != top).then_some(*to));
            } else {
                send_level(host, id, *was, *to);
                self.others.sent.insert(id.clone(), Sent { picked: *top, now: *to, changed: true });
            }
        }
        self.tell_others(host);
        next.is_some()
    }

    /// Whether the shown stream is the one that matters most, which it is while nothing else runs.
    pub(super) fn shown_is_main(&self) -> bool {
        self.others.order.last().is_none_or(|(id, _)| self.stream.as_ref() == Some(id))
    }

    /// Says what each phone behind the panels is sent in place of its pick, when that is something else than before.
    fn tell_others(&mut self, host: &mut dyn Host) {
        let main = self.others.order.last().map(|(id, _)| id.clone());
        let now: HashMap<String, _> = self.others.sent.iter().filter(|(_, s)| s.now != s.picked).map(|(id, s)| (id.clone(), (s.now, s.picked, Some(id) != main.as_ref()))).collect();
        let before = std::mem::replace(&mut self.others.told, now.clone());
        let over = before.iter().filter(|(id, _)| !now.contains_key(*id) && self.others.sent.contains_key(*id)).map(|(id, (_, picked, _))| (id, (*picked, *picked, false)));
        for (id, (sent, picked, for_main)) in now.iter().filter(|(id, is)| before.get(*id) != Some(is)).map(|(id, is)| (id, *is)).chain(over) {
            host.emit(Event::CameraSizeTrimmed {
                source_id: id.clone(), trimmed: sent != picked, width: sent.size.0, height: sent.size.1, picked_width: picked.size.0, picked_height: picked.size.1,
                fps: sent.fps, picked_fps: picked.fps, slow: sent != picked, for_main,
            });
        }
    }

    /// A phone behind the panels gets its pick back.
    pub(super) fn give_pick(&mut self, id: &str) {
        if let Some(sent) = self.others.sent.get(id) {
            self.pace.picked(id, sent.picked);
        }
    }

    /// The panels leave this stream while it goes on: what it is sent is kept in mind here from now on.
    pub(super) fn leave_shown(&mut self) {
        if let (Some(id), Some(live), true) = (self.stream.clone(), self.sizes.current(), self.own.is_none() && self.phone_picked) {
            let picked = Level { size: self.trim.map_or(live, |t| t.picked), fps: self.usable_fps(None) };
            let now = Level { size: live, fps: self.fps() };
            self.others.sent.insert(id, Sent { picked, now, changed: now != picked });
        }
    }

    /// The panels came to a stream that runs: it stays at what it is sent.
    pub(super) fn take_shown(&mut self, id: &str) {
        let Some(sent) = self.others.sent.remove(id).filter(|s| s.now != s.picked) else { return };
        self.paced = Some(sent.now);
        if sent.now.size != sent.picked.size {
            self.trim = Some(trim::Trim { picked: sent.picked.size, enough: sent.picked.size });
            self.resumed = Some(sent.now.size);
        }
        self.show_fps();
    }

    /// Overdrive was switched off: phones behind the panels leave slow motion too, for the fastest rate their lens has without it.
    pub(super) fn end_overdrive(&mut self, host: &mut dyn Host) {
        for id in host.background_streams().into_iter().map(|s| s.source_id) {
            let Some(state) = host.phone_state(Some(&id)).filter(|s| truthy(s.get("overdrive"))) else { continue };
            let current = state.get("cameras").and_then(Value::as_array).and_then(|all| all.iter().find(|c| truthy(c.get("current"))));
            let usual = current.and_then(|c| c.get("maxFps")).and_then(Value::as_u64).map_or(30, |f| f.max(1) as u32);
            let Some(size) = dim(&state, "stream_width").zip(dim(&state, "stream_height")) else { continue };
            let runs = Level { size, fps: state.get("phone_fps").and_then(Value::as_u64).map_or(usual, |f| f as u32) };
            let mut sent = self.others.sent.get(&id).copied().unwrap_or(Sent { picked: runs, now: runs, changed: false });
            let was = sent.now;
            for level in [&mut sent.picked, &mut sent.now] {
                level.fps = level.fps.min(usual);
            }
            sent.changed = true;
            host.phone_control(Some(&id), &json!({"action": "overdrive", "value": 0, "fps": sent.now.fps, "width": sent.now.size.0, "height": sent.now.size.1}));
            send_level(host, &id, was, sent.now);
            self.pace.picked(&id, sent.picked);
            self.others.sent.insert(id, sent);
        }
    }

    /// A phone behind the panels has a new connection: it may have started over at what was picked, or never heard the last change.
    pub(super) fn send_again(&mut self, host: &mut dyn Host, id: &str) {
        if let Some(sent) = self.others.sent.get(id).filter(|s| s.changed && self.stream.as_deref() != Some(id)) {
            host.phone_control(Some(id), &json!({"action": "resolution", "width": sent.now.size.0, "height": sent.now.size.1}));
            host.phone_control(Some(id), &json!({"action": "fps_target", "value": sent.now.fps}));
        }
    }
}

/// Whether fewer of this stream's pictures arrive than at its best in the last minute, which says nothing against a phone that always makes fewer.
fn loses_some(s: &SourceSnapshot) -> bool {
    let mut lately = s.series.decoded_fps.windows(RATED).map(|w| w.iter().sum::<f32>());
    let now = lately.next_back().unwrap_or(0.0);
    now < SMOOTH * lately.fold(0.0, f32::max).min((s.target_fps * RATED as u32) as f32)
}

fn send_level(host: &mut dyn Host, id: &str, was: Level, to: Level) {
    if to.size != was.size {
        host.phone_control(Some(id), &json!({"action": "resolution", "width": to.size.0, "height": to.size.1}));
    }
    if to.fps != was.fps {
        host.update_stream_output(OutputChange { fps: Some(Some(to.fps)), keep_camera: true, ..OutputChange::default() }, Some(id));
        host.phone_control(Some(id), &json!({"action": "fps_target", "value": to.fps}));
    }
}
