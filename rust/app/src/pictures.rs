//! The pictures people choose from: our wait screens and Background pictures, and their own files.

use serde_json::{json, Value};
use std::cell::RefCell;
use telescope_core::i18n::tr;
use telescope_core::wait::{raster::Painter, View, SCREENS};
use telescope_core::rooms::ROOMS;
use telescope_outputs::wait_screen;

/// A tile moves on this often, like the wait screen on the camera.
const STEP: f64 = 0.2;

thread_local! {
    static PAINTER: RefCell<(String, Painter)> = RefCell::default();
}

/// Draws a tile: "wait:ID", "room:ID" or "file:PATH", RGBA.
pub fn draw(id: &str, (w, h): (u32, u32), step: u32, words: &str) -> Option<Vec<u8>> {
    let (kind, name) = id.split_once(':')?;
    let rgb = match kind {
        "wait" if name == "telescope" => {
            // Drawn small it leaves its text out
            let k = 1280u32.div_ceil(w);
            let large = match words.trim() { "" => wait_screen::default_screen(w * k, h * k), note => wait_screen::note_screen(w * k, h * k, note) };
            telescope_core::image::resize_area(&large.data, (w * k) as usize, (h * k) as usize, 3, w as usize, h as usize)
        }
        "wait" => {
            let screen = SCREENS.iter().find(|s| s.id == name)?;
            let view = View { size: (w as f32, h as f32), now: f64::from(step) * STEP, words: !words.trim().is_empty(), moon: moon_age(), marks: &[], through: false };
            return PAINTER.with_borrow_mut(|(last, painter)| {
                if last != name {
                    (*last, *painter) = (name.to_string(), Painter::default());
                }
                painter.paint(screen, &view, words).map(|p| p.data().to_vec())
            });
        }
        "room" => ROOMS.iter().find(|r| r.id == name)?.picture(w, h).data,
        _ => {
            // A little larger with its edge cut off, which a picture of nearly this shape has bars on
            const EDGE: u32 = 2;
            let (picture, _) = wait_screen::read_image_frames(name, w + 2 * EDGE, h + 2 * EDGE).into_iter().next()?;
            let (row, edge) = (picture.width as usize * 3, EDGE as usize);
            picture.data.chunks_exact(row).skip(edge).take(h as usize).flat_map(|r| r[edge * 3..row - edge * 3].to_vec()).collect()
        }
    };
    Some(rgb.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect())
}

/// Days since the last new moon.
fn moon_age() -> f32 {
    const A_NEW_MOON: f64 = 947_182_440.0;
    const MONTH: f64 = 29.530_588_853;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    ((now - A_NEW_MOON) / 86_400.0).rem_euclid(MONTH) as f32
}

/// Our wait screens as the window lists them, the logo and name first.
pub fn wait_tiles() -> Vec<Value> {
    let ours = SCREENS.iter().map(|s| {
        let start = s.starts_as().map_or(String::new(), |l| tr("Carries on as the {} animation when a stream starts.").replace("{}", &tr(l.name)));
        json!({"id": format!("wait:{}", s.id), "name": tr(s.name), "detail": start, "own": false, "missing": false})
    });
    std::iter::once(json!({"id": "wait:telescope", "name": "Telescope", "detail": "", "own": false, "missing": false})).chain(ours).collect()
}

/// Our Background pictures.
pub fn room_tiles() -> Vec<Value> {
    ROOMS.iter().map(|r| json!({"id": format!("room:{}", r.id), "name": tr(r.name), "detail": "", "own": false, "missing": false})).collect()
}
