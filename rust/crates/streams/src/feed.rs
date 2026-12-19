//! What every source that speaks its own protocol over a [`DeadlineSocket`] shares: the feed it hands the stream.

use crate::socket::DeadlineSocket;
use telescope_core::h264;
use telescope_core::media::{FeedEnd, FeedStopper, Packet, VideoFeed};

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
}

impl<P: Protocol> SocketFeed<P> {
    pub(crate) fn new(protocol: P, first: Packet) -> Self {
        Self { protocol, first: Some(first), end: None }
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
        self.protocol.next_packet().map_err(|error| {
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

    fn is_keyframe(&self, data: &[u8]) -> bool {
        h264::starts_decoding(data)
    }

    fn show_at_ns(&mut self) -> Option<u64> {
        self.protocol.show_at_ns()
    }
}
