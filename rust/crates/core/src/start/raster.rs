//! Scenes as pixels, for the virtual camera's frames.

use super::{Carry, Look, Moment, Picture, Scene, Shape};
use crate::text::{app_font, Face, Weight};

/// Draws scenes over pictures of one size and keeps what it can use again.
#[derive(Default)]
pub struct Canvas {
    over: Option<tiny_skia::Pixmap>,
    carry: Option<Box<dyn Carry>>,
}

impl Canvas {
    /// The look at this moment over picture. `words` is its line of text.
    pub fn paint(&mut self, look: &Look, m: &Moment, words: &str, picture: &mut Picture) {
        let scene = (look.draw)(m);
        let over = &mut self.over;
        match look.carry.filter(|_| m.through && m.open(look.opens) > 0.0) {
            Some(make) => self.carry.get_or_insert_with(make).open(m, &mut |onto| lay(over, &scene, words, onto), picture),
            None => lay(over, &scene, words, picture),
        }
    }
}

fn lay(over: &mut Option<tiny_skia::Pixmap>, scene: &Scene, words: &str, picture: &mut Picture) {
    let (w, h) = (picture.width, picture.height);
    if over.as_ref().is_none_or(|p| (p.width(), p.height()) != (w, h)) {
        *over = tiny_skia::Pixmap::new(w, h);
    }
    let Some(over) = over.as_mut() else { return };
    over.fill(tiny_skia::Color::TRANSPARENT);
    scene.shapes.iter().for_each(|s| draw(over, s));
    if let Some((at, size, colour)) = scene.text.filter(|t| t.2.1 > 0.0) {
        write(over, words, at, size, colour);
    }
    for (px, over) in picture.data.as_chunks_mut::<4>().0.iter_mut().zip(over.data().as_chunks::<4>().0) {
        match over[3] {
            0 => {}
            255 => px[..3].copy_from_slice(&over[..3]),
            a => (0..3).for_each(|c| px[c] = (over[c] as u32 + (px[c] as u32 * (255 - a as u32) + 127) / 255).min(255) as u8),
        }
    }
}

fn paint(colour: super::Colour) -> tiny_skia::Paint<'static> {
    let mut paint = tiny_skia::Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(colour.0[0], colour.0[1], colour.0[2], (colour.1 * 255.0).round() as u8);
    paint
}

fn draw(over: &mut tiny_skia::Pixmap, shape: &Shape) {
    let Some(path) = shape.path.skia() else { return };
    let as_is = tiny_skia::Transform::identity();
    if let Some(fill) = shape.fill.filter(|c| c.1 > 0.0) {
        over.fill_path(&path, &paint(fill), tiny_skia::FillRule::Winding, as_is, None);
    }
    if let Some((colour, width, round)) = shape.line.filter(|l| l.0.1 > 0.0) {
        let line_cap = if round { tiny_skia::LineCap::Round } else { tiny_skia::LineCap::Butt };
        over.stroke_path(&path, &paint(colour), &tiny_skia::Stroke { width, line_cap, ..Default::default() }, as_is, None);
    }
}

fn write(over: &mut tiny_skia::Pixmap, words: &str, (x, y): (f32, f32), size: f32, colour: super::Colour) {
    let Some(font) = app_font(Weight::SemiBold) else { return };
    let face = Face::em(font, size);
    let line = face.layout(words, 0.0);
    let (w, h) = (over.width() as i32, over.height() as i32);
    let data = over.data_mut();
    face.draw(&line, x - line.width / 2.0, y + face.ascent() * 0.36, |px, py, cover| {
        if px >= 0 && py >= 0 && px < w && py < h {
            let at = ((py * w + px) * 4) as usize;
            let a = cover.clamp(0.0, 1.0) * colour.1;
            for c in 0..3 {
                data[at + c] = (data[at + c] as f32 * (1.0 - a) + colour.0[c] as f32 * a).round() as u8;
            }
            data[at + 3] = (data[at + 3] as f32 * (1.0 - a) + 255.0 * a).round() as u8;
        }
    });
}
