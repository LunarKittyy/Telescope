//! The sound of a Mobcam stream, decoded and handed to the Microphone card along with its picture.

use super::protocol::SoundFormat;
use crate::mic;
use std::sync::Arc;
use telescope_core::audio::WaitingSound;
use telescope_core::media::{AudioDecoder, Media};

/// One connection's sound. Moblin sends each packet once it's encoded, which is sooner than the picture taken at that moment.
pub(super) struct Sound {
    media: Arc<dyn Media>,
    mic: mic::Connection,
    /// Called once the source is known to have sound.
    found: Box<dyn Fn() + Send>,
    format: Option<SoundFormat>,
    /// Made when someone listens; None inside when that failed.
    decoder: Option<Option<Box<dyn AudioDecoder>>>,
    waiting: WaitingSound,
    /// Sound that can't be played was noted in the log.
    said: bool,
}

impl Sound {
    pub(super) fn new(media: Arc<dyn Media>, mic: mic::Connection, found: Box<dyn Fn() + Send>) -> Self {
        Self { media, mic, found, format: None, decoder: None, waiting: WaitingSound::default(), said: false }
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
        if self.waiting.newest_picture().is_none() {
            return;
        }
        if self.mic.heard(None) {
            (self.found)();
        }
        if !self.mic.listened() {
            self.decoder = None;
            self.waiting.clear();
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
            self.waiting.arrived(Some(captured_ns.cast_signed()), arrived_ns, pcm);
        }
        self.hand_on(arrived_ns);
    }

    /// A picture captured then arrived.
    pub(super) fn picture(&mut self, captured_ns: u64, arrived_ns: u64) {
        self.waiting.picture(Some(captured_ns.cast_signed()), arrived_ns);
        self.hand_on(arrived_ns);
    }

    fn hand_on(&mut self, now: u64) {
        while let Some(pcm) = self.waiting.next(now) {
            self.mic.push_mono(&pcm);
        }
    }

    #[cfg(test)]
    pub(super) fn held_bytes(&self) -> usize {
        self.waiting.bytes()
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
