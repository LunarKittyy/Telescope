//! Each virtual camera as a PipeWire source too, for apps that look for cameras there (Firefox on Fedora, through the camera portal).
//! WirePlumber reads what a v4l2loopback camera can do only once, usually before anything writes to it. It never lists that camera afterwards.
//! Frames are copied from the ones written to the V4L2 device, on a thread of their own that nothing on the V4L2 side waits for.

use crate::convert;
use crate::pipewire::{Connection, Node, VideoSender};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use telescope_core::frame::Frame;

/// How long the source outlasts the last output writing to the camera, which covers one output handing over to the next.
const LINGER: Duration = Duration::from_secs(3);
/// How often an unread source looks for a reader, WirePlumber's own node and its own end.
const IDLE: Duration = Duration::from_millis(500);
/// How often a read source sends the last picture again while no new one comes.
const RESEND: Duration = Duration::from_millis(100);
/// How long a source that lost its reader stays beside WirePlumber's own: restarting WirePlumber unlinks a reader for a moment.
const RELINK: Duration = Duration::from_secs(10);
/// How long after a failure (no PipeWire, a restart) before trying again.
const RETRY: Duration = Duration::from_secs(5);

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    /// Whether an app reads the source now.
    read: AtomicBool,
}

struct State {
    holders: usize,
    released: Instant,
    device: String,
    frame: Option<Frame>,
    fresh: bool,
    kept: Instant,
}

impl Shared {
    fn new(device: &str) -> Shared {
        let state = State { holders: 1, released: Instant::now(), device: device.to_string(), frame: None, fresh: false, kept: Instant::now() };
        Shared { state: Mutex::new(state), wake: Condvar::new(), read: AtomicBool::new(false) }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

static CAMERAS: Mutex<BTreeMap<u32, Arc<Shared>>> = Mutex::new(BTreeMap::new());

fn cameras() -> MutexGuard<'static, BTreeMap<u32, Arc<Shared>>> {
    CAMERAS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether an app reads slot's camera through PipeWire.
pub(crate) fn is_read(slot: u32) -> bool {
    cameras().get(&slot).is_some_and(|c| c.read.load(Ordering::SeqCst))
}

/// An output's hold on its slot's source: the source stays while any output holds it.
pub(crate) struct Feed(Arc<Shared>);

impl Feed {
    /// The source for slot, whose V4L2 camera is at device, made if there is none yet.
    pub(crate) fn join(slot: u32, label: String, device: &str) -> Feed {
        let mut cameras = cameras();
        if let Some(shared) = cameras.get(&slot) {
            let mut state = shared.state();
            state.holders += 1;
            state.device = device.to_string();
            drop(state);
            return Feed(shared.clone());
        }
        let shared = Arc::new(Shared::new(device));
        let theirs = shared.clone();
        match std::thread::Builder::new().name(format!("pipewire-camera-{slot}")).spawn(move || run(slot, &label, &theirs)) {
            Ok(_) => {
                cameras.insert(slot, shared.clone());
            }
            Err(e) => log::warn!("PipeWire camera: no thread: {e}"),
        }
        Feed(shared)
    }

    /// The picture just written to the camera. While nobody reads, one is kept now and then: enough for a new reader, without a copy of every frame.
    pub(crate) fn offer(&self, frame: &Frame) {
        let read = self.0.read.load(Ordering::SeqCst);
        let mut state = self.0.state();
        if read || state.frame.is_none() || state.kept.elapsed() >= IDLE {
            let old = state.frame.replace(frame.clone());
            state.fresh = true;
            state.kept = Instant::now();
            drop(state);
            // The buffer goes back to the spares when this was its last holder
            if let Some(old) = old {
                old.recycle();
            }
            if read {
                self.0.wake.notify_one();
            }
        }
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.holders -= 1;
        state.released = Instant::now();
    }
}

/// Whether PipeWire already lists the camera at device (WirePlumber found it while something was writing to it).
fn listed_already(nodes: &[Node], device: &str) -> bool {
    let object_path = format!("v4l2:{device}");
    nodes.iter().any(|n| n.media_class() == "Video/Source" && (n.prop("object.path") == Some(object_path.as_str()) || n.prop("api.v4l2.path") == Some(device)))
}

/// Whether to keep our source out of PipeWire: it lists the camera already and nobody has read ours lately.
fn leaves_it_to_wireplumber(listed_elsewhere: bool, since_read: Option<Duration>) -> bool {
    listed_elsewhere && since_read.is_none_or(|since| since >= RELINK)
}

/// The source in PipeWire, from the camera's thread alone.
#[derive(Default)]
struct Source {
    connection: Option<Arc<Connection>>,
    sender: Option<(VideoSender, (u32, u32))>,
    picture: Vec<u8>,
    sent: Option<Instant>,
    checked: Option<Instant>,
    elsewhere: bool,
    /// When a reader last took pictures from our source.
    read: Option<Instant>,
}

impl Source {
    /// One round: publish or take back the source, and send the picture if it's read. Says whether it is read.
    fn turn(&mut self, label: &str, device: &str, frame: &Frame, fresh: bool) -> Result<bool, String> {
        let connection = match self.connection.clone().filter(|c| !c.is_dead()) {
            Some(connection) => connection,
            None => {
                self.sender = None;
                let connection = Connection::shared()?;
                self.connection = Some(connection.clone());
                self.checked = None;
                connection
            }
        };
        if self.checked.is_none_or(|at| at.elapsed() >= IDLE) {
            self.elsewhere = listed_already(&connection.nodes(), device);
            self.checked = Some(Instant::now());
        }
        if self.sender.as_ref().is_some_and(|(sender, _)| sender.is_streaming()) {
            self.read = Some(Instant::now());
        }
        if leaves_it_to_wireplumber(self.elsewhere, self.read.map(|at| at.elapsed())) {
            self.sender = None;
            return Ok(false);
        }
        let size = (frame.width, frame.height);
        if self.sender.is_none() {
            self.sender = Some((VideoSender::open(&connection, label, size.0, size.1)?, size));
            self.sent = None;
        }
        let Some((sender, at_size)) = self.sender.as_mut() else { return Ok(false) };
        if *at_size != size {
            sender.resize(size.0, size.1);
            *at_size = size;
            self.sent = None;
        }
        if let Some(why) = sender.problem() {
            return Err(why);
        }
        if !sender.is_streaming() {
            self.sent = None;
            return Ok(false);
        }
        if fresh || self.sent.is_none_or(|at| at.elapsed() >= RESEND) {
            convert::i420_to_bgra_into(frame, &mut self.picture);
            sender.send_buffer(&mut self.picture)?;
            self.sent = Some(Instant::now());
        }
        Ok(true)
    }
}

fn run(slot: u32, label: &str, shared: &Arc<Shared>) {
    let mut source = Source::default();
    let mut last_error = String::new();
    let mut retry_at: Option<Instant> = None;
    loop {
        {
            let mut cameras = cameras();
            let state = shared.state();
            if state.holders == 0 && state.released.elapsed() >= LINGER {
                cameras.remove(&slot);
                return;
            }
        }
        let wait = if shared.read.load(Ordering::SeqCst) { RESEND } else { IDLE };
        let (frame, device, fresh) = {
            let state = shared.state();
            let (mut state, _) = shared.wake.wait_timeout_while(state, wait, |s| !(s.fresh && shared.read.load(Ordering::SeqCst))).unwrap_or_else(|e| e.into_inner());
            (state.frame.clone(), state.device.clone(), std::mem::take(&mut state.fresh))
        };
        let Some(frame) = frame else { continue };
        if retry_at.is_some_and(|at| Instant::now() < at) {
            continue;
        }
        let turned = source.turn(label, &device, &frame, fresh);
        frame.recycle();
        match turned {
            Ok(read) => {
                shared.read.store(read, Ordering::SeqCst);
                retry_at = None;
            }
            Err(why) => {
                shared.read.store(false, Ordering::SeqCst);
                source = Source::default();
                retry_at = Some(Instant::now() + RETRY);
                if why != last_error {
                    log::warn!("{label} isn't offered through PipeWire: {why}");
                    last_error = why;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::frame::PixelFormat;

    fn node(props: &[(&str, &str)]) -> Node {
        Node { props: props.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), ..Node::default() }
    }

    fn frame() -> Frame {
        Frame::new(4, 2, PixelFormat::I420, vec![0; 12])
    }

    #[test]
    fn a_camera_wireplumber_lists_is_not_offered_twice() {
        let theirs = node(&[("media.class", "Video/Source"), ("node.name", "v4l2_input.pci"), ("object.path", "v4l2:/dev/video11")]);
        assert!(listed_already(std::slice::from_ref(&theirs), "/dev/video11"));
        assert!(!listed_already(&[theirs], "/dev/video1"));
        let ours = node(&[("media.class", "Video/Source"), ("node.name", "telescope-telescope-0")]);
        let output = node(&[("media.class", "Video/Sink"), ("object.path", "v4l2:/dev/video11")]);
        assert!(!listed_already(&[ours, output], "/dev/video11"));
    }

    #[test]
    fn a_source_being_read_stays_beside_wireplumbers() {
        assert!(leaves_it_to_wireplumber(true, None), "never read");
        assert!(!leaves_it_to_wireplumber(true, Some(Duration::ZERO)), "read now");
        assert!(!leaves_it_to_wireplumber(true, Some(RELINK / 2)), "being linked again");
        assert!(leaves_it_to_wireplumber(true, Some(RELINK)), "the reader has gone");
        assert!(!leaves_it_to_wireplumber(false, None), "nobody else lists the camera");
    }

    #[test]
    fn pictures_are_kept_rarely_until_someone_reads() {
        let feed = Feed(Arc::new(Shared::new("/dev/video11")));
        let kept = || feed.0.state().frame.as_ref().map(|f| f.number);
        let first = frame();
        feed.offer(&first);
        feed.offer(&frame());
        assert_eq!(kept(), Some(first.number));
        feed.0.read.store(true, Ordering::SeqCst);
        let newest = frame();
        feed.offer(&newest);
        assert_eq!(kept(), Some(newest.number));
    }
}
