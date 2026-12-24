//! The sound of a Mobcam stream, decoded and handed to the Microphone card along with its picture.

use super::protocol::SoundFormat;
use crate::mic;
use std::collections::VecDeque;
use std::sync::Arc;
use telescope_core::media::{AudioDecoder, Media};

/// How far sound may be ahead of the picture when it's handed on: about what the audio buffer holds it back longer than a picture takes.
const LEAD_NS: u64 = 40_000_000;
/// Sound further ahead than this isn't timed by the pictures' clock, so it isn't held for one.
const MAX_AHEAD_NS: u64 = 1_000_000_000;
/// The longest sound waits for its picture.
const MAX_WAIT_NS: u64 = 300_000_000;
/// The most bytes held, a second of sound.
const MAX_HELD: usize = 96_000;
/// How many pictures tell how long one usually takes to get here, about a second of them.
const PICTURES: usize = 30;

/// One connection's sound. Moblin sends each packet once it's encoded, which is sooner than the picture taken at that moment.
pub(super) struct Sound {
    media: Arc<dyn Media>,
    mic: mic::Connection,
    /// Called once the source is known to have sound.
    found: Box<dyn Fn() + Send>,
    format: Option<SoundFormat>,
    /// Made when someone listens; None inside when that failed.
    decoder: Option<Option<Box<dyn AudioDecoder>>>,
    /// When each piece was captured, on the phone's clock, and when it arrived, on ours.
    held: VecDeque<(u64, u64, Vec<u8>)>,
    held_bytes: usize,
    /// When the newest picture was captured.
    picture: Option<u64>,
    /// How much later than their stamps the latest pictures arrived, the phone's clock against ours.
    delays: VecDeque<i64>,
    /// The middle one of them.
    usual_delay: i64,
    /// Sound that can't be played was noted in the log.
    said: bool,
}

impl Sound {
    pub(super) fn new(media: Arc<dyn Media>, mic: mic::Connection, found: Box<dyn Fn() + Send>) -> Self {
        Self { media, mic, found, format: None, decoder: None, held: VecDeque::new(), held_bytes: 0, picture: None, delays: VecDeque::new(), usual_delay: 0, said: false }
    }

    /// Takes the format of what follows. A repeat of the same one changes nothing.
    pub(super) fn configure(&mut self, format: Option<SoundFormat>) {
        if format.is_none() {
            self.note("Telescope can't play this format");
        }
        if self.format != format {
            self.format = format;
            self.decoder = None;
        }
    }

    pub(super) fn take(&mut self, packet: &[u8], captured_ns: u64, arrived_ns: u64) {
        let Some(format) = &self.format else { return };
        // Before the first picture there's nothing to be in time with
        if self.picture.is_none() {
            return;
        }
        if self.mic.heard(None) {
            (self.found)();
        }
        if !self.mic.listened() {
            self.decoder = None;
            self.held.clear();
            self.held_bytes = 0;
            return;
        }
        if self.decoder.is_none() {
            let made = match format {
                SoundFormat::Aac(config) => self.media.aac_decoder(config),
                SoundFormat::Opus => self.media.opus_decoder(),
            };
            if let Err(why) = &made {
                self.note(why);
            }
            self.decoder = Some(made.ok());
        }
        let Some(Some(decoder)) = &mut self.decoder else { return };
        let pcm = decoder.decode(packet);
        if !pcm.is_empty() {
            self.held_bytes += pcm.len();
            self.held.push_back((captured_ns, arrived_ns, pcm));
        }
        self.hand_on(arrived_ns);
    }

    /// A picture captured then arrived.
    pub(super) fn picture(&mut self, captured_ns: u64, arrived_ns: u64) {
        self.picture = Some(captured_ns);
        if self.delays.len() == PICTURES {
            self.delays.pop_front();
        }
        self.delays.push_back(arrived_ns.wrapping_sub(captured_ns).cast_signed());
        let mut sorted: Vec<i64> = self.delays.iter().copied().collect();
        sorted.sort_unstable();
        self.usual_delay = sorted[sorted.len() / 2];
        self.hand_on(arrived_ns);
    }

    /// Passes on the sound whose picture is here, or would be by now if the phone weren't pausing them for another size.
    fn hand_on(&mut self, now: u64) {
        while let Some((captured, arrived, _)) = self.held.front() {
            let ahead = captured.saturating_sub(self.picture.unwrap_or(0));
            let taken = now.wrapping_sub(*captured).cast_signed();
            let due = taken >= self.usual_delay.saturating_sub_unsigned(LEAD_NS);
            let early = ahead > LEAD_NS && ahead <= MAX_AHEAD_NS && !due;
            if early && self.held_bytes <= MAX_HELD && now.saturating_sub(*arrived) < MAX_WAIT_NS {
                break;
            }
            let Some((_, _, pcm)) = self.held.pop_front() else { break };
            self.held_bytes -= pcm.len();
            self.mic.push_mono(&pcm);
        }
    }

    #[cfg(test)]
    pub(super) fn held_bytes(&self) -> usize {
        self.held_bytes
    }

    pub(super) fn end(&mut self) {
        self.mic.end();
    }

    fn note(&mut self, why: &str) {
        if !std::mem::replace(&mut self.said, true) {
            telescope_core::diagnostics::events().add("INFO", &format!("Mobcam: no sound: {why}"));
        }
    }
}
