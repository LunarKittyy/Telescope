use super::{h264, protocol::{self, Message}};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use telescope_core::i18n::tr;
use telescope_core::media::{FeedEnd, FeedStopper, OpenStop, Packet, VideoFeed};
use crate::tcp::TcpReader;
use telescope_core::Value;

const CONNECT_TIME: Duration = Duration::from_secs(3);
const HANDSHAKE_TIME: Duration = Duration::from_secs(5);
const VIDEO_TIME: Duration = Duration::from_secs(5);
// While waiting for the first keyframe, any packet shows the phone is alive.
const FIRST_PICTURE_IDLE: Duration = Duration::from_secs(10);

pub(super) struct LensLinkFeed {
    socket: TcpReader,
    video_by: Instant,
    saw_video: bool,
    synced: bool,
    first: Option<Packet>,
    end: Option<FeedEnd>,
}

impl LensLinkFeed {
    pub(super) fn open(address: SocketAddr, open: &OpenStop) -> Result<Self, String> {
        let result = Self::handshake(address, open).and_then(|mut feed| {
            open.report_waiting(&tr("Waiting for the first picture from the phone"));
            feed.first = Some(feed.next_video()?);
            Ok(feed)
        });
        result.map_err(|error| {
            if open.stopped() { "LensLink: stopped".into() } else { format!("LensLink: {error}") }
        })
    }

    fn handshake(address: SocketAddr, open: &OpenStop) -> Result<Self, String> {
        let mut socket = TcpReader::connect(address, Instant::now() + CONNECT_TIME, open)
            .map_err(|error| format!("TCP connect failed: {error}"))?;
        let mut progress = Some((Instant::now() + HANDSHAKE_TIME, "handshake deadline exceeded"));
        let mut hello = false;
        let mut waiting = false;
        loop {
            match protocol::receive(&mut socket, progress)? {
                Message::Hello { standby } => {
                    hello = true;
                    if standby {
                        if !waiting {
                            open.report_waiting(&tr("Start the camera in LensLink"));
                        }
                        progress = None;
                    } else if progress.is_none() {
                        progress = Some((Instant::now() + HANDSHAKE_TIME, "VIDEO_CONFIG deadline exceeded"));
                    }
                    waiting = standby;
                }
                Message::Config if hello => return Ok(Self {
                    socket, video_by: Instant::now() + VIDEO_TIME, saw_video: false, synced: false, first: None, end: None,
                }),
                Message::Config => return Err("VIDEO_CONFIG arrived before camera HELLO".into()),
                Message::Video { .. } => return Err("VIDEO arrived before VIDEO_CONFIG".into()),
                Message::State(state) => log_state(&state),
                Message::Skipped => {}
            }
        }
    }

    fn next_video(&mut self) -> Result<Packet, String> {
        loop {
            let progress = if self.synced {
                Some((self.video_by, "video progress deadline exceeded"))
            } else {
                Some((Instant::now() + FIRST_PICTURE_IDLE, "no data from the phone"))
            };
            match protocol::receive(&mut self.socket, progress)? {
                Message::Video { data, keyframe, arrived_ns } => {
                    self.saw_video = true;
                    let idr = h264::check_access_unit(&data)?;
                    if !(self.synced || keyframe && idr) {
                        continue;
                    }
                    if keyframe != idr {
                        return Err("VIDEO keyframe flag and parameter sets do not match".into());
                    }
                    self.synced = true;
                    self.video_by = Instant::now() + VIDEO_TIME;
                    return Ok(Packet { data, time_ns: arrived_ns });
                }
                Message::Config if self.saw_video => return Err("VIDEO_CONFIG changed during video".into()),
                Message::Hello { .. } => return Err("HELLO received after VIDEO_CONFIG".into()),
                Message::Config | Message::Skipped => {}
                Message::State(state) => log_state(&state),
            }
        }
    }
}

impl VideoFeed for LensLinkFeed {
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
                let reason = format!("LensLink: {error}");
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
}

fn log_state(state: &Value) {
    telescope_core::diagnostics::events().add("INFO", &format!("LensLink STATE: {state}"));
}
