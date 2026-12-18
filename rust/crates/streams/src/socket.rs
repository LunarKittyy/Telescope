//! A deadline-bound connection (TCP, or a Unix socket) for stream sources that can be stopped while blocked on it.

use telescope_core::media::{FeedStopper, OpenStop};
use polling::{Event, Events, Poller};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub struct DeadlineSocket {
    stop: Arc<SocketStop>,
    events: Events,
}

struct SocketStop {
    poller: Poller,
    socket: Socket,
    stopped: AtomicBool,
}

struct Stopper(Arc<SocketStop>);

impl FeedStopper for Stopper {
    fn stop(&self) {
        self.0.stop();
    }
}

impl SocketStop {
    fn stop(&self) {
        if !self.stopped.swap(true, Ordering::AcqRel) {
            let _ = self.socket.shutdown(Shutdown::Both);
            let _ = self.poller.notify();
        }
    }
}

impl DeadlineSocket {
    pub fn connect(address: SocketAddr, deadline: Instant, open: &OpenStop) -> io::Result<Self> {
        Self::connect_to(Domain::for_address(address), Some(Protocol::TCP), &address.into(), deadline, open)
    }

    #[cfg(unix)]
    pub fn connect_unix(path: &std::path::Path, deadline: Instant, open: &OpenStop) -> io::Result<Self> {
        Self::connect_to(Domain::UNIX, None, &SockAddr::unix(path)?, deadline, open)
    }

    fn connect_to(domain: Domain, protocol: Option<Protocol>, address: &SockAddr, deadline: Instant, open: &OpenStop) -> io::Result<Self> {
        if open.stopped() {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        let socket = Socket::new(domain, Type::STREAM, protocol)?;
        socket.set_nonblocking(true)?;
        let connecting = match socket.connect(address) {
            Ok(()) => false,
            Err(error) if connect_pending(&error) => true,
            Err(error) => return Err(error),
        };
        let stop = Arc::new(SocketStop {
            socket,
            poller: Poller::new()?,
            stopped: AtomicBool::new(false),
        });
        // Made first, so its drop takes the socket out again even when adding it only half works
        let mut reader = Self { stop: stop.clone(), events: Events::new() };
        // SAFETY: DeadlineSocket removes the socket from the poller before releasing it.
        unsafe { stop.poller.add(&stop.socket, Event::none(0))? };
        open.watch(move || stop.stop());
        reader.check(Some(deadline))?;
        if connecting {
            reader.ready(Event::all(0), Some(deadline))?;
            if let Some(error) = reader.stop.socket.take_error()? {
                return Err(error);
            }
            reader.stop.socket.peer_addr()?;
        }
        Ok(reader)
    }

    pub fn stopped(&self) -> bool {
        self.stop.stopped.load(Ordering::Acquire)
    }

    pub fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stopper(self.stop.clone()))
    }

    pub fn read_until(&mut self, data: &mut [u8], deadline: Option<Instant>) -> io::Result<usize> {
        loop {
            self.check(deadline)?;
            match (&self.stop.socket).read(data) {
                Err(error) if error.kind() == ErrorKind::WouldBlock => self.ready(Event::readable(0), deadline)?,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                result => return result,
            }
        }
    }

    pub fn write_all(&mut self, mut data: &[u8], deadline: Instant) -> io::Result<()> {
        while !data.is_empty() {
            self.check(Some(deadline))?;
            match (&self.stop.socket).write(data) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(count) => data = &data[count..],
                Err(error) if error.kind() == ErrorKind::WouldBlock => self.ready(Event::writable(0), Some(deadline))?,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn check(&self, deadline: Option<Instant>) -> io::Result<()> {
        if self.stopped() {
            Err(ErrorKind::ConnectionAborted.into())
        } else if deadline.is_some_and(|at| Instant::now() >= at) {
            Err(ErrorKind::TimedOut.into())
        } else {
            Ok(())
        }
    }

    fn ready(&mut self, interest: Event, deadline: Option<Instant>) -> io::Result<()> {
        self.stop.poller.modify(&self.stop.socket, interest)?;
        self.events.clear();
        loop {
            self.check(deadline)?;
            let result = match deadline {
                Some(at) => self.stop.poller.wait_deadline(&mut self.events, at),
                None => self.stop.poller.wait(&mut self.events, None),
            };
            match result {
                Ok(0) => continue,
                Ok(_) => return self.check(deadline),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for DeadlineSocket {
    fn drop(&mut self) {
        let _ = self.stop.poller.delete(&self.stop.socket);
        self.stop.stop();
    }
}

fn connect_pending(error: &io::Error) -> bool {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::EINPROGRESS) {
        return true;
    }
    error.kind() == ErrorKind::WouldBlock
}
