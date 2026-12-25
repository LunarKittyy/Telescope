//! The start animations (telescope-start) on this app's threads and in its font.

use crate::text::{app_font, Face, Weight};
pub use telescope_start::*;

/// The drawing of one start, over pictures of one size.
pub fn canvas() -> raster::Canvas {
    spread_with(crate::workers::spread);
    raster::Canvas::default()
}

/// Writes `words` where a look has its line of text.
pub fn write(words: &str, picture: &mut Picture, ((x, y), size, colour): Line) {
    let Some(font) = app_font(Weight::SemiBold) else { return };
    let face = Face::em(font, size);
    let line = face.layout(words, 0.0);
    let (w, h) = (picture.width as i32, picture.height as i32);
    let data = &mut picture.data;
    face.draw(&line, x - line.width / 2.0, y + face.ascent() * 0.36, |px, py, cover| {
        if px >= 0 && py >= 0 && px < w && py < h {
            let at = ((py * w + px) * 4) as usize;
            let a = cover.clamp(0.0, 1.0) * colour.1;
            for c in 0..3 {
                data[at + c] = (data[at + c] as f32 * (1.0 - a) + colour.0[c] as f32 * a).round() as u8;
            }
        }
    });
}
