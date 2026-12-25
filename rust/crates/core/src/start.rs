//! The start animations (telescope-start) on this app's threads and in its font.

use crate::text::{app_font, Face, Weight};
use std::cell::RefCell;
pub use telescope_start::*;

/// The app's letters, emoji among them, for the line on a wait screen.
pub struct AppLetters;

impl wait::raster::Letters for AppLetters {
    fn width(&self, text: &str, size: f32) -> f32 {
        app_font(Weight::SemiBold).map_or(0.0, |font| Face::em(font, size).layout(text, 0.0).width)
    }

    fn draw(&self, text: &str, size: f32, (x, y): (f32, f32), colour: [u8; 3], put: &mut dyn FnMut(i32, i32, [f32; 3], f32)) {
        let Some(font) = app_font(Weight::SemiBold) else { return };
        let (face, put) = (Face::em(font, size), RefCell::new(put));
        let ink = colour.map(f32::from);
        face.draw_coloured(&face.layout(text, 0.0), x, y, colour, |x, y, cover| put.borrow_mut()(x, y, ink, cover), |x, y, [r, g, b, a]| {
            put.borrow_mut()(x, y, [r, g, b].map(|v| f32::from(v) * 255.0 / f32::from(a)), f32::from(a) / 255.0);
        });
    }
}

/// One of Background's pictures, drawn on several threads.
pub fn room(room: &rooms::Room, width: u32, height: u32) -> rooms::Rgb8 {
    spread_with(crate::workers::spread);
    room.picture(width, height)
}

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
