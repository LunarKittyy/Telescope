use super::{control::{self, Control}, mic, protocol::{self, Message}};
use crate::feed::{Protocol, SocketFeed};
use std::sync::Arc;
use std::time::{Duration, Instant};
use telescope_core::h264;
use telescope_core::i18n::tr;
use telescope_core::media::{OpenStop, Packet, ACCESS_UNIT_DELIMITER};
use crate::socket::DeadlineSocket;
use telescope_core::Value;

const HANDSHAKE_TIME: Duration = Duration::from_secs(5);
const VIDEO_TIME: Duration = Duration::from_secs(5);
// While waiting for the first keyframe, any packet shows the phone is alive.
const FIRST_PICTURE_IDLE: Duration = Duration::from_secs(10);

// A phone's VIDEO_CONFIG may be on its way in a format we have asked it to leave, or its STATE may not have arrived yet.
const FORMAT_GRACE: Duration = Duration::from_secs(2);

pub(super) struct LensLinkFeed {
    socket: DeadlineSocket,
    video_by: Instant,
    saw_video: bool,
    synced: bool,
    /// When the phone was asked for H.264 in standard colour on this connection, which happens once.
    asked: Option<Instant>,
    /// Whether the newest VIDEO_CONFIG is one that can be shown. While it isn't, video is skipped.
    usable: bool,
    /// This connection's audio.
    mic: mic::Connection,
    /// And its camera controls.
    control: control::Connection,
    state_logged: bool,
}

impl LensLinkFeed {
    pub(super) fn open(socket: DeadlineSocket, open: &OpenStop, mic: &Arc<mic::Mic>, control: &Arc<Control>, usb: bool) -> Result<SocketFeed<Self>, String> {
        let result = Self::handshake(socket, open, mic.connection(), control, usb).and_then(|mut feed| {
            open.report_waiting(&tr("Waiting for the first picture from the phone"));
            let first = feed.next_video()?;
            feed.mic.shown();
            Ok(SocketFeed::new(feed, first))
        });
        result.map_err(|error| {
            if open.stopped() { "LensLink: stopped".into() } else { format!("LensLink: {error}") }
        })
    }

    fn handshake(socket: DeadlineSocket, open: &OpenStop, mic: mic::Connection, control: &Arc<Control>, usb: bool) -> Result<Self, String> {
        let control = control.connected(socket.writer());
        let mut feed = Self {
            socket, video_by: Instant::now() + VIDEO_TIME, saw_video: false, synced: false, asked: None, usable: false, mic, control, state_logged: false,
        };
        let mut progress = Some((Instant::now() + HANDSHAKE_TIME, "handshake deadline exceeded"));
        let mut hello = false;
        let mut waiting = false;
        let mut starting = false;
        let mut state_seen = false;
        let mut unusable = false;
        loop {
            let message = match protocol::receive(&mut feed.socket, progress) {
                // A phone that sends a format we can't show and then goes quiet or away is explained by that format
                Err(_) if unusable => return Err(protocol::UNSUPPORTED.into()),
                received => received?,
            };
            match message {
                Message::Hello { standby, armed } => {
                    if !std::mem::replace(&mut hello, true) {
                        feed.control.greet(usb);
                    }
                    if standby {
                        // A phone that won't start says it's in standby again
                        let refused = std::mem::replace(&mut starting, armed && feed.control.start_camera());
                        if starting {
                            open.report_waiting(&tr("Starting the camera on the iPhone"));
                        } else if !waiting || refused {
                            open.report_waiting(&tr("Start the camera in LensLink"));
                        }
                        progress = None;
                    } else if progress.is_none() {
                        progress = Some((Instant::now() + HANDSHAKE_TIME, "VIDEO_CONFIG deadline exceeded"));
                    }
                    waiting = standby;
                }
                Message::Config { usable } if hello => {
                    if usable {
                        feed.control.camera_runs();
                        feed.usable = true;
                        return Ok(feed);
                    }
                    // The answer to a format request may follow, and so may the STATE that makes one
                    let wait = if feed.expecting_format() { HANDSHAKE_TIME } else if state_seen { return Err(protocol::UNSUPPORTED.into()) } else { FORMAT_GRACE };
                    unusable = true;
                    progress = Some((Instant::now() + wait, protocol::UNSUPPORTED));
                }
                Message::Config { .. } => return Err("VIDEO_CONFIG arrived before camera HELLO".into()),
                Message::Video { .. } if unusable => {}
                Message::Video { .. } => return Err("VIDEO arrived before VIDEO_CONFIG".into()),
                Message::State(state) => {
                    state_seen = true;
                    if feed.take_state(&state) && unusable {
                        progress = Some((Instant::now() + HANDSHAKE_TIME, protocol::UNSUPPORTED));
                    } else if unusable {
                        return Err(protocol::UNSUPPORTED.into());
                    }
                }
                Message::Audio(data) => feed.mic.push(&data),
                Message::Skipped => {}
            }
        }
    }

    /// What the phone says about its camera. Once per connection, one that shows another codec or colour is asked for H.264 in standard
    /// colour. True if it was.
    fn take_state(&mut self, state: &Value) -> bool {
        if !std::mem::replace(&mut self.state_logged, true) {
            log_state(state);
        }
        self.control.state(state);
        let Some(command) = protocol::format_request(state).filter(|_| self.asked.is_none()) else { return false };
        telescope_core::diagnostics::events().add("INFO", &format!("LensLink: asking the phone for H.264 in standard colour ({command})"));
        self.control.send(command);
        self.asked = Some(Instant::now());
        true
    }

    /// Whether a VIDEO_CONFIG now may be the phone's answer to the request.
    fn expecting_format(&self) -> bool {
        self.asked.is_some_and(|at| at.elapsed() < HANDSHAKE_TIME)
    }

    fn next_video(&mut self) -> Result<Packet, String> {
        loop {
            let progress = match (self.usable, self.synced) {
                (false, _) => Some((self.video_by, protocol::UNSUPPORTED)),
                (true, true) => Some((self.video_by, "video progress deadline exceeded")),
                (true, false) => Some((Instant::now() + FIRST_PICTURE_IDLE, "no data from the phone")),
            };
            match protocol::receive(&mut self.socket, progress)? {
                Message::Video { .. } if !self.usable => {}
                Message::Video { mut data, keyframe, arrived_ns } => {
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
                    data.extend_from_slice(&ACCESS_UNIT_DELIMITER);
                    return Ok(Packet { data, time_ns: arrived_ns });
                }
                // What we asked for: the picture starts again from a fresh keyframe
                Message::Config { usable } if self.expecting_format() => {
                    self.synced &= usable && self.usable;
                    self.usable = usable;
                    self.video_by = Instant::now() + if usable { VIDEO_TIME } else { HANDSHAKE_TIME };
                }
                Message::Config { usable: false } => return Err(protocol::UNSUPPORTED.into()),
                Message::Config { .. } if self.saw_video => return Err("VIDEO_CONFIG changed during video".into()),
                Message::Hello { .. } => return Err("HELLO received after VIDEO_CONFIG".into()),
                Message::Config { .. } | Message::Skipped => {}
                Message::State(state) => {
                    self.take_state(&state);
                }
                Message::Audio(data) => self.mic.push(&data),
            }
        }
    }
}

impl Protocol for LensLinkFeed {
    const NAME: &'static str = "LensLink";

    fn socket(&self) -> &DeadlineSocket {
        &self.socket
    }

    fn next_packet(&mut self) -> Result<Packet, String> {
        self.next_video()
    }

    fn ended(&mut self) {
        self.mic.end();
    }
}

fn log_state(state: &Value) {
    telescope_core::diagnostics::events().add("INFO", &format!("LensLink STATE: {state}"));
}
