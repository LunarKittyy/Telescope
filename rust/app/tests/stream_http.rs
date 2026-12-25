//! An HTTP stream in the real window with a real worker, from a server of our own that goes away and comes back.

use crate::plugin_removal::build_bare;
use crate::stand_ins::OneCamera;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::media::{Media, NetworkStream};
use telescope_shell::offscreen;
use telescope_shell::window::{self, Window};
use telescope_shell::worker::{StreamWorker, WorkerEvent};

/// Gives raw H.264 at 30 pictures a second until dropped, which closes its port and every connection. A viewer starts at a keyframe, every
/// second picture here: the ones between can't start a stream.
struct Server {
    gone: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn at(port: u16, clip: Arc<Vec<Vec<u8>>>) -> Server {
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let gone = Arc::new(AtomicBool::new(false));
        let done = gone.clone();
        let thread = std::thread::spawn(move || {
            let mut watching: Vec<TcpStream> = Vec::new();
            for (at, picture) in clip.iter().enumerate().cycle() {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                if let Some((mut conn, _)) = (at % 2 == 0).then(|| listener.accept().ok()).flatten() {
                    conn.set_nonblocking(false).unwrap();
                    let _ = conn.read(&mut [0; 2048]);
                    let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
                    watching.push(conn);
                }
                watching.retain_mut(|conn| conn.write_all(picture).is_ok());
                // Faster than it was filmed: the reader looks at a number of pictures first
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Server { gone, thread: Some(thread) }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
        let _ = self.thread.take().unwrap().join();
    }
}

struct Watched {
    w: Rc<Window>,
    worker: Arc<Mutex<Option<Arc<StreamWorker>>>>,
    events: Arc<Mutex<Vec<WorkerEvent>>>,
}

/// The window with this address as its only network stream.
fn window(name: &str, url: String) -> Watched {
    let w = build_bare(&telescope_core::testing::scratch_dir(name));
    let media: Arc<dyn Media> = Arc::new(telescope_media::FfmpegMedia);
    w.state.borrow_mut().register(Box::new(telescope_streams::network::NetworkStreamPlugin::new(media, Some(NetworkStream::Http { url })))).unwrap();
    w.process();
    let (worker, events) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new())));
    let (made, log) = (worker.clone(), events.clone());
    *w.streams.maker.borrow_mut() = Some(Rc::new(move |setup, slot, events| {
        let log = log.clone();
        let events = Arc::new(move |event: WorkerEvent| {
            log.lock().unwrap().push(event.clone());
            events(event);
        });
        let worker = Arc::new(StreamWorker::start(setup, Arc::new(telescope_media::FfmpegMedia), Arc::new(OneCamera), slot, events).unwrap());
        *made.lock().unwrap() = Some(worker.clone());
        worker
    }));
    Watched { w, worker, events }
}

impl Watched {
    fn until(&self, what: &str, cond: impl Fn(&Watched) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !cond(self) {
            assert!(Instant::now() < deadline, "never happened: {what}; {:?}", self.events.lock().unwrap());
            offscreen::pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn picture_comes(&self, what: &str) {
        self.until("a worker", |w| w.worker.lock().unwrap().is_some());
        let next = self.worker.lock().unwrap().as_ref().unwrap().next_picture();
        self.until(what, |_| next.try_recv().is_ok());
    }

    fn close(self) {
        self.w.shut_down();
        window::forget();
    }
}

#[test]
fn an_http_stream_comes_back_by_itself_when_its_server_does() {
    let Some(clip) = telescope_media::test_h264(&[60, 90, 120, 150], 320, 240, 2, true) else { return };
    let (clip, port) = (Arc::new(clip), telescope_core::testing::free_port());
    let server = Server::at(port, clip.clone());
    let watched = window("http-comes-back", format!("http://127.0.0.1:{port}/live"));
    watched.w.stream_plugin_source("network:stream");
    watched.picture_comes("the first picture");
    drop(server);
    watched.until("it says the stream dropped", |w| w.events.lock().unwrap().iter().any(|e| matches!(e, WorkerEvent::Status(kind, _) if kind == "reconnecting")));
    assert!(watched.w.is_streaming());
    let _server = Server::at(port, clip);
    watched.until("the stream is back", |w| w.events.lock().unwrap().contains(&WorkerEvent::Reconnected));
    watched.picture_comes("a picture after that");
    watched.close();
}
