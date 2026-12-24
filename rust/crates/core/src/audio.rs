//! The phone's microphone into a virtual microphone. The audio crate implements these.

use serde::{Deserialize, Serialize};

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
