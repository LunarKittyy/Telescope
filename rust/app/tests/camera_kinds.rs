//! Several kinds of docs/development/pretend_camera.py in the real window with real workers: the cards, the tiles and the Cameras window follow each one.
//! CAMERA_SHOTS=dir saves a picture of each.
#![cfg(unix)]
use crate::plugin_removal::every_plugin_on;
use crate::rig::Rig;

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use serde_json::json;
use slint::ComponentHandle;
use slint_interpreter::Value as SValue;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::output::{Outputs, Slot, VideoOutput};
use telescope_shell::offscreen;
use telescope_shell::plugins::in_order;
use telescope_shell::worker::StreamWorker;

/// One kind of pretend camera, gone when dropped.
struct Pretend {
    child: Child,
    address: String,
}

impl Pretend {
    fn start(kind: &str) -> Pretend {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/development/pretend_camera.py");
        let mut child = Command::new("python3").env("TMPDIR", telescope_core::testing::scratch_dir("pretend-camera")).args(["-B", script, "--kind", kind, "--pace", "2", "--port", "0"]).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().expect("python3 starts");
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let port = line.trim().rsplit(':').next().unwrap();
        Pretend { child, address: format!("127.0.0.1:{port}") }
    }

    /// A change made on the camera, not from Telescope.
    fn change(&self, body: &str) {
        let mut conn = TcpStream::connect(&self.address).unwrap();
        write!(conn, "POST /telescope/camera HTTP/1.0\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut answer = String::new();
        conn.read_to_string(&mut answer).unwrap();
        assert!(answer.contains(" 200 "), "{answer}");
    }
}

impl Drop for Pretend {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Four virtual cameras that take every picture.
struct Cameras;

struct Cam;

impl VideoOutput for Cam {
    fn send(&mut self, _frame: &Frame) -> Result<(), String> {
        Ok(())
    }
    fn size(&self) -> (u32, u32) {
        (640, 480)
    }
    fn device(&self) -> String {
        "/dev/video9".into()
    }
}

impl Outputs for Cameras {
    fn slots(&self) -> Vec<Slot> {
        (0..4).map(|slot| Slot { slot, name: format!("Telescope {slot}"), device: String::new() }).collect()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        vec![PixelFormat::I420]
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Ok(Box::new(Cam))
    }
}

/// The window with these cameras streaming, each on a virtual camera of its own.
fn streaming(kinds: &[&str]) -> (Rig, Vec<Pretend>) {
    let cameras: Vec<Pretend> = kinds.iter().map(|kind| Pretend::start(kind)).collect();
    let on = ["connection", "network_stream", "camera_control", "transforms"];
    let streams: Vec<_> = cameras.iter().enumerate().map(|(n, c)| json!({"id": id(n), "protocol": "http", "address": format!("http://{}", c.address)})).collect();
    let places: Vec<_> = (0..kinds.len()).map(|n| json!({"source": id(n), "output": n})).collect();
    let seed = json!({"plugins": {"on": on}, "selected_device": id(0), "cameras": places, "plugin_configs": {"network_stream": {"streams": streams}}});
    let r = Rig::seeded_on_bus("camera-kinds", seed, |link, bus| {
        let mut plugins = every_plugin_on(bus, Arc::new(crate::stand_ins::OneCamera), link.clone());
        plugins.retain(|p| on.contains(&p.info().name.as_str()));
        in_order(plugins)
    });
    *r.w.streams.maker.borrow_mut() = Some(Rc::new(|setup, slot, events| {
        Arc::new(StreamWorker::start(setup, Arc::new(telescope_media::FfmpegMedia), Arc::new(Cameras), slot, events).unwrap())
    }));
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 1200.0));
    r.w.ui.show().unwrap();
    r.w.toggle_stream();
    (r, cameras)
}

fn id(n: usize) -> String {
    format!("network:{n}")
}

/// How a camera's tile says it's doing.
fn state(r: &Rig, n: usize) -> String {
    r.tile(&id(n)).map(|tile| tile["state"].clone()).unwrap_or_default()
}

fn show(r: &Rig, n: usize) {
    r.w.ui.invoke("tile-focus", &[SValue::String(id(n).into())]).unwrap();
    r.until("it's shown", |r| r.shown() == Some(id(n)));
}

/// A property of the Camera card's. A wait asks these first, since every look of `find` writes dozens of lines to the test's log.
fn card(r: &Rig, name: &str) -> String {
    r.w.card_property("camera_control", name).unwrap()
}

/// Whether the card has these controls of the camera's own, and the torch or not.
fn offers(r: &Rig, own: &[&str], torch: bool) -> bool {
    r.rows(&card(r, "own-rows")).iter().map(|row| row["label"].as_str()).eq(own.iter().copied()) && r.flag(&card(r, "has-torch")) == torch
}

fn find(r: &Rig, label: &str) -> Option<ElementHandle> {
    offscreen::redraw(r.w.ui.window());
    ElementHandle::find_by_accessible_label(&r.w.ui, label).next()
}

fn shot(r: &Rig, name: &str) {
    let Ok(dir) = std::env::var("CAMERA_SHOTS") else { return };
    for _ in 0..20 {
        r.skip(50);
        offscreen::redraw(r.w.ui.window());
    }
    offscreen::draw(r.w.ui.window(), 1380.0, 1200.0, 3.0).expect("a picture").save_png(&std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
    r.w.ui.window().dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 1.0 });
}

#[test]
fn the_window_follows_cameras_that_differ_change_and_wait() {
    let (r, cameras) = streaming(&["least", "swap", "plain", "locked"]);
    r.until("three stream and one wants its key", |r| (0..4).map(|n| state(r, n)).eq(["Live", "Live", "Live", "No video"]));

    // Nothing to control is no broken answer
    show(&r, 0);
    r.pump();
    assert!(r.text("status").starts_with("Streaming"), "{}", r.text("status"));
    assert!(find(&r, "Torch").is_none() && find(&r, "Aperture").is_none());
    shot(&r, "least");

    // Someone zooms on the camera while another one is shown
    let zoom = |r: &Rig| r.w.state.borrow().view.zoom;
    cameras[2].change(r#"{"zoom": 3}"#);
    let changed = Instant::now();
    r.until("Telescope has asked it again", |_| changed.elapsed() > Duration::from_secs(4));
    show(&r, 2);
    r.until("the zoom", |r| zoom(r) == 3.0);
    shot(&r, "plain");

    // Someone changes the lens
    show(&r, 1);
    r.until("the second lens", |r| offers(r, &["Macro"], false) && find(r, "Macro").is_some() && find(r, "Torch").is_none());
    assert_eq!(zoom(&r), 1.0);
    shot(&r, "swap");
    r.until("the first lens", |r| offers(r, &[], true) && find(r, "Macro").is_none() && find(r, "Torch").is_some());

    // The key goes in on the card
    r.w.open_cameras();
    r.w.process();
    assert_eq!(r.rows("camera-places")[3]["problem"], "Enter the camera's key on the Camera card");
    shot(&r, "cameras");
    show(&r, 3);
    r.until("the field", |r| r.flag(&card(r, "needs-key")) && find(r, "Key").is_some());
    shot(&r, "locked");
    let field = |r: &Rig| ElementHandle::find_by_accessible_label(&r.w.ui, "Key").find(|e| e.accessible_role() == Some(AccessibleRole::TextInput));
    field(&r).expect("the field").set_accessible_value("cat");
    r.pump();
    find(&r, "Connect").expect("the button").invoke_accessible_default_action();
    r.until("its picture", |r| state(r, 3) == "Live");
    assert_eq!(r.tile(&id(3)).unwrap()["name"], "Locked camera");
}
