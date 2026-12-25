//! What every source that speaks its own protocol over a [`DeadlineSocket`] shares: the feed it hands the stream.

use telescope_core::socket::DeadlineSocket;
use telescope_core::frame_rate::{FrameRate, SharedRate};
use telescope_core::h264::Standard;
use telescope_core::media::{FeedEnd, FeedStopper, Packet, VideoFeed};
use std::time::Duration;

/// How long a sender may take over each step. A source has its own copy, so a test can hand in others.
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// Saying what it is and what its video is.
    pub handshake: Duration,
    /// The next picture.
    pub video: Duration,
    /// The first keyframe after a usable configuration, whatever else arrives.
    pub keyframe: Duration,
    /// A message, once it has begun.
    pub message: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self { handshake: Duration::from_secs(5), video: Duration::from_secs(5), keyframe: Duration::from_secs(10), message: Duration::from_secs(3) }
    }
}

/// What a source remembers of its sender's rate between opens, so a stream that reconnects starts at the rate it had.
#[derive(Default)]
pub(crate) struct LastRate(std::sync::Mutex<Option<SharedRate>>);

impl LastRate {
    /// Takes the rate from a feed just opened.
    pub(crate) fn remember(&self, feed: &dyn VideoFeed) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = feed.frame_rate();
    }

    /// The rate last found, or the starting guess.
    pub(crate) fn fps(&self) -> u32 {
        let known = self.0.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(0, |cell| cell.load(std::sync::atomic::Ordering::Relaxed));
        if known > 0 { known } else { telescope_core::frame_rate::STARTING_GUESS }
    }
}

/// A source's protocol on an open connection.
pub(crate) trait Protocol: Send {
    /// The source in the log.
    const NAME: &'static str;

    fn socket(&self) -> &DeadlineSocket;

    /// The next access unit, checked and with a delimiter after it.
    fn next_packet(&mut self) -> Result<Packet, String>;

    /// Adds what else is known about why the stream ended.
    fn explain(&mut self, error: String) -> String {
        error
    }

    /// The stream ended, by itself or from this side.
    fn ended(&mut self) {}

    /// The rate the sender says it runs at, when the connection told.
    fn stated_fps(&self) -> Option<f64> {
        None
    }

    /// See [`VideoFeed::is_keyframe`].
    fn is_keyframe(&self, data: &[u8]) -> bool {
        Standard::H264.starts_decoding(data)
    }

    /// See [`VideoFeed::show_at_ns`].
    fn show_at_ns(&mut self) -> Option<u64> {
        None
    }
}

/// Hands on the first packet, which the open waited for, then the rest. Once it has ended it stays ended.
pub(crate) struct SocketFeed<P> {
    protocol: P,
    first: Option<Packet>,
    end: Option<FeedEnd>,
    rate: FrameRate,
    said: Option<f64>,
}

impl<P: Protocol> SocketFeed<P> {
    pub(crate) fn new(protocol: P, first: Packet) -> Self {
        let mut feed = Self { protocol, first: None, end: None, rate: FrameRate::default(), said: None };
        feed.note(&first);
        feed.first = Some(first);
        feed
    }

    /// Learns the rate from a packet and from what the connection says, each time it says another.
    fn note(&mut self, packet: &Packet) {
        if let Some(fps) = self.protocol.stated_fps().filter(|fps| self.said != Some(*fps)) {
            self.said = Some(fps);
            self.rate.stated(fps);
        }
        self.rate.frame(packet.time_ns);
    }
}

impl<P: Protocol> VideoFeed for SocketFeed<P> {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        if let Some(end) = &self.end {
            return Err(end.clone());
        }
        if let Some(packet) = self.first.take() {
            return Ok(packet);
        }
        let next = self.protocol.next_packet();
        if let Ok(packet) = &next {
            self.note(packet);
        }
        next.map_err(|error| {
            let end = if self.protocol.socket().stopped() {
                FeedEnd::Stopped
            } else {
                let reason = format!("{}: {}", P::NAME, self.protocol.explain(error));
                telescope_core::diagnostics::events().add("INFO", &reason);
                FeedEnd::Error(reason)
            };
            self.protocol.ended();
            self.stopper().stop();
            self.end = Some(end.clone());
            end
        })
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        self.protocol.socket().stopper()
    }

    fn frame_rate(&self) -> Option<SharedRate> {
        Some(self.rate.shared())
    }

    fn is_keyframe(&self, data: &[u8]) -> bool {
        self.protocol.is_keyframe(data)
    }

    fn show_at_ns(&mut self) -> Option<u64> {
        self.protocol.show_at_ns()
    }
}
