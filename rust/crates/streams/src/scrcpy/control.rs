//! The camera's torch and zoom while it streams: the server's control messages over a second socket to the same server.
//! Both act on the running camera. The picture never restarts.

use super::protocol::{Camera, Facing};
use std::io::Write;
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use telescope_core::source::{CameraControls, ZoomSteps};

/// The message types of scrcpy's control protocol (server 4.0 and newer).
const TYPE_TORCH: u8 = 18;
const TYPE_ZOOM_IN: u8 = 19;
const TYPE_ZOOM_OUT: u8 = 20;
/// A phone that stopped listening can't leave the card waiting for longer than this.
const WRITE_TIME: Duration = Duration::from_secs(2);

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

/// What the Camera card offers for this camera, given where the torch and zoom are.
pub fn offered(camera: Option<&Camera>, facing: Facing, torch: bool, zoom: i32) -> CameraControls {
    CameraControls {
        torch: has_torch(camera, facing).then_some(torch),
        zoom: camera.and_then(|c| c.zoom).and_then(|(low, high)| ZoomSteps::of_range(low, high, zoom)),
    }
}

#[derive(Default)]
struct Inner {
    socket: Option<TcpStream>,
    /// The camera the torch and zoom below are for.
    camera: Option<String>,
    torch: bool,
    zoom: i32,
}

/// Where the torch and zoom are, with the socket that moves them while a camera streams.
#[derive(Default)]
pub struct Live {
    inner: Mutex<Inner>,
    /// The newest zoom order seen. One that arrives after a later one is out of date.
    order: AtomicU64,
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
            self.order.store(0, Ordering::SeqCst);
        }
    }

    /// The socket of the server that just started, which holds what the start asked for.
    pub fn attach(&self, socket: TcpStream) {
        let _ = socket.set_write_timeout(Some(WRITE_TIME));
        self.inner().socket = Some(socket);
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
        let (torch, zoom) = self.state();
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

    /// Moves the zoom to a step within the camera's range. `order` numbers the card's orders and an old one is dropped.
    pub fn set_zoom(&self, target: i32, range: (i32, i32), order: Option<u64>) -> Result<(), String> {
        if let Some(order) = order {
            if self.order.fetch_max(order, Ordering::SeqCst) > order {
                return Ok(());
            }
        }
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
