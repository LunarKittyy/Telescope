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
use telescope_core::media::Leave;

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
    /// Whether that one may still leave, None when nothing can hide it (the wait screen).
    leave: Option<Leave>,
    fresh: bool,
}

impl Shared {
    fn new(device: &str) -> Shared {
        let state = State { holders: 1, released: Instant::now(), device: device.to_string(), frame: None, leave: None, fresh: false };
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

    /// The picture just written to the camera, kept (without copying it) even while nobody reads: a new reader's first one must never be from before a stop or something that hides.
    pub(crate) fn offer(&self, frame: &Frame, leave: Option<Leave>) {
        let mut state = self.0.state();
        let old = state.frame.replace(frame.clone());
        state.leave = leave;
        state.fresh = true;
        drop(state);
        // The buffer goes back to the spares when this was its last holder
        if let Some(old) = old {
            old.recycle();
        }
        if self.0.read.load(Ordering::SeqCst) {
            self.0.wake.notify_one();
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
    fn turn(&mut self, label: &str, device: &str, frame: &Frame, leave: Option<&Leave>, fresh: bool) -> Result<bool, String> {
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
            // Something began hiding since: the reader keeps what it has until the hidden one comes, as the camera does
            if leave.is_some_and(|leave| !leave.ok()) {
                return Ok(true);
            }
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
        let (frame, leave, device, fresh) = {
            let state = shared.state();
            let (mut state, _) = shared.wake.wait_timeout_while(state, wait, |s| !(s.fresh && shared.read.load(Ordering::SeqCst))).unwrap_or_else(|e| e.into_inner());
            (state.frame.clone(), state.leave.clone(), state.device.clone(), std::mem::take(&mut state.fresh))
        };
        let Some(frame) = frame else { continue };
        if retry_at.is_some_and(|at| Instant::now() < at) {
            continue;
        }
        let turned = source.turn(label, &device, &frame, leave.as_ref(), fresh);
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
    fn a_reader_gets_nothing_from_before_a_hiding_once_it_was_asked_for() {
        use telescope_core::media::FrameSlot;
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        /// A slot that only says from which epoch on its pictures are hidden.
        struct Hides(std::sync::atomic::AtomicU64);
        impl FrameSlot for Hides {
            fn publish(&self, _: Frame) -> u64 { 0 }
            fn published(&self) -> Option<Frame> { None }
            fn replace(&self, _: Frame, _: u64) -> bool { false }
            fn latest(&self) -> Option<(Frame, u64)> { None }
            fn wait_newer(&self, _: u64, _: Duration) -> bool { false }
            fn owes_hiding(&self, entered: Option<u64>) -> bool { entered.is_some_and(|e| e < self.0.load(Ordering::SeqCst)) }
        }
        let slot = Arc::new(Hides(Default::default()));
        let leave = |entered| Some(Leave { slot: slot.clone(), entered, layout: None });
        let label = format!("Telescope hiding test {}", std::process::id());
        let feed = Feed::join(9_999, label.clone(), "/dev/none");
        let picture = |luma: u8| Frame::new(64, 36, PixelFormat::I420, [vec![luma; 64 * 36], vec![128; 64 * 18]].concat());
        feed.offer(&picture(128), leave(0));
        let until = Instant::now() + Duration::from_secs(8);
        let node = loop {
            if let Some(node) = connection.nodes().into_iter().find(|n| n.prop("node.description") == Some(label.as_str())) {
                break node;
            }
            assert!(Instant::now() < until, "the source never showed in PipeWire");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut reader = crate::pipewire::VideoConsumer::open(&connection, node.id, "Telescope hiding test reader").expect("the source should open for reading");
        while reader.next(Duration::from_millis(100)).unwrap().is_none() {
            assert!(Instant::now() < until, "no picture arrived");
        }
        slot.0.store(1, Ordering::SeqCst);
        // One may have been past its last look
        let _ = reader.next(Duration::from_millis(50));
        // Three times as long as a picture takes to be sent again
        assert!(reader.next(RESEND * 3).unwrap().is_none(), "the picture from before went out again");
        feed.offer(&picture(16), leave(1));
        assert!(reader.next(Duration::from_secs(2)).unwrap().is_some_and(|f| f.data[1] < 10), "the hidden one comes through");
    }

    #[test]
    fn the_wait_screen_takes_the_place_of_the_cameras_last_picture() {
        let feed = Feed(Arc::new(Shared::new("/dev/video11")));
        let camera = Frame::new(4, 2, PixelFormat::I420, vec![200; 12]);
        let wait_screen = Frame::new(4, 2, PixelFormat::I420, vec![16; 12]);
        // Nobody reads. The stream's last picture, then Stop and the wait screen's one picture right after
        feed.offer(&camera, None);
        feed.offer(&wait_screen, None);
        // What an app that opens the camera now is sent first
        assert_eq!(feed.0.state().frame.as_ref().unwrap().data, wait_screen.data);
    }
}
