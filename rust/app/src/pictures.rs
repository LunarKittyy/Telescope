//! The pictures people choose from: our wait screens and Background pictures, and their own files.

use std::cell::RefCell;
use telescope_core::frame::PixelFormat;
use telescope_core::start::rooms;
use telescope_core::start::wait::screen;
use telescope_outputs::drawn::Drawn;
use telescope_outputs::wait_screen;

/// Has the picture window's tiles drawn here: `meanwhile` for a window that has to go on.
pub fn install(meanwhile: bool) {
    telescope_shell::picture_art::drawn_by(draw, meanwhile);
}

/// A tile moves on this often, like the wait screen on the camera.
const STEP: f64 = 0.2;

/// Which screen a drawing is of: its id, its size and the line on it.
type What = (String, (u32, u32), String);

thread_local! {
    /// The tile that moves, which is one at a time.
    static DRAWN: RefCell<Option<(What, Drawn)>> = const { RefCell::new(None) };
}

/// Draws a tile: "wait:ID", "room:ID" or "file:PATH", RGBA.
fn draw(id: &str, (w, h): (u32, u32), step: u32, words: &str) -> Option<Vec<u8>> {
    let (kind, name) = id.split_once(':')?;
    let rgb = match kind {
        "wait" if name == "telescope" => {
            // Drawn small it leaves its text out
            let k = 1280u32.div_ceil(w);
            let large = match words.trim() { "" => wait_screen::default_screen(w * k, h * k), note => wait_screen::note_screen(w * k, h * k, note) };
            telescope_core::image::resize_area(&large.data, (w * k) as usize, (h * k) as usize, 3, w as usize, h as usize)
        }
        "wait" => {
            return DRAWN.with_borrow_mut(|last| {
                let what = (name.to_string(), (w, h), words.to_string());
                if last.as_ref().is_none_or(|(was, _)| *was != what) {
                    *last = Some((what, Drawn::new(screen(name)?, words, (w, h), PixelFormat::Rgba, false)?));
                }
                last.as_mut().map(|(_, drawn)| drawn.at(f64::from(step) * STEP).data.to_vec())
            });
        }
        "room" => telescope_core::start::room(rooms::room(name)?, w, h).data,
        _ => {
            // A little larger with its edge cut off, which a picture of nearly this shape has bars on
            const EDGE: u32 = 2;
            let picture = wait_screen::first_picture(name, w + 2 * EDGE, h + 2 * EDGE)?;
            let (row, edge) = (picture.width as usize * 3, EDGE as usize);
            picture.data.chunks_exact(row).skip(edge).take(h as usize).flat_map(|r| r[edge * 3..row - edge * 3].to_vec()).collect()
        }
    };
    Some(rgb.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect())
}
