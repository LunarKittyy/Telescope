//! The TCP connections HTTP streams are read over. ureq's own ends a read from another thread by shutting the socket down, which wakes
//! nothing on Windows: a Stop there waited for the read's time limit.

use super::client::TIMEOUT;
use std::io::ErrorKind;
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;
use telescope_core::media::OpenStop;
use telescope_core::socket::DeadlineSocket;
use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, ShutdownHandle, Transport};
use ureq::Error;

#[derive(Debug)]
pub struct Tcp;

pub struct Connection {
    /// Never locked, only there because ureq wants a connection that could be shared.
    socket: Mutex<DeadlineSocket>,
    buffers: LazyBuffers,
    /// Lets the agent end it, for as long as it's there.
    _handle: Arc<Handle>,
}

struct Handle(OpenStop);

impl ShutdownHandle for Handle {
    fn shutdown(&self) {
        self.0.stop();
    }
}

fn deadline(timeout: NextTimeout) -> Instant {
    Instant::now() + (*timeout.after).min(TIMEOUT)
}

fn failed(error: std::io::Error, timeout: NextTimeout) -> Error {
    if error.kind() == ErrorKind::TimedOut { Error::Timeout(timeout.reason) } else { error.into() }
}

impl Connector for Tcp {
    type Out = Connection;

    fn connect(&self, details: &ConnectionDetails, _: Option<()>) -> Result<Option<Connection>, Error> {
        let handle = Arc::new(Handle(OpenStop::default()));
        // Before the connect, so a Stop ends that as well
        (details.register_shutdown)(Arc::downgrade(&handle) as Weak<dyn ShutdownHandle>)?;
        let by = deadline(details.timeout);
        let mut last = Error::HostNotFound;
        for (tried, address) in details.addrs.iter().enumerate() {
            // An address that doesn't answer leaves the others their share of the time
            let share = by.saturating_duration_since(Instant::now()) / (details.addrs.len() - tried) as u32;
            match DeadlineSocket::connect(*address, Instant::now() + share, &handle.0).and_then(|socket| socket.no_delay().map(|()| socket)) {
                Ok(socket) => {
                    let buffers = LazyBuffers::new(details.config.input_buffer_size(), details.config.output_buffer_size());
                    return Ok(Some(Connection { socket: Mutex::new(socket), buffers, _handle: handle }));
                }
                Err(error) => last = failed(error, details.timeout),
            }
        }
        Err(last)
    }
}

impl Connection {
    fn parts(&mut self) -> (&mut DeadlineSocket, &mut LazyBuffers) {
        (self.socket.get_mut().unwrap_or_else(|e| e.into_inner()), &mut self.buffers)
    }
}

impl Transport for Connection {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let timeout = timeout.for_write();
        let (socket, buffers) = self.parts();
        socket.write_all(&Buffers::output(buffers)[..amount], deadline(timeout)).map_err(|e| failed(e, timeout))
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let timeout = timeout.for_read();
        let (socket, buffers) = self.parts();
        let read = socket.read_until(buffers.input_append_buf(), Some(deadline(timeout))).map_err(|e| failed(e, timeout))?;
        buffers.input_appended(read);
        Ok(read > 0)
    }

    fn is_open(&mut self) -> bool {
        self.parts().0.is_idle()
    }
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connection")
    }
}
