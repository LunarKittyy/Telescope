//! Whether a phone's Light stream may come in H.265. The phone decides when it's worth it; this side says whether the graphics card here takes it,
//! follows the setting, and remembers a phone it went badly with. That phone rests from it for a day, a week the second time and a month
//! after that, or until someone tries again from the Adjusting list.

use crate::session::SourceRef;
use crate::window::Window;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use telescope_core::event::Event;
use telescope_core::media::{H265Card, H265Trouble};

/// Where the settings file keeps the phones that rest, by id.
const RESTS: &str = "h265_rests";
const DAY: u64 = 24 * 60 * 60;
/// How long each failure in turn keeps a phone on H.264.
const REST_DAYS: [u64; 3] = [1, 7, 30];
/// An H.265 failure the phone reports this soon after it was asked to try may still be the one from before.
const FRESH: Duration = Duration::from_secs(5);

/// What is known of a stream that runs now.
#[derive(Default)]
pub struct Stream {
    /// What the graphics card here makes of H.265.
    takes: H265Card,
    /// The phone's app knows about it.
    known: bool,
    /// Why the phone stays on H.264 for now, as it was when the stream opened or something changed since.
    rests: Option<String>,
    /// What the phone was told since this connection opened.
    sent: Option<bool>,
    /// The session it was told in, and whether an earlier connection of it left the phone with a yes.
    session: u64,
    had_yes: bool,
    asked_at: Option<Instant>,
    /// The phone reported no failure since it was asked.
    clear: bool,
}

pub type Streams = HashMap<String, Stream>;

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs())
}

/// Why this phone stays on H.264 for now, None when it needn't. A clock set back doesn't make a rest longer than it was.
fn resting(cfg: &Value, id: &str, now: u64) -> Option<String> {
    let rest = cfg.get(RESTS)?.get(id)?;
    let until = rest.get("until")?.as_u64()?;
    let longest = DAY * REST_DAYS[REST_DAYS.len() - 1];
    (now < until && until - now <= longest).then(|| rest.get("why").and_then(Value::as_str).unwrap_or_default().to_string())
}

/// Notes that H.265 went badly with this phone: it rests, longer each time.
fn rest(cfg: &mut Value, id: &str, why: &str, now: u64) {
    let times = cfg.get(RESTS).and_then(|r| r.get(id)?.get("times")?.as_u64()).unwrap_or(0) as usize;
    let days = REST_DAYS[times.min(REST_DAYS.len() - 1)];
    if !cfg.get(RESTS).is_some_and(Value::is_object) {
        cfg[RESTS] = json!({});
    }
    cfg[RESTS][id] = json!({"until": now + days * DAY, "times": times + 1, "why": why});
}

fn forget(cfg: &mut Value, id: &str) {
    if let Some(rests) = cfg.get_mut(RESTS).and_then(Value::as_object_mut) {
        rests.remove(id);
    }
}

impl Window {
    /// A phone's stream is open and its decoder runs: what the card here makes of H.265.
    pub(crate) fn h265_takes(self: &Rc<Self>, source: &SourceRef, takes: H265Card) {
        let rests = resting(&self.state.borrow().file.load(), source.id_str(), now_s());
        {
            let mut streams = self.streams.h265.borrow_mut();
            let before = streams.remove(source.id_str()).unwrap_or_default();
            let session = source.session().map_or(0, |s| s.id);
            let had_yes = before.session == session && before.sent.unwrap_or(before.had_yes);
            streams.insert(source.id_str().into(), Stream { takes, known: before.known, rests, session, had_yes, ..Stream::default() });
        }
        self.sync_h265(source);
        self.tell_h265_rest(source.id_str());
    }

    pub(crate) fn h265_trouble(self: &Rc<Self>, source: &SourceRef, trouble: H265Trouble) {
        let why = match trouble {
            H265Trouble::Card => "card",
            H265Trouble::TooSlow => "computer_slow",
            H265Trouble::Setup => "refused",
            H265Trouble::CardStuck => return self.h265_ends(source),
        };
        self.h265_failed(source, why);
    }

    /// The card is out of use for H.265 until Telescope starts again: H.264 from here on, with nothing held against the phone.
    fn h265_ends(self: &Rc<Self>, source: &SourceRef) {
        if let Some(stream) = self.streams.h265.borrow_mut().get_mut(source.id_str()) {
            stream.takes = H265Card::No;
        }
        self.sync_h265(source);
        self.tell_h265_rest(source.id_str());
    }

    /// The phone's state came in: it may have given H.265 up.
    pub(crate) fn h265_polled(self: &Rc<Self>, source: &SourceRef, state: &Value) {
        let failure = {
            let mut streams = self.streams.h265.borrow_mut();
            let stream = streams.entry(source.id_str().into()).or_default();
            stream.known = state.get("codecs").and_then(Value::as_array).is_some_and(|codecs| codecs.contains(&json!("h265")));
            let error = state.get("h265_error").and_then(Value::as_str);
            stream.clear |= error.is_none();
            // Only what came of being asked counts: the phone goes on saying it until it's asked again
            error.filter(|_| stream.sent == Some(true) && (stream.clear || stream.asked_at.is_some_and(|at| at.elapsed() >= FRESH)))
        };
        match failure {
            Some(why) => self.h265_failed(source, why),
            None => self.sync_h265(source),
        }
    }

    /// Someone asked for another try from the Adjusting list.
    pub(crate) fn h265_again(self: &Rc<Self>, id: &str) {
        self.state.borrow().file.update(|cfg| forget(cfg, id));
        if let Some(services) = &self.services {
            services.media.h265_again();
        }
        if let Some(stream) = self.streams.h265.borrow_mut().get_mut(id) {
            (stream.rests, stream.sent) = (None, None);
            if stream.takes == H265Card::Failed {
                stream.takes = H265Card::Yes;
            }
        }
        let source = self.streams.flow.borrow().sessions.find(Some(id));
        if let Some(source) = source {
            self.sync_h265(&source);
        }
        self.tell_h265_rest(id);
    }

    /// The setting may have changed: every phone that streams hears of it now, not with its next state.
    pub(crate) fn h265_setting(&self) {
        let ids: Vec<String> = self.streams.h265.borrow().keys().cloned().collect();
        let sources: Vec<_> = ids.iter().filter_map(|id| self.streams.flow.borrow().sessions.find(Some(id))).collect();
        for source in sources {
            self.sync_h265(&source);
        }
    }

    fn h265_failed(self: &Rc<Self>, source: &SourceRef, why: &str) {
        let id = source.id_str();
        let first = self.streams.h265.borrow_mut().get_mut(id).is_some_and(|stream| stream.rests.replace(why.into()).is_none());
        if first {
            log::info!("{}: H.265 went badly ({why}), H.264 for now", crate::session::stream_label(source));
            self.state.borrow().file.update(|cfg| rest(cfg, id, why, now_s()));
            self.tell_h265_rest(id);
        }
        self.sync_h265(source);
    }

    /// Tells the phone whether it may use H.265, when that isn't what it was told last.
    pub(crate) fn sync_h265(&self, source: &SourceRef) {
        let never = self.state.borrow().plugin_config("setup").is_some_and(|c| c.get("h265") == Some(&json!("never")));
        // A step that changes the stream's packets reads H.264
        let steps = !self.streams.packet_makers.borrow().owners().is_empty();
        let mut streams = self.streams.h265.borrow_mut();
        let Some(stream) = streams.get_mut(source.id_str()).filter(|stream| stream.known) else { return };
        let may = stream.takes == H265Card::Yes && !never && !steps && stream.rests.is_none();
        // A phone does H.264 until it's told otherwise, and one that restarted has forgotten a yes
        if stream.sent.map_or(!may && !stream.had_yes, |sent| sent == may) {
            return;
        }
        if let Some(session) = source.session() {
            session.client.send(&json!({"action": "h265", "value": u8::from(may)}));
            (stream.sent, stream.asked_at, stream.clear) = (Some(may), Some(Instant::now()), false);
        }
    }

    /// A phone that rests is listed where another try could work, which takes a card that decodes H.265.
    fn tell_h265_rest(self: &Rc<Self>, id: &str) {
        let why = self.streams.h265.borrow().get(id).filter(|stream| stream.takes != H265Card::No).and_then(|stream| stream.rests.clone()).unwrap_or_default();
        self.state.borrow().bus.emit(Event::H265Rests { source_id: id.into(), why });
        self.process();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_rests_longer_each_time_and_a_new_try_starts_over() {
        let mut cfg = json!({"theme": "dark"});
        let mut now = 1_800_000_000;
        assert_eq!(resting(&cfg, "a", now), None);
        for days in [1, 7, 30, 30] {
            rest(&mut cfg, "a", "late", now);
            assert_eq!(resting(&cfg, "a", now + days * DAY - 1).as_deref(), Some("late"), "{days} days");
            assert_eq!(resting(&cfg, "b", now), None, "only that phone");
            now += days * DAY;
            assert_eq!(resting(&cfg, "a", now), None);
        }
        // A clock that was years ahead when it was written doesn't keep it off for years
        assert_eq!(resting(&cfg, "a", now - 400 * DAY), None);
        rest(&mut cfg, "a", "late", now);
        forget(&mut cfg, "a");
        rest(&mut cfg, "a", "card", now);
        assert_eq!(resting(&cfg, "a", now + DAY), None);
        assert_eq!(cfg["theme"], "dark");
        // Whatever a hand-edited file holds there
        cfg[RESTS] = json!([1]);
        assert_eq!(resting(&cfg, "a", now), None);
        rest(&mut cfg, "a", "card", now);
        assert!(resting(&cfg, "a", now).is_some());
    }
}
