//! One running server on the phone and the socket to it, for the camera's picture or the microphone's sound.

use super::adb::Server;
use super::control::Live;
use super::protocol::{self, Message};
use crate::feed::{Protocol, SocketFeed};
use telescope_core::socket::DeadlineSocket;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use telescope_core::audio::{AudioFeed, AudioPacket};
use telescope_core::h264::{Config, Converter, Standard};
use telescope_core::media::{FeedEnd, FeedStopper, OpenStop, Packet};

/// The server takes a moment to listen.
const START_TIME: Duration = Duration::from_secs(10);
/// Opening a camera and its encoder.
const FIRST_PICTURE_TIME: Duration = Duration::from_secs(10);
/// The encoder repeats a still picture and a quiet room still sends sound. Nothing for this long means the link is gone.
const STALL_TIME: Duration = Duration::from_secs(5);

pub(super) struct ScrcpyFeed {
    socket: DeadlineSocket,
    server: Server,
    video: Converter,
}

impl ScrcpyFeed {
    /// Connects through the forward and waits for the first picture.
    pub(super) fn open(mut server: Server, open: &OpenStop, live: &Live) -> Result<SocketFeed<Self>, String> {
        let mut socket = match connect(&mut server, open) {
            Ok(socket) => socket,
            Err(error) => return Err(failure(&mut server, open, error)),
        };
        // The server holds the picture back until its control socket has connected too. One that doesn't leaves the torch and zoom out
        live.detach();
        if let Ok(control) = connect_control(&server) {
            live.attach(control);
        }
        if let Err(error) = protocol::read_greeting(&mut socket.until(Instant::now() + FIRST_PICTURE_TIME)) {
            return Err(failure(&mut server, open, error));
        }
        let mut feed = Self { socket, server, video: Converter::default() };
        match feed.next(Instant::now() + FIRST_PICTURE_TIME) {
            Ok(first) => Ok(SocketFeed::new(feed, first)),
            Err(error) => Err(failure(&mut feed.server, open, error)),
        }
    }

    fn next(&mut self, deadline: Instant) -> Result<Packet, String> {
        loop {
            match protocol::read_message(&mut self.socket.until(deadline))? {
                // The new size arrives in the parameter sets that follow
                Message::Session { .. } => {}
                Message::Media { config: true, data } => self.video.set_config(Config::from_extradata(Standard::H264, &data)?),
                Message::Media { config: false, data } => {
                    if let Some(unit) = self.video.unit(&data)? {
                        return Ok(Packet { data: unit.data, time_ns: telescope_core::time::monotonic_ns() });
                    }
                }
            }
        }
    }
}

/// The microphone's sound, from a server that sends nothing else.
pub(super) struct ScrcpyMic {
    socket: DeadlineSocket,
    server: Server,
}

impl ScrcpyMic {
    /// Connects through the forward and waits for the phone to say its microphone is open.
    pub(super) fn open(mut server: Server, open: &OpenStop) -> Result<Self, String> {
        let mut socket = match connect(&mut server, open) {
            Ok(socket) => socket,
            Err(error) => return Err(failure(&mut server, open, error)),
        };
        if let Err(error) = protocol::read_sound_greeting(&mut socket.until(Instant::now() + FIRST_PICTURE_TIME)) {
            return Err(failure(&mut server, open, error));
        }
        // Nothing waits for the microphone's thread when the app quits, so the forward goes now
        server.close_forward();
        Ok(Self { socket, server })
    }
}

impl AudioFeed for ScrcpyMic {
    fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
        match protocol::read_sound(&mut self.socket.until(Instant::now() + STALL_TIME)) {
            Ok(data) => Ok(AudioPacket { data, time_ns: telescope_core::time::monotonic_ns(), at: None }),
            Err(_) if self.socket.stopped() => Err(FeedEnd::Stopped),
            Err(error) => {
                let reason = format!("scrcpy: microphone: {}", failure(&mut self.server, &OpenStop::default(), error));
                telescope_core::diagnostics::events().add("INFO", &reason);
                Err(FeedEnd::Error(reason))
            }
        }
    }

    fn stopper(&self) -> Option<Box<dyn FeedStopper>> {
        Some(self.socket.stopper())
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

/// The second socket to the server, which sends nothing back and takes no dummy byte.
fn connect_control(server: &Server) -> std::io::Result<std::net::TcpStream> {
    let socket = std::net::TcpStream::connect_timeout(&SocketAddr::new(Ipv4Addr::LOCALHOST.into(), server.port), Duration::from_secs(3))?;
    socket.set_nodelay(true)?;
    Ok(socket)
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

impl Protocol for ScrcpyFeed {
    const NAME: &'static str = "scrcpy";

    fn socket(&self) -> &DeadlineSocket {
        &self.socket
    }

    fn next_packet(&mut self) -> Result<Packet, String> {
        self.next(Instant::now() + STALL_TIME)
    }

    fn explain(&mut self, error: String) -> String {
        failure(&mut self.server, &OpenStop::default(), error)
    }
}
