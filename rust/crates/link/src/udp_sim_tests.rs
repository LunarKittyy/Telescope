//! UDP video over a made-up link on a made-up clock: the real Reassembler against a model of the phone and of the camera's pacing.
//! `cargo test -p telescope-link --lib udp::sim -- --nocapture --include-ignored` prints how each link does.

use super::*;
use std::collections::VecDeque;

const FPS: f64 = 30.0;
const STEP: f64 = 0.001;
/// How long a gate stays open.
const OPEN_S: f64 = 0.015;

/// Random numbers from a fixed seed: every run is the same.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.roll()
    }
}

/// One direction of a link, which keeps datagrams in order.
#[derive(Clone, Copy, Default)]
struct Way {
    delay: f64,
    jitter: f64,
    loss: f64,
    /// 0 for as fast as they come; past 100 ms of backlog the router drops them.
    bps: f64,
    /// Arrivals bunch up at moments this far apart (shortest, longest), 0 for none.
    gates: (f64, f64),
    /// How much longer everything takes during a bad spell, at most.
    backlog: f64,
    /// Nothing gets through for this long (shortest, longest), every 10 seconds or so.
    stalls: (f64, f64),
}

struct Pipe {
    way: Way,
    dice: Dice,
    /// For what both directions have in common: the phone's radio is away for the two at once.
    radio: Dice,
    gates: Dice,
    free_at: f64,
    gate: f64,
    spell: (f64, f64),
    stall: (f64, f64),
    last: f64,
}

impl Pipe {
    fn new(way: Way, radio: u64, seed: u64) -> Pipe {
        Pipe { way, dice: Dice(seed), radio: Dice(radio * 13 + 7), gates: Dice(radio * 17 + 11), free_at: 0.0, gate: 0.0, spell: (0.0, 0.0), stall: (0.0, 0.0), last: 0.0 }
    }

    /// When a datagram sent now arrives, None when it's lost.
    fn send(&mut self, now: f64, bytes: usize) -> Option<f64> {
        let w = self.way;
        let mut at = now;
        if w.bps > 0.0 {
            self.free_at = self.free_at.max(now);
            if self.free_at - now > 0.1 {
                return None;
            }
            self.free_at += bytes as f64 * 8.0 / w.bps;
            at = self.free_at;
        }
        at += w.delay + self.dice.between(0.0, w.jitter);
        if w.backlog > 0.0 {
            while self.spell.0 < now {
                let (long, bad, much) = (self.radio.between(1.0, 6.0), self.radio.roll() < 0.2, self.radio.between(0.4, 1.0));
                self.spell = (self.spell.0 + long, if bad { much * w.backlog } else { 0.0 });
            }
            at += self.spell.1;
        }
        if w.gates.1 > 0.0 {
            while self.gate + OPEN_S < at {
                self.gate += self.gates.between(w.gates.0, w.gates.1);
            }
            at = at.max(self.gate);
        }
        if w.stalls.1 > 0.0 {
            while self.stall.1 < at {
                let from = self.stall.1 + self.radio.between(5.0, 15.0);
                self.stall = (from, from + self.radio.between(w.stalls.0, w.stalls.1));
            }
            if at >= self.stall.0 {
                at = self.stall.1;
            }
        }
        self.last = self.last.max(at);
        (self.dice.roll() >= w.loss).then_some(self.last)
    }
}

#[derive(Clone, Copy)]
struct Link {
    name: &'static str,
    up: Way,
    down: Way,
}

fn both(name: &'static str, way: Way) -> Link {
    Link { name, up: way, down: way }
}

fn links() -> Vec<Link> {
    // Like a measured one: replies in bunches 175 to 400 ms apart, at times behind a backlog of 200 to 500 ms
    let uneven = Way { delay: 0.003, loss: 0.01, gates: (0.175, 0.4), backlog: 0.5, ..Way::default() };
    let quick = Way { delay: 0.0025, ..Way::default() };
    vec![
        both("good, 5 ms", quick),
        both("20 ms jitter, 1% loss", Way { delay: 0.003, jitter: 0.02, loss: 0.01, ..Way::default() }),
        both("100 ms round trip, 1% loss", Way { delay: 0.05, loss: 0.01, ..Way::default() }),
        both("100 ms round trip, 3% loss", Way { delay: 0.05, loss: 0.03, ..Way::default() }),
        Link { name: "thin, 3 Mbps", up: Way { bps: 3e6, loss: 0.005, ..quick }, down: quick },
        both("uneven as measured, 1% loss", uneven),
        both("uneven as measured, 3% loss", Way { loss: 0.03, ..uneven }),
        Link { name: "uneven replies only, 1% loss", up: Way { jitter: 0.02, loss: 0.01, ..quick }, down: uneven },
        both("stalls of 0.3 to 1.5 s, 0.2% loss", Way { loss: 0.002, stalls: (0.3, 1.5), ..quick }),
    ]
}

/// The phone's side of the protocol, as UdpVideo.kt has it.
#[derive(Clone, Copy)]
struct Phone {
    keep_s: f64,
    /// Seconds between keyframes nobody asked for: 1, or 10 with intra refresh.
    key_every_s: f64,
}

const OLD_PHONE: Phone = Phone { keep_s: 1.0, key_every_s: 10.0 };

#[derive(Debug, Default)]
struct Outcome {
    captured: usize,
    shown: usize,
    longest_freeze: f64,
    frozen: f64,
    p50: f64,
    p95: f64,
    resent: usize,
    keyframes: usize,
}

enum Datagram {
    Nack(u32, Vec<u16>),
    Key,
}

/// A picture with the phone's capture time in front, escaped as H.264 wants it.
fn picture(captured: f64, bytes: usize) -> Vec<u8> {
    let mut data = vec![0u8, 0, 0, 1, 6, 5, 25];
    data.extend(b"TELESCOPE-TIME11");
    for b in [&[0u8][..], &((captured * 1e9) as u64).to_be_bytes()].concat() {
        if b <= 3 && data.ends_with(&[0, 0]) {
            data.push(3);
        }
        data.push(b);
    }
    data.push(0x80);
    data.resize(bytes.max(data.len()), 0xAA);
    data
}

fn run(link: Link, phone: Phone, seconds: f64, seed: u64) -> Outcome {
    let (mut up, mut down) = (Pipe::new(link.up, seed, seed * 2 + 1), Pipe::new(link.down, seed, seed * 7 + 3));
    let mut dice = Dice(seed * 31 + 5);
    let mut out = Outcome::default();
    let mut to_desktop: VecDeque<(f64, Vec<u8>)> = VecDeque::new();
    let mut to_phone: VecDeque<(f64, Datagram)> = VecDeque::new();
    // The phone
    let mut kept: VecDeque<(u32, f64, Vec<Vec<u8>>)> = VecDeque::new();
    let (mut want_key, mut last_key, mut last_key_ask) = (true, f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut captured_at: Vec<f64> = Vec::new();
    // The desktop
    let mut r = Reassembler::new();
    let mut key_asked = NEVER;
    let mut taken = 0;
    let mut evener = Evener::new(LATE_S);
    let mut held: VecDeque<(Option<f64>, f64)> = VecDeque::new();
    let mut head_since = None;
    // The camera: up to 3 frames queue, one goes out every half a frame at most
    let mut camera: VecDeque<f64> = VecDeque::new();
    let mut sent_at = f64::NEG_INFINITY;
    let mut delays: Vec<f64> = Vec::new();
    for step in 0..(seconds / STEP) as usize {
        let now = step as f64 * STEP;
        while to_phone.front().is_some_and(|(at, _)| *at <= now) {
            match to_phone.pop_front().unwrap().1 {
                Datagram::Key if now - last_key_ask >= 0.3 => (last_key_ask, want_key) = (now, true),
                Datagram::Key => {}
                Datagram::Nack(seq, missing) => {
                    if let Some((_, _, pieces)) = kept.iter().find(|(s, _, _)| *s == seq) {
                        let all: Vec<u16> = (0..pieces.len() as u16).collect();
                        for i in if missing.is_empty() { &all } else { &missing } {
                            out.resent += 1;
                            if let Some(at) = up.send(now, pieces[*i as usize].len() + 60) {
                                to_desktop.push_back((at, pieces[*i as usize].clone()));
                            }
                        }
                    }
                }
            }
        }
        if now * FPS >= captured_at.len() as f64 {
            let key = std::mem::take(&mut want_key) || now - last_key >= phone.key_every_s;
            if key {
                last_key = now;
                out.keyframes += 1;
            }
            let bytes = if key { 42_000.0 } else { 8_000.0 } * dice.between(0.8, 1.2);
            let data = picture(now, bytes as usize);
            let (frame, count) = (captured_at.len() as u32, data.len().div_ceil(MAX_PAYLOAD));
            let pieces: Vec<Vec<u8>> = data.chunks(MAX_PAYLOAD).enumerate()
                .map(|(i, part)| [&header(frame, i as u16, count as u16, key as u8)[..], part].concat()).collect();
            for p in &pieces {
                if let Some(at) = up.send(now, p.len() + 60) {
                    to_desktop.push_back((at, p.clone()));
                }
            }
            kept.push_back((frame, now, pieces));
            while kept.len() > 90 || kept.get(1).is_some_and(|(_, made, _)| now - made > phone.keep_s) {
                kept.pop_front();
            }
            captured_at.push(now);
        }
        while to_desktop.front().is_some_and(|(at, _)| *at <= now) {
            r.add(&to_desktop.pop_front().unwrap().1, now);
        }
        while let Some((data, _)) = r.take() {
            let (at, clock) = captured(&data).unwrap();
            held.push_back((evener.show_at(now, at, clock), captured_at[r.next.unwrap() as usize - 1]));
            taken += 1;
        }
        // The reader hands a frame on once its time has come, after at most 250 ms at the head of the queue
        while let Some(&(show_at, made)) = held.front() {
            let head = *head_since.get_or_insert(now);
            if show_at.is_some_and(|t| t > now) && now - head < 0.25 {
                break;
            }
            held.pop_front();
            head_since = None;
            camera.push_back(made);
        }
        let (nacks, want) = r.chase(now);
        for (seq, missing) in nacks {
            if let Some(at) = down.send(now, 60) {
                to_phone.push_back((at, Datagram::Nack(seq, missing)));
            }
        }
        if want && due(now, key_asked, KEY_ASK_S) {
            key_asked = now;
            if let Some(at) = down.send(now, 60) {
                to_phone.push_back((at, Datagram::Key));
            }
        }
        while camera.len() > 3 {
            camera.pop_front();
        }
        if now - sent_at >= 0.5 / FPS {
            if let Some(made) = camera.pop_front() {
                let gap = if out.shown > 0 { now - sent_at } else { 0.0 };
                out.longest_freeze = out.longest_freeze.max(gap);
                if gap > 0.1 {
                    out.frozen += gap - 1.0 / FPS;
                }
                sent_at = now;
                out.shown += 1;
                delays.push(now - made);
            }
        }
    }
    assert!(taken >= out.shown);
    out.captured = captured_at.len();
    delays.sort_by(f64::total_cmp);
    (out.p50, out.p95) = (delays[delays.len() / 2], delays[delays.len() * 95 / 100]);
    out
}

fn table(phone: Phone) {
    println!("{:<36} {:>10} {:>9} {:>8} {:>8} {:>8} {:>8} {:>6}", "", "longest", "frozen", "shown", "p50", "p95", "resends", "keys");
    for link in links() {
        let runs: Vec<Outcome> = (1..=5).map(|seed| run(link, phone, 120.0, seed)).collect();
        let mean = |f: fn(&Outcome) -> f64| runs.iter().map(f).sum::<f64>() / runs.len() as f64;
        println!("{:<36} {:>7.0} ms {:>7.1} s {:>6.1} % {:>5.0} ms {:>5.0} ms {:>8.0} {:>6.0}", link.name,
            runs.iter().map(|o| o.longest_freeze).fold(0.0, f64::max) * 1e3, mean(|o| o.frozen),
            100.0 * mean(|o| o.shown as f64) / mean(|o| o.captured as f64), mean(|o| o.p50) * 1e3, mean(|o| o.p95) * 1e3,
            mean(|o| o.resent as f64), mean(|o| o.keyframes as f64));
    }
}

/// What a ping every 25 ms would show, to compare the made-up links with measured ones.
fn pings(link: Link) -> [f64; 4] {
    let (mut down, mut up) = (Pipe::new(link.down, 1, 3), Pipe::new(link.up, 1, 10));
    let mut trips: Vec<f64> = (0..4000).filter_map(|i| {
        let now = i as f64 * 0.025;
        let there = down.send(now, 60)?;
        up.send(there, 60).map(|back| back - now)
    }).collect();
    trips.sort_by(f64::total_cmp);
    [0.1, 0.5, 0.9, 1.0].map(|p| trips[((trips.len() - 1) as f64 * p) as usize] * 1e3)
}

#[test]
fn an_uneven_link_stays_watchable_and_a_good_one_gets_no_slower() {
    let find = |name: &str| run(*links().iter().find(|l| l.name.starts_with(name)).unwrap(), OLD_PHONE, 60.0, 1);
    let good = find("good");
    assert!(good.shown >= good.captured - 1 && good.p95 < 0.005 && good.resent == 0, "{good:?}");
    let far = find("100 ms round trip, 1%");
    assert!(far.frozen < 1.5 && far.longest_freeze < 0.5, "{far:?}");
    let uneven = find("uneven as measured, 1%");
    assert!(uneven.shown * 2 > uneven.captured && uneven.resent < 400, "{uneven:?}");
}

#[test]
#[ignore = "prints a comparison"]
fn how_each_link_does() {
    for link in links() {
        println!("{:<36} ping p10/p50/p90/max {:.0?} ms", link.name, pings(link));
    }
    println!("\nintra refresh (a keyframe every 10 s)");
    table(OLD_PHONE);
    println!("\nthe same, from a phone that keeps frames 2 s");
    table(Phone { keep_s: 2.0, ..OLD_PHONE });
    println!("\na keyframe every second");
    table(Phone { key_every_s: 1.0, ..OLD_PHONE });
}
