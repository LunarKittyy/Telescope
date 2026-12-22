mod added;
mod cable;
mod discovery;
mod feed;
pub mod lenslink;
mod mic;
pub mod mobcam;
pub mod network;
pub mod scrcpy;
mod socket;
pub mod usbmux;

pub use cable::Cables;

/// An id for a source being added that no other has had: what was saved under an old one (name, camera, settings) stays its own. Sources saved before keep their numbers.
fn new_source_id(kind: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    format!("{kind}:{:x}", now.as_nanos())
}
