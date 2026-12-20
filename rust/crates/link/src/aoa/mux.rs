//! Many loopback connections over one accessory link. A listener here stands in for a port on the phone: each connection to it is
//! opened by the phone's app to its own loopback port and the bytes go back and forth in frames (wire.rs).
//!
//! A phone whose app died while linked gives this side no error: its bulk writes just stay unanswered. So the link pings the phone
//! and counts it dead when nothing comes back, which shuts every connection so the people using them find out.

use super::wire::{self, Decoder, Frame, Kind, MAX_PAYLOAD};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Where frames go: one call is one bulk transfer.
pub trait Sink: Send {
    fn send(&mut self, frame: &[u8]) -> io::Result<()>;
}

/// Where frames come from. A read that waited a while for nothing says `TimedOut` and may be called again.
pub trait Source: Send {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

#[derive(Clone, Copy)]
pub struct Timing {
    pub beat: Duration,
    /// No answer for this long and the phone counts as gone.
    pub dead_after: Duration,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing { beat: Duration::from_secs(1), dead_after: Duration::from_secs(4) }
    }
}

/// How many frames one connection may have waiting for its reader before it is cut (a reader that stopped taking data).
const BACKLOG: usize = 128;

struct Stream {
    to_socket: SyncSender<Vec<u8>>,
    socket: TcpStream,
}

struct Listener {
    port: u16,
    stop: Arc<AtomicBool>,
}

struct Inner {
    sink: Mutex<Box<dyn Sink>>,
    dead: AtomicBool,
    /// The phone said the person wants the cable for files.
    released: AtomicBool,
    on_dead: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    streams: Mutex<HashMap<u16, Stream>>,
    listeners: Mutex<Vec<Listener>>,
    next_id: AtomicU16,
    started: Instant,
    last_pong: Mutex<Instant>,
    ponged: Condvar,
    timing: Timing,
}

pub struct Link {
    inner: Arc<Inner>,
}

impl Link {
    /// Starts reading. on_dead runs once, on whichever thread finds the link gone.
    pub fn new(sink: Box<dyn Sink>, source: Box<dyn Source>, timing: Timing, on_dead: impl FnOnce() + Send + 'static) -> Link {
        let now = Instant::now();
        let inner = Arc::new(Inner {
            sink: Mutex::new(sink), dead: AtomicBool::new(false), released: AtomicBool::new(false), on_dead: Mutex::new(Some(Box::new(on_dead))), streams: Mutex::default(),
            listeners: Mutex::default(), next_id: AtomicU16::new(1), started: now, last_pong: Mutex::new(now), ponged: Condvar::new(), timing,
        });
        let reading = inner.clone();
        std::thread::Builder::new().name("aoa-read".into()).spawn(move || reading.read_loop(source)).ok();
        Link { inner }
    }

    /// Whether the phone's app answers: forgets what an earlier link left on the phone, then pings until a pong, the time is up
    /// or give_up says to stop. Only a link that passed this is worth handing out. Afterwards the link keeps pinging by itself.
    pub fn handshake(&self, wait: Duration, give_up: impl Fn() -> bool) -> bool {
        let inner = &self.inner;
        let until = Instant::now() + wait;
        let _ = inner.send(Kind::Reset, 0, &[]);
        let before = *inner.last_pong.lock().unwrap();
        let mut pinged: Option<Instant> = None;
        loop {
            if inner.is_dead() || give_up() {
                return false;
            }
            if pinged.is_none_or(|at| at.elapsed() >= Duration::from_millis(500)) {
                pinged = Some(Instant::now());
                let _ = inner.ping();
            }
            let seen = inner.last_pong.lock().unwrap();
            let (seen, _) = inner.ponged.wait_timeout_while(seen, Duration::from_millis(100), |at| *at <= before && !inner.is_dead()).unwrap();
            if *seen > before {
                break;
            }
            if Instant::now() >= until {
                return false;
            }
        }
        let beating = self.inner.clone();
        std::thread::Builder::new().name("aoa-beat".into()).spawn(move || beating.beat_loop()).ok();
        true
    }

    pub fn alive(&self) -> bool {
        !self.inner.is_dead()
    }

    /// Whether the phone ended the link because the person wants the cable for files.
    pub fn released(&self) -> bool {
        self.inner.released.load(Ordering::SeqCst)
    }

    /// Ends the link: every connection and listener closes.
    pub fn close(&self) {
        // So the phone can tell this from the person changing its USB mode
        if !self.inner.is_dead() {
            let _ = self.inner.send(Kind::Bye, 0, &[]);
        }
        self.inner.die("closed");
    }

    /// A loopback port whose connections go to `remote` on the phone's loopback.
    pub fn forward(&self, remote: u16) -> io::Result<u16> {
        if self.inner.is_dead() {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "the link is gone"));
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        {
            let mut listeners = self.inner.listeners.lock().unwrap();
            // Under the lock die() drains them with: added later, its accept thread would hold the pipes for good
            if self.inner.is_dead() {
                return Err(io::Error::new(io::ErrorKind::NotConnected, "the link is gone"));
            }
            listeners.push(Listener { port, stop: stop.clone() });
        }
        let inner = self.inner.clone();
        std::thread::Builder::new().name("aoa-accept".into()).spawn(move || {
            for socket in listener.incoming() {
                if stop.load(Ordering::SeqCst) || inner.is_dead() {
                    break;
                }
                if let Ok(socket) = socket {
                    let inner = inner.clone();
                    std::thread::Builder::new().name("aoa-conn".into()).spawn(move || inner.serve(socket, remote)).ok();
                }
            }
        })?;
        Ok(port)
    }

    /// Stops listening on a port forward() gave. Connections already made carry on. Whether it was one of this link's.
    pub fn unforward(&self, port: u16) -> bool {
        let found = {
            let mut listeners = self.inner.listeners.lock().unwrap();
            listeners.iter().position(|l| l.port == port).map(|i| listeners.remove(i))
        };
        match found {
            Some(listener) => {
                wake(&listener);
                true
            }
            None => false,
        }
    }

    /// Dead as it looks between a thread finding the phone gone and the owner hearing of it.
    #[cfg(test)]
    pub fn die_unheard(&self) {
        self.inner.dead.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn has_forward(&self, port: u16) -> bool {
        self.inner.listeners.lock().unwrap().iter().any(|l| l.port == port)
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // The threads hold the rest; without this they would outlive the last handle
        self.inner.die("dropped");
    }
}

/// Wakes the accept loop of a listener told to stop.
fn wake(listener: &Listener) {
    listener.stop.store(true, Ordering::SeqCst);
    let _ = TcpStream::connect_timeout(&([127, 0, 0, 1], listener.port).into(), Duration::from_millis(200));
}

impl Inner {
    fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    fn die(&self, why: &str) {
        if self.dead.swap(true, Ordering::SeqCst) {
            return;
        }
        log::info!("USB accessory link ended: {why}");
        for (_, stream) in self.streams.lock().unwrap().drain() {
            let _ = stream.socket.shutdown(Shutdown::Both);
        }
        let listeners: Vec<Listener> = self.listeners.lock().unwrap().drain(..).collect();
        for listener in &listeners {
            wake(listener);
        }
        self.ponged.notify_all();
        if let Some(run) = self.on_dead.lock().unwrap().take() {
            run();
        }
    }

    fn send(&self, kind: Kind, stream: u16, payload: &[u8]) -> io::Result<()> {
        if self.is_dead() {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "the link is gone"));
        }
        let result = self.sink.lock().unwrap().send(&wire::encode(kind, stream, payload));
        if let Err(e) = &result {
            self.die(&format!("write failed: {e}"));
        }
        result
    }

    fn ping(&self) -> io::Result<()> {
        self.send(Kind::Ping, 0, &(self.started.elapsed().as_nanos() as u64).to_le_bytes())
    }

    fn beat_loop(self: Arc<Self>) {
        while !self.is_dead() {
            std::thread::sleep(self.timing.beat);
            if self.is_dead() {
                break;
            }
            let silent = self.last_pong.lock().unwrap().elapsed();
            if silent > self.timing.dead_after {
                self.die("the phone stopped answering");
                break;
            }
            // A write that stalls ends in an error after the sink's own timeout
            let _ = self.ping();
        }
    }

    fn read_loop(self: Arc<Self>, mut source: Box<dyn Source>) {
        let mut buf = vec![0u8; wire::BATCH];
        let mut decoder = Decoder::default();
        while !self.is_dead() {
            match source.read(&mut buf) {
                Ok(0) => {
                    self.die("the pipe closed");
                    return;
                }
                Ok(n) => decoder.push(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.die(&format!("read failed: {e}"));
                    return;
                }
            }
            loop {
                match decoder.pull() {
                    Ok(Some(frame)) => self.dispatch(frame),
                    Ok(None) => break,
                    Err(_) => {
                        self.die("the phone sent something that isn't a frame");
                        return;
                    }
                }
            }
        }
    }

    fn dispatch(&self, frame: Frame) {
        match frame.kind {
            Kind::Pong => {
                *self.last_pong.lock().unwrap() = Instant::now();
                self.ponged.notify_all();
            }
            Kind::Data => {
                let sent = self.streams.lock().unwrap().get(&frame.stream).map(|s| s.to_socket.try_send(frame.payload));
                if let Some(Err(TrySendError::Full(_))) = sent {
                    // Whoever reads this connection stopped; waiting would hold up every other one
                    self.end_stream(frame.stream, true);
                }
            }
            Kind::Close => self.end_stream(frame.stream, false),
            Kind::Release => {
                self.released.store(true, Ordering::SeqCst);
                self.die("the phone let go of the cable");
            }
            Kind::Ping | Kind::Open | Kind::Reset | Kind::Bye => {}
        }
    }

    /// Takes a connection out. The phone is told too when it didn't end it.
    fn end_stream(&self, id: u16, tell_phone: bool) {
        let Some(stream) = self.streams.lock().unwrap().remove(&id) else { return };
        if tell_phone {
            let _ = self.send(Kind::Close, id, &[]);
            let _ = stream.socket.shutdown(Shutdown::Both);
        }
        // Dropping the sender lets its writer finish what it has, then close this end
        drop(stream.to_socket);
    }

    fn serve(self: Arc<Self>, socket: TcpStream, remote: u16) {
        let _ = socket.set_nodelay(true);
        let Ok(mut reader) = socket.try_clone() else { return };
        let Ok(mut writer) = socket.try_clone() else { return };
        let id = {
            let streams = self.streams.lock().unwrap();
            let mut id = self.next_id.fetch_add(1, Ordering::SeqCst);
            while id == 0 || streams.contains_key(&id) {
                id = self.next_id.fetch_add(1, Ordering::SeqCst);
            }
            id
        };
        let (to_socket, from_link) = sync_channel::<Vec<u8>>(BACKLOG);
        {
            let mut streams = self.streams.lock().unwrap();
            // As for the listeners in forward()
            if self.is_dead() {
                return;
            }
            streams.insert(id, Stream { to_socket, socket });
        }
        std::thread::Builder::new().name("aoa-conn-out".into()).spawn(move || {
            for chunk in from_link {
                if writer.write_all(&chunk).is_err() {
                    break;
                }
            }
            let _ = writer.shutdown(Shutdown::Write);
        }).ok();
        if self.send(Kind::Open, id, &remote.to_le_bytes()).is_err() {
            return;
        }
        let mut buf = vec![0u8; MAX_PAYLOAD];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if self.send(Kind::Data, id, &buf[..n]).is_err() {
                        return;
                    }
                }
            }
        }
        if self.streams.lock().unwrap().remove(&id).is_some() {
            let _ = self.send(Kind::Close, id, &[]);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};

    pub struct PipeSink(pub Sender<Vec<u8>>);
    pub struct PipeSource(pub Receiver<Vec<u8>>, pub Vec<u8>);

    impl Sink for PipeSink {
        fn send(&mut self, frame: &[u8]) -> io::Result<()> {
            self.0.send(frame.to_vec()).map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "gone"))
        }
    }

    impl Source for PipeSource {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.1.is_empty() {
                match self.0.recv_timeout(Duration::from_millis(50)) {
                    Ok(bytes) => self.1 = bytes,
                    Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                    Err(RecvTimeoutError::Disconnected) => return Ok(0),
                }
            }
            let n = buf.len().min(self.1.len());
            buf[..n].copy_from_slice(&self.1[..n]);
            self.1.drain(..n);
            Ok(n)
        }
    }

    /// What the phone's app does: answers pings and connects opened streams to its own loopback.
    pub struct Phone {
        /// Stops answering pings (the app died, the pipe stays).
        pub silent: Arc<AtomicBool>,
        pub opened: Arc<Mutex<Vec<u16>>>,
        /// Frames the phone sends by itself.
        pub to_host: Sender<Vec<u8>>,
        /// The computer said it ended the link itself.
        pub bye: Arc<AtomicBool>,
        /// Answers the first ping with a release, like an app the person already moved off accessory mode.
        pub release_at_start: Arc<AtomicBool>,
    }

    pub fn fake_phone() -> (Box<dyn Sink>, Box<dyn Source>, Phone) {
        let (to_phone, phone_in) = channel::<Vec<u8>>();
        let (to_host, host_in) = channel::<Vec<u8>>();
        let phone = Phone { silent: Arc::default(), opened: Arc::default(), to_host: to_host.clone(), bye: Arc::default(), release_at_start: Arc::default() };
        let (silent, opened, bye, release_at_start) = (phone.silent.clone(), phone.opened.clone(), phone.bye.clone(), phone.release_at_start.clone());
        let mut released = false;
        std::thread::spawn(move || {
            let mut source = PipeSource(phone_in, Vec::new());
            let mut decoder = Decoder::default();
            let sockets: Arc<Mutex<HashMap<u16, TcpStream>>> = Arc::default();
            let mut buf = vec![0u8; wire::BATCH];
            loop {
                match source.read(&mut buf) {
                    Ok(0) => return,
                    Ok(n) => decoder.push(&buf[..n]),
                    Err(_) => continue,
                }
                while let Ok(Some(frame)) = decoder.pull() {
                    if silent.load(Ordering::SeqCst) {
                        continue;
                    }
                    match frame.kind {
                        Kind::Ping => {
                            let _ = to_host.send(wire::encode(Kind::Pong, 0, &frame.payload));
                            if release_at_start.load(Ordering::SeqCst) && !released {
                                released = true;
                                let _ = to_host.send(wire::encode(Kind::Release, 0, &[]));
                            }
                        }
                        Kind::Bye => bye.store(true, Ordering::SeqCst),
                        Kind::Open => {
                            let port = u16::from_le_bytes([frame.payload[0], frame.payload[1]]);
                            opened.lock().unwrap().push(port);
                            match TcpStream::connect(("127.0.0.1", port)) {
                                Ok(socket) => {
                                    let mut reading = socket.try_clone().unwrap();
                                    sockets.lock().unwrap().insert(frame.stream, socket);
                                    let (to_host, sockets, id) = (to_host.clone(), sockets.clone(), frame.stream);
                                    std::thread::spawn(move || {
                                        let mut buf = vec![0u8; MAX_PAYLOAD];
                                        while let Ok(n @ 1..) = reading.read(&mut buf) {
                                            let _ = to_host.send(wire::encode(Kind::Data, id, &buf[..n]));
                                        }
                                        if sockets.lock().unwrap().remove(&id).is_some() {
                                            let _ = to_host.send(wire::encode(Kind::Close, id, &[]));
                                        }
                                    });
                                }
                                Err(_) => { let _ = to_host.send(wire::encode(Kind::Close, frame.stream, &[])); }
                            }
                        }
                        Kind::Data => {
                            if let Some(s) = sockets.lock().unwrap().get_mut(&frame.stream) {
                                let _ = s.write_all(&frame.payload);
                            }
                        }
                        Kind::Close => {
                            if let Some(s) = sockets.lock().unwrap().remove(&frame.stream) {
                                let _ = s.shutdown(Shutdown::Both);
                            }
                        }
                        Kind::Pong | Kind::Reset | Kind::Release => {}
                    }
                }
            }
        });
        (Box::new(PipeSink(to_phone)), Box::new(PipeSource(host_in, Vec::new())), phone)
    }

    fn quick() -> Timing {
        Timing { beat: Duration::from_millis(40), dead_after: Duration::from_millis(250) }
    }

    /// A server on the "phone's" loopback that sends back what it gets, reversed in case.
    fn echo_server() -> u16 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut socket = socket;
                    let mut buf = vec![0u8; 4096];
                    while let Ok(n @ 1..) = socket.read(&mut buf) {
                        if socket.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                });
            }
        });
        port
    }

    fn linked(timing: Timing) -> (Link, Phone, Arc<Mutex<u32>>) {
        let (sink, source, phone) = fake_phone();
        let deaths = Arc::new(Mutex::new(0));
        let counted = deaths.clone();
        let link = Link::new(sink, source, timing, move || *counted.lock().unwrap() += 1);
        assert!(link.handshake(Duration::from_secs(3), || false));
        (link, phone, deaths)
    }

    #[test]
    fn a_phone_that_answers_makes_a_link() {
        let (link, _phone, _) = linked(quick());
        assert!(link.alive());
    }

    #[test]
    fn ending_a_link_tells_the_phone_but_the_phone_letting_go_does_not() {
        let (link, phone, _) = linked(quick());
        link.close();
        let until = Instant::now() + Duration::from_secs(2);
        while !phone.bye.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(phone.bye.load(Ordering::SeqCst), "told it was the computer");
        let (link, phone, _) = linked(quick());
        phone.to_host.send(wire::encode(Kind::Release, 0, &[])).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        while link.alive() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!link.alive() && link.released());
        std::thread::sleep(Duration::from_millis(100));
        assert!(!phone.bye.load(Ordering::SeqCst), "nothing to tell it");
    }

    #[test]
    fn nobody_answering_is_not_a_link() {
        let (sink, source, phone) = fake_phone();
        phone.silent.store(true, Ordering::SeqCst);
        let link = Link::new(sink, source, quick(), || {});
        assert!(!link.handshake(Duration::from_millis(400), || false));
    }

    #[test]
    fn a_connection_reaches_the_phones_port_and_back_with_a_lot_of_data() {
        let (link, phone, _) = linked(quick());
        let echo = echo_server();
        let port = link.forward(echo).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let sending = data.clone();
        let mut writer = client.try_clone().unwrap();
        let t = std::thread::spawn(move || writer.write_all(&sending).unwrap());
        let mut got = vec![0u8; data.len()];
        client.read_exact(&mut got).unwrap();
        t.join().unwrap();
        assert_eq!(got, data);
        assert_eq!(*phone.opened.lock().unwrap(), vec![echo]);
    }

    #[test]
    fn two_connections_do_not_mix() {
        let (link, _phone, _) = linked(quick());
        let port = link.forward(echo_server()).unwrap();
        let mut a = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let mut b = TcpStream::connect(("127.0.0.1", port)).unwrap();
        a.write_all(b"aaaa").unwrap();
        b.write_all(b"bbbbbb").unwrap();
        let (mut ra, mut rb) = ([0u8; 4], [0u8; 6]);
        a.read_exact(&mut ra).unwrap();
        b.read_exact(&mut rb).unwrap();
        assert_eq!((&ra, &rb), (b"aaaa", b"bbbbbb"));
    }

    #[test]
    fn a_phone_port_nobody_listens_on_closes_the_connection() {
        let (link, _phone, _) = linked(quick());
        let closed = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        let port = link.forward(closed).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        assert_eq!(client.read(&mut [0u8; 8]).unwrap(), 0);
    }

    #[test]
    fn a_phone_that_goes_quiet_ends_the_link_once_and_closes_every_connection() {
        let (link, phone, deaths) = linked(quick());
        let port = link.forward(echo_server()).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.write_all(b"hi").unwrap();
        client.read_exact(&mut [0u8; 2]).unwrap();
        phone.silent.store(true, Ordering::SeqCst);
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        assert_eq!(client.read(&mut [0u8; 8]).map_err(|e| e.kind()).unwrap_or(0), 0, "the connection is cut");
        assert!(!link.alive());
        for _ in 0..100 {
            if *deaths.lock().unwrap() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*deaths.lock().unwrap(), 1);
        assert!(link.forward(1).is_err());
    }

    #[test]
    fn a_pipe_that_closes_ends_the_link() {
        let (sink, source, phone) = fake_phone();
        let link = Link::new(sink, source, quick(), || {});
        assert!(link.handshake(Duration::from_secs(3), || false));
        drop(phone);
        link.close();
        assert!(!link.alive());
    }

    #[test]
    fn a_port_given_up_stops_accepting() {
        let (link, _phone, _) = linked(quick());
        let port = link.forward(echo_server()).unwrap();
        assert!(link.has_forward(port));
        assert!(link.unforward(port));
        assert!(!link.unforward(port));
        std::thread::sleep(Duration::from_millis(100));
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn a_forward_asked_for_as_the_link_dies_is_refused() {
        let (sink, source, _phone) = fake_phone();
        let link = Link::new(sink, source, Timing::default(), || {});
        assert!(link.handshake(Duration::from_secs(2), || false));
        std::thread::scope(|scope| {
            let mut listeners = link.inner.listeners.lock().unwrap();
            let asked = scope.spawn(|| link.forward(8080));
            std::thread::sleep(Duration::from_millis(100));
            // die() between forward()'s first look and its listener
            link.inner.dead.store(true, Ordering::SeqCst);
            listeners.clear();
            drop(listeners);
            assert!(asked.join().unwrap().is_err());
        });
    }
}
