use super::protocol::{self, Message};
use crate::feed::{Protocol, SocketFeed};
use telescope_core::socket::DeadlineSocket;
use telescope_core::pace::EvenTiming;
use std::time::{Duration, Instant};
use telescope_core::h264::{self, Config, Converter};
use telescope_core::i18n::tr;
use telescope_core::media::{OpenStop, Packet};

const HANDSHAKE_TIME: Duration = Duration::from_secs(5);
const VIDEO_TIME: Duration = Duration::from_secs(5);
// From a configuration to the keyframe that goes with it, whatever else arrives.
const KEYFRAME_TIME: Duration = Duration::from_secs(10);

/// The open error for HEVC.
pub(super) const UNSUPPORTED: &str = "expected H.264 video";

pub(super) struct MobcamFeed {
    socket: DeadlineSocket,
    video: Converter,
    /// When the next picture, or the keyframe being waited for, has to be here.
    video_by: Instant,
    pace: EvenTiming,
    /// When the picture read last should be shown, so ones that came bunched up leave as far apart as they were taken.
    show_at: Option<u64>,
}

impl MobcamFeed {
    /// Takes a fresh connection to the phone's Mobcam port, however it was made, up to the first picture.
    pub(super) fn open(socket: DeadlineSocket, open: &OpenStop) -> Result<SocketFeed<Self>, String> {
        let result = Self::handshake(socket).and_then(|mut feed| {
            open.report_waiting(&tr("Waiting for the first picture from the phone"));
            let first = feed.next_video()?;
            Ok(SocketFeed::new(feed, first))
        });
        result.map_err(|error| if open.stopped() { "Mobcam: stopped".into() } else { format!("Mobcam: {error}") })
    }

    fn handshake(mut socket: DeadlineSocket) -> Result<Self, String> {
        let deadline = Instant::now() + HANDSHAKE_TIME;
        socket.write_all(&protocol::CLIENT_HELLO, deadline).map_err(|error| format!("sending hello failed: {error}"))?;
        let mut hello = false;
        loop {
            match protocol::receive(&mut socket, Some((deadline, "handshake deadline exceeded")))? {
                Message::Hello(version) => {
                    telescope_core::diagnostics::events().add("INFO", &format!("Mobcam: connected to Moblin {version}"));
                    hello = true;
                }
                Message::Config { .. } | Message::Video { .. } if !hello => return Err("video arrived before the phone's hello".into()),
                Message::Config { h264, width, height, record } => {
                    let config = configure(h264, width, height, &record)?;
                    return Ok(Self { socket, video: Converter::new(config), video_by: Instant::now() + KEYFRAME_TIME, pace: EvenTiming::new(), show_at: None });
                }
                // A picture before its configuration can't be read
                Message::Video { .. } | Message::Skipped => {}
            }
        }
    }

    fn next_video(&mut self) -> Result<Packet, String> {
        loop {
            let missed = if self.video.synced() { "video progress deadline exceeded" } else { "no keyframe from the phone" };
            match protocol::receive(&mut self.socket, Some((self.video_by, missed)))? {
                Message::Video { data, keyframe, captured_ns, arrived_ns } => {
                    if !(self.video.synced() || keyframe) {
                        continue;
                    }
                    let Some(unit) = self.video.unit(&data)? else { continue };
                    if !unit.picture {
                        return Err("H.264 access unit has no picture".into());
                    }
                    self.video_by = Instant::now() + VIDEO_TIME;
                    self.show_at = Some(self.pace.due(captured_ns, arrived_ns));
                    return Ok(Packet { data: unit.data, time_ns: arrived_ns });
                }
                Message::Config { h264, width, height, record } => {
                    let config = configure(h264, width, height, &record)?;
                    // A repeat of the same one changes nothing; a new one starts again at a keyframe
                    if &config != self.video.config() {
                        let playing = self.video.synced();
                        self.video.set_config(config);
                        if playing {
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
    if h264::check_size(width.into(), height.into()).is_err() {
        return Err(format!("invalid video dimensions {width}x{height}"));
    }
    Ok(Config::from_avcc(record)?)
}

impl Protocol for MobcamFeed {
    const NAME: &'static str = "Mobcam";

    fn socket(&self) -> &DeadlineSocket {
        &self.socket
    }

    fn next_packet(&mut self) -> Result<Packet, String> {
        self.next_video()
    }

    fn show_at_ns(&mut self) -> Option<u64> {
        self.show_at.take()
    }
}
