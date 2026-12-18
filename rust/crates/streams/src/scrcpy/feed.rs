//! One running camera: the server on the phone and the video socket to it.

use super::adb::Server;
use super::protocol::{self, Assembler, Message};
use crate::socket::DeadlineSocket;
use std::io::{ErrorKind, Read};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use telescope_core::media::{FeedEnd, FeedStopper, OpenStop, Packet, VideoFeed};

/// The server takes a moment to listen.
const START_TIME: Duration = Duration::from_secs(10);
/// Opening a camera and its encoder.
const FIRST_PICTURE_TIME: Duration = Duration::from_secs(10);
/// The encoder repeats a still picture. Silence this long means the link or the camera is gone.
const STALL_TIME: Duration = Duration::from_secs(5);

/// The socket read up to a deadline.
struct Until<'a>(&'a mut DeadlineSocket, Instant);

impl Read for Until<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.0.read_until(buffer, Some(self.1))
    }
}

pub(super) struct ScrcpyFeed {
    socket: DeadlineSocket,
    server: Server,
    assembler: Assembler,
    first: Option<Packet>,
    end: Option<FeedEnd>,
}

impl ScrcpyFeed {
    /// Connects through the forward and waits for the first picture.
    pub(super) fn open(mut server: Server, open: &OpenStop) -> Result<Self, String> {
        let mut socket = match connect(&mut server, open) {
            Ok(socket) => socket,
            Err(error) => return Err(failure(&mut server, open, error)),
        };
        if let Err(error) = protocol::read_greeting(&mut Until(&mut socket, Instant::now() + FIRST_PICTURE_TIME)) {
            return Err(failure(&mut server, open, error));
        }
        let mut feed = Self { socket, server, assembler: Assembler::default(), first: None, end: None };
        match feed.next(Instant::now() + FIRST_PICTURE_TIME) {
            Ok(packet) => feed.first = Some(packet),
            Err(error) => return Err(failure(&mut feed.server, open, error)),
        }
        Ok(feed)
    }

    fn next(&mut self, deadline: Instant) -> Result<Packet, String> {
        loop {
            match protocol::read_message(&mut Until(&mut self.socket, deadline))? {
                // The new size arrives in the parameter sets that follow
                Message::Session { .. } => {}
                Message::Media { config, key, data } => {
                    if let Some(data) = self.assembler.push(config, key, data)? {
                        return Ok(Packet { data, time_ns: telescope_core::time::monotonic_ns() });
                    }
                }
            }
        }
    }
}

fn connect(server: &mut Server, open: &OpenStop) -> Result<DeadlineSocket, String> {
    let address = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), server.port);
    let deadline = Instant::now() + START_TIME;
    while Instant::now() < deadline && !open.stopped() {
        if server.ended() {
            return Err("the server stopped".into());
        }
        // adb accepts the connection whether or not the server listens yet. The dummy byte says it does
        if let Ok(mut socket) = DeadlineSocket::connect(address, deadline, open) {
            match socket.read_until(&mut [0], Some(deadline)) {
                Ok(1) => return Ok(socket),
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("the server didn't answer".into())
}

/// Adds what the server said, when it gave up and said why.
fn failure(server: &mut Server, open: &OpenStop, error: String) -> String {
    if open.stopped() {
        return error;
    }
    // Its last words take a moment to come through adb
    let deadline = Instant::now() + Duration::from_secs(1);
    while !server.ended() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    if !server.ended() {
        return error;
    }
    std::thread::sleep(Duration::from_millis(50));
    format!("{error} ({})", server.error())
}

impl VideoFeed for ScrcpyFeed {
    fn read(&mut self) -> Result<Packet, FeedEnd> {
        if let Some(end) = &self.end {
            return Err(end.clone());
        }
        if let Some(packet) = self.first.take() {
            return Ok(packet);
        }
        self.next(Instant::now() + STALL_TIME).map_err(|error| {
            let end = if self.socket.stopped() {
                FeedEnd::Stopped
            } else {
                let reason = format!("scrcpy: {}", failure(&mut self.server, &OpenStop::default(), error));
                telescope_core::diagnostics::events().add("INFO", &reason);
                FeedEnd::Error(reason)
            };
            self.socket.stopper().stop();
            self.end = Some(end.clone());
            end
        })
    }

    fn stopper(&self) -> Box<dyn FeedStopper> {
        self.socket.stopper()
    }
}
