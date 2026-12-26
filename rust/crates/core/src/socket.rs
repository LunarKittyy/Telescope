//! A connection (TCP, or a Unix socket) that gives up at a deadline and can be stopped while something waits on it.

use crate::media::{FeedStopper, OpenStop};
use polling::{Event, Events, Poller};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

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

    /// Sends small messages at once and not together with the next.
    pub fn no_delay(&self) -> io::Result<()> {
        self.stop.socket.set_tcp_nodelay(true)
    }

    /// Whether the connection is still open with nothing left to read. Takes a byte if there is one.
    pub fn is_idle(&self) -> bool {
        !self.stopped() && (&self.stop.socket).read(&mut [0]).is_err_and(|e| e.kind() == ErrorKind::WouldBlock)
    }

    pub fn stopper(&self) -> Box<dyn FeedStopper> {
        Box::new(Stopper(self.stop.clone()))
    }

    pub fn writer(&self) -> SocketWriter {
        SocketWriter(self.stop.clone())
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

    /// The socket as a reader that gives up at `deadline`, for `Read::read_exact`.
    pub fn until(&mut self, deadline: Instant) -> Until<'_> {
        Until { socket: self, deadline }
    }

    /// Waits for the next message and reads its header. The first byte may take until `progress`, with what to say when that passes,
    /// and the whole message `within` from there.
    pub fn message<'a, const HEADER: usize>(&'a mut self, progress: Option<(Instant, &'a str)>, within: Duration) -> Result<([u8; HEADER], Body<'a>), String> {
        let mut header = [0; HEADER];
        match self.read_until(&mut header[..1], progress.map(|(at, _)| at)) {
            Ok(0) => return Err("the phone closed the connection".into()),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::TimedOut => return Err(progress.map_or("read timed out", |(_, reason)| reason).into()),
            Err(error) => return Err(error.to_string()),
        }
        let whole = (Instant::now() + within, "message completion deadline exceeded");
        let (deadline, timeout) = progress.filter(|(at, _)| *at < whole.0).unwrap_or(whole);
        let mut body = Body { socket: self.until(deadline), timeout };
        body.read(&mut header[1..])?;
        Ok((header, body))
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

/// How long a writer waits before it tries a full send buffer again.
const FULL_WAIT: Duration = Duration::from_millis(5);

/// Writes to a DeadlineSocket's connection from another thread while that one reads.
pub struct SocketWriter(Arc<SocketStop>);

impl SocketWriter {
    /// A write that doesn't get through whole closes the connection: what follows would be read as the rest of it.
    pub fn write_all(&self, mut data: &[u8], deadline: Instant) -> io::Result<()> {
        while !data.is_empty() {
            let error = match (&self.0.socket).write(data) {
                Ok(0) => ErrorKind::WriteZero.into(),
                Ok(count) => {
                    data = &data[count..];
                    continue;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == ErrorKind::WouldBlock && !self.0.stopped.load(Ordering::Acquire) => {
                    if Instant::now() < deadline {
                        std::thread::sleep(FULL_WAIT);
                        continue;
                    }
                    ErrorKind::TimedOut.into()
                }
                Err(error) => error,
            };
            self.0.stop();
            return Err(error);
        }
        Ok(())
    }
}

pub struct Until<'a> {
    socket: &'a mut DeadlineSocket,
    deadline: Instant,
}

impl Read for Until<'_> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.socket.read_until(data, Some(self.deadline))
    }
}

/// What follows a message's header.
pub struct Body<'a> {
    socket: Until<'a>,
    timeout: &'a str,
}

impl Body<'_> {
    pub fn read(&mut self, data: &mut [u8]) -> Result<(), String> {
        self.socket.read_exact(data).map_err(|error| match error.kind() {
            ErrorKind::UnexpectedEof => "truncated message".into(),
            ErrorKind::TimedOut => self.timeout.into(),
            _ => error.to_string(),
        })
    }

    /// The next `length` bytes. The caller has checked that it's a length worth allocating.
    pub fn take(&mut self, length: usize) -> Result<Vec<u8>, String> {
        let mut data = vec![0; length];
        self.read(&mut data)?;
        Ok(data)
    }

    pub fn skip(&mut self, mut length: usize) -> Result<(), String> {
        let mut buffer = [0; 4096];
        while length != 0 {
            let count = length.min(buffer.len());
            self.read(&mut buffer[..count])?;
            length -= count;
        }
        Ok(())
    }
}

impl Drop for DeadlineSocket {
    fn drop(&mut self) {
        let _ = self.stop.poller.delete(&self.stop.socket);
        collect_ended(&self.stop.poller, &mut self.events);
        self.stop.stop();
    }
}

/// Call it once the sockets are deleted from a poller that goes too. On Windows each wait that was cut off keeps a handle and its memory for
/// good unless the poller picks it up (upstream-bugs.md: polling leaves a handle behind).
pub fn collect_ended(poller: &Poller, events: &mut Events) {
    if cfg!(windows) {
        events.clear();
        let _ = poller.wait(events, Some(Duration::ZERO));
    }
}

fn connect_pending(error: &io::Error) -> bool {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::EINPROGRESS) {
        return true;
    }
    error.kind() == ErrorKind::WouldBlock
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// Handles this process has open (Windows), or files (Linux).
    fn open_handles() -> usize {
        #[cfg(windows)]
        {
            use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
            let mut count = 0;
            // SAFETY: the pseudo handle of this process is always valid and count is an out value
            unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) }.expect("the handle count");
            count as usize
        }
        #[cfg(target_os = "linux")]
        return std::fs::read_dir("/proc/self/fd").expect("the open files").count();
        #[cfg(not(any(windows, target_os = "linux")))]
        0
    }

    #[test]
    fn connections_that_end_leave_no_handles_open() {
        const ROUNDS: usize = 200;
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = listener.local_addr().unwrap();
        let connect = || DeadlineSocket::connect(address, Instant::now() + Duration::from_secs(5), &OpenStop::default()).expect("a connection");
        let once = |elsewhere: bool| {
            let mut socket = connect();
            let _phone = listener.accept().expect("the other end");
            let waited = socket.read_until(&mut [0], Some(Instant::now() + Duration::from_millis(1)));
            assert_eq!(waited.unwrap_err().kind(), ErrorKind::TimedOut);
            if elsewhere {
                std::thread::spawn(move || drop(socket)).join().unwrap();
            }
        };
        for elsewhere in [false, true] {
            once(elsewhere); // what the first one makes for good
            let before = open_handles();
            (0..ROUNDS).for_each(|_| once(elsewhere));
            let more = open_handles().saturating_sub(before);
            // Other tests of this program open some of their own meanwhile
            assert!(more < ROUNDS / 2, "{more} handles more after {ROUNDS} connections (dropped on another thread: {elsewhere})");
        }
    }
}
