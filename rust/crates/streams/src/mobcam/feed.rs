use super::avcc::Config;
use super::protocol::{self, Message};
use crate::h264;
use crate::socket::DeadlineSocket;
use telescope_core::pace::EvenTiming;
use std::time::{Duration, Instant};
use telescope_core::i18n::tr;
use telescope_core::media::{FeedEnd, FeedStopper, OpenStop, Packet, VideoFeed};

const HANDSHAKE_TIME: Duration = Duration::from_secs(5);
const VIDEO_TIME: Duration = Duration::from_secs(5);
// From a configuration to the keyframe that goes with it, whatever else arrives.
const KEYFRAME_TIME: Duration = Duration::from_secs(10);

/// The open error for HEVC.
pub(super) const UNSUPPORTED: &str = "expected H.264 video";

pub(super) struct MobcamFeed {
    socket: DeadlineSocket,
    config: Config,
    /// When the next picture, or the keyframe being waited for, has to be here.
    video_by: Instant,
    /// Whether a keyframe has been passed on since the last change of configuration.
    synced: bool,
    first: Option<Packet>,
    end: Option<FeedEnd>,
    pace: EvenTiming,
    /// When the picture read last should be shown, so ones that came bunched up leave as far apart as they were taken.
    show_at: Option<u64>,
}

impl MobcamFeed {
    /// Takes a fresh connection to the phone's Mobcam port, however it was made, up to the first picture.
    pub(super) fn open(socket: DeadlineSocket, open: &OpenStop) -> Result<Self, String> {
        let result = Self::handshake(socket).and_then(|mut feed| {
            open.report_waiting(&tr("Waiting for the first picture from the phone"));
            feed.first = Some(feed.next_video()?);
            Ok(feed)
        });
        result.map_err(|error| if open.stopped() { "Mobcam: stopped".into() } else { format!("Mobcam: {error}") })
    }

    fn handshake(mut socket: DeadlineSocket) -> Result<Self, String> {
        let deadline = Instant::now() + HANDSHAKE_TIME;
        socket.write_all(&protocol::CLIENT_HELLO, deadline).map_err(|error| format!("sending hello failed: {error}"))?;
        let mut hello = false;
        loop {
            match protocol::receive(&mut socket, Some((deadline, "handshake deadline exceeded")))? {
                Message::Hello(about) => {
                    telescope_core::diagnostics::events().add("INFO", &format!("Mobcam: connected to {about}"));
                    hello = true;
                }
                Message::Config { .. } | Message::Video { .. } if !hello => return Err("video arrived before the phone's hello".into()),
                Message::Config { h264, width, height, record } => {
                    let config = configure(h264, width, height, &record)?;
                    return Ok(Self { socket, config, video_by: Instant::now() + KEYFRAME_TIME, synced: false, first: None, end: None, pace: EvenTiming::new(), show_at: None });
                }
                // A picture before its configuration can't be read
                Message::Video { .. } | Message::Skipped => {}
            }
        }
    }

    fn next_video(&mut self) -> Result<Packet, String> {
        loop {
            let missed = if self.synced { "video progress deadline exceeded" } else { "no keyframe from the phone" };
            match protocol::receive(&mut self.socket, Some((self.video_by, missed)))? {
                Message::Video { data, keyframe, captured_ns, arrived_ns } => {
                    if !(self.synced || keyframe) {
                        continue;
                    }
                    let (data, idr) = self.config.annex_b(&data, keyframe)?;
                    if !(self.synced || idr) {
                        continue;
                    }
                    self.synced = true;
                    self.video_by = Instant::now() + VIDEO_TIME;
                    self.show_at = Some(self.pace.due(captured_ns, arrived_ns));
                    return Ok(Packet { data, time_ns: arrived_ns });
                }
                Message::Config { h264, width, height, record } => {
                    let config = configure(h264, width, height, &record)?;
                    // A repeat of the same one changes nothing; a new one starts again at a keyframe
                    if config != self.config {
                        self.config = config;
                        if std::mem::take(&mut self.synced) {
                            self.video_by = Instant::now() + KEYFRAME_TIME;
                        }
                    }
                }
                Message::Hello(_) | Message::Skipped => {}
            }
        }
    }
}

fn configure(is_h264: bool, width: u16, height: u16, record: &[u8]) -> Result<Config, String> {
    if !is_h264 {
        return Err(UNSUPPORTED.into());
    }
    if !h264::valid_dimensions(width.into(), height.into()) {
        return Err(format!("invalid video dimensions {width}x{height}"));
    }
    Config::parse(record)
}

impl VideoFeed for MobcamFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        if let Some(end) = &self.end {
            return Err(end.clone());
        }
        if let Some(packet) = self.first.take() {
            return Ok(packet);
        }
        let result = self.next_video().map_err(|error| {
            if self.socket.stopped() {
                FeedEnd::Stopped
            } else {
                let reason = format!("Mobcam: {error}");
                telescope_core::diagnostics::events().add("INFO", &reason);
                FeedEnd::Error(reason)
            }
        });
        if let Err(end) = &result {
            self.stopper().stop();
            self.end = Some(end.clone());
        }
        result
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        self.socket.stopper()
    }

    fn is_keyframe(&self, data: &[u8]) -> bool {
        h264::self_contained_idr(data)
    }

    fn show_at_ns(&mut self) -> Option<u64> {
        self.show_at.take()
    }
}
