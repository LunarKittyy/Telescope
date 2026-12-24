//! The camera's torch and zoom while it streams: the server's control messages over a second socket to the same server.
//! Both act on the running camera. The picture never restarts.

use super::protocol::{Camera, Facing};
use std::io::Write;
use std::net::TcpStream;
use std::sync::{Mutex, MutexGuard};
use serde_json::{json, Value};
use telescope_core::source::{ZoomSteps, CONTROLS, MISSING_CONTROLS, OWN_ZOOM};

/// The message types of scrcpy's control protocol (server 4.0 and newer).
const TYPE_TORCH: u8 = 18;
const TYPE_ZOOM_IN: u8 = 19;
const TYPE_ZOOM_OUT: u8 = 20;

/// Turns the torch on or off: the type, then one byte.
pub fn torch_message(on: bool) -> [u8; 2] {
    [TYPE_TORCH, u8::from(on)]
}

/// The messages that move the zoom from one step to another, one byte each.
pub fn zoom_messages(from: i32, to: i32) -> Vec<u8> {
    let kind = if to > from { TYPE_ZOOM_IN } else { TYPE_ZOOM_OUT };
    vec![kind; from.abs_diff(to) as usize]
}

/// Whether this camera has a torch worth offering. A front camera has none to speak of.
pub fn has_torch(camera: Option<&Camera>, facing: Facing) -> bool {
    camera.map_or(facing, |c| c.facing) != Facing::Front
}

/// The steps this camera zooms in, None when it doesn't.
pub fn zoom_steps(camera: Option<&Camera>, now: i32) -> Option<ZoomSteps> {
    camera?.zoom.and_then(|(low, high)| ZoomSteps::of_range(low, high, now))
}

/// The state the Camera card shows for this camera, given where the torch and zoom are: every other control is missing.
pub fn state(camera: Option<&Camera>, facing: Facing, torch: bool, zoom: i32) -> Value {
    let has_torch = has_torch(camera, facing);
    let missing: Vec<&str> = CONTROLS.into_iter().filter(|c| *c != "torch" || !has_torch).collect();
    json!({MISSING_CONTROLS: missing, "torch": has_torch && torch, OWN_ZOOM: zoom_steps(camera, zoom)})
}

#[derive(Default)]
struct Inner {
    socket: Option<TcpStream>,
    /// The camera the torch and zoom below are for.
    camera: Option<String>,
    torch: bool,
    zoom: i32,
    /// The torch and zoom the last start asked its server for.
    started: (bool, i32),
}

/// Where the torch and zoom are, with the socket that moves them while a camera streams.
#[derive(Default)]
pub struct Live {
    inner: Mutex<Inner>,
}

impl Live {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A start on this camera. Another camera than the last one starts with its torch off and no zoom.
    pub fn for_camera(&self, camera: Option<&str>) {
        let mut inner = self.inner();
        if inner.camera.as_deref() != camera {
            inner.camera = camera.map(Into::into);
            (inner.torch, inner.zoom) = (false, 0);
        }
    }

    /// The socket of the server that just started, which holds what the start asked for: what was pressed since goes out now.
    pub fn attach(&self, socket: TcpStream) {
        let mut inner = self.inner();
        // The card's orders come on the window's thread, so a phone that stopped listening loses them rather than hold it up
        inner.socket = socket.set_nonblocking(true).is_ok().then_some(socket);
        let (torch, zoom) = inner.started;
        let mut since = zoom_messages(zoom, inner.zoom);
        if torch != inner.torch {
            since.extend(torch_message(inner.torch));
        }
        if !since.is_empty() {
            // A phone that doesn't take them has its socket dropped, as with a press
            let _ = Self::write(&mut inner, &since);
        }
    }

    pub fn detach(&self) {
        self.inner().socket = None;
    }

    /// Whether the torch is on and the zoom step.
    pub fn state(&self) -> (bool, i32) {
        let inner = self.inner();
        (inner.torch, inner.zoom)
    }

    /// What a start asks the server for. A camera that starts again keeps both.
    pub fn start_options(&self) -> Vec<String> {
        let (torch, zoom) = {
            let mut inner = self.inner();
            inner.started = (inner.torch, inner.zoom);
            inner.started
        };
        let mut options = Vec::new();
        if torch {
            options.push("camera_torch=true".into());
        }
        if zoom != 0 {
            options.push(format!("camera_zoom={:.4}", ZoomSteps::ratio(zoom)));
        }
        options
    }

    pub fn set_torch(&self, on: bool) -> Result<(), String> {
        let mut inner = self.inner();
        inner.torch = on;
        Self::write(&mut inner, &torch_message(on))
    }

    /// Moves the zoom to a step within the camera's range.
    pub fn set_zoom(&self, target: i32, range: (i32, i32)) -> Result<(), String> {
        let mut inner = self.inner();
        let target = target.clamp(range.0, range.1);
        let messages = zoom_messages(inner.zoom, target);
        inner.zoom = target;
        if messages.is_empty() { Ok(()) } else { Self::write(&mut inner, &messages) }
    }

    fn write(inner: &mut Inner, bytes: &[u8]) -> Result<(), String> {
        let Some(socket) = inner.socket.as_mut() else { return Ok(()) };
        socket.write_all(bytes).map_err(|e| {
            inner.socket = None;
            format!("the phone didn't take the order: {e}")
        })
    }
}
