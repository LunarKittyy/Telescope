//! PipeWire output (Spout send on Linux): a PipeWire video source for each shared stream.

use super::{Backend, Resized, Sender};
use crate::pipewire::{Connection, VideoSender};
use std::sync::{Arc, Mutex};
use telescope_core::media::Leave;

pub fn backend() -> Option<Arc<dyn Backend>> {
    Some(Arc::new(PipeWireBackend { connection: Mutex::new(None) }))
}

struct PipeWireBackend {
    connection: Mutex<Option<Arc<Connection>>>,
}

impl PipeWireBackend {
    /// The connection, made again if PipeWire was restarted since.
    fn connection(&self) -> Result<Arc<Connection>, String> {
        let mut held = self.connection.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(connection) = held.clone().filter(|c| !c.is_dead()) {
            return Ok(connection);
        }
        let connection = Connection::shared()?;
        *held = Some(connection.clone());
        Ok(connection)
    }
}

impl Backend for PipeWireBackend {
    // A program that bound to the node by its id (OBS) would lose it with the node
    fn keeps_idle_senders(&self) -> bool {
        true
    }

    fn renames_senders(&self) -> bool {
        true
    }

    fn open(&self, name: &str, width: u32, height: u32) -> Result<Box<dyn Sender>, String> {
        self.open_as(name, name, width, height)
    }

    fn open_as(&self, key: &str, name: &str, width: u32, height: u32) -> Result<Box<dyn Sender>, String> {
        let connection = self.connection()?;
        Ok(Box::new(VideoSender::open_as(&connection, key, name, width, height)?))
    }
}

impl Sender for VideoSender {
    fn wants_frame(&self) -> bool {
        VideoSender::wants_frame(self)
    }

    fn rename(&mut self, name: &str) {
        VideoSender::rename(self, name);
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<Resized, String> {
        VideoSender::resize(self, width, height);
        Ok(Resized::Yes)
    }

    fn send(&mut self, bgra: &[u8]) -> Result<(), String> {
        VideoSender::send(self, bgra)
    }

    fn send_buffer(&mut self, bgra: &mut Vec<u8>, leave: Option<&Leave>) -> Result<(), String> {
        VideoSender::send_buffer(self, bgra, leave)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipewire::VideoFormat;
    use std::time::{Duration, Instant};

    fn picture(w: u32, h: u32) -> Vec<u8> {
        (0..w * h).flat_map(|i| [(i % 251) as u8, 40, 200, 255]).collect()
    }

    #[test]
    fn a_picture_sent_comes_out_of_the_pipewire_source_as_it_went_in() {
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let backend = backend().unwrap();
        let name = format!("Telescope send test {}", std::process::id());
        let (w, h) = (64, 36);
        let mut sender = backend.open(&name, w, h).expect("the source should open");
        let until = Instant::now() + Duration::from_secs(8);
        let node = loop {
            if let Some(node) = connection.nodes().into_iter().find(|n| n.props.iter().any(|(k, v)| k == "node.description" && *v == name)) {
                break node;
            }
            assert!(Instant::now() < until, "the source never showed in PipeWire");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut consumer = crate::pipewire::VideoConsumer::open(&connection, node.id, "Telescope send test reader").expect("the source should open for reading");
        let sent = picture(w, h);
        let until = Instant::now() + Duration::from_secs(8);
        let got = loop {
            sender.send(&sent).unwrap();
            if let Some(frame) = consumer.next(Duration::from_millis(100)).expect("reading shouldn't fail") {
                break frame;
            }
            assert!(Instant::now() < until, "no picture arrived");
        };
        assert_eq!((got.width, got.height, got.format), (w, h, VideoFormat::Bgra));
        assert_eq!(got.data, sent);
    }

    #[test]
    fn a_buffer_handed_over_comes_out_as_it_went_in_and_its_replacement_is_reusable() {
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let name = format!("Telescope send buffer test {}", std::process::id());
        let (w, h) = (64, 36);
        let mut sender = backend().unwrap().open(&name, w, h).expect("the source should open");
        let until = Instant::now() + Duration::from_secs(8);
        let node = loop {
            if let Some(node) = connection.nodes().into_iter().find(|n| n.props.iter().any(|(k, v)| k == "node.description" && *v == name)) {
                break node;
            }
            assert!(Instant::now() < until, "the source never showed in PipeWire");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut consumer = crate::pipewire::VideoConsumer::open(&connection, node.id, "Telescope send buffer reader").expect("the source should open for reading");
        let sent = picture(w, h);
        let mut buffer = Vec::new();
        let until = Instant::now() + Duration::from_secs(8);
        let got = loop {
            buffer.clear();
            buffer.extend_from_slice(&sent);
            sender.send_buffer(&mut buffer, None).unwrap();
            if let Some(frame) = consumer.next(Duration::from_millis(100)).expect("reading shouldn't fail") {
                break frame;
            }
            assert!(Instant::now() < until, "no picture arrived");
        };
        assert_eq!(got.data, sent);
        // A wrong size is still refused
        assert!(sender.send_buffer(&mut vec![0; 10], None).is_err());
    }

    #[test]
    fn a_picture_whose_cycle_comes_after_hiding_began_stays_in() {
        use telescope_core::media::FrameSlot;
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let name = format!("Telescope send hide test {}", std::process::id());
        let mut sender = backend().unwrap().open(&name, 64, 36).expect("the source should open");
        let until = Instant::now() + Duration::from_secs(8);
        let node = loop {
            if let Some(node) = connection.nodes().into_iter().find(|n| n.prop("node.description") == Some(name.as_str())) {
                break node;
            }
            assert!(Instant::now() < until, "the source never showed in PipeWire");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut reader = crate::pipewire::VideoConsumer::open(&connection, node.id, "Telescope send hide reader").expect("the source should open for reading");
        let stream = Arc::new(telescope_core::testing::HidingSlot::default());
        while reader.next(Duration::from_millis(100)).unwrap().is_none() {
            sender.send(&[1; 64 * 36 * 4]).unwrap();
            assert!(Instant::now() < until, "no picture arrived");
        }
        while reader.next(Duration::from_millis(100)).unwrap().is_some() {}
        for round in 0..10 {
            // The cycle runs on the loop's thread, which waits here until hiding has begun
            connection.locked(|| {
                sender.send_buffer(&mut vec![2; 64 * 36 * 4], stream.leave(round).as_ref()).unwrap();
                stream.hide_from(round + 1);
            });
            assert!(reader.next(Duration::from_millis(100)).unwrap().is_none(), "round {round}: a clear picture went out after hiding began");
            sender.send_buffer(&mut vec![3; 64 * 36 * 4], stream.leave(round + 1).as_ref()).unwrap();
            assert_eq!(reader.next(Duration::from_secs(2)).unwrap().map(|f| f.data[0]), Some(3), "round {round}: the hidden one comes through");
        }
    }

    #[test]
    fn a_source_changes_size_where_it_is_and_the_reader_follows() {
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let name = format!("Telescope send resize test {}", std::process::id());
        let mut sender = backend().unwrap().open(&name, 64, 36).expect("the source should open");
        let until = Instant::now() + Duration::from_secs(8);
        let node = loop {
            if let Some(node) = connection.nodes().into_iter().find(|n| n.props.iter().any(|(k, v)| k == "node.description" && *v == name)) {
                break node;
            }
            assert!(Instant::now() < until, "the source never showed in PipeWire");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut consumer = crate::pipewire::VideoConsumer::open(&connection, node.id, "Telescope send resize reader").expect("the source should open for reading");
        let first = picture(64, 36);
        let until = Instant::now() + Duration::from_secs(8);
        while consumer.next(Duration::from_millis(100)).unwrap().is_none() {
            sender.send(&first).unwrap();
            assert!(Instant::now() < until, "no picture arrived");
        }
        for (turn, (w, h)) in [(36, 64), (64, 36), (36, 64), (64, 36)].into_iter().enumerate() {
            assert_eq!(sender.resize(w, h), Ok(Resized::Yes));
            let sent = picture(w, h);
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                sender.send(&sent).unwrap();
                match consumer.next(Duration::from_millis(100)) {
                    Ok(Some(frame)) if (frame.width, frame.height) == (w, h) => break,
                    Ok(_) => {}
                    Err(why) => panic!("the reader gave up: {why}"),
                }
                assert!(Instant::now() < until, "turn {turn}: the reader never followed to {w}x{h}");
            }
        }
        assert!(connection.node(node.id).is_some(), "the node stays");
    }

    #[test]
    fn a_reader_that_keeps_its_size_gets_a_turned_picture_between_bars() {
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let name = format!("Telescope send turn test {}", std::process::id());
        let mut sender = backend().unwrap().open(&name, 64, 36).expect("the source should open");
        let until = Instant::now() + Duration::from_secs(8);
        let node = loop {
            if let Some(node) = connection.nodes().into_iter().find(|n| n.props.iter().any(|(k, v)| k == "node.description" && *v == name)) {
                break node;
            }
            assert!(Instant::now() < until, "the source never showed in PipeWire");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut consumer = crate::pipewire::VideoConsumer::open_offering(&connection, node.id, "Telescope send turn reader", Some((64, 36))).expect("the source should open for reading");
        let pixel = [40, 90, 200, 255];
        for (turn, (w, h)) in [(64, 36), (36, 64), (64, 36)].into_iter().enumerate() {
            if turn > 0 {
                assert_eq!(sender.resize(w, h), Ok(Resized::Yes));
            }
            let sent = pixel.repeat(w as usize * h as usize);
            // Upright, 36 x 64 fits 64 x 36 as a 20 pixel wide column in the middle
            let left = if w < h { [0, 0, 0, 255] } else { pixel };
            let until = Instant::now() + Duration::from_secs(8);
            loop {
                sender.send(&sent).unwrap();
                if let Some(frame) = consumer.next(Duration::from_millis(100)).expect("the reader shouldn't be cut off") {
                    assert_eq!((frame.width, frame.height), (64, 36));
                    if frame.data[..4] == left && frame.data[32 * 4..33 * 4] == pixel {
                        break;
                    }
                }
                assert!(Instant::now() < until, "turn {turn} never arrived");
            }
        }
    }

    #[test]
    fn the_first_picture_after_a_pause_is_never_one_from_before_it() {
        let Ok(connection) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let other = Connection::connect().expect("a second connection should work");
        let name = format!("Telescope send pause test {}", std::process::id());
        let mut sender = backend().unwrap().open(&name, 64, 36).expect("the source should open");
        let until = Instant::now() + Duration::from_secs(8);
        let node = loop {
            if let Some(node) = connection.nodes().into_iter().find(|n| n.props.iter().any(|(k, v)| k == "node.description" && *v == name)) {
                break node;
            }
            assert!(Instant::now() < until, "the source never showed in PipeWire");
            std::thread::sleep(Duration::from_millis(20));
        };
        let picture = |n: u8| vec![n; 64 * 36 * 4];
        // Beside the sender, and as another program has it
        for reads in [&connection, &other] {
            let mut reader = crate::pipewire::VideoConsumer::open(reads, node.id, "Telescope send pause reader").expect("the source should open for reading");
            let until = Instant::now() + Duration::from_secs(8);
            while reader.next(Duration::from_millis(100)).unwrap().is_none() {
                sender.send(&picture(1)).unwrap();
                assert!(Instant::now() < until, "no picture arrived");
            }
            let mut old = Vec::new();
            for round in 0..12 {
                // A reader that takes none for a moment, as on a busy computer
                let mut send = || (0..4).for_each(|n| sender.send(&picture(10 + n)).unwrap());
                if Arc::ptr_eq(reads, &connection) { send() } else { other.locked(send) }
                while reader.next(Duration::from_millis(60)).unwrap().is_some() {}
                sender.send(&picture(200)).unwrap();
                let first = reader.next(Duration::from_millis(500)).unwrap().map(|frame| frame.data[0]);
                if first != Some(200) {
                    old.push((round, first));
                }
                while reader.next(Duration::from_millis(20)).unwrap().is_some() {}
            }
            assert!(old.is_empty(), "round and what came first: {old:?}");
        }
    }

    #[test]
    fn a_picture_of_the_wrong_size_is_refused() {
        let Ok(_) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let name = format!("Telescope send size test {}", std::process::id());
        let mut sender = backend().unwrap().open(&name, 8, 8).expect("the source should open");
        assert!(sender.send(&[0; 10]).is_err());
    }

    /// A PipeWire of the test's own, in a folder of its own.
    struct Daemon(std::process::Child, std::path::PathBuf);

    impl Drop for Daemon {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Daemon {
        fn start() -> Option<Daemon> {
            let dir = telescope_core::testing::scratch_dir("private-pipewire");
            let config = dir.join("private.conf");
            let modules = ["protocol-native", "client-node", "access", "metadata"].map(|m| format!("{{ name = libpipewire-module-{m} }}")).join("\n");
            std::fs::write(&config, format!("context.properties = {{ core.daemon = true core.name = private-0 }}\ncontext.spa-libs = {{ support.* = support/libspa-support }}\ncontext.modules = [\n{modules}\n]\n")).unwrap();
            let child = std::process::Command::new("pipewire").arg("-c").arg(&config).env("XDG_RUNTIME_DIR", &dir).env("PIPEWIRE_RUNTIME_DIR", &dir)
                .env_remove("DBUS_SESSION_BUS_ADDRESS").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().ok()?;
            let daemon = Daemon(child, dir.join("private-0"));
            let until = Instant::now() + Duration::from_secs(5);
            while !daemon.1.exists() {
                if Instant::now() > until {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Some(daemon)
        }

        /// What a program that comes now finds: each source's node name and what lists show for it, by the latter.
        fn listed(&self) -> Vec<(String, String)> {
            let reader = Connection::connect_at(&self.1).unwrap();
            let text = |n: &crate::pipewire::Node, key: &str| n.prop(key).unwrap_or_default().to_string();
            let mut nodes: Vec<(String, String)> = reader.nodes().iter().filter(|n| n.media_class() == "Video/Source").map(|n| (text(n, "node.description"), text(n, "node.name"))).collect();
            nodes.sort();
            nodes
        }

        fn wait_for(&self, shown: &[&str]) -> Vec<(String, String)> {
            let mut shown: Vec<String> = shown.iter().map(|s| format!("Telescope - {s}")).collect();
            shown.sort();
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                let listed = self.listed();
                if listed.iter().map(|(name, _)| name).eq(&shown) {
                    return listed;
                }
                assert!(Instant::now() < until, "{listed:#?} instead of {shown:#?}");
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    struct Ctx(String);

    impl telescope_core::frame::FrameContext for Ctx {
        fn source_id(&self) -> &str {
            &self.0
        }
        fn person_mask(&self, _frame: &telescope_core::frame::Frame) -> Option<Arc<Vec<u8>>> {
            None
        }
        fn colour_preview(&self, frame: &telescope_core::frame::Frame) -> telescope_core::frame::Frame {
            frame.clone()
        }
    }

    #[test]
    fn nine_cameras_are_listed_under_their_own_names() {
        use super::super::{SpoutSendPlugin, NAME, T_STATUS};
        use serde_json::json;
        use telescope_core::event::Event;
        use telescope_core::frame::{Frame, FrameStep, PixelFormat};
        use telescope_core::joined::{SEND, SENDER};
        use telescope_core::plugin::Plugin;
        use telescope_core::testing::FakeHost;
        use telescope_core::ui::UiEvent;

        let Some(daemon) = Daemon::start() else { return eprintln!("skipped: no PipeWire to start") };
        let Ok(connection) = Connection::connect_at(&daemon.1) else { return eprintln!("skipped: no PipeWire library") };
        let start = |config: Option<serde_json::Value>| {
            let mut plugin = SpoutSendPlugin::new(Some(Arc::new(PipeWireBackend { connection: Mutex::new(Some(connection.clone())) })));
            config.iter().for_each(|c| plugin.set_config(c).unwrap());
            plugin
        };
        let mut host = FakeHost::new();
        let mut cameras = ["Pixel 8", "Desk phone", "Kancelář Žofie", "玄関カメラ", "Door", "Кухня", "Stage left", "Stage right", "Door"];
        // Shows the names at work: a picture from every camera and the plugin's look at what they're called
        let run = |plugin: &mut SpoutSendPlugin, host: &mut FakeHost, cameras: &[&str]| {
            host.names = cameras.iter().enumerate().map(|(n, name)| (format!("cam-{n}"), name.to_string())).collect();
            plugin.on_event(host, &Event::TimerFired { owner: NAME.into(), token: T_STATUS.into() });
            let Some(FrameStep::Cpu(mut tap)) = plugin.frame_step() else { panic!("a step") };
            (0..cameras.len()).for_each(|n| tap.finished(&Frame::new(64, 36, PixelFormat::Bgra, picture(64, 36)).into(), &Ctx(format!("cam-{n}"))));
        };
        let mut plugin = start(None);
        plugin.setup(&mut host);
        for (n, name) in cameras.iter().enumerate() {
            plugin.on_ui(&mut host, &UiEvent { ui: SENDER.into(), callback: SEND.into(), args: vec![json!(format!("cam-{n}")), json!(name), json!(true)] });
        }
        run(&mut plugin, &mut host, &cameras);
        let first = daemon.wait_for(&["Pixel 8", "Desk phone", "Kancelář Žofie", "玄関カメラ", "Door", "Кухня", "Stage left", "Stage right", "Door (2)"]);
        eprintln!("nine cameras: {first:#?}");
        let node = |listed: &[(String, String)], name: &str| listed.iter().find(|(shown, _)| *shown == format!("Telescope - {name}")).map(|(_, node)| node.clone()).unwrap();
        // Renamed while it streams, the picture of several cameras on the first one
        cameras[6] = "Balcony";
        host.carrier = Some("cam-0".into());
        run(&mut plugin, &mut host, &cameras);
        let shown = ["One picture", "Desk phone", "Kancelář Žofie", "玄関カメラ", "Door", "Кухня", "Balcony", "Stage right", "Door (2)"];
        let renamed = daemon.wait_for(&shown);
        eprintln!("one renamed, One picture on: {renamed:#?}");
        assert_eq!(node(&renamed, "Balcony"), node(&first, "Stage left"), "programs find the same source");
        assert_eq!(node(&renamed, "One picture"), node(&first, "Pixel 8"));
        // What a program that only reads the listing sees
        if let Ok(out) = std::process::Command::new("pw-cli").args(["-r", &daemon.1.to_string_lossy(), "ls", "Node"]).output() {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            assert!(!out.status.success() || (text.contains("Telescope - Balcony") && text.contains("Telescope - 玄関カメラ")), "{text}");
        }
        let saved = plugin.get_config();
        plugin.shutdown(&mut host);
        daemon.wait_for(&[]);
        let mut plugin = start(Some(saved));
        run(&mut plugin, &mut host, &cameras);
        assert_eq!(daemon.wait_for(&shown), renamed, "all the same after a restart");
    }

    #[test]
    fn zz_trailing_sends_then_drop() {
        let Ok(_) = Connection::shared() else { return eprintln!("skipped: PipeWire isn't running") };
        let backend = backend().unwrap();
        let pic = picture(64, 36);
        for round in 0..40 {
            let name = format!("Telescope send drop test {} {round}", std::process::id());
            let mut sender = backend.open(&name, 64, 36).expect("the source should open");
            for _ in 0..3 {
                sender.send(&pic).unwrap();
            }
            drop(sender);
        }
    }
}
