//! The phone's microphone into a virtual microphone. The audio crate implements these.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Audio as it arrives from the phone, before decoding.
#[derive(Clone, Debug, Default)]
pub struct AudioPacket {
    pub data: Vec<u8>,
    pub time_ns: u64,
    /// The number of its first sample in the source's own count, which shows what got lost before it; None when the source doesn't count.
    pub at: Option<i64>,
}

/// What the microphone card asks for (the Microphone plugin's settings that change the sound itself).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MicSettings {
    pub muted: bool,
    pub gain_db: f32,
    pub limiter: bool,
    pub noise_reduction: bool,
    pub auto_level: bool,
}

/// Levels for the card's meter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MicLevel {
    pub peak: f32,
    pub rms: f32,
}

/// A running microphone stream from one phone to the virtual microphone.
pub trait MicStream: Send {
    fn set_settings(&mut self, settings: &MicSettings);
    fn level(&self) -> MicLevel;
    fn stop(self: Box<Self>);
}

/// Encoded audio from a phone, read on the audio thread.
pub trait AudioFeed: Send {
    fn read(&mut self) -> Result<AudioPacket, crate::media::FeedEnd>;
    /// What ends a blocked read from another thread; None when reads come back by themselves.
    fn stopper(&self) -> Option<Box<dyn crate::media::FeedStopper>> {
        None
    }
    /// Whether what the last read() gave starts a new run of audio (its source reconnected), so its timing says nothing about
    /// what came before.
    fn restarted(&mut self) -> bool {
        false
    }
}

/// Takes the sound that comes along with a video feed, on the thread that reads the feed.
pub trait SoundSink: Send {
    /// Called for each packet of sound that arrives; false while nobody listens, so it isn't decoded for nothing.
    fn wanted(&mut self) -> bool;
    /// Decoded sound, 48 kHz mono s16le.
    fn push(&mut self, pcm: &[u8]);
    /// The sound comes in this format, which can't be played.
    fn cannot_play(&mut self, codec: &str) {
        let _ = codec;
    }
}

/// How far sound may be ahead of its picture when it's handed on: about what the audio buffer holds it back longer than a picture takes.
pub const SOUND_LEAD_NS: i64 = 40_000_000;
/// Sound and picture further apart than this aren't timed by the same clock (a camera with a wrong one), so neither waits for the other.
pub const ONE_CLOCK_NS: i64 = 1_000_000_000;
/// The longest sound waits for its picture after it arrived, so a sender whose two clocks drift apart doesn't make it later and later.
const MAX_SOUND_WAIT_NS: u64 = 300_000_000;
/// The most sound held for its picture, a second of it: a sender whose picture times stand still would fill the memory.
const MAX_HELD: usize = 96_000;
/// How many pictures tell how long one usually takes to get here, about a second of them.
const PICTURES: usize = 30;

/// Decoded sound (48 kHz mono s16le) waiting for the picture it was recorded with, since many senders send sound sooner than the encoder gives
/// its picture. Times are nanoseconds, recorded on the sender's clock and arrived on ours.
#[derive(Default)]
pub struct WaitingSound {
    held: VecDeque<(Option<i64>, u64, Vec<u8>)>,
    bytes: usize,
    /// When the newest picture was recorded.
    picture: Option<i64>,
    /// How much later than their stamps the latest pictures arrived, the sender's clock against ours.
    delays: VecDeque<i64>,
    /// The middle one of them.
    usual_delay: i64,
}

impl WaitingSound {
    pub fn arrived(&mut self, recorded: Option<i64>, now: u64, pcm: Vec<u8>) {
        self.bytes += pcm.len();
        self.held.push_back((recorded, now, pcm));
    }

    pub fn picture(&mut self, recorded: Option<i64>, now: u64) {
        self.picture = recorded;
        let Some(recorded) = recorded else { return };
        if self.delays.len() == PICTURES {
            self.delays.pop_front();
        }
        self.delays.push_back(now.cast_signed().saturating_sub(recorded));
        let mut sorted: Vec<i64> = self.delays.iter().copied().collect();
        sorted.sort_unstable();
        self.usual_delay = sorted[sorted.len() / 2];
    }

    pub fn newest_picture(&self) -> Option<i64> {
        self.picture
    }

    /// The next sound whose picture is here, or would be by now if the sender weren't pausing them.
    pub fn next(&mut self, now: u64) -> Option<Vec<u8>> {
        let &(recorded, arrived, _) = self.held.front()?;
        let early = recorded.zip(self.picture).is_some_and(|(sound, picture)| {
            let ahead = sound.saturating_sub(picture);
            let due = now.cast_signed().saturating_sub(sound) >= self.usual_delay.saturating_sub(SOUND_LEAD_NS);
            ahead > SOUND_LEAD_NS && ahead <= ONE_CLOCK_NS && !due
        });
        if early && self.bytes <= MAX_HELD && now.saturating_sub(arrived) < MAX_SOUND_WAIT_NS {
            return None;
        }
        let (_, _, pcm) = self.held.pop_front()?;
        self.bytes -= pcm.len();
        Some(pcm)
    }

    pub fn clear(&mut self) {
        self.held.clear();
        self.bytes = 0;
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Whose microphone a source brings, which is what the Microphone card calls it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicOf {
    Phone,
    Browser,
    /// The sound of a network stream, whatever records it.
    Stream,
}

/// The microphones of stream sources that aren't phones (a browser's), by source id.
pub trait SourceAudio: Send + Sync {
    /// None: not one of its sources. Otherwise the source's mic, 48 kHz mono s16le like the phone's /v1/audio, or the
    /// reason there's none to show on the Microphone card.
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn AudioFeed>, String>>;
    /// open(), which `stop` ends while it's still waiting for the mic; a source that opens at once just opens.
    fn open_stoppable(&self, source_id: &str, _stop: &crate::media::OpenStop) -> Option<Result<Box<dyn AudioFeed>, String>> {
        self.open(source_id)
    }
    /// Whether this source is one of its own.
    fn has(&self, source_id: &str) -> bool;
    /// Whose mic the card is about while this source is picked; None: not one of its sources.
    fn mic_of(&self, source_id: &str) -> Option<MicOf> {
        self.has(source_id).then_some(MicOf::Phone)
    }
    /// What the audio worker goes by (its key and jitter target), the way a phone's goes by its URL.
    fn key(&self, source_id: &str) -> String;
}

pub trait Audio: Send + Sync {
    /// Whether the virtual microphone is set up on this computer, and if not, why.
    fn virtual_mic_ready(&self) -> Result<(), String>;
    fn start(&self, feed: Box<dyn AudioFeed>, settings: &MicSettings) -> Result<Box<dyn MicStream>, String>;
}

/// Fills a buffer with the microphone's next samples (48 kHz mono), whenever an app takes some.
pub type FillMic = Box<dyn FnMut(&mut [i16]) + Send>;

/// Makes microphones other apps can record from.
pub trait MicDevices: Send + Sync {
    /// Adds one apps know by `name` and list as `label`; it's there until it's dropped.
    fn add(&self, name: &str, label: &str) -> Result<std::sync::Arc<dyn MicDevice>, String>;
}

/// A microphone other apps can record from. It asks for sound only while one does, at the pace they take it.
pub trait MicDevice: Send + Sync {
    /// Where its sound comes from now; None is silence. Once this returns, what filled it before isn't called any more.
    fn fill_from(&self, fill: Option<FillMic>);
    /// Whether the sound server still has it.
    fn alive(&self) -> bool;
    /// Whether the sound server let go of it while going on itself, before anything took sound from it. False when it can't tell.
    fn refused(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    /// What is handed on of sound recorded at these ms, with the newest picture at `picture`.
    fn handed_on(sound: &[Option<i64>], picture: Option<i64>) -> usize {
        let mut waiting = WaitingSound::default();
        waiting.picture(picture.map(|ms| ms * MS), 0);
        for at in sound {
            waiting.arrived(at.map(|ms| ms * MS), 0, vec![0; 2]);
        }
        std::iter::from_fn(|| waiting.next(0)).count()
    }

    #[test]
    fn sound_waits_for_its_picture_but_not_for_a_clock_that_is_off() {
        assert_eq!(handed_on(&[Some(0), Some(20), Some(41), Some(60)], Some(0)), 2, "the picture is behind");
        assert_eq!(handed_on(&[Some(0), Some(20)], Some(500)), 2, "the sound is behind");
        assert_eq!(handed_on(&[Some(5_000), Some(i64::MAX / MS)], Some(-5_000)), 2, "the two clocks have nothing to do with each other");
        assert_eq!(handed_on(&[Some(0), Some(500)], None), 2, "no picture yet");
        assert_eq!(handed_on(&[None, None], Some(0)), 2, "no times at all");
    }

    #[test]
    fn sound_waits_no_longer_than_usual_while_the_sender_sends_no_pictures() {
        // Each picture takes 100 ms to get here and sound nothing, on a clock that is an hour ahead
        let hour = 3_600_000 * MS;
        let mut waiting = WaitingSound::default();
        let mut waits = Vec::new();
        for ms in 0..3_000_i64 {
            let now = (ms * MS).cast_unsigned();
            if ms % 33 == 0 && ms >= 100 && !(2_000..2_500).contains(&ms) {
                waiting.picture(Some(hour + (ms - 100) * MS), now);
            }
            if ms % 20 == 0 && ms >= 1_000 {
                waiting.arrived(Some(hour + ms * MS), now, ms.to_le_bytes().to_vec());
            }
            while let Some(pcm) = waiting.next(now) {
                waits.push(ms - i64::from_le_bytes(pcm.try_into().unwrap()));
            }
        }
        assert!(waits.len() > 90 && waits.iter().all(|wait| (50..=100).contains(wait)), "{waits:?}");
    }

    #[test]
    fn sound_held_for_a_picture_that_never_comes_stays_limited() {
        let mut waiting = WaitingSound::default();
        waiting.picture(Some(0), 0);
        for _ in 0..1000 {
            waiting.arrived(Some(500 * MS), 0, vec![0; 1920]);
            while waiting.next(0).is_some() {}
        }
        assert_eq!(waiting.bytes(), MAX_HELD);
    }

    #[test]
    fn sound_never_gets_later_and_later_when_the_senders_clocks_drift_apart() {
        for parts_per_million in [100, 1000] {
            let (mut waiting, mut sent, mut latest) = (WaitingSound::default(), VecDeque::new(), 0);
            for n in 0..6 * 3600 * 30 {
                let now = n * 33_333_333;
                waiting.picture(Some(now), now as u64);
                waiting.arrived(Some(now + now / 1_000_000 * parts_per_million), now as u64, vec![0; 3200]);
                sent.push_back(now);
                while waiting.next(now as u64).is_some() {
                    latest = latest.max(now - sent.pop_front().unwrap());
                }
            }
            assert!((200 * MS..340 * MS).contains(&latest), "{} ms late at {parts_per_million} ppm", latest / MS);
        }
    }
}
