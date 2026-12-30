//! H.264 over UDP for Wi-Fi (/v1/video.udp, docs/development/protocol.md), falling back to the TCP stream.
//! Each packet handed on is one whole frame, in order.

use crate::feeds::{H264Feed, StopHandle, MAX_FRAME_BYTES};
use crate::https::{Aborter, Error, PhoneAuth, Request, Url};
use base64::Engine;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::media::{FeedEnd, FeedStopper, Packet, VideoFeed};

/// frame (u32), index (u16), count (u16), flags (u8).
pub const HEADER_LEN: usize = 9;
pub const FLAG_KEY: u8 = 1;
/// Not a piece but spare data for one: every piece of the frame whose index leaves the same rest (this one's index) when divided by the number of
/// groups, XORed together. After the header: groups (u16), the pieces' lengths XORed (u16), then their bytes.
pub const FLAG_SPARE: u8 = 2;
const SPARE_HEADER: usize = 4;
pub const TO_DESKTOP: u8 = 1;
pub const TO_PHONE: u8 = 2;
pub const NACK: u8 = 1;
pub const KEYFRAME: u8 = 2;
pub const HELLO: u8 = 3;
pub const REPORT: u8 = 4;
pub const BYE: u8 = 5;
/// After HELLO: nothing comes in from the phone any more.
pub const KNOCK: u8 = 1;
/// Replay window, in datagrams.
pub const WINDOW: i64 = 4096;
/// Keeps the desktop's firewall open for the phone's datagrams.
pub const HELLO_S: f64 = 0.5;
/// Not a multiple of the mains period (20 ms, or 16.7): a microwave oven loses what goes out in one half of it, and would get every report.
pub const REPORT_S: f64 = 0.09;
/// No datagram by then: they don't get here (usually a firewall), use TCP.
pub const FIRST_FRAME_S: f64 = 3.0;
/// Datagrams arrive but no frame comes whole by then (a link too thin for a keyframe): TCP too.
pub const FIRST_DECODE_S: f64 = 10.0;
/// A piece that newer ones overtook this long ago is lost: Wi-Fi hands them over in order, so this only rides out a small shuffle.
pub const NACK_AFTER_S: f64 = 0.003;
/// The end of the newest frame counts as lost once nothing more of it came for this long, plus twice the usual gap between pieces...
pub const TAIL_AFTER_S: f64 = 0.01;
/// ...and at most this.
pub const TAIL_AFTER_MAX_S: f64 = 0.06;
/// How long an answer may take before a piece is asked for again, until answers have shown their usual time...
pub const NACK_AGAIN_S: f64 = 0.05;
/// ...which is kept within these.
pub const NACK_AGAIN_MIN_S: f64 = 0.012;
pub const NACK_AGAIN_MAX_S: f64 = 0.4;
/// A frame that held up the picture this long may be passed over for a keyframe, whichever is whole first.
pub const GIVE_UP_S: f64 = 0.25;
pub const KEY_ASK_S: f64 = 0.3;
/// No datagram for this long ends the session: a little less than the phone's own limit (FEEDBACK_TIMEOUT_MS).
pub const SILENT_S: f64 = 4.0;
/// Datagrams come but no whole picture for this long: open it afresh.
pub const NO_PICTURE_S: f64 = 10.0;
/// Nothing from the phone for this long: the link is gone, and a hello goes out every KNOCK_S so the phone knows the moment it's back.
pub const QUIET_S: f64 = 0.15;
pub const KNOCK_S: f64 = 0.015;
/// While the phone sends spare data, what the desktop tells it goes out again this much later: a microwave oven radiates for 10 of every 20 ms,
/// or 8.3 of 16.7 where the mains has 60 Hz.
pub const TWICE_AFTER_S: f64 = 0.009;
/// While pieces come twice, a missing one isn't asked for until this much later: its second copy may still be on the way.
pub const SETTLE_S: f64 = 0.01;
/// Spare data came this recently: the link loses datagrams.
pub const LOSSY_S: f64 = 0.5;
/// A frame that held newer ones up this long is passed over for a whole keyframe behind it.
pub const PASS_OVER_S: f64 = 0.02;
/// This many frames missing in a row are an outage: a keyframe is quicker than having them all sent again.
pub const OUTAGE_FRAMES: i64 = 10;
/// In reassembly at once.
pub const MAX_FRAMES: usize = 300;
/// The most video bytes a datagram carries (the phone's fragment size).
pub const MAX_PAYLOAD: usize = 1100;
/// A frame declaring more pieces than a frame of the TCP feeds' largest size could need is bogus.
pub const MAX_PARTS: usize = MAX_FRAME_BYTES.div_ceil(MAX_PAYLOAD);
/// Bytes held across all frames in reassembly.
pub const MAX_HELD_BYTES: usize = 64 * 1024 * 1024;
/// The socket's receive buffer: a 4K keyframe is several hundred KB of datagrams arriving in a burst.
const RECEIVE_BUFFER: usize = 4 << 20;

/// Phones UDP didn't get through from, and when.
pub(crate) struct Failed(Mutex<Option<HashMap<String, Instant>>>);

/// The video's and the sound's are apart: a bad moment as one starts says nothing about the other, and a link too thin for the video still
/// has room for the sound.
static VIDEO_FAILED: Failed = Failed(Mutex::new(None));
/// Phones that neither way brought a picture from, as with their camera off, or that UDP just did: it isn't to blame for the first one over TCP then.
static HAD_NONE: Failed = Failed(Mutex::new(None));
pub(crate) static SOUND_FAILED: Failed = Failed(Mutex::new(None));

/// How long a phone UDP didn't get through from is left on TCP. A firewall stays, so the wait for a first datagram isn't paid on every
/// reconnect, but a Wi-Fi hiccup or a roam in a stream's first seconds mustn't switch UDP off until the app restarts.
const FAILED_FOR: Duration = Duration::from_secs(600);
/// How long that says something about the next try.
const HAD_NONE_FOR: Duration = Duration::from_secs(20);

impl Failed {
    pub(crate) fn has(&self, host: &str) -> bool {
        self.has_at(host, Instant::now())
    }

    fn has_at(&self, host: &str, now: Instant) -> bool {
        self.0.lock().unwrap().as_ref().and_then(|s| s.get(host)).is_some_and(|at| now.saturating_duration_since(*at) < FAILED_FOR)
    }

    pub(crate) fn mark(&self, host: &str) {
        self.mark_at(host, Instant::now());
    }

    /// Whether that was moments ago, and it counts once.
    fn take(&self, host: &str) -> bool {
        self.0.lock().unwrap().as_mut().and_then(|s| s.remove(host)).is_some_and(|at| at.elapsed() < HAD_NONE_FOR)
    }

    fn mark_at(&self, host: &str, at: Instant) {
        self.0.lock().unwrap().get_or_insert_with(HashMap::new).insert(host.to_string(), at);
    }
}

/// Whether this phone's video is left on TCP for now.
pub fn udp_failed(host: &str) -> bool {
    VIDEO_FAILED.has(host)
}

/// Phones whose video goes on from another address than the one it was opened at: that one, and where the phone is now.
static MOVED: Mutex<BTreeMap<String, IpAddr>> = Mutex::new(BTreeMap::new());

/// Where the phone whose video was opened at `host` sends it from now, if that's somewhere else.
pub fn moved(host: &str) -> Option<IpAddr> {
    MOVED.lock().unwrap().get(host).copied()
}

#[cfg(test)]
pub(crate) fn set_moved(host: &str, now: IpAddr) {
    MOVED.lock().unwrap().insert(host.into(), now);
}

#[cfg(test)]
fn forget_failures() {
    *VIDEO_FAILED.0.lock().unwrap() = None;
    *HAD_NONE.0.lock().unwrap() = None;
}

/// The frame header as the phone packs it.
pub fn header(frame: u32, index: u16, count: u16, flags: u8) -> [u8; HEADER_LEN] {
    let mut h = [0u8; HEADER_LEN];
    h[..4].copy_from_slice(&frame.to_be_bytes());
    h[4..6].copy_from_slice(&index.to_be_bytes());
    h[6..8].copy_from_slice(&count.to_be_bytes());
    h[8] = flags;
    h
}

/// AES-GCM for one direction: each datagram is its counter (8 bytes) then the sealed plaintext.
pub struct Seal {
    key: LessSafeKey,
    direction: u8,
    counter: i64,
    highest: i64,
    seen: HashSet<i64>,
}

impl Seal {
    pub fn new(key: &[u8], direction: u8) -> Result<Seal, String> {
        let key = UnboundKey::new(&AES_256_GCM, key).map_err(|_| "the UDP key isn't 32 bytes".to_string())?;
        Ok(Seal { key: LessSafeKey::new(key), direction, counter: 0, highest: -1, seen: HashSet::new() })
    }

    /// The highest counter opened so far, -1 before any.
    pub fn highest(&self) -> i64 {
        self.highest
    }

    fn nonce(&self, n: i64) -> Nonce {
        let mut b = [0u8; 12];
        b[0] = self.direction;
        b[4..].copy_from_slice(&n.to_be_bytes());
        Nonce::assume_unique_for_key(b)
    }

    pub fn seal(&mut self, plain: &[u8]) -> Vec<u8> {
        let n = self.counter;
        self.counter += 1;
        let mut sealed = plain.to_vec();
        self.key.seal_in_place_append_tag(self.nonce(n), Aad::empty(), &mut sealed).expect("AES-GCM seals any length here");
        [n.to_be_bytes().to_vec(), sealed].concat()
    }

    /// The plaintext, or None for anything forged, damaged, replayed or far too old.
    pub fn open(&mut self, datagram: &[u8]) -> Option<Vec<u8>> {
        self.open_in_place(&mut datagram.to_vec()).map(<[u8]>::to_vec)
    }

    /// The same, decrypting inside `datagram` itself (the plaintext is a slice of it), so a datagram costs no copy.
    pub fn open_in_place<'a>(&mut self, datagram: &'a mut [u8]) -> Option<&'a [u8]> {
        if datagram.len() < 8 + 16 {
            return None;
        }
        let n = i64::from_be_bytes(datagram[..8].try_into().ok()?);
        if n < 0 || n <= self.highest - WINDOW || self.seen.contains(&n) {
            return None;
        }
        let plain = self.key.open_in_place(self.nonce(n), Aad::empty(), &mut datagram[8..]).ok()?;
        self.seen.insert(n);
        if n > self.highest {
            self.highest = n;
            if self.seen.len() as i64 > 2 * WINDOW {
                self.seen.retain(|s| *s > n - WINDOW);
            }
        }
        Some(plain)
    }
}

#[derive(Default)]
struct Frame {
    /// 0 until a piece of it arrived.
    count: u16,
    parts: BTreeMap<u16, Vec<u8>>,
    key: bool,
    /// Spare data by (groups, group).
    spares: BTreeMap<(u16, u16), Vec<u8>>,
    /// When it was first seen holding up newer frames.
    noticed: Option<f64>,
    asked: Option<f64>,
    /// When it was first asked for since a piece last answered.
    first_asked: Option<f64>,
    /// When a piece of it last came.
    grew: Option<f64>,
    /// The longest gap between its pieces.
    gap: f64,
    progress: usize,
}

impl Frame {
    fn complete(&self) -> bool {
        self.count > 0 && self.parts.len() == self.count as usize
    }

    fn bytes(&self) -> usize {
        self.parts.values().chain(self.spares.values()).map(Vec::len).sum()
    }

    /// The one piece a group lacks, made from its spare data and its other pieces.
    fn mend(&self, groups: u16, group: u16) -> Option<(u16, Vec<u8>)> {
        let spare = self.spares.get(&(groups, group))?;
        let mut missing = (group..self.count).step_by(groups as usize).filter(|i| !self.parts.contains_key(i));
        let (Some(lost), None) = (missing.next(), missing.next()) else { return None };
        let mut len = u16::from_be_bytes([spare[2], spare[3]]);
        let mut piece = spare[SPARE_HEADER..].to_vec();
        for part in (group..self.count).step_by(groups as usize).filter_map(|i| self.parts.get(&i)) {
            len ^= part.len() as u16;
            piece.iter_mut().zip(part).for_each(|(a, b)| *a ^= b);
        }
        (len as usize <= piece.len()).then(|| {
            piece.truncate(len as usize);
            (lost, piece)
        })
    }

    fn missing(&self) -> Vec<u16> {
        (0..self.count).filter(|i| !self.parts.contains_key(i)).collect()
    }

    fn notice(&mut self, now: f64) {
        // A large keyframe gets time to finish while new pieces are still arriving
        if self.noticed.is_none() || (self.key && self.progress != self.parts.len()) {
            self.noticed = Some(now);
            self.progress = self.parts.len();
        }
    }

    /// Whether a piece is missing that a later one of the same frame overtook.
    fn has_hole(&self) -> bool {
        self.parts.last_key_value().is_some_and(|(last, _)| *last as usize + 1 > self.parts.len())
    }

    /// Whether to ask for what's missing now: `patience` after its last sign of life, then each time an answer is overdue.
    fn due(&self, now: f64, patience: f64, again: f64) -> bool {
        let quiet = now - self.grew.or(self.noticed).unwrap_or(now);
        quiet >= patience && self.asked.is_none_or(|t| now - t >= again)
    }

    fn ask(&mut self, now: f64) -> Vec<u16> {
        self.asked = Some(now);
        self.first_asked.get_or_insert(now);
        self.missing()
    }
}

/// How long a piece asked for takes to come, smoothed with its spread as TCP does it (RFC 6298).
#[derive(Default)]
struct Trip {
    usual: Option<f64>,
    spread: f64,
}

impl Trip {
    /// A piece came at now for a frame last asked for at `last` and first at `first`.
    fn answered(&mut self, now: f64, first: f64, last: f64) {
        // Much sooner than usual after asking again, it answers the first time
        let took = if self.usual.is_some_and(|u| now - last >= u / 2.0) { now - last } else { now - first };
        match self.usual {
            None => (self.usual, self.spread) = (Some(took), took / 2.0),
            Some(usual) => {
                self.spread += ((took - usual).abs() - self.spread) / 4.0;
                self.usual = Some(usual + (took - usual) / 8.0);
            }
        }
    }

    /// How long to wait for an answer before asking again.
    fn again(&self, lossy: bool) -> f64 {
        // On a link that loses datagrams an answer that's late is probably lost
        let spreads = if lossy { 1.0 } else { 4.0 };
        self.usual.map_or(NACK_AGAIN_S, |u| (u + spreads * self.spread).clamp(NACK_AGAIN_MIN_S, NACK_AGAIN_MAX_S))
    }
}

/// Puts datagrams back into whole frames, in order. Pure, so tests drive it with their own clock.
#[derive(Default)]
pub struct Reassembler {
    frames: BTreeMap<u32, Frame>,
    /// The next frame to hand on; None while waiting for a keyframe.
    next: Option<u32>,
    /// Frames before this one were handed on already. While `next` is None, a late one of those would turn the picture back.
    past: u32,
    /// The next frame took too long: a whole keyframe after it takes over, unless its pieces come first.
    stuck: bool,
    trip: Trip,
    /// The usual longest gap between the pieces of a frame.
    gap: f64,
    newest: i64,
    /// Bytes of pieces held across all frames.
    held: usize,
    /// Frames given up on.
    pub dropped: u32,
    /// Pieces made from spare data instead of waiting for them to be sent again.
    pub mended: u64,
    /// When spare data last came.
    spare_at: Option<f64>,
    /// When it last came for at least every other piece.
    twice_at: Option<f64>,
    /// Video taken, each piece once, whether it came or was made.
    pub bytes: u64,
    /// The newest frame that's whole...
    pub whole: i64,
    /// ...and when it became whole.
    pub whole_at: f64,
    /// Piece buffers from frames that are gone, kept for the next frame's pieces instead of allocating each.
    spare: Vec<Vec<u8>>,
}

/// Whether that kind of spare data came within LOSSY_S.
fn recent(at: Option<f64>, now: f64) -> bool {
    at.is_some_and(|t| now - t < LOSSY_S)
}

/// How many piece buffers are kept: a few 4K keyframes' worth.
const MAX_SPARE: usize = 2048;

/// A NACK: the frame and its missing pieces ([] for all of it).
pub type Nack = (u32, Vec<u16>);

impl Reassembler {
    pub fn new() -> Reassembler {
        Reassembler { newest: -1, whole: -1, ..Default::default() }
    }

    pub fn frames_held(&self) -> usize {
        self.frames.len()
    }

    pub fn held_bytes(&self) -> usize {
        self.held
    }

    pub fn add(&mut self, plain: &[u8], now: f64) {
        if plain.len() < HEADER_LEN {
            return;
        }
        let seq = u32::from_be_bytes(plain[..4].try_into().unwrap());
        let idx = u16::from_be_bytes(plain[4..6].try_into().unwrap());
        let count = u16::from_be_bytes(plain[6..8].try_into().unwrap());
        let flags = plain[8];
        let spare = flags & FLAG_SPARE != 0;
        if count == 0 || idx >= count || seq < self.past || self.next.is_some_and(|n| seq < n) {
            return;
        }
        if count as usize > MAX_PARTS {
            return;
        }
        let incoming = plain.len() - HEADER_LEN;
        if spare {
            self.spare_at = Some(now);
        }
        let groups = if spare && incoming > SPARE_HEADER { u16::from_be_bytes([plain[HEADER_LEN], plain[HEADER_LEN + 1]]) } else { 0 };
        if spare && (idx >= groups || groups > count || self.frames.get(&seq).is_some_and(|f| f.complete() || f.spares.contains_key(&(groups, idx)))) {
            return;
        }
        if spare && count > 1 && groups * 2 >= count {
            self.twice_at = Some(now);
        }
        let replaced = self.frames.get(&seq).filter(|_| !spare).and_then(|f| f.parts.get(&idx)).map_or(0, Vec::len);
        if self.held - replaced + incoming > MAX_HELD_BYTES {
            // Only a keyframe may push older frames out; the stream resyncs on it
            if flags & FLAG_KEY == 0 {
                return;
            }
            let mut evicted = 0;
            while self.held - replaced + incoming > MAX_HELD_BYTES {
                let Some(oldest) = self.frames.keys().copied().find(|s| *s != seq) else { break };
                if let Some(gone) = self.frames.remove(&oldest) {
                    self.held -= gone.bytes();
                    self.recycle(gone);
                }
                evicted += 1;
            }
            if evicted > 0 {
                telescope_core::stats::note_drop(telescope_core::stats::DropReason::LostOnLink, evicted);
                self.next = None;
            }
            if self.held - replaced + incoming > MAX_HELD_BYTES {
                return;
            }
        }
        if !self.frames.contains_key(&seq) {
            if self.frames.len() >= MAX_FRAMES {
                if flags & FLAG_KEY == 0 {
                    return;
                }
                // A fresh keyframe is the way out of a backlog, so make room for it
                let before = self.frames.len();
                self.forget_before(seq);
                telescope_core::stats::note_drop(telescope_core::stats::DropReason::LostOnLink, (before - self.frames.len()) as u64);
                if self.frames.len() >= MAX_FRAMES {
                    return;
                }
                self.next = None;
            }
            self.frames.insert(seq, Frame::default());
        }
        let f = self.frames.get_mut(&seq).unwrap();
        f.count = count;
        f.key = flags & FLAG_KEY != 0;
        if !spare && !f.parts.contains_key(&idx) {
            self.bytes += (plain.len() - HEADER_LEN) as u64;
            if let (Some(first), Some(last)) = (f.first_asked.take(), f.asked) {
                // Asked for more than once, nobody knows which one it answers: on a link that loses many it would look slower and slower
                if first == last || !recent(self.spare_at, now) {
                    self.trip.answered(now, first, last);
                }
            } else if let Some(grew) = f.grew {
                f.gap = f.gap.max(now - grew);
            }
            f.grew = Some(now);
        }
        let mut part = self.spare.pop().unwrap_or_default();
        part.clear();
        part.extend_from_slice(&plain[HEADER_LEN..]);
        if spare {
            // One size of groups for a frame, or a flood of different ones would pile up
            if f.spares.keys().next().is_some_and(|(g, _)| *g != groups) {
                return;
            }
            f.spares.insert((groups, idx), part);
        } else if let Some(old) = f.parts.insert(idx, part) {
            self.held -= old.len();
            if self.spare.len() < MAX_SPARE {
                self.spare.push(old);
            }
        }
        self.held += incoming;
        let known = f.spares.keys().next().map(|(groups, _)| *groups);
        if let Some((lost, piece)) = known.filter(|_| !f.complete()).and_then(|groups| f.mend(groups, idx % groups)) {
            self.held += piece.len();
            self.bytes += piece.len() as u64;
            f.parts.insert(lost, piece);
            self.mended += 1;
        }
        self.newest = self.newest.max(seq as i64);
        if f.complete() && f.asked.is_none() {
            self.gap += (f.gap - self.gap) / 8.0;
        }
        if seq as i64 > self.whole && f.complete() {
            self.whole = seq as i64;
            self.whole_at = now;
        }
    }

    /// (frame bytes, how many frames it stands for) for the next whole frame in order.
    pub fn take(&mut self, now: f64) -> Option<(Vec<u8>, u32)> {
        if self.next.is_some_and(|n| self.frames.get(&n).is_some_and(Frame::complete)) {
            self.stuck = false;
        }
        if let Some(next) = self.next {
            let stuck = self.frames.get(&next).is_some_and(|f| !f.complete() && f.noticed.is_some_and(|t| now - t >= PASS_OVER_S));
            if stuck && self.frames.range(next + 1..).any(|(_, f)| f.key && f.complete()) {
                self.dropped += 1;
                telescope_core::stats::note_drop(telescope_core::stats::DropReason::LostOnLink, 1);
                self.forget_before(next + 1);
                self.next = None;
            }
        }
        let skipped = match self.next {
            Some(_) => 0,
            None => {
                let start = self.frames.iter().filter(|(_, f)| f.key && f.complete()).map(|(s, _)| *s).max()?;
                let skipped = self.frames.keys().filter(|s| **s < start).count() as u32;
                self.forget_before(start);
                self.next = Some(start);
                self.stuck = false;
                skipped
            }
        };
        let next = self.next?;
        if !self.frames.get(&next).is_some_and(Frame::complete) {
            return None;
        }
        let f = self.frames.remove(&next).unwrap();
        self.held -= f.bytes();
        self.next = Some(next.wrapping_add(1));
        self.past = next.saturating_add(1);
        let mut data = Vec::with_capacity(f.bytes());
        for part in f.parts.values() {
            data.extend_from_slice(part);
        }
        self.recycle(f);
        Some((data, 1 + skipped))
    }

    /// (NACKs to send, whether to ask for a keyframe).
    pub fn chase(&mut self, now: f64) -> (Vec<Nack>, bool) {
        let again = self.trip.again(recent(self.spare_at, now));
        let tail = (TAIL_AFTER_S + 2.0 * self.gap).min(TAIL_AFTER_MAX_S);
        let settle = if recent(self.twice_at, now) { SETTLE_S } else { 0.0 };
        let Some(next) = self.next else {
            let Some(seq) = self.frames.iter().filter(|(_, f)| f.key).map(|(s, _)| *s).max() else {
                return (Vec::new(), self.newest >= 0);
            };
            // Repair the newest partial keyframe instead of replacing it with another large burst
            let newest = self.newest;
            let f = self.frames.get_mut(&seq).unwrap();
            if f.complete() {
                return (Vec::new(), false);
            }
            f.notice(now);
            let late = now - f.noticed.unwrap() >= GIVE_UP_S;
            let patience = if (seq as i64) < newest || f.has_hole() { NACK_AFTER_S } else { tail };
            let nacks = if f.due(now, patience, again) { vec![(seq, f.ask(now))] } else { Vec::new() };
            return (nacks, late);
        };
        if self.newest - next as i64 >= OUTAGE_FRAMES && (next..next + OUTAGE_FRAMES as u32).all(|s| self.frames.get(&s).is_none_or(|f| f.parts.is_empty())) {
            telescope_core::stats::note_drop(telescope_core::stats::DropReason::LostOnLink, OUTAGE_FRAMES as u64);
            self.dropped += 1;
            self.next = None;
            self.forget_before(next + OUTAGE_FRAMES as u32);
            return (Vec::new(), !self.frames.values().any(|f| f.key));
        }
        let mut nacks = Vec::new();
        let mut seq = next as i64;
        while seq <= self.newest {
            let s = seq as u32;
            seq += 1;
            if !self.frames.contains_key(&s) {
                if self.frames.len() >= MAX_FRAMES {
                    break;
                }
                self.frames.insert(s, Frame::default()); // none of it came, but newer ones did
            }
            let newest = self.newest;
            let f = self.frames.get_mut(&s).unwrap();
            if f.complete() {
                continue;
            }
            f.notice(now);
            // Still worth repairing: its pieces are often here before the keyframe is
            self.stuck |= s == next && now - f.noticed.unwrap() >= GIVE_UP_S;
            let mut patience = if (s as i64) < newest || f.has_hole() { NACK_AFTER_S } else { tail };
            if f.asked.is_none() {
                patience += settle;
            }
            if f.due(now, patience, again) {
                nacks.push((s, f.ask(now)));
            }
        }
        (nacks, self.stuck)
    }

    fn forget_before(&mut self, seq: u32) {
        let kept = self.frames.split_off(&seq);
        let gone = std::mem::replace(&mut self.frames, kept);
        self.held -= gone.values().map(Frame::bytes).sum::<usize>();
        for f in gone.into_values() {
            self.recycle(f);
        }
    }

    fn recycle(&mut self, f: Frame) {
        let room = MAX_SPARE.saturating_sub(self.spare.len());
        self.spare.extend(f.parts.into_values().chain(f.spares.into_values()).take(room));
    }
}

/// What got through so far, for the phone's Dynamic: counts that only grow (wrapping at 32 bits).
pub fn report(received: u64, highest: i64, frames: &Reassembler, now: f64) -> Vec<u8> {
    let since: u16 = if frames.whole < 0 { 0xFFFF } else { ((now - frames.whole_at) * 1000.0).clamp(0.0, 65535.0) as u16 };
    let mut out = vec![REPORT];
    out.extend((received as u32).to_be_bytes());
    out.extend((highest.max(0) as u32).to_be_bytes());
    out.extend((frames.bytes as u32).to_be_bytes());
    out.extend((((now * 1000.0) as i64) as u32).to_be_bytes());
    out.extend((frames.whole as u32).to_be_bytes());
    out.extend(since.to_be_bytes());
    out.extend((frames.dropped as u16).to_be_bytes());
    out
}

/// A NACK's body: the frame then up to 400 missing pieces.
pub fn nack(seq: u32, missing: &[u16]) -> Vec<u8> {
    let mut body = vec![NACK];
    body.extend(seq.to_be_bytes());
    for i in missing.iter().take(400) {
        body.extend(i.to_be_bytes());
    }
    body
}

/// A timer that has never fired, so the first one is due at once.
const NEVER: f64 = f64::NEG_INFINITY;

fn due(now: f64, last: f64, every: f64) -> bool {
    now - last >= every
}

fn clock(origin: Instant) -> f64 {
    origin.elapsed().as_secs_f64()
}

// How many times this thread entered the wait for the socket, for tests
#[cfg(test)]
thread_local! {
    static READINESS_WAITS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// What both sides know once the phone agreed to send over UDP.
pub(crate) struct Session {
    pub sock: UdpSocket,
    /// The session's HTTP response: closing it ends the phone's side too.
    pub response: crate::https::Response,
    pub phone: SocketAddr,
    pub seal_in: Seal,
    pub seal_out: Seal,
}

/// Opens a socket and asks url (a /v1/....udp) to send to it.
pub(crate) fn open_session(url: &str, auth: &PhoneAuth, timeout: Duration, receive_buffer: usize, watch: &dyn Fn(Aborter)) -> Result<Session, Error> {
    let bad = |why: &str| Error::Bad(why.into());
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| bad(&e.to_string()))?;
    set_receive_buffer(&sock, receive_buffer);
    sock.set_nonblocking(true).map_err(|e| bad(&e.to_string()))?;
    let port = sock.local_addr().map_err(|e| bad(&e.to_string()))?.port();
    let mut response = auth.open(Request::get(&format!("{url}?port={port}"), timeout).watched(watch))?;
    // Dropping the response on the way out closes it: the phone holds the session (and a stream slot) while it's open
    if !response.content_type().contains("application/x-telescope-udp") {
        return Err(bad("not a UDP session"));
    }
    let line = response.readline(4096)?;
    let hello: Value = serde_json::from_slice(&line).map_err(|e| bad(&e.to_string()))?;
    let key = hello.get("key").and_then(Value::as_str)
        .and_then(|k| base64::engine::general_purpose::STANDARD.decode(k).ok()).ok_or_else(|| bad("no key"))?;
    let phone_port = hello.get("port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok()).ok_or_else(|| bad("no port"))?;
    let host = Url::parse(url)?.host;
    let ip: std::net::IpAddr = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), phone_port)).ok()
        .and_then(|mut a| a.next()).map(|a| a.ip()).ok_or_else(|| bad("no address"))?;
    let seal = |direction| Seal::new(&key, direction).map_err(|e| bad(&e));
    Ok(Session { sock, response, phone: SocketAddr::new(ip, phone_port), seal_in: seal(TO_DESKTOP)?, seal_out: seal(TO_PHONE)? })
}

/// The session over UDP while it lasts.
struct Udp {
    sock: UdpSocket,
    /// The session's HTTP response: closing it ends the phone's side too.
    _response: Option<crate::https::Response>,
    phone: SocketAddr,
    seal_in: Seal,
    seal_out: Seal,
    frames: Reassembler,
    opened_at: f64,
    received: u64,
    last_hello: f64,
    last_report: f64,
    last_key_ask: f64,
    /// The reader made a picture from what came over it (Python's _decoded_any).
    decoded_any: Arc<AtomicBool>,
    /// Frames skipped when the reassembler resynced on a keyframe, for the reader to count as arrived.
    skipped: Arc<AtomicU32>,
    /// When the phone's last datagram came.
    heard: f64,
    /// The address in the URL it was opened with.
    opened_host: String,
    /// What goes out a second time, and when.
    again: VecDeque<(f64, Vec<u8>)>,
}

impl Drop for Udp {
    fn drop(&mut self) {
        MOVED.lock().unwrap().remove(&self.opened_host);
        if self.decoded_any.load(Ordering::SeqCst) {
            HAD_NONE.mark(&self.opened_host);
        }
        self.send(&[BYE]); // lost, the phone's side ends once it has been quiet for a while
    }
}

impl Udp {
    fn send(&mut self, plain: &[u8]) {
        let sealed = self.seal_out.seal(plain);
        let _ = self.sock.send_to(&sealed, self.phone);
    }

    /// Sends it, and once more a little later on a link that loses datagrams.
    fn tell(&mut self, plain: Vec<u8>, now: f64) {
        self.send(&plain);
        if recent(self.frames.spare_at, now) {
            self.again.push_back((now + TWICE_AFTER_S, plain));
        }
    }

    fn tell_again(&mut self, now: f64) {
        while self.again.front().is_some_and(|(at, _)| *at <= now) {
            let (_, plain) = self.again.pop_front().unwrap();
            self.send(&plain);
        }
    }

    fn hello(&mut self, now: f64, force: bool) {
        let quiet = self.received > 0 && now - self.heard >= QUIET_S;
        if force || now - self.last_hello >= if quiet { KNOCK_S } else { HELLO_S } {
            self.last_hello = now;
            self.send(if quiet { &[HELLO, KNOCK] } else { &[HELLO] });
        }
    }

    fn report(&mut self, now: f64) {
        if due(now, self.last_report, REPORT_S) {
            self.last_report = now;
            let body = report(self.received, self.seal_in.highest(), &self.frames, now);
            self.tell(body, now);
        }
    }

    /// How long to wait for a datagram before the timers get a look: short while pieces are missing (their NACKs are timed in milliseconds), long otherwise.
    fn patience(&self) -> Duration {
        Duration::from_millis(if self.frames.frames_held() > 0 || !self.again.is_empty() { 2 } else { 20 })
    }

    fn receive(&mut self, origin: Instant) {
        let mut buf = [0u8; 2048];
        let mut waited = false;
        // The socket never blocks: a wait is one poll, which wakes for the first datagram, and the rest are read as they sit
        for _ in 0..256 {
            let (n, addr) = match self.sock.recv_from(&mut buf) {
                Ok(got) => {
                    waited = true;
                    got
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && !waited => {
                    waited = true;
                    #[cfg(test)]
                    READINESS_WAITS.with(|n| n.set(n.get() + 1));
                    if !crate::net::wait_readable(&self.sock, self.patience()) {
                        break;
                    }
                    continue;
                }
                Err(_) => break,
            };
            let before = self.seal_in.highest();
            if let Some(plain) = self.seal_in.open_in_place(&mut buf[..n]) {
                self.received += 1;
                self.heard = clock(origin);
                self.frames.add(plain, self.heard);
                // The phone's port as a NAT on the way sees it, or its address on another network. Only the newest says where it is now
                if self.seal_in.highest() > before && addr != self.phone {
                    let moved = addr.ip() != self.phone.ip();
                    self.phone = addr;
                    if moved {
                        log::info!("The phone's video comes from another address now");
                        MOVED.lock().unwrap().insert(self.opened_host.clone(), addr.ip());
                        self.send(&[HELLO, KNOCK]); // the ones before went to the old address
                    }
                }
            }
        }
    }

    /// The next whole frame in order, if one is waiting.
    fn take(&mut self, now: f64) -> Option<Packet> {
        let (data, frames) = self.frames.take(now)?;
        self.skipped.fetch_add(frames - 1, Ordering::Relaxed);
        Some(Packet { data, time_ns: telescope_core::time::monotonic_ns() })
    }

    fn chase(&mut self, now: f64) {
        let (nacks, want_key) = self.frames.chase(now);
        for (seq, missing) in nacks {
            self.tell(nack(seq, &missing), now);
        }
        if want_key && due(now, self.last_key_ask, KEY_ASK_S) {
            self.last_key_ask = now;
            self.tell(vec![KEYFRAME], now);
        }
    }
}

/// /v1/video.udp, or /v1/video.h264 once UDP didn't work out.
pub struct UdpFeed {
    url: String,
    auth: PhoneAuth,
    timeout: Duration,
    origin: Instant,
    udp: Option<Udp>,
    tcp: Option<H264Feed>,
    pub fell_back: bool,
    stop: StopHandle,
    /// How long the first datagram may take, and frames that arrive to make a picture, before UDP gives up.
    first_frame_s: f64,
    first_decode_s: f64,
    /// Where UDP brought nothing, until TCP's first read says whose fault that was.
    doubted: Option<Vec<String>>,
}

impl UdpFeed {
    pub fn open(url: &str, auth: &PhoneAuth, timeout: Duration, stop: StopHandle) -> Result<UdpFeed, String> {
        let mut feed = UdpFeed { url: url.to_string(), auth: auth.clone(), timeout, origin: Instant::now(), udp: None, tcp: None,
                                 fell_back: false, stop, first_frame_s: FIRST_FRAME_S, first_decode_s: FIRST_DECODE_S, doubted: None };
        let host = Url::hostname(url).unwrap_or_default();
        if !udp_failed(&host) {
            match feed.open_udp() {
                Ok(()) => return Ok(feed),
                // A phone that is away says nothing about UDP, and TCP would keep the stream if it came back right now
                Err(e) if e.unreachable() => return Err(e.to_string()),
                Err(e) => log::info!("UDP video didn't start ({e}); using TCP"),
            }
        }
        feed.fall_back()?;
        Ok(feed)
    }

    pub fn tcp_url(&self) -> String {
        match self.url.strip_suffix(".udp") {
            Some(base) => format!("{base}.h264"),
            None => self.url.replacen(".udp?", ".h264?", 1),
        }
    }

    fn open_udp(&mut self) -> Result<(), Error> {
        let watch = |a: Aborter| self.stop.watch(a);
        let Session { sock, response, phone, seal_in, seal_out } = open_session(&self.url, &self.auth, self.timeout, RECEIVE_BUFFER, &watch)?;
        let host = Url::hostname(&self.url).unwrap_or_default();
        let now = clock(self.origin);
        let mut udp = Udp { sock, _response: Some(response), phone, seal_in, seal_out, frames: Reassembler::new(), opened_at: now, received: 0,
                            last_hello: 0.0, last_report: NEVER, last_key_ask: NEVER, decoded_any: Arc::new(AtomicBool::new(false)),
                            skipped: Arc::new(AtomicU32::new(0)), heard: now, opened_host: host, again: VecDeque::new() };
        udp.hello(now, true);
        self.udp = Some(udp);
        telescope_core::stats::note_transport(telescope_core::stats::Transport::Udp); // a feed before this one may have ended on TCP
        Ok(())
    }

    fn fall_back(&mut self) -> Result<(), String> {
        self.udp = None;
        telescope_core::stats::note_transport(telescope_core::stats::Transport::Tcp);
        if !self.fell_back {
            self.fell_back = true;
            log::info!("UDP video fell back to TCP");
        }
        self.tcp = Some(H264Feed::open(&self.tcp_url(), &self.auth, self.timeout, self.stop.clone())?);
        Ok(())
    }
}

/// Asks for a receive buffer of `bytes` (SO_RCVBUF), so a keyframe's burst of datagrams waits in it while the thread is elsewhere. The system may
/// give less (Linux caps it at net.core.rmem_max) and Windows' default is far smaller than a keyframe; what it gave is read back for the log.
fn set_receive_buffer(sock: &UdpSocket, bytes: usize) {
    let sock = socket2::SockRef::from(sock);
    if let Err(e) = sock.set_recv_buffer_size(bytes) {
        log::debug!("UDP video: couldn't ask for a {bytes} byte receive buffer ({e})");
    }
    if let Ok(got) = sock.recv_buffer_size() {
        log::debug!("UDP video: receive buffer is {got} bytes");
    }
}

impl VideoFeed for UdpFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        if let Some(tcp) = self.tcp.as_mut() {
            let read = tcp.read();
            if let Some(hosts) = self.doubted.take() {
                if read.is_err() {
                    hosts.iter().for_each(|host| HAD_NONE.mark(host));
                } else if hosts.iter().any(|host| HAD_NONE.take(host)) {
                    log::info!("UDP isn't blocked, the phone had no picture to send until now: its video goes back to UDP");
                    return Err(FeedEnd::Closed);
                } else {
                    // TCP brings pictures and UDP didn't: likely a firewall, so don't wait for it again
                    hosts.iter().for_each(|host| VIDEO_FAILED.mark(host));
                }
            }
            return read;
        }
        let origin = self.origin;
        let began = clock(origin);
        loop {
            if self.stop.stopped() {
                return Err(FeedEnd::Stopped);
            }
            let Some(udp) = self.udp.as_mut() else { return Err(FeedEnd::Closed) };
            let now = clock(origin);
            let limit = if udp.received > 0 { self.first_decode_s } else { self.first_frame_s };
            if !udp.decoded_any.load(Ordering::SeqCst) && now - udp.opened_at > limit {
                let hosts = Url::hostname(&self.url).into_iter().chain([udp.phone.ip().to_string()]).collect();
                self.fall_back().map_err(FeedEnd::Error)?;
                self.doubted = Some(hosts);
                return self.read();
            }
            // Opening it again over the same bad link takes longer than going on, so only silence ends it
            if (now - udp.heard > SILENT_S || now - began > NO_PICTURE_S) && udp.decoded_any.load(Ordering::SeqCst) {
                return Err(FeedEnd::Closed);
            }
            udp.hello(now, false);
            udp.report(now);
            udp.tell_again(now);
            // A picture that came whole with the last datagrams goes out before waiting for any more
            if let Some(packet) = udp.take(now) {
                return Ok(packet);
            }
            udp.receive(origin);
            if let Some(packet) = udp.take(clock(origin)) {
                return Ok(packet);
            }
            udp.chase(now);
        }
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(self.stop.clone())
    }

    fn decoded(&mut self) {
        if let Some(udp) = self.udp.as_mut() {
            udp.decoded_any.store(true, Ordering::SeqCst);
        }
    }

    fn decoded_flag(&self) -> Option<Arc<AtomicBool>> {
        self.udp.as_ref().map(|u| u.decoded_any.clone())
    }

    fn skipped_frames(&self) -> Option<Arc<AtomicU32>> {
        self.udp.as_ref().map(|u| u.skipped.clone())
    }

    // Once it has fallen back to TCP, what it reads is the H.264 byte stream's slices
    fn packetized(&self) -> bool {
        self.tcp.is_none()
    }

    fn request_keyframe(&mut self) -> bool {
        let Some(udp) = self.udp.as_mut() else { return self.tcp.as_mut().is_some_and(|tcp| tcp.request_keyframe()) };
        let now = clock(self.origin);
        // Shares the chase's pacing, so the two together never ask more often than KEY_ASK_S
        if due(now, udp.last_key_ask, KEY_ASK_S) {
            udp.last_key_ask = now;
            udp.send(&[KEYFRAME]);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    const KEY: [u8; 32] = {
        let mut k = [0u8; 32];
        let mut i = 0;
        while i < 32 {
            k[i] = i as u8;
            i += 1;
        }
        k
    };

    fn fragments(seq: u32, data: &[u8], key: bool, size: usize) -> Vec<Vec<u8>> {
        let count = data.len().div_ceil(size).max(1);
        (0..count).map(|i| {
            let end = ((i + 1) * size).min(data.len());
            [header(seq, i as u16, count as u16, key as u8).to_vec(), data[(i * size).min(data.len())..end].to_vec()].concat()
        }).collect()
    }

    #[test]
    fn seals_exactly_like_the_phone() {
        // The same vector is in the phone's UdpVideoTest.kt
        let mut seal = Seal::new(&KEY, TO_DESKTOP).unwrap();
        for _ in 0..5 {
            seal.seal(b"");
        }
        let hex: String = seal.seal(b"telescope").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "00000000000000055e76b1e3a4fb9044e263c4c95177c93d06d25e7b83374ba48c");
    }

    #[test]
    fn opens_once_and_nothing_forged_or_from_the_other_direction() {
        let (mut phone, mut desktop) = (Seal::new(&KEY, TO_DESKTOP).unwrap(), Seal::new(&KEY, TO_DESKTOP).unwrap());
        let (a, b) = (phone.seal(b"a"), phone.seal(b"b"));
        assert_eq!(desktop.open(&b).as_deref(), Some(&b"b"[..]));
        assert_eq!(desktop.open(&a).as_deref(), Some(&b"a"[..]));
        assert_eq!(desktop.open(&a), None);
        let mut damaged = b.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert_eq!(desktop.open(&damaged), None);
        assert_eq!(Seal::new(&KEY, TO_PHONE).unwrap().open(&phone.seal(b"c")), None);
        assert_eq!(Seal::new(&[0; 32], TO_DESKTOP).unwrap().open(&phone.seal(b"d")), None);
    }

    #[test]
    fn frames_come_out_whole_and_in_order_whatever_order_the_pieces_came_in() {
        let mut r = Reassembler::new();
        let mut pieces = fragments(0, &[b'K'; 25], true, 10);
        pieces.extend(fragments(1, &[b'P'; 15], false, 10));
        for p in pieces.iter().rev() {
            r.add(p, 0.0);
        }
        assert_eq!(r.take(0.0), Some((vec![b'K'; 25], 1)));
        assert_eq!(r.take(0.0), Some((vec![b'P'; 15], 1)));
        assert_eq!(r.take(0.0), None);
    }

    #[test]
    fn a_lost_piece_is_asked_for_and_the_frame_waits_for_it() {
        let mut r = Reassembler::new();
        for p in fragments(0, &[b'K'; 10], true, 10) {
            r.add(&p, 0.0);
        }
        assert!(r.take(0.0).is_some());
        let one = fragments(1, &[b'P'; 30], false, 10);
        for p in [&one[0], &one[2]].into_iter().chain(&fragments(2, &[b'Q'; 10], false, 10)) {
            r.add(p, 0.0);
        }
        assert_eq!(r.take(0.0), None);
        assert_eq!(r.chase(0.001), (vec![], false));
        assert_eq!(r.chase(NACK_AFTER_S), (vec![(1, vec![1])], false));
        assert_eq!(r.chase(NACK_AFTER_S + 0.001), (vec![], false));
        r.add(&one[1], 0.01);
        assert_eq!(r.take(0.0), Some((vec![b'P'; 30], 1)));
        assert_eq!(r.take(0.0), Some((vec![b'Q'; 10], 1)));
    }

    #[test]
    fn a_whole_frame_lost_is_asked_for_in_full() {
        let mut r = Reassembler::new();
        for p in fragments(0, b"K", true, 10).into_iter().chain(fragments(2, b"Q", false, 10)) {
            r.add(&p, 0.0);
        }
        r.take(0.0);
        r.chase(0.0);
        assert_eq!(r.chase(NACK_AFTER_S), (vec![(1, vec![])], false));
    }

    /// The phone's spare data for a frame (UdpWire.writeSpare).
    fn spares(seq: u32, data: &[u8], key: bool, size: usize, groups: u16) -> Vec<Vec<u8>> {
        let pieces: Vec<&[u8]> = data.chunks(size).collect();
        (0..groups).map(|g| {
            let of: Vec<_> = pieces.iter().skip(g as usize).step_by(groups as usize).collect();
            let (mut len, mut sum) = (0u16, vec![0u8; of.iter().map(|p| p.len()).max().unwrap()]);
            for p in of {
                len ^= p.len() as u16;
                sum.iter_mut().zip(p.iter()).for_each(|(a, b)| *a ^= b);
            }
            [&header(seq, g, pieces.len() as u16, key as u8 | FLAG_SPARE)[..], &groups.to_be_bytes(), &len.to_be_bytes(), &sum].concat()
        }).collect()
    }

    #[test]
    fn lost_pieces_are_made_from_spare_data_whatever_comes_first() {
        let data: Vec<u8> = (0..95u8).collect();
        for groups in [1, 3, 10] {
            for lost in 0..10usize {
                let mut r = Reassembler::new();
                let mut sent = fragments(0, &data, true, 10);
                // As many pieces in a row as there are groups
                sent = sent.into_iter().enumerate().filter(|(i, _)| *i < lost || *i >= lost + groups as usize).map(|(_, p)| p).collect();
                sent.extend(spares(0, &data, true, 10, groups));
                if lost % 2 == 1 {
                    sent.reverse();
                }
                for p in &sent {
                    r.add(p, 0.0);
                }
                assert_eq!(r.held_bytes(), r.frames.values().map(Frame::bytes).sum::<usize>());
                assert_eq!(r.bytes, data.len() as u64);
                assert_eq!(r.take(0.0), Some((data.clone(), 1)), "{groups} groups, {lost} lost");
                assert_eq!(r.held_bytes(), 0);
            }
        }
    }

    #[test]
    fn spare_data_that_makes_no_sense_is_ignored() {
        let mut r = Reassembler::new();
        let good = &spares(0, &[7; 40], true, 10, 2)[0];
        let mut no_groups = good.clone();
        no_groups[HEADER_LEN..HEADER_LEN + 2].copy_from_slice(&[0, 0]);
        let mut too_many = good.clone();
        too_many[HEADER_LEN..HEADER_LEN + 2].copy_from_slice(&[0xFF, 0xFF]);
        for p in [&good[..HEADER_LEN], &good[..HEADER_LEN + SPARE_HEADER], &no_groups, &too_many] {
            r.add(p, 0.0);
        }
        assert_eq!((r.frames_held(), r.held_bytes()), (0, 0));
        // A length its bytes can't have
        let mut long = spares(0, &[7; 10], true, 10, 1)[0].clone();
        long[HEADER_LEN + 2] = 0xFF;
        r.add(&long, 0.0);
        assert_eq!(r.take(0.0), None);
    }

    #[test]
    fn a_whole_keyframe_passes_over_a_frame_that_is_stuck() {
        let mut r = Reassembler::new();
        r.add(&fragments(0, b"K", true, 10)[0], 0.0);
        assert!(r.take(0.0).is_some_and(|(data, _)| data == b"K"));
        r.add(&fragments(2, b"K2", true, 10)[0], 0.0);
        r.chase(0.0);
        assert_eq!(r.take(PASS_OVER_S / 2.0), None, "it may only be late");
        assert_eq!(r.take(PASS_OVER_S), Some((b"K2".to_vec(), 1)));
        assert_eq!(r.dropped, 1);
    }

    #[test]
    fn after_an_outage_a_keyframe_is_asked_for_at_once_instead_of_every_lost_frame() {
        let mut r = Reassembler::new();
        for p in fragments(0, b"K", true, 10) {
            r.add(&p, 0.0);
        }
        r.take(0.0);
        for p in fragments(OUTAGE_FRAMES as u32 + 1, b"Q", false, 10) {
            r.add(&p, 1.0);
        }
        assert_eq!(r.chase(1.0), (vec![], true));
        for p in fragments(OUTAGE_FRAMES as u32 + 2, b"K2", true, 10) {
            r.add(&p, 1.1);
        }
        assert!(r.take(1.1).is_some_and(|(data, _)| data == b"K2"));
    }

    fn opened(sock: UdpSocket, phone: SocketAddr, host: &str) -> Udp {
        sock.set_nonblocking(true).unwrap();
        Udp { sock, _response: None, phone, seal_in: Seal::new(&KEY, TO_DESKTOP).unwrap(), seal_out: Seal::new(&KEY, TO_PHONE).unwrap(), frames: Reassembler::new(),
              opened_at: 0.0, received: 0, last_hello: 0.0, last_report: NEVER, last_key_ask: NEVER, decoded_any: Arc::default(), skipped: Arc::default(), heard: 0.0,
              opened_host: host.into(), again: VecDeque::new() }
    }

    #[test]
    fn what_the_phone_is_told_goes_twice_only_while_the_link_loses_datagrams() {
        let (desk, phone) = (UdpSocket::bind("127.0.0.1:0").unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap());
        phone.set_nonblocking(true).unwrap();
        let mut udp = opened(desk, phone.local_addr().unwrap(), "told twice");
        let told = || std::iter::from_fn(|| crate::net::recv_within(&phone, &mut [0; 2048], Duration::from_millis(200)).ok()).count();
        udp.report(1.0);
        udp.tell_again(1.0 + TWICE_AFTER_S);
        assert_eq!(told(), 1);
        udp.frames.add(&spares(0, &[7; 40], true, 10, 2)[0], 2.0);
        udp.report(2.0);
        udp.tell_again(2.0 + TWICE_AFTER_S / 2.0);
        assert_eq!(told(), 1);
        udp.tell_again(2.0 + TWICE_AFTER_S);
        assert_eq!(told(), 1);
    }

    #[cfg(not(target_os = "macos"))] // which has no second loopback address
    #[test]
    fn the_phone_is_followed_to_a_new_address_and_an_old_datagram_does_not_move_it_back() {
        let origin = Instant::now();
        let (desk, old, new) = (UdpSocket::bind("0.0.0.0:0").unwrap(), UdpSocket::bind("127.0.0.1:0").unwrap(), UdpSocket::bind("127.0.0.2:0").unwrap());
        let to = ("127.0.0.1", desk.local_addr().unwrap().port());
        let mut udp = opened(desk, old.local_addr().unwrap(), "followed");
        let mut phone = Seal::new(&KEY, TO_DESKTOP).unwrap();
        let sealed: Vec<_> = (0..3).map(|i| phone.seal(&fragments(i, b"x", i == 0, 10)[0])).collect();
        for (sock, datagram, at) in [(&old, &sealed[0], &old), (&new, &sealed[2], &new), (&old, &sealed[1], &new)] {
            sock.send_to(datagram, to).unwrap();
            udp.receive(origin);
            assert_eq!(udp.phone, at.local_addr().unwrap());
        }
        assert_eq!(udp.received, 3);
        assert_eq!(moved("followed"), Some(new.local_addr().unwrap().ip()));
        new.send_to(b"not from the phone at all, just long enough", to).unwrap();
        udp.receive(origin);
        assert_eq!(udp.received, 3);
    }

    #[test]
    fn a_frame_that_never_comes_freezes_until_a_keyframe() {
        let mut r = Reassembler::new();
        for p in fragments(0, b"K", true, 10).into_iter().chain(fragments(2, b"Q", false, 10)) {
            r.add(&p, 0.0);
        }
        r.take(0.0);
        r.chase(0.0);
        assert_eq!(r.chase(GIVE_UP_S), (vec![(1, vec![])], true));
        for p in fragments(3, b"R", false, 10) {
            r.add(&p, 0.0);
        }
        assert_eq!(r.take(GIVE_UP_S), None);
        for p in fragments(4, b"K2", true, 10) {
            r.add(&p, 0.0);
        }
        assert_eq!(r.take(GIVE_UP_S), Some((b"K2".to_vec(), 3)));
        assert_eq!(r.dropped, 1);
        assert_eq!(r.chase(1000.0), (vec![], false));
    }

    #[test]
    fn pieces_that_come_after_giving_up_still_beat_the_keyframe() {
        let mut r = Reassembler::new();
        for p in fragments(0, b"K", true, 10).into_iter().chain(fragments(2, b"Q", false, 10)) {
            r.add(&p, 0.0);
        }
        r.take(0.0);
        r.chase(0.0);
        assert!(r.chase(GIVE_UP_S).1);
        r.add(&fragments(1, b"P", false, 10)[0], 0.3);
        assert_eq!((r.take(0.0), r.take(0.0)), (Some((b"P".to_vec(), 1)), Some((b"Q".to_vec(), 1))));
        assert_eq!((r.dropped, r.chase(0.31)), (0, (vec![], false)));
    }

    #[test]
    fn the_end_of_the_newest_frame_is_asked_for_once_it_has_been_quiet() {
        let mut r = Reassembler::new();
        r.add(&fragments(0, b"K", true, 10)[0], 0.0);
        r.take(0.0);
        let one = fragments(1, &[b'P'; 30], false, 10);
        r.add(&one[0], 0.1);
        r.add(&one[1], 0.101);
        assert_eq!(r.chase(0.105), (vec![], false));
        assert_eq!(r.chase(0.102 + TAIL_AFTER_S), (vec![(1, vec![2])], false));
    }

    #[test]
    fn a_lost_piece_gets_the_time_its_second_copy_takes_before_it_is_asked_for() {
        for (groups, twice) in [(4, true), (1, false)] {
            let mut r = Reassembler::new();
            r.add(&fragments(0, b"K", true, 10)[0], 0.0);
            r.take(0.0);
            let one = fragments(1, &[7; 40], false, 10);
            for p in [&spares(1, &[7; 40], false, 10, groups)[0], &one[0], &one[3]] {
                r.add(p, 0.2);
            }
            assert_eq!(r.chase(0.2), (vec![], false));
            assert_eq!(r.chase(0.201 + NACK_AFTER_S).0.is_empty(), twice);
            assert_eq!(r.chase(0.201 + NACK_AFTER_S + SETTLE_S).0.is_empty(), !twice);
        }
    }

    #[test]
    fn asking_again_follows_how_long_answers_take() {
        let mut trip = Trip::default();
        assert_eq!(trip.again(false), NACK_AGAIN_S);
        for i in 0..40 {
            trip.answered(i as f64 + 0.005, i as f64, i as f64);
        }
        assert_eq!(trip.again(false), NACK_AGAIN_MIN_S);
        for i in 0..40 {
            trip.answered(i as f64 + 0.2, i as f64, i as f64);
        }
        assert!((0.2..NACK_AGAIN_MAX_S).contains(&trip.again(false)), "{}", trip.again(false));
    }

    #[test]
    fn answers_that_get_lost_do_not_make_the_next_ones_wait_longer() {
        let mut r = Reassembler::new();
        r.add(&fragments(0, b"K", true, 10)[0], 0.0);
        r.take(0.0);
        for i in 1..60u32 {
            let (at, one) = (i as f64 * 0.1, fragments(i, &[7; 40], false, 10));
            r.add(&spares(i, &[7; 40], false, 10, 1)[0], at);
            r.add(&one[0], at);
            r.add(&one[3], at);
            // Answers take 5 ms, and every other time the first four get lost
            let (mut t, mut asked, mut answer) = (at, 0, f64::MAX);
            while t < answer {
                t += 0.001;
                asked += r.chase(t).0.len();
                if asked == if i % 2 == 0 { 5 } else { 1 } && answer == f64::MAX {
                    answer = t + 0.005;
                }
            }
            r.add(&one[1], t);
            r.add(&one[2], t);
            assert!(r.take(t).is_some());
        }
        assert_eq!(r.trip.again(true), NACK_AGAIN_MIN_S);
    }

    #[test]
    fn a_partial_first_keyframe_is_repaired_without_asking_for_another() {
        let mut r = Reassembler::new();
        let data = b"keyframe".repeat(100);
        let pieces = fragments(0, &data, true, 200);
        for p in &pieces[..pieces.len() - 1] {
            r.add(p, 0.0);
        }
        assert_eq!(r.chase(0.001), (vec![], false));
        assert_eq!(r.chase(0.02), (vec![(0, vec![pieces.len() as u16 - 1])], false));
        r.add(pieces.last().unwrap(), 0.0);
        assert_eq!(r.take(0.0), Some((data, 1)));
    }

    #[test]
    fn a_frame_declaring_too_many_pieces_is_dropped() {
        let mut r = Reassembler::new();
        let mut p = header(0, 0, (MAX_PARTS + 1) as u16, FLAG_KEY).to_vec();
        p.extend_from_slice(b"x");
        r.add(&p, 0.0);
        assert_eq!(r.frames_held(), 0);
        assert_eq!(r.held_bytes(), 0);
        let mut p = header(1, 0, MAX_PARTS as u16, 0).to_vec();
        p.extend_from_slice(b"x");
        r.add(&p, 0.0);
        assert_eq!(r.frames_held(), 1);
    }

    #[test]
    fn a_flood_of_large_incomplete_frames_stays_under_the_byte_cap() {
        let mut r = Reassembler::new();
        let big = vec![0u8; 1024 * 1024];
        for seq in 0..200u32 {
            let mut p = header(seq, 0, 2, (seq % 50 == 0) as u8).to_vec();
            p.extend_from_slice(&big);
            r.add(&p, 0.0);
            assert!(r.held_bytes() <= MAX_HELD_BYTES, "held {} after frame {seq}", r.held_bytes());
            assert_eq!(r.held_bytes(), r.frames.values().map(Frame::bytes).sum::<usize>());
        }
        let key = fragments(1000, b"fresh keyframe", true, 10);
        for p in &key {
            r.add(p, 0.0);
        }
        assert!(r.take(0.0).is_some_and(|(data, _)| data == b"fresh keyframe"));
        assert_eq!(r.held_bytes(), r.frames.values().map(Frame::bytes).sum::<usize>());
        let next = fragments(1001, b"delta", false, 10);
        r.add(&next[0], 0.0);
        assert_eq!(r.take(0.0), Some((b"delta".to_vec(), 1)));
    }

    #[test]
    fn the_byte_total_follows_frames_that_complete_expire_or_repeat() {
        let mut r = Reassembler::new();
        let pieces = fragments(0, &[7u8; 50], true, 10);
        r.add(&pieces[0], 0.0);
        r.add(&pieces[0], 0.0);
        assert_eq!(r.held_bytes(), 10);
        for p in &pieces[1..] {
            r.add(p, 0.0);
        }
        assert_eq!(r.held_bytes(), 50);
        assert!(r.take(0.0).is_some());
        assert_eq!(r.held_bytes(), 0);
        r.add(&fragments(1, &[1u8; 30], false, 10)[0], 0.0);
        r.add(&fragments(2, &[1u8; 30], false, 10)[0], 0.0);
        assert_eq!(r.held_bytes(), 20);
        r.chase(0.0);
        r.chase(GIVE_UP_S + 0.1);
        assert_eq!(r.held_bytes(), r.frames.values().map(Frame::bytes).sum::<usize>());
    }

    #[test]
    fn a_keyframe_that_was_shown_doesnt_come_back_while_a_new_one_is_awaited() {
        let mut r = Reassembler::new();
        let shown = fragments(0, b"K", true, 10);
        r.add(&shown[0], 0.0);
        assert_eq!(r.take(0.0), Some((b"K".to_vec(), 1)));
        // Frame 1 never comes, too many pile up behind it, and half a keyframe makes room for itself
        for seq in 2..2 + MAX_FRAMES as u32 {
            r.add(&fragments(seq, b"P", false, 10)[0], 0.0);
        }
        let fresh = fragments(500, b"A new keyframe", true, 10);
        r.add(&fresh[0], 0.0);
        r.add(&shown[0], 0.0);
        assert_eq!(r.take(0.0), None, "the old one, whose pieces were sent twice");
        r.add(&fresh[1], 0.0);
        assert_eq!(r.take(0.0).map(|(data, _)| data), Some(b"A new keyframe".to_vec()));
    }

    #[test]
    fn a_keyframe_can_replace_a_full_backlog() {
        let mut r = Reassembler::new();
        for seq in 0..MAX_FRAMES as u32 {
            r.add(&fragments(seq, b"p", false, 10)[0], 0.0);
        }
        r.add(&fragments(MAX_FRAMES as u32, b"key", true, 10)[0], 0.0);
        assert!(r.take(0.0).is_some());
        assert_eq!(r.frames_held(), 0);
    }

    #[test]
    fn a_large_keyframe_is_not_discarded_while_it_is_still_arriving() {
        for established in [false, true] {
            let mut r = Reassembler::new();
            if established {
                r.add(&fragments(0, b"first", true, 10)[0], 0.0);
                assert_eq!(r.take(0.0), Some((b"first".to_vec(), 1)));
            }
            let pieces = fragments(established as u32, &[b'K'; 80], true, 10);
            for (i, p) in pieces.iter().enumerate() {
                r.add(p, 0.0);
                assert!(!r.chase(i as f64 * 0.1).1);
            }
            assert_eq!(r.take(0.0), Some((vec![b'K'; 80], 1)));
        }
    }

    #[test]
    fn a_keyframe_that_stops_progressing_still_times_out() {
        for established in [false, true] {
            let mut r = Reassembler::new();
            if established {
                r.add(&fragments(0, b"first", true, 10)[0], 0.0);
                r.take(0.0);
            }
            let piece = fragments(established as u32, &[b'K'; 80], true, 10)[0].clone();
            r.add(&piece, 0.0);
            r.chase(0.0);
            r.add(&piece, 0.0); // a duplicate isn't progress
            assert!(r.chase(GIVE_UP_S + 0.01).1);
        }
    }

    /// Pieces lost, late, twice, damaged in their header and with silences in between, on a clock that jumps ahead now and then.
    #[test]
    fn whatever_the_link_does_the_frames_come_out_in_order_and_nothing_panics() {
        for seed in 1..=60u64 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut roll = move |below: u64| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state % below
            };
            let (mut r, mut now, mut seq) = (Reassembler::new(), 0.0f64, roll(1000) as u32);
            let (mut late, mut shown) = (Vec::<Vec<u8>>::new(), None::<u32>);
            let mut sent = std::collections::VecDeque::<(u32, Vec<Vec<u8>>)>::new();
            let loss = roll(60);
            // A damaged header can pass one piece off as another, and what's in the frame then says nothing about the order
            let damaged = seed % 2 == 0;
            for _ in 0..600 {
                let key = roll(40) == 0;
                let size = if key { 1 + roll(40_000) } else { roll(9_000) } as usize;
                let mut data = vec![seq as u8; size.max(4)];
                data[..4].copy_from_slice(&seq.to_be_bytes());
                sent.push_back((seq, fragments(seq, &data, key, 1_200)));
                // Spare data comes along half of the time, for all of the frame or a part of it
                let count = sent.back().unwrap().1.len() as u64;
                let extra = if roll(2) == 0 { spares(seq, &data, key, 1_200, 1 + roll(count) as u16) } else { Vec::new() };
                if sent.len() > 90 {
                    sent.pop_front();
                }
                for mut piece in sent.back().unwrap().1.clone().into_iter().chain(extra) {
                    match roll(100) {
                        n if n < loss => continue,
                        n if n < loss + 4 => late.push(piece),
                        n if n < loss + 6 => (0..2).for_each(|_| r.add(&piece, now)),
                        99 if damaged => {
                            let at = 4 + roll(9).min(piece.len() as u64 - 5) as usize;
                            piece[at] = roll(256) as u8;
                            piece.truncate(roll(piece.len() as u64 + 1) as usize);
                            r.add(&piece, now);
                        }
                        _ => r.add(&piece, now),
                    }
                }
                seq += if roll(200) == 0 { 1 + roll(500) as u32 } else { 1 };
                for _ in 0..1 + roll(4) {
                    now += if roll(300) == 0 { roll(20_000) } else { roll(20) } as f64 / 1000.0;
                    let (nacks, _) = r.chase(now);
                    assert!(nacks.iter().all(|(s, missing)| nack(*s, missing).len() <= 805), "seed {seed}");
                    for (wanted, missing) in nacks {
                        let Some((_, pieces)) = sent.iter().find(|(seq, _)| *seq == wanted) else { continue };
                        for (_, piece) in pieces.iter().enumerate().filter(|(i, _)| missing.is_empty() || missing.contains(&(*i as u16))) {
                            match roll(100) {
                                n if n < loss => {}
                                n if n < 80 => r.add(piece, now),
                                _ => late.push(piece.clone()),
                            }
                        }
                    }
                    if roll(8) == 0 {
                        late.drain(..).for_each(|piece| r.add(&piece, now));
                    }
                    while let Some((data, stands_for)) = r.take(now) {
                        assert!(stands_for >= 1, "seed {seed}");
                        if let Some(number) = data.first_chunk().map(|n| u32::from_be_bytes(*n)).filter(|_| !damaged) {
                            assert!(shown.is_none_or(|before| number > before), "seed {seed}: {number} after {shown:?}");
                            shown = Some(number);
                        }
                    }
                    assert_eq!(report(1, seq as i64, &r, now).len(), 25);
                }
            }
            assert!(shown.is_some() || damaged || loss > 30, "seed {seed}: nothing was shown with {loss}% lost");
        }
    }

    fn unpack(body: &[u8]) -> (u8, u32, u32, u32, u32, u32, u16, u16) {
        let u32_at = |i: usize| u32::from_be_bytes(body[i..i + 4].try_into().unwrap());
        let u16_at = |i: usize| u16::from_be_bytes(body[i..i + 2].try_into().unwrap());
        (body[0], u32_at(1), u32_at(5), u32_at(9), u32_at(13), u32_at(17), u16_at(21), u16_at(23))
    }

    #[test]
    fn a_report_packs_what_the_reassembler_saw() {
        let mut r = Reassembler::new();
        assert_eq!(unpack(&report(0, -1, &r, 1.0)), (4, 0, 0, 0, 1000, 0xFFFF_FFFF, 0xFFFF, 0));
        for p in fragments(0, &[b'x'; 30], true, 10) {
            r.add(&p, 2.0);
        }
        r.add(&fragments(0, &[b'x'; 30], true, 10)[1], 2.1);
        r.add(&fragments(1, &[b'y'; 30], false, 10)[0], 2.2);
        assert_eq!(unpack(&report(5, 6, &r, 2.25)), (4, 5, 6, 40, 2250, 0, 250, 0));
        let big = unpack(&report((1u64 << 32) + 3, (1i64 << 32) + 4, &r, 2f64.powi(32) / 1000.0 + 100.0));
        assert_eq!((big.1, big.2), (3, 4));
    }

    /// A phone serving /v1/video.udp and /v1/video.h264 the way the Python test's _Phone does.
    struct FakePhone {
        port: u16,
        nacks: Arc<AtomicU32>,
        reports: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    #[derive(Clone, Copy, Default)]
    struct Behaviour {
        loss: f64,
        refused: bool,
        silent: bool,
        slow_start: f64,
    }

    fn fake_phone(frames: Vec<(Vec<u8>, bool)>, how: Behaviour) -> FakePhone {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let nacks = Arc::new(AtomicU32::new(0));
        let reports: Arc<Mutex<Vec<Vec<u8>>>> = Arc::default();
        let (n, rep) = (nacks.clone(), reports.clone());
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let (frames, n, rep) = (frames.clone(), n.clone(), rep.clone());
                std::thread::spawn(move || serve_phone(conn, frames, how, n, rep));
            }
        });
        FakePhone { port, nacks, reports }
    }

    fn serve_phone(mut conn: std::net::TcpStream, frames: Vec<(Vec<u8>, bool)>, how: Behaviour, nacks: Arc<AtomicU32>,
                   reports: Arc<Mutex<Vec<Vec<u8>>>>) {
        use std::io::{BufRead, BufReader};
        let mut reader = BufReader::new(conn.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                break;
            }
        }
        if path.starts_with("/v1/video.h264") {
            let body: Vec<u8> = frames.iter().flat_map(|(f, _)| f.clone()).collect();
            let _ = write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: video/h264\r\nContent-Length: {}\r\n\r\n", body.len());
            let _ = conn.write_all(&body);
            return;
        }
        if how.refused {
            let _ = conn.write_all(b"HTTP/1.1 409 Conflict\r\nContent-Length: 0\r\n\r\n");
            return;
        }
        let port: u16 = path.split("port=").nth(1).unwrap().parse().unwrap();
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let (mut out, mut back) = (Seal::new(&KEY, TO_DESKTOP).unwrap(), Seal::new(&KEY, TO_PHONE).unwrap());
        let hello = format!("{{\"key\": \"{}\", \"port\": {}}}\n", base64::engine::general_purpose::STANDARD.encode(KEY), sock.local_addr().unwrap().port());
        let _ = write!(conn, "HTTP/1.1 200 OK\r\nContent-Type: application/x-telescope-udp\r\n\r\n{hello}");
        if how.silent {
            std::thread::sleep(Duration::from_secs(2));
            return;
        }
        let peer: SocketAddr = ([127, 0, 0, 1], port).into();
        let mut rnd: u64 = 5;
        let mut lose = || {
            rnd = rnd.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((rnd >> 33) as f64 / (1u64 << 31) as f64) < how.loss
        };
        sock.set_nonblocking(true).unwrap();
        let end = Instant::now() + Duration::from_secs_f64(how.slow_start);
        while Instant::now() < end {
            // A keyframe too big for the link: pieces arrive, it never completes
            let _ = sock.send_to(&out.seal(&[header(0, 0, 2, 1).to_vec(), b"x".to_vec()].concat()), peer);
            std::thread::sleep(Duration::from_millis(50));
        }
        let first = if how.slow_start > 0.0 { 1 } else { 0 };
        let mut sent: BTreeMap<u32, Vec<Vec<u8>>> = BTreeMap::new();
        for (i, (frame, key)) in frames.iter().enumerate() {
            let seq = first + i as u32;
            let pieces = fragments(seq, frame, *key, 200);
            for p in &pieces {
                let sealed = out.seal(p); // lost on the way like on a real link: its counter is gone too
                if !lose() {
                    let _ = sock.send_to(&sealed, peer);
                }
            }
            sent.insert(seq, pieces);
            let end = Instant::now() + Duration::from_secs_f64(1.0 / 60.0);
            let mut buf = [0u8; 2048];
            while Instant::now() < end {
                let Ok((n, _)) = crate::net::recv_within(&sock, &mut buf, Duration::from_millis(2)) else { continue };
                let Some(plain) = back.open(&buf[..n]) else { continue };
                match plain.first() {
                    Some(&REPORT) => reports.lock().unwrap().push(plain.clone()),
                    Some(&NACK) => {
                        nacks.fetch_add(1, Ordering::SeqCst);
                        let nseq = u32::from_be_bytes(plain[1..5].try_into().unwrap());
                        let idx: Vec<usize> = plain[5..].chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as usize).collect();
                        let pieces = &sent[&nseq];
                        let all: Vec<usize> = (0..pieces.len()).collect();
                        for i in if idx.is_empty() { all } else { idx } {
                            let _ = sock.send_to(&out.seal(&pieces[i]), peer);
                        }
                    }
                    _ => {}
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }

    /// Frames that span several datagrams, a keyframe every 5, each ending with an access unit delimiter.
    fn frames(n: usize) -> Vec<(Vec<u8>, bool)> {
        (0..n).map(|i| {
            let mut f = vec![0, 0, 0, 1, 0x65, i as u8];
            f.extend((0..900).map(|j| ((i * 31 + j * 7) % 251) as u8));
            f.extend([0, 0, 0, 1, 9, 0xf0]);
            (f, i % 5 == 0)
        }).collect()
    }

    /// Reads as the media reader does: every packet decodes (decodes: false, none does).
    fn read_decoding(feed: &mut UdpFeed, limit: usize, decodes: bool) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while out.len() < limit {
            match feed.read() {
                Ok(p) => out.push(p.data),
                Err(_) => break,
            }
            if decodes {
                feed.decoded();
            }
        }
        out
    }

    fn read_all(feed: &mut UdpFeed, limit: usize) -> Vec<Vec<u8>> {
        read_decoding(feed, limit, true)
    }

    fn url(phone: &FakePhone) -> String {
        format!("http://127.0.0.1:{}/v1/video.udp", phone.port)
    }

    // The tests that open a feed share UDP_FAILED, so they run one at a time
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn a_phone_udp_failed_on_is_tried_again_after_a_while() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let at = Instant::now();
        VIDEO_FAILED.mark_at("10.1.2.3", at);
        assert!(VIDEO_FAILED.has_at("10.1.2.3", at + Duration::from_secs(60)), "a firewall isn't waited on again at every reconnect");
        assert!(!VIDEO_FAILED.has_at("10.1.2.3", at + FAILED_FOR + Duration::from_secs(1)), "a hiccup at the start isn't held against it for the whole run");
        assert!(!VIDEO_FAILED.has_at("10.9.9.9", at), "another phone is unaffected");
        assert!(!SOUND_FAILED.has_at("10.1.2.3", at), "a link too thin for the video still has room for the sound");
        forget_failures();
    }

    #[test]
    fn frames_arrive_over_udp_and_lost_datagrams_are_sent_again() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let sent = frames(40);
        let phone = fake_phone(sent.clone(), Behaviour { loss: 0.1, ..Default::default() });
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(1), StopHandle::default()).unwrap();
        assert!(!feed.fell_back);
        feed.timeout = Duration::from_millis(400);
        let got = read_all(&mut feed, sent.len());
        assert!(got.len() >= sent.len() - 5, "{} of {}", got.len(), sent.len());
        assert!(phone.nacks.load(Ordering::SeqCst) > 0);
        // In order, and every one exactly as sent
        let idx: Vec<usize> = got.iter().map(|g| sent.iter().position(|(f, _)| f == g).expect("a frame as sent")).collect();
        assert!(idx.windows(2).all(|w| w[0] < w[1]));
        let reports = phone.reports.lock().unwrap();
        assert!(reports.len() >= 5);
        let (_kind, received, highest, taken, _clock, whole, since, gave_up) = unpack(reports.last().unwrap());
        let lost = 1.0 - received as f64 / (highest as f64 + 1.0);
        assert!((0.03..0.2).contains(&lost), "{lost}");
        assert!(taken > 0 && whole > 30 && since < 1000 && gave_up == 0);
        let counts: Vec<u32> = reports.iter().map(|r| unpack(r).1).collect();
        assert!(counts.windows(2).all(|w| w[0] <= w[1]));
    }

    /// A feed on a phone that says nothing, to put datagrams and frames into by hand.
    fn quiet_feed() -> (UdpFeed, FakePhone) {
        let phone = fake_phone(vec![], Behaviour { silent: true, ..Default::default() });
        let feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(1), StopHandle::default()).unwrap();
        (feed, phone)
    }

    #[test]
    fn frames_that_are_already_whole_go_out_without_waiting_for_more_datagrams() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let (mut feed, _phone) = quiet_feed();
        let udp = feed.udp.as_mut().unwrap();
        // A read that waited on the socket before looking at what is whole would take the full patience
        for seq in 0..3 {
            for p in fragments(seq, b"frame", seq == 0, 10) {
                udp.frames.add(&p, 0.0);
            }
        }
        let waits = READINESS_WAITS.with(|n| n.get());
        let began = Instant::now();
        for _ in 0..3 {
            assert_eq!(feed.read().unwrap().data, b"frame");
        }
        assert_eq!(READINESS_WAITS.with(|n| n.get()), waits, "a frame that was ready waited on the socket first");
        // Only a backstop: the counter above is the real check
        assert!(began.elapsed() < Duration::from_millis(250), "{:?}", began.elapsed());
    }

    #[test]
    fn asking_for_a_keyframe_sends_the_ask_once_in_a_while_and_only_over_udp() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let (mut feed, _phone) = quiet_feed();
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        feed.udp.as_mut().unwrap().phone = listener.local_addr().unwrap();
        assert!(feed.request_keyframe());
        assert!(feed.request_keyframe());
        let mut asks = 0;
        let mut buf = [0u8; 64];
        let mut seal = Seal::new(&KEY, TO_PHONE).unwrap();
        while let Ok((n, _)) = crate::net::recv_within(&listener, &mut buf, Duration::from_millis(500)) {
            if seal.open(&buf[..n]).as_deref() == Some(&[KEYFRAME][..]) {
                asks += 1;
            }
        }
        assert_eq!(asks, 1);
        feed.udp = None;
        assert!(!feed.request_keyframe());
    }

    #[test]
    fn the_receive_buffer_is_asked_for_and_is_not_smaller_than_the_default() {
        let fresh = UdpSocket::bind("127.0.0.1:0").unwrap();
        let default = socket2::SockRef::from(&fresh).recv_buffer_size().unwrap();
        set_receive_buffer(&fresh, RECEIVE_BUFFER);
        let got = socket2::SockRef::from(&fresh).recv_buffer_size().unwrap();
        // Linux caps what it gives at net.core.rmem_max, Windows gives it all; either is at least what it had
        assert!(got >= default, "{got} < {default}");
    }

    #[test]
    fn frames_skipped_to_resync_on_a_keyframe_are_counted() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let phone = fake_phone(vec![], Behaviour { silent: true, ..Default::default() });
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(1), StopHandle::default()).unwrap();
        let skipped = feed.skipped_frames().unwrap();
        for (seq, key) in [(0, false), (1, false), (2, true)] {
            for p in fragments(seq, b"frame", key, 10) {
                feed.udp.as_mut().unwrap().frames.add(&p, 0.0);
            }
        }
        assert_eq!(feed.read().unwrap().data, b"frame");
        assert_eq!(skipped.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_phone_that_refuses_udp_streams_over_tcp() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let phone = fake_phone(frames(3), Behaviour { refused: true, ..Default::default() });
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(3), StopHandle::default()).unwrap();
        assert!(feed.fell_back);
        // Slices of a byte stream now, which a reader cuts itself, and the phone's controls to ask for a keyframe
        assert!(!feed.packetized() && feed.request_keyframe());
        assert!(!read_all(&mut feed, 10).is_empty());
    }

    #[test]
    fn a_phone_nobody_reaches_gets_udp_again_at_the_next_try() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        // It answers nobody at first and is back for whoever asks second, as at the end of a Wi-Fi dropout
        let away = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let asked = Arc::new(AtomicU32::new(0));
        let (count, port) = (asked.clone(), away.local_addr().unwrap().port());
        std::thread::spawn(move || away.incoming().map(|conn| (count.fetch_add(1, Ordering::SeqCst), conn)).collect::<Vec<_>>());
        for port in [gone, port] {
            let url = format!("http://127.0.0.1:{port}/v1/video.udp");
            assert!(UdpFeed::open(&url, &PhoneAuth::new("secret", ""), Duration::from_millis(200), StopHandle::default()).is_err());
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1, "not over TCP as well");
        assert!(!udp_failed("127.0.0.1"));
    }

    #[test]
    fn udp_frames_are_whole_pictures_a_reader_may_drop() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let (feed, _phone) = quiet_feed();
        assert!(feed.packetized());
    }

    #[test]
    fn datagrams_that_never_arrive_fall_back_to_tcp_and_stay_there() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let phone = fake_phone(frames(3), Behaviour { silent: true, ..Default::default() });
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(3), StopHandle::default()).unwrap();
        assert!(!feed.fell_back);
        feed.first_frame_s = 0.3;
        assert!(!read_all(&mut feed, 10).is_empty() && feed.fell_back);
        assert!(udp_failed("127.0.0.1"));
        let again = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(3), StopHandle::default()).unwrap();
        assert!(again.fell_back);
        forget_failures();
    }

    #[test]
    fn a_phone_that_had_no_picture_to_send_gets_udp_again_but_only_once() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let first_read = |frames: Vec<_>| {
            let phone = fake_phone(frames, Behaviour { silent: true, ..Default::default() });
            let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(3), StopHandle::default()).unwrap();
            assert!(!feed.fell_back);
            feed.first_frame_s = 0.1;
            feed.read()
        };
        assert!(first_read(vec![]).is_err(), "its camera is off");
        assert_eq!(first_read(frames(3)).err(), Some(FeedEnd::Closed), "it's back, so not a firewall");
        assert!(!udp_failed("127.0.0.1"));
        assert!(first_read(frames(3)).is_ok() && udp_failed("127.0.0.1"), "a firewall after all");
        forget_failures();
    }

    #[test]
    fn a_phone_whose_pictures_just_came_over_udp_is_not_taken_for_a_firewall() {
        use telescope_core::stats::Transport;
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let open = |phone: &FakePhone| UdpFeed::open(&url(phone), &PhoneAuth::new("secret", ""), Duration::from_secs(3), StopHandle::default()).unwrap();
        let phone = fake_phone(frames(5), Behaviour::default());
        assert!(!read_all(&mut open(&phone), 3).is_empty());
        // Its camera goes and is back just as TCP takes over
        let first_read = || {
            let phone = fake_phone(frames(3), Behaviour { silent: true, ..Default::default() });
            let mut feed = open(&phone);
            feed.first_frame_s = 0.1;
            feed.read()
        };
        let hub = telescope_core::stats::Hub::new();
        let _counting = telescope_core::stats::bind(&hub.register("phone", 1));
        let way = || hub.snapshot().sources[0].link.transport;
        assert_eq!((first_read().err(), way()), (Some(FeedEnd::Closed), Transport::Tcp));
        assert!(!udp_failed("127.0.0.1"));
        drop(open(&fake_phone(vec![], Behaviour { silent: true, ..Default::default() })));
        assert_eq!(way(), Transport::Udp);
        assert!(first_read().is_ok() && udp_failed("127.0.0.1"), "a firewall after all");
        forget_failures();
    }

    #[test]
    fn a_feed_opened_after_the_failure_has_expired_tries_udp_again() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let phone = fake_phone(vec![], Behaviour { silent: true, ..Default::default() });
        let open = || UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(1), StopHandle::default()).unwrap();
        VIDEO_FAILED.mark("127.0.0.1");
        assert!(open().fell_back, "a recent failure goes straight to TCP");
        let Some(long_ago) = Instant::now().checked_sub(FAILED_FOR + Duration::from_secs(1)) else { return };
        VIDEO_FAILED.mark_at("127.0.0.1", long_ago);
        assert!(!open().fell_back, "an old one is forgotten and UDP is tried again");
        forget_failures();
    }

    #[test]
    fn datagrams_that_arrive_but_take_a_while_to_make_a_frame_stay_on_udp() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let phone = fake_phone(frames(3), Behaviour { slow_start: 0.6, ..Default::default() });
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(1), StopHandle::default()).unwrap();
        // Longer than this, short of FIRST_DECODE_S
        feed.first_frame_s = 0.3;
        assert!(!read_all(&mut feed, 1).is_empty() && !feed.fell_back);
    }

    #[test]
    fn frames_that_arrive_but_never_decode_fall_back_to_tcp() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let sent = frames(3);
        let phone = fake_phone(sent.clone(), Behaviour::default());
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(1), StopHandle::default()).unwrap();
        feed.first_decode_s = 0.5;
        // Whole frames come off UDP, but the first key unit is broken, so nothing decodes
        let got = read_decoding(&mut feed, sent.len() * 2, false);
        assert!(feed.fell_back, "{} frames and still on UDP", got.len());
        assert!(got.len() > sent.len(), "TCP's frames follow UDP's");
        forget_failures();
    }

    /// A feed the test keeps hold of while the media reader reads it.
    struct Shared(Arc<Mutex<UdpFeed>>);

    impl VideoFeed for Shared {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            self.0.lock().unwrap().read()
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            self.0.lock().unwrap().stopper()
        }
        fn decoded(&mut self) {
            self.0.lock().unwrap().decoded();
        }
        fn decoded_flag(&self) -> Option<Arc<AtomicBool>> {
            self.0.lock().unwrap().decoded_flag()
        }
        fn skipped_frames(&self) -> Option<Arc<AtomicU32>> {
            self.0.lock().unwrap().skipped_frames()
        }
    }

    /// Real H.264 as the fake phone's frames: Python's greys, in datagrams of 200 bytes, a keyframe every 5.
    fn video(values: &[u8]) -> Option<Vec<(Vec<u8>, bool)>> {
        let packets = telescope_media::test_h264(values, 64, 48, 5, true)?;
        Some(packets.into_iter().enumerate().map(|(i, p)| (p, i % 5 == 0)).collect())
    }

    /// The mean brightness of each frame the real reader and decoder make of a feed, till it ends.
    fn read_video(feed: UdpFeed) -> (Vec<f64>, Arc<Mutex<UdpFeed>>) {
        use telescope_core::media::{Codec, DecodeOptions, Media};
        let media = telescope_media::FfmpegMedia;
        let feed = Arc::new(Mutex::new(feed));
        let decoder = media.decoder(Codec::H264, &DecodeOptions::default()).unwrap();
        let mut reader = media.frame_reader(Box::new(Shared(feed.clone())), decoder).unwrap();
        let mut means = Vec::new();
        while let Ok(read) = reader.read() {
            let (w, h) = (read.frame.width as usize, read.frame.height as usize);
            let y = &read.frame.data[..w * h];
            means.push(y.iter().map(|&v| v as f64).sum::<f64>() / y.len() as f64);
        }
        (means, feed)
    }

    #[test]
    fn real_video_arrives_over_udp_and_lost_datagrams_are_sent_again() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let values: Vec<u8> = (40..200).step_by(4).map(|v| v as u8).collect();
        let Some(sent) = video(&values) else { return };
        let phone = fake_phone(sent, Behaviour { loss: 0.1, ..Default::default() });
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(1), StopHandle::default()).unwrap();
        assert!(!feed.fell_back);
        feed.timeout = Duration::from_millis(400);
        let (means, _) = read_video(feed);
        // Nearly every frame, lost pieces and all
        assert!(means.len() >= values.len() - 5, "{} of {}", means.len(), values.len());
        assert!(phone.nacks.load(Ordering::SeqCst) > 0);
        // In order, nothing decoded from a broken frame
        assert!(means.windows(2).all(|w| w[1] >= w[0] - 3.0), "{means:?}");
    }

    #[test]
    fn a_phone_that_refuses_udp_gives_real_video_over_tcp() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let Some(sent) = video(&[60, 120, 180]) else { return };
        let phone = fake_phone(sent, Behaviour { refused: true, ..Default::default() });
        let feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(3), StopHandle::default()).unwrap();
        assert!(feed.fell_back);
        assert!(!read_video(feed).0.is_empty());
    }

    #[test]
    fn datagrams_that_never_arrive_give_real_video_over_tcp_and_stay_there() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let Some(sent) = video(&[60, 120, 180]) else { return };
        let phone = fake_phone(sent, Behaviour { silent: true, ..Default::default() });
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(3), StopHandle::default()).unwrap();
        assert!(!feed.fell_back);
        feed.first_frame_s = 0.3;
        let (means, feed) = read_video(feed);
        assert!(!means.is_empty() && feed.lock().unwrap().fell_back);
        assert!(udp_failed("127.0.0.1"));
        // Straight to TCP: no waiting on the firewall a second time
        let again = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(3), StopHandle::default()).unwrap();
        assert!(again.fell_back);
        forget_failures();
    }

    #[test]
    fn real_video_that_takes_a_while_to_make_a_frame_stays_on_udp() {
        let _one = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        forget_failures();
        let Some(sent) = video(&[60, 120, 180]) else { return };
        let phone = fake_phone(sent, Behaviour { slow_start: 0.6, ..Default::default() });
        let mut feed = UdpFeed::open(&url(&phone), &PhoneAuth::new("secret", ""), Duration::from_secs(1), StopHandle::default()).unwrap();
        // Longer than this and the read timeout, short of FIRST_DECODE_S
        (feed.first_frame_s, feed.timeout) = (0.3, Duration::from_millis(400));
        let (means, feed) = read_video(feed);
        assert!(!means.is_empty() && !feed.lock().unwrap().fell_back);
    }

    #[test]
    fn a_session_whose_hello_doesnt_parse_is_closed_before_falling_back() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let closed = Arc::new(Mutex::new(false));
        let seen = closed.clone();
        std::thread::spawn(move || {
            use std::io::Read;
            let (mut conn, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = conn.read(&mut buf);
            let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-telescope-udp\r\n\r\n{\"key\": \"bm90IGEga2V5\"\n");
            conn.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            *seen.lock().unwrap() = matches!(conn.read(&mut buf), Ok(0) | Err(_));
        });
        let mut feed = UdpFeed { url: format!("http://127.0.0.1:{port}/v1/video.udp"), auth: PhoneAuth::new("t", ""),
                                 timeout: Duration::from_secs(3), origin: Instant::now(), udp: None, tcp: None, fell_back: false,
                                 stop: StopHandle::default(), first_frame_s: FIRST_FRAME_S, first_decode_s: FIRST_DECODE_S, doubted: None };
        assert!(feed.open_udp().is_err());
        std::thread::sleep(Duration::from_millis(200));
        assert!(*closed.lock().unwrap(), "the phone holds the session and a stream slot until it times out");
    }

    #[cfg(target_os = "linux")]
    fn switches() -> i64 {
        // SAFETY: rusage is plain integers, so all zeroes is a valid value
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: the call fills the struct it's given
        unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut u) };
        u.ru_nvcsw + u.ru_nivcsw
    }

    #[cfg(target_os = "linux")]
    fn cpu_us() -> i64 {
        // SAFETY: rusage is plain integers, so all zeroes is a valid value
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        // SAFETY: the call fills the struct it's given
        unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut u) };
        (u.ru_utime.tv_sec + u.ru_stime.tv_sec) * 1_000_000 + (u.ru_utime.tv_usec + u.ru_stime.tv_usec) as i64
    }

    /// cargo test -p telescope-link --release --lib -- --ignored --nocapture receive_cost
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "a measurement"]
    fn receive_cost() {
        for (name, frame_bytes) in [("1080p, 60 KB frames", 60_000usize), ("4K, 250 KB frames", 250_000)] {
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            set_receive_buffer(&sock, RECEIVE_BUFFER);
            sock.set_nonblocking(true).unwrap();
            let addr = sock.local_addr().unwrap();
            let phone = UdpSocket::bind("127.0.0.1:0").unwrap();
            let phone_addr = phone.local_addr().unwrap();
            let origin = Instant::now();
            let mut udp = Udp { sock, _response: None, phone: phone_addr, seal_in: Seal::new(&KEY, TO_DESKTOP).unwrap(),
                                seal_out: Seal::new(&KEY, TO_PHONE).unwrap(), frames: Reassembler::new(), opened_at: 0.0, received: 0,
                                last_hello: 0.0, last_report: NEVER, last_key_ask: NEVER, decoded_any: Arc::new(AtomicBool::new(false)),
                                skipped: Arc::new(AtomicU32::new(0)), heard: 0.0, opened_host: String::new(), again: VecDeque::new() };
            let sender = std::thread::spawn(move || {
                let mut seal = Seal::new(&KEY, TO_DESKTOP).unwrap();
                let data = vec![7u8; frame_bytes];
                for seq in 0..90u32 {
                    let t0 = Instant::now();
                    for p in fragments(seq, &data, seq % 30 == 0, MAX_PAYLOAD) {
                        phone.send_to(&seal.seal(&p), addr).unwrap();
                    }
                    std::thread::sleep(Duration::from_millis(33).saturating_sub(t0.elapsed()));
                }
            });
            let (mut got, start, sw0, cpu0) = (0, Instant::now(), switches(), cpu_us());
            while got < 89 && start.elapsed() < Duration::from_secs(6) {
                udp.receive(origin);
                while udp.take(clock(origin)).is_some() {
                    got += 1;
                }
                udp.chase(clock(origin));
            }
            sender.join().unwrap();
            let secs = start.elapsed().as_secs_f64();
            println!("{name}: {got} frames, {:.0} switches/s, {:.3} ms thread CPU per frame", (switches() - sw0) as f64 / secs, (cpu_us() - cpu0) as f64 / 1000.0 / got.max(1) as f64);
        }
    }

    #[test]
    fn the_tcp_url_is_the_same_path_as_h264() {
        let feed = UdpFeed { url: "https://h:8080/v1/video.udp".into(), auth: PhoneAuth::default(), timeout: Duration::from_secs(1),
                             origin: Instant::now(), udp: None, tcp: None, fell_back: false, stop: StopHandle::default(),
                             first_frame_s: FIRST_FRAME_S, first_decode_s: FIRST_DECODE_S, doubted: None };
        assert_eq!(feed.tcp_url(), "https://h:8080/v1/video.h264");
    }

    // docs/udp.json is also read by the phone's UdpFixtureTest.kt
    #[test]
    fn reports_and_fragments_are_the_shared_ones() {
        let fixture: Value = serde_json::from_str(include_str!("../../../../docs/udp.json")).unwrap();
        let hex = |v: &Value| -> Vec<u8> {
            let s = v.as_str().unwrap();
            (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
        };
        assert_eq!((fixture["max_payload"].as_u64(), fixture["header"].as_u64()), (Some(MAX_PAYLOAD as u64), Some(HEADER_LEN as u64)));
        let want = &fixture["report"];
        let number = |name: &str| want[name].as_u64().unwrap();
        let mut frames = Reassembler::new();
        (frames.bytes, frames.whole, frames.dropped) = (number("video_bytes"), number("frame") as i64, number("gave_up") as u32);
        let now = number("clock_ms") as f64 / 1000.0;
        frames.whole_at = now - number("since_ms") as f64 / 1000.0;
        assert_eq!(report(number("received"), number("highest") as i64, &frames, now), hex(&want["bytes"]));

        let frame = &fixture["frame"];
        let mut data = vec![frame["first_byte"].as_u64().unwrap() as u8; frame["first_length"].as_u64().unwrap() as usize];
        data.extend(hex(&frame["rest"]));
        let seq = frame["seq"].as_u64().unwrap() as u32;
        let pieces = fragments(seq, &data, frame["key"].as_bool().unwrap(), MAX_PAYLOAD);
        let headers: Vec<Vec<u8>> = frame["headers"].as_array().unwrap().iter().map(hex).collect();
        assert_eq!(pieces.iter().map(|p| p[..HEADER_LEN].to_vec()).collect::<Vec<_>>(), headers);
        let mut reassembler = Reassembler::new();
        pieces.iter().for_each(|p| reassembler.add(p, 0.0));
        assert_eq!(reassembler.take(0.0).map(|(whole, _)| whole), Some(data));
    }
}
