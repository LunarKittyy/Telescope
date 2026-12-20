//! Showing frames at the pace they were captured when a link delivers them late or in bunches, for both ways a phone's H.264 comes.

use std::collections::VecDeque;
use telescope_core::media::ACCESS_UNIT_DELIMITER;

/// The longest frames are held to even them out.
const MAX_EVEN_S: f64 = 0.25;
/// How long a late spell counts, and how far back the quickest frame is looked for.
const EVEN_WINDOW_S: f64 = 10.0;
/// The hold goes back down this fast, in seconds a second: too slow to see.
const EVEN_DOWN: f64 = 0.05;

/// Holds frames back while a link delivers them unevenly, so they come out at the pace they were captured. One late spell alone holds nothing.
pub(crate) struct Evener {
    /// A frame this much later than the quickest is late.
    late_s: f64,
    /// (second, the quickest trip in it), on two clocks with no common zero.
    quickest: VecDeque<(i64, f64)>,
    /// (when, how late at most) of each late spell.
    spells: VecDeque<(f64, f64)>,
    in_spell: bool,
    hold: f64,
    last: Option<(f64, u8)>,
}

impl Evener {
    pub(crate) fn new(late_s: f64) -> Evener {
        Evener { late_s, quickest: VecDeque::new(), spells: VecDeque::new(), in_spell: false, hold: 0.0, last: None }
    }

    /// How far behind the quickest frames are held now, in seconds.
    pub(crate) fn hold(&self) -> f64 {
        self.hold
    }

    /// When a frame captured at `captured` (the phone's clock number `clock`) that came whole at now should show, None for at once.
    pub(crate) fn show_at(&mut self, now: f64, captured: f64, clock: u8) -> Option<f64> {
        let since = match self.last {
            Some((at, was)) if was == clock => now - at,
            Some(_) => {
                *self = Evener::new(self.late_s);
                0.0
            }
            None => 0.0,
        };
        self.last = Some((now, clock));
        let trip = now - captured;
        match self.quickest.back_mut() {
            Some(last) if last.0 == now as i64 => last.1 = last.1.min(trip),
            _ => self.quickest.push_back((now as i64, trip)),
        }
        while self.quickest.front().is_some_and(|q| q.0 as f64 <= now - EVEN_WINDOW_S) {
            self.quickest.pop_front();
        }
        let quickest = self.quickest.iter().map(|q| q.1).fold(f64::INFINITY, f64::min);
        let late = trip - quickest;
        if late < self.late_s {
            self.in_spell = false;
        } else if !std::mem::replace(&mut self.in_spell, true) {
            self.spells.push_back((now, late));
        } else if let Some(spell) = self.spells.back_mut() {
            *spell = (now, spell.1.max(late));
        }
        while self.spells.front().is_some_and(|s| s.0 <= now - EVEN_WINDOW_S) {
            self.spells.pop_front();
        }
        let (mut worst, mut second) = (0.0f64, 0.0f64);
        for &(_, late) in &self.spells {
            (worst, second) = if late > worst { (late, worst) } else { (worst, second.max(late)) };
        }
        self.hold = second.min(MAX_EVEN_S).max(self.hold - since * EVEN_DOWN);
        (self.hold > 0.0).then_some(captured + quickest + self.hold)
    }
}

/// When the phone captured a frame (seconds on its clock, and which clock), from the stamp in front of the picture.
pub(crate) fn captured(frame: &[u8]) -> Option<(f64, u8)> {
    const MARK: &[u8] = b"TELESCOPE-TIME11";
    let head = &frame[..frame.len().min(512)];
    let from = head.windows(MARK.len()).position(|w| w == MARK)? + MARK.len();
    let (mut bytes, mut zeros) = ([0u8; 9], 0);
    let mut rest = head[from..].iter();
    for b in &mut bytes {
        *b = *rest.next()?;
        if zeros >= 2 && *b == 3 {
            (*b, zeros) = (*rest.next()?, 0); // the 03 that keeps the time from looking like a start code
        }
        zeros = if *b == 0 { zeros + 1 } else { 0 };
    }
    Some((u64::from_be_bytes(bytes[1..].try_into().ok()?) as f64 / 1e9, bytes[0]))
}

/// A frame over TCP this much later than the quickest is late: what shows as a freeze. A keyframe on a thin link takes a while too and isn't.
const TCP_LATE_S: f64 = 0.1;
/// A frame that isn't whole after this much isn't from a phone that ends each with a delimiter.
const MAX_UNIT: usize = 8 * 1024 * 1024;

/// Takes a phone's H.264 byte stream apart into frames while they come in bunches, since a decoder given a whole bunch only shows its last frame.
/// On an even link the stream goes on exactly as it came.
pub(crate) struct Bunches {
    evener: Evener,
    /// The frame that's still arriving...
    unit: Vec<u8>,
    /// ...and how much of it was handed on already.
    sent: usize,
}

impl Bunches {
    pub(crate) fn new() -> Bunches {
        Bunches { evener: Evener::new(TCP_LATE_S), unit: Vec::new(), sent: 0 }
    }

    pub(crate) fn hold(&self) -> f64 {
        self.evener.hold()
    }

    /// What to decode of the bytes that came at now, each with when it should show; nothing while a held frame is incomplete.
    pub(crate) fn add(&mut self, chunk: &[u8], now: f64) -> Vec<(Vec<u8>, Option<f64>)> {
        let mut from = self.unit.len().saturating_sub(ACCESS_UNIT_DELIMITER.len() - 1);
        self.unit.extend_from_slice(chunk);
        let (mut out, mut start) = (Vec::new(), 0);
        while let Some(at) = self.unit[from..].windows(ACCESS_UNIT_DELIMITER.len()).position(|w| w == ACCESS_UNIT_DELIMITER) {
            let end = from + at + ACCESS_UNIT_DELIMITER.len();
            let show = captured(&self.unit[start..end]).and_then(|(made, clock)| self.evener.show_at(now, made, clock));
            out.push((self.unit[start + self.sent..end].to_vec(), show));
            (start, from, self.sent) = (end, end, 0);
        }
        self.unit.drain(..start);
        if self.evener.hold() == 0.0 || self.unit.len() > MAX_UNIT {
            let rest = self.unit[self.sent..].to_vec();
            self.sent = self.unit.len();
            if self.evener.hold() == 0.0 {
                let whole: Vec<u8> = out.into_iter().flat_map(|(data, _)| data).chain(rest).collect();
                out = vec![(whole, None)];
            } else {
                out.push((rest, None));
            }
            if self.unit.len() > MAX_UNIT {
                self.unit.clear();
                self.sent = 0;
            }
        }
        out.retain(|(data, _)| !data.is_empty());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds frames 33 ms apart, each late by late(i) seconds, and returns how long each is held.
    fn holds(frames: usize, late: impl Fn(usize) -> f64) -> Vec<f64> {
        let (mut evener, mut came) = (Evener::new(0.05), 0.0f64);
        (0..frames).map(|i| {
            let made = i as f64 / 30.0;
            came = came.max(1000.0 + made + late(i));
            evener.show_at(came, made, 0).map_or(0.0, |at| (at - came).max(0.0))
        }).collect()
    }

    #[test]
    fn only_a_link_that_keeps_being_late_holds_frames_back_and_it_stops_by_itself() {
        assert!(holds(900, |i| (i % 4) as f64 * 0.01).iter().all(|h| *h == 0.0), "jitter under a frame or so");
        assert!(holds(900, |i| if i == 300 { 1.0 } else { 0.0 }).iter().all(|h| *h == 0.0), "one stall");
        // Every sixth frame 0.2 s late for 10 s, then a steady link
        let held = holds(1200, |i| if i < 300 && i % 12 == 0 { 0.2 } else { 0.0 });
        let most = held[..300].iter().copied().fold(0.0, f64::max);
        assert!((0.15..=0.21).contains(&most), "{most}");
        assert!(held[900..].iter().all(|h| *h == 0.0), "{:?}", &held[900..910]);
        assert!(held[300..].windows(2).all(|w| w[1] <= w[0] + 1e-9), "it only goes down");
        assert!(holds(900, |i| if i % 30 == 0 { 2.0 } else { 0.0 }).iter().all(|h| *h <= MAX_EVEN_S + 1e-9));
    }

    #[test]
    fn the_capture_time_is_read_with_the_escapes_taken_out() {
        let mut frame = [&[0u8, 0, 0, 1, 6, 5, 25][..], b"TELESCOPE-TIME11"].concat();
        assert_eq!(captured(&frame), None);
        frame.extend([1, 0, 0, 3, 0, 0, 3, 1, 2, 3, 4, 5, 0x80]);
        assert_eq!(captured(&frame), Some((u64::from_be_bytes([0, 0, 0, 0, 1, 2, 3, 4]) as f64 / 1e9, 1)));
    }

    /// A frame as the phone sends it: its capture time, a picture and the delimiter.
    fn frame(made: f64) -> Vec<u8> {
        let mut data = [&[0u8, 0, 0, 1, 6, 5, 25][..], b"TELESCOPE-TIME11", &[0]].concat();
        for b in ((made * 1e9) as u64).to_be_bytes() {
            if b <= 3 && data.ends_with(&[0, 0]) {
                data.push(3);
            }
            data.push(b);
        }
        data.push(0x80);
        data.extend([0, 0, 0, 1, 0x41]);
        data.extend([0xAA; 500]);
        data.extend(ACCESS_UNIT_DELIMITER);
        data
    }

    #[test]
    fn an_even_stream_goes_on_as_it_came_however_it_is_cut() {
        let mut b = Bunches::new();
        for i in 0..300 {
            let made = 5.0 + i as f64 / 30.0;
            let data = frame(made);
            let (head, tail) = data.split_at(i * 7 % data.len());
            for (part, now) in [(head, 900.0 + made), (tail, 900.01 + made)] {
                let want = if part.is_empty() { vec![] } else { vec![(part.to_vec(), None)] };
                assert_eq!(b.add(part, now), want);
            }
        }
    }

    #[test]
    fn frames_that_come_in_bunches_are_handed_on_one_by_one_at_the_pace_they_were_made() {
        let mut b = Bunches::new();
        let (mut sent, mut got, mut shows, mut waiting) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for i in 0..600 {
            let made = 5.0 + i as f64 / 30.0;
            waiting.extend(frame(made));
            // Six frames at a time, cut in the middle of the last one
            if i % 6 == 5 {
                let cut = waiting.len() - 100;
                let chunk: Vec<u8> = waiting.drain(..cut).collect();
                sent.extend(&chunk);
                for (data, show) in b.add(&chunk, 900.0 + made) {
                    got.extend(data);
                    shows.extend(show);
                }
            }
        }
        assert!(sent.starts_with(&got) && sent.len() - got.len() < 600, "every byte, in order");
        let settled = &shows[60..];
        assert!(shows.len() > 550 && settled.windows(2).all(|w| (w[1] - w[0] - 1.0 / 30.0).abs() < 0.005));
    }

    #[test]
    fn a_stream_without_delimiters_is_not_kept() {
        let mut b = Bunches::new();
        for _ in 0..40 {
            assert_eq!(b.add(&[0xAA; 1 << 20], 1.0), vec![(vec![0xAA; 1 << 20], None)]);
            assert!(b.unit.len() <= MAX_UNIT);
        }
    }
}
