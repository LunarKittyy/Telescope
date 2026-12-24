//! What PipeWire input can stream from: every video node another program shares on purpose (gamescope, GStreamer, what Spout2PW makes of
//! a Spout sender under Proton), read through the shared PipeWire consumer.

use super::{Backend, Picture, Reader, Sender};
use crate::pipewire::{Connection, Node, VideoConsumer, VideoFrame, OWN_NODE};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the stream is called in PipeWire's graph tools.
const CLIENT_NAME: &str = "Telescope PipeWire input";
/// Spout2PW names its nodes "<app id>.<sender>", with its app id "spout2pw" (or "spout2pw.<name>" when SPOUT2PW_APPNAME is set).
const NODE_PREFIX: &str = "spout2pw";
/// How the nodes of a running screen share are named, by who makes them: KWin, GNOME, niri, COSMIC, and the wlroots and Hyprland portals.
const SCREEN_SHARES: [&str; 6] = ["kwin-screencast-", "meta-screen-cast", "niri-screen-cast", "cosmic-screencast", "xdpw-stream-", "xdph-streaming-"];
/// Programs whose video nodes are always somebody's screen or window.
const DESKTOPS: [&str; 3] = ["kwin_wayland", "gnome-shell", "niri"];
/// The longest name shown for a node, which another program picks.
const NAME_CHARS: usize = 80;

/// The PipeWire side of the plugin. PipeWire not running yet isn't the end of it: the connection is tried again with each look for senders.
pub fn backend() -> Box<dyn Backend> {
    Box::new(PipeWireBackend::new(Box::new(Connection::shared)))
}

/// Makes a connection to PipeWire.
type Connect = Box<dyn Fn() -> Result<Arc<Connection>, String> + Send + Sync>;

struct PipeWireBackend {
    connect: Connect,
    link: Mutex<Link>,
}

#[derive(Default)]
struct Link {
    connection: Option<Arc<Connection>>,
    /// Why the last try to connect failed.
    error: Option<String>,
}

impl PipeWireBackend {
    fn new(connect: Connect) -> PipeWireBackend {
        PipeWireBackend { connect, link: Mutex::new(Link::default()) }
    }

    /// The connection, made if there is none yet or made again if PipeWire was restarted since.
    fn connection(&self) -> Result<Arc<Connection>, String> {
        let mut link = self.link.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = link.connection.clone().filter(|c| !c.is_dead()) {
            return Ok(connection);
        }
        link.connection = None;
        match (self.connect)() {
            Ok(connection) => {
                link.error = None;
                link.connection = Some(connection.clone());
                Ok(connection)
            }
            Err(why) => {
                link.error = Some(why.clone());
                Err(why)
            }
        }
    }
}

/// Whether a node is one Spout2PW made for a sender: a video output stream with its name or app id.
fn is_spout2pw(node: &Node) -> bool {
    let from_spout2pw = |text: &str| text == NODE_PREFIX || text.strip_prefix(NODE_PREFIX).is_some_and(|rest| rest.starts_with('.'));
    node.media_class() == "Stream/Output/Video" && (from_spout2pw(node.name()) || node.prop("application.id").is_some_and(from_spout2pw))
}

/// Whether a node is part of a running screen share, which only the program that asked for it should get.
fn is_screen_share(node: &Node) -> bool {
    node.prop("media.role") == Some("Screen")
        || SCREEN_SHARES.iter().any(|name| node.name().starts_with(name))
        || DESKTOPS.contains(&node.owner.as_str())
        || node.owner.starts_with("xdg-desktop-portal")
}

/// Whether a node is a camera the Webcam plugin lists: anything on V4L2 (Telescope's and OBS's virtual cameras with it), and a USB webcam
/// libcamera lists again, whose id ends in its USB ids ("...-046d:085c").
fn is_webcam(node: &Node) -> bool {
    let usb = |path: &str| path.rsplit_once('-').is_some_and(|(_, ids)| ids.len() == 9 && ids.split(':').all(|id| id.len() == 4 && id.bytes().all(|c| c.is_ascii_hexdigit())));
    node.prop("device.api") == Some("v4l2") || node.prop("api.v4l2.path").is_some()
        || node.prop("object.path").is_some_and(|path| path.starts_with("v4l2:") || path.starts_with("libcamera:") && usb(path))
}

/// Whether a node is a picture some program shares for others to take. Never one of Telescope's own, which would stream its own picture.
fn is_shared(node: &Node) -> bool {
    if is_spout2pw(node) {
        return true;
    }
    matches!(node.media_class(), "Stream/Output/Video" | "Video/Source")
        && !node.name().is_empty()
        && !node.name().starts_with(OWN_NODE)
        && !is_webcam(node)
        && !is_screen_share(node)
        // Aimed at one other node
        && node.prop("target.object").or(node.prop("node.target")).is_none()
        && node.readable == Some(true)
}

/// What a node is called in lists: a Spout sender's own name, or what its program describes it as.
fn shown_name(node: &Node) -> String {
    let said = |key: &str| node.prop(key).filter(|text| !text.trim().is_empty());
    let own = said("node.nick").or_else(|| said("node.description").and_then(|d| d.split_once(": ")).map(|(_, name)| name));
    let name = if is_spout2pw(node) {
        own.unwrap_or_else(|| node.name().strip_prefix(NODE_PREFIX).map_or(node.name(), |n| n.trim_start_matches('.')))
    } else {
        said("node.description").or_else(|| said("node.nick")).unwrap_or(node.name())
    };
    name.chars().filter(|c| !c.is_control()).take(NAME_CHARS).collect::<String>().trim().to_string()
}

impl Backend for PipeWireBackend {
    fn senders(&self) -> Vec<Sender> {
        let Ok(connection) = self.connection() else { return Vec::new() };
        let mut senders: Vec<Sender> = Vec::new();
        for node in connection.nodes().iter().filter(|n| is_shared(n)) {
            let key = node.name().to_string();
            if senders.iter().any(|s| s.key == key) {
                continue;
            }
            let (width, height) = node.video_size.unwrap_or((0, 0));
            senders.push(Sender { key, name: shown_name(node), width, height });
        }
        senders
    }

    fn problem(&self) -> Option<String> {
        self.link.lock().unwrap_or_else(|e| e.into_inner()).error.clone()
    }

    fn open(&self, key: &str) -> Result<Box<dyn Reader>, String> {
        let connection = self.connection()?;
        let node = connection.nodes().into_iter().find(|n| is_shared(n) && n.name() == key).ok_or_else(|| "the sender isn't running".to_string())?;
        let mut consumer = VideoConsumer::open(&connection, node.id, CLIENT_NAME)?;
        consumer.set_owner(key);
        Ok(Box::new(PipeWireReader { consumer }))
    }
}

struct PipeWireReader {
    consumer: VideoConsumer,
}

impl Reader for PipeWireReader {
    fn set_stop(&mut self, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.consumer.set_stop(stop);
    }

    fn stalled(&self) -> bool {
        self.consumer.stalled()
    }

    fn next(&mut self, timeout: Duration) -> Result<Option<Picture>, String> {
        Ok(self.consumer.next(timeout)?.map(|VideoFrame { width, height, format, data }| Picture { width, height, fourcc: format.fourcc(), data }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipewire::test_source::{test_pixel, FakeSource, Memory, SourceSpec};
    use crate::pipewire::VideoFormat;
    use std::time::Instant;

    /// Not a multiple of 64 pixels, so the producers' rows have padding the reader must drop.
    const WIDTH: u32 = 300;
    const HEIGHT: u32 = 180;

    /// What libfunnel gives a Spout2PW node for the sender called `sender` (checked against its source).
    fn spout2pw_node(sender: &str, memory: Memory, format: VideoFormat) -> SourceSpec {
        let sanitized: String = sender.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
        let props = [
            ("media.type", "Video".to_string()),
            ("media.class", "Stream/Output/Video".to_string()),
            ("media.role", "Production".to_string()),
            ("node.name", format!("spout2pw.{sanitized}")),
            ("node.description", format!("Spout2PW: {sender}")),
            ("node.nick", sender.to_string()),
            ("media.name", sender.to_string()),
            ("application.name", "Spout2PW".to_string()),
            ("application.id", "spout2pw".to_string()),
        ];
        SourceSpec { name: sender.to_string(), props: props.into_iter().map(|(k, v)| (k.to_string(), v)).collect(), width: WIDTH, height: HEIGHT, format, memory }
    }

    /// The backend, or None when this machine has no PipeWire to reach.
    fn live_backend() -> Option<Box<dyn Backend>> {
        Connection::shared().ok()?;
        Some(backend())
    }

    fn wait_for<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
        let end = Instant::now() + timeout;
        loop {
            if let Some(found) = check() {
                return Some(found);
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Runs a fake Spout2PW sender through the backend and checks the listing, the colours and the sender going away. Skips with a note when this machine can't.
    fn round_trip(memory: Memory, format: VideoFormat) {
        let Some(backend) = live_backend() else { return eprintln!("skipped: PipeWire isn't running") };
        let connection = Connection::shared().unwrap();
        let sender = format!("Telescope test {} {:?} {:?}", std::process::id(), memory, format);
        let source = match FakeSource::start(&connection, spout2pw_node(&sender, memory, format)) {
            Ok(source) => source,
            Err(why) => return eprintln!("skipped: {why}"),
        };
        // Telescope's own source and somebody's screen share are there too and stay out of the list
        let _own = crate::pipewire::VideoSender::open(&connection, &format!("Own {sender}"), WIDTH, HEIGHT).unwrap();
        let mut share = spout2pw_node("Shared screen", memory, format);
        share.props.retain(|(k, _)| k == "media.class");
        share.props.push(("node.name".into(), "kwin-screencast-1".into()));
        let _share = FakeSource::start(&connection, share).unwrap();

        let listed = wait_for(Duration::from_secs(5), || backend.senders().into_iter().find(|s| s.name == sender && s.width != 0));
        let listed = listed.expect("the sender should be listed with its size");
        assert_eq!((listed.width, listed.height), (WIDTH, HEIGHT));
        assert_eq!(listed.key, format!("spout2pw.{}", sender.replace(' ', "_")));
        assert!(connection.wait_for_nodes(Duration::from_secs(5), |nodes| nodes.iter().filter(|n| n.name() == "kwin-screencast-1" || n.name().starts_with(OWN_NODE)).filter(|n| n.readable == Some(true)).count() >= 2));
        assert!(backend.senders().iter().all(|s| !s.key.starts_with("kwin-") && !s.key.starts_with(OWN_NODE)), "{:?}", backend.senders());

        let mut reader = backend.open(&listed.key).expect("the sender should open");
        let picture = wait_for(Duration::from_secs(8), || reader.next(Duration::from_millis(500)).expect("reading shouldn't fail")).expect("a picture should arrive");
        assert_eq!((picture.width, picture.height, picture.fourcc), (WIDTH, HEIGHT, format.fourcc()));
        assert_eq!(picture.data.len(), (WIDTH * HEIGHT * 4) as usize);
        for (x, y) in [(0, 0), (WIDTH - 1, 0), (WIDTH / 2 - 1, 100), (WIDTH / 2, 100), (0, HEIGHT - 1), (WIDTH - 1, HEIGHT - 1), (10, 140)] {
            let at = (y * WIDTH + x) as usize * 4;
            let expected = test_pixel(format, WIDTH, HEIGHT, x, y);
            // The X formats' fourth byte is whatever the producer left there
            let compared = if matches!(format, VideoFormat::Bgrx | VideoFormat::Rgbx) { 3 } else { 4 };
            assert_eq!(&picture.data[at..at + compared], &expected[..compared], "pixel ({x}, {y})");
        }

        drop(source);
        let gone = wait_for(Duration::from_secs(10), || reader.next(Duration::from_millis(300)).err());
        assert!(gone.is_some(), "the reader should report the sender gone");
        assert!(backend.senders().iter().all(|s| s.name != sender));
    }

    #[test]
    fn reads_a_dma_buf_sender_like_spout2pws() {
        round_trip(Memory::DmaBuf, VideoFormat::Bgra);
    }

    #[test]
    fn reads_a_dma_buf_sender_in_rgba() {
        round_trip(Memory::DmaBuf, VideoFormat::Rgba);
    }

    #[test]
    fn reads_a_memory_sender() {
        round_trip(Memory::MemFd, VideoFormat::Bgrx);
    }

    /// Reads a fake sender for a while, then drops the reader on the same thread and says how long the drop took.
    fn drop_time_while_flowing(memory: Memory) -> Option<Duration> {
        let backend = live_backend()?;
        let connection = Connection::shared().unwrap();
        let sender = format!("Telescope drop test {} {:?}", std::process::id(), memory);
        let source = FakeSource::start(&connection, spout2pw_node(&sender, memory, VideoFormat::Bgra)).ok()?;
        let key = wait_for(Duration::from_secs(5), || backend.senders().into_iter().find(|s| s.name == sender && s.width != 0))?.key;
        let reading = std::thread::spawn(move || {
            let mut reader = backend.open(&key).expect("the sender should open");
            let mut frames = 0;
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                frames += reader.next(Duration::from_millis(200)).expect("reading shouldn't fail").is_some() as u32;
            }
            assert!(frames > 5, "frames should have been flowing ({frames})");
            let started = Instant::now();
            drop(reader);
            started.elapsed()
        });
        let took = reading.join().expect("the reading thread should finish");
        drop(source);
        Some(took)
    }

    #[test]
    fn dropping_a_reader_while_frames_flow_is_quick() {
        for memory in [Memory::DmaBuf, Memory::MemFd] {
            let Some(took) = drop_time_while_flowing(memory) else { return eprintln!("skipped: PipeWire or its DMA-BUF heap isn't there") };
            assert!(took < Duration::from_secs(1), "dropping the reader took {took:?} ({memory:?})");
        }
    }

    #[test]
    fn a_backend_that_started_before_pipewire_finds_senders_once_it_is_up() {
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let (up, tries) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU32::new(0)));
        let backend = {
            let (up, tries) = (up.clone(), tries.clone());
            PipeWireBackend::new(Box::new(move || {
                tries.fetch_add(1, Ordering::SeqCst);
                if up.load(Ordering::SeqCst) { Connection::shared() } else { Err("PipeWire isn't running".into()) }
            }))
        };
        let sender = format!("Telescope late test {}", std::process::id());
        let source = match FakeSource::start(&connection, spout2pw_node(&sender, Memory::MemFd, VideoFormat::Bgra)) {
            Ok(source) => source,
            Err(why) => return eprintln!("skipped: {why}"),
        };
        // PipeWire "isn't running": nothing is listed, the reason is given and each look tries again
        assert!(backend.senders().is_empty());
        assert!(backend.senders().is_empty());
        assert_eq!(backend.problem().as_deref(), Some("PipeWire isn't running"));
        assert!(backend.open("anything").is_err());
        assert_eq!(tries.load(Ordering::SeqCst), 3, "every look and open should have tried to connect");
        // PipeWire starts: the same backend finds the sender, which opens and gives pictures, and the problem is gone
        up.store(true, Ordering::SeqCst);
        let listed = wait_for(Duration::from_secs(5), || backend.senders().into_iter().find(|s| s.name == sender && s.width != 0)).expect("the sender should be listed once PipeWire is up");
        assert_eq!(backend.problem(), None);
        let mut reader = backend.open(&listed.key).expect("the sender should open");
        let picture = wait_for(Duration::from_secs(8), || reader.next(Duration::from_millis(500)).expect("reading shouldn't fail"));
        assert!(picture.is_some(), "a picture should arrive");
        drop(source);
    }

    #[test]
    fn frames_held_for_reading_keep_descriptors_closed_on_exec() {
        let Some(backend) = live_backend() else { return eprintln!("skipped: PipeWire isn't running") };
        let connection = Connection::shared().unwrap();
        for memory in [Memory::DmaBuf, Memory::MemFd] {
            let sender = format!("Telescope cloexec test {} {:?}", std::process::id(), memory);
            let Ok(source) = FakeSource::start(&connection, spout2pw_node(&sender, memory, VideoFormat::Bgra)) else { return eprintln!("skipped: PipeWire or its DMA-BUF heap isn't there") };
            let key = wait_for(Duration::from_secs(5), || backend.senders().into_iter().find(|s| s.name == sender && s.width != 0)).expect("the sender should be listed").key;
            let mut reader = backend.open(&key).expect("the sender should open");
            // One picture read, then none asked for, so the next one stays parked holding its descriptor
            wait_for(Duration::from_secs(8), || reader.next(Duration::from_millis(500)).expect("reading shouldn't fail")).expect("a picture should arrive");
            std::thread::sleep(Duration::from_millis(500));
            let mut checked = 0;
            for entry in std::fs::read_dir("/proc/self/fd").unwrap().flatten() {
                let target = std::fs::read_link(entry.path()).map(|t| t.to_string_lossy().into_owned()).unwrap_or_default();
                if !(target.starts_with("/dmabuf:") || target.starts_with("/memfd:")) {
                    continue;
                }
                let fd: i32 = entry.file_name().to_string_lossy().parse().unwrap();
                // SAFETY: F_GETFD only reads the flags of a descriptor number; one that closed meanwhile just fails
                let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
                if flags >= 0 {
                    assert_ne!(flags & libc::FD_CLOEXEC, 0, "descriptor {fd} ({target}) would leak into a child process ({memory:?})");
                    checked += 1;
                }
            }
            assert!(checked > 0, "no memory descriptors were open to check ({memory:?})");
            drop(reader);
            drop(source);
        }
    }

    fn node(pairs: &[(&str, &str)]) -> Node {
        Node { id: 1, serial: 1, props: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), readable: Some(true), ..Node::default() }
    }

    #[test]
    fn spout2pw_nodes_are_told_from_others() {
        for (class, name, app, yes) in [
            ("Stream/Output/Video", "spout2pw.Cam", "", true), ("Stream/Output/Video", "spout2pw.Game.Cam", "", true), ("Stream/Output/Video", "x", "spout2pw.Game", true),
            ("Stream/Input/Video", "spout2pw.Cam", "", false), ("Video/Source", "spout2pw.Cam", "", false), ("Stream/Output/Video", "spout2pwx.Cam", "", false),
        ] {
            assert_eq!(is_spout2pw(&node(&[("media.class", class), ("node.name", name), ("application.id", app)])), yes, "{class} {name} {app}");
        }
    }

    #[test]
    fn what_programs_share_is_listed_and_the_rest_is_not() {
        let shared = |class: &str, name: &str| node(&[("media.class", class), ("node.name", name)]);
        assert!(is_shared(&shared("Video/Source", "gamescope")));
        assert!(is_shared(&shared("Stream/Output/Video", "gst-launch-1.0")));
        for (class, name) in [
            ("Video/Sink", "a"), ("Stream/Input/Video", "a"), ("Audio/Source", "a"), ("Video/Source", ""),
            // Screen shares
            ("Stream/Output/Video", "kwin-screencast-DP-1"), ("Stream/Output/Video", "meta-screen-cast-src"), ("Stream/Output/Video", "niri-screen-cast-src"),
            ("Video/Source", "cosmic-screencast"), ("Video/Source", "xdpw-stream-a1B2c3"), ("Video/Source", "xdph-streaming-x"),
        ] {
            assert!(!is_shared(&shared(class, name)), "{class} {name}");
        }
        let with = |key: &str, value: &str| node(&[("media.class", "Video/Source"), ("node.name", "a"), (key, value)]);
        assert!(is_shared(&with("object.path", "libcamera:\\_SB_.PC00.LNK0")), "a laptop camera only libcamera can read");
        for (key, value) in [
            ("media.role", "Screen"), ("target.object", "42"), ("node.target", "42"),
            // Webcams, Telescope's virtual cameras among them
            ("object.path", "v4l2:/dev/video11"), ("device.api", "v4l2"), ("api.v4l2.path", "/dev/video0"), ("object.path", "libcamera:\\_SB_.PCI0.XHC0.RHUB.PRT1-1.2:1.0-046d:085c"),
        ] {
            assert!(!is_shared(&with(key, value)), "{key} {value}");
        }
        for owner in ["gnome-shell", "kwin_wayland", "xdg-desktop-portal-hyprland"] {
            assert!(!is_shared(&Node { owner: owner.into(), ..shared("Video/Source", "a") }), "{owner}");
        }
        for readable in [None, Some(false)] {
            assert!(!is_shared(&Node { readable, ..shared("Video/Source", "a") }), "a picture nobody here can read");
        }
    }

    #[test]
    fn every_node_telescope_makes_stays_out() {
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        // What a virtual camera and a shared stream are called, and a name a node can't hold
        let made: Vec<_> = ["Telescope", "Telescope #2", "Telescope - Pixel 7", "\u{671b}\u{9060}\u{93e1}"].iter()
            .map(|name| crate::pipewire::VideoSender::open(&connection, &format!("{name} own test {}", std::process::id()), 64, 36).unwrap()).collect();
        let mine = |n: &Node| n.prop("node.description").is_some_and(|d| d.ends_with(&format!("own test {}", std::process::id())));
        assert!(connection.wait_for_nodes(Duration::from_secs(5), |nodes| nodes.iter().filter(|n| mine(n) && n.readable == Some(true)).count() == made.len()));
        for own in connection.nodes().iter().filter(|n| mine(n)) {
            assert!(!is_shared(own), "{own:?}");
        }
    }

    #[test]
    fn nodes_get_a_name_a_person_can_read() {
        let named = |pairs: &[(&str, &str)]| shown_name(&node(pairs));
        assert_eq!(shown_name(&node(&[("media.class", "Stream/Output/Video"), ("node.name", "spout2pw.My_Cam"), ("node.description", "Spout2PW: My Cam")])), "My Cam");
        assert_eq!(named(&[("node.name", "app.scene"), ("node.nick", "Scene"), ("node.description", "App: Scene")]), "App: Scene");
        assert_eq!(named(&[("node.name", "gamescope")]), "gamescope");
        assert_eq!(named(&[("node.name", "a"), ("node.description", " "), ("node.nick", "Tab\there\n")]), "Tabhere");
        assert_eq!(named(&[("node.name", "a"), ("node.description", &"x".repeat(500))]).len(), NAME_CHARS);
    }

    /// Manual check against a program sharing a picture (PROBE_NAME picks one by its shown name, else the first): prints the frame rate over 5 s, how long open and drop took, and writes the last frame to PROBE_OUT (a PPM path) if that is set.
    #[test]
    #[ignore = "needs a program sharing its picture through PipeWire"]
    fn probe_real_sender() {
        let backend = live_backend().expect("PipeWire isn't running");
        let wait = Instant::now();
        let sender = loop {
            let wanted = std::env::var("PROBE_NAME").ok();
            if let Some(sender) = backend.senders().into_iter().find(|s| wanted.as_ref().is_none_or(|w| s.name == *w)) {
                break sender;
            }
            assert!(wait.elapsed() < Duration::from_secs(120), "no sender showed up in 120 s");
            std::thread::sleep(Duration::from_secs(2));
        };
        eprintln!("sender {} ({}x{})", sender.name, sender.width, sender.height);
        let opened = Instant::now();
        let mut reader = backend.open(&sender.key).expect("the sender should open");
        eprintln!("open took {:?}", opened.elapsed());

        let (mut frames, mut slowest, mut last) = (0u32, Duration::ZERO, None);
        let run = Instant::now();
        while run.elapsed() < Duration::from_secs(5) {
            let asked = Instant::now();
            match reader.next(Duration::from_secs(2)).expect("reading shouldn't fail") {
                Some(picture) => {
                    frames += 1;
                    slowest = slowest.max(asked.elapsed());
                    last = Some(picture);
                }
                None => eprintln!("no frame within 2 s"),
            }
        }
        eprintln!("{frames} frames in 5 s ({:.1} per second), the longest wait for one was {slowest:?}", f64::from(frames) / 5.0);
        let dropped = Instant::now();
        drop(reader);
        eprintln!("drop took {:?}", dropped.elapsed());

        let picture = last.expect("no frame arrived");
        eprintln!("last frame {}x{} {}", picture.width, picture.height, picture.fourcc);
        if let Ok(path) = std::env::var("PROBE_OUT") {
            let (r, b) = if picture.fourcc.starts_with('B') { (2, 0) } else { (0, 2) };
            let mut out = format!("P6\n{} {}\n255\n", picture.width, picture.height).into_bytes();
            for px in picture.data.as_chunks::<4>().0 {
                out.extend_from_slice(&[px[r], px[1], px[b]]);
            }
            std::fs::write(path, out).expect("the picture should be written");
        }
    }
}
