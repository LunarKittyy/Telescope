//! Scenes as pixels, for the virtual camera's frames.

use super::path::{Ring, Streak};
use super::{over_bands, Carry, Colour, Line, Look, Moment, Picture, Scene, Shape};
use crate::text::{app_font, Face, Weight};
use std::time::{Duration, Instant};

/// Draws scenes over pictures of one size and keeps what it can use again.
#[derive(Default)]
pub struct Canvas {
    carry: Option<Box<dyn Carry>>,
    /// Frames of the opening so far, how many of the first ones took too long, and whether the rest is a plain fade for it.
    opened: u32,
    long: u32,
    slow: bool,
}

/// The longest one frame of an opening may take, with time left for the rest of a frame at 60 a second.
const LONGEST: Duration = Duration::from_millis(12);

impl Canvas {
    /// The look at this moment over picture, and where its line of text goes. `words` is that line, empty where someone else writes it.
    pub fn paint(&mut self, look: &Look, m: &Moment, words: &str, picture: &mut Picture) -> Option<Line> {
        let plain = Moment { through: m.through && !self.slow, ..m.clone() };
        let scene = (look.draw)(&plain);
        let Some(make) = look.carry.filter(|_| plain.through && m.open(look.opens) > 0.0) else {
            lay(&scene, words, picture);
            return scene.text;
        };
        let started = Instant::now();
        self.carry.get_or_insert_with(make).open(m, &mut |onto| lay(&scene, words, onto), picture);
        self.opened += 1;
        // The first also makes what the others use, and after the third a change to the plain fade would show
        self.long += u32::from((2..=3).contains(&self.opened) && started.elapsed() > LONGEST);
        self.slow = self.opened == 3 && self.long == 2;
        scene.text
    }
}

/// Straight onto the picture: it is opaque, and that needs no layer of its own.
fn lay(scene: &Scene, words: &str, picture: &mut Picture) {
    let (w, across) = (picture.width, picture.width as usize * 4);
    let ready: Vec<_> = scene.shapes.iter().map(|s| (s, s.path.skia())).collect();
    over_bands(&mut picture.data, across, |first, rows| {
        let high = (rows.len() / across) as u32;
        let Some(mut band) = tiny_skia::PixmapMut::from_bytes(rows, w, high) else { return };
        for (shape, path) in &ready {
            path.iter().for_each(|path| draw(&mut band, first as f32, shape, path));
            let fill = shape.fill.filter(|c| c.1 > 0.0);
            fill.iter().for_each(|colour| shape.path.streaks().for_each(|s| streak(&mut band, first as f32, *colour, s)));
            let line = shape.line.filter(|l| l.0.1 > 0.0);
            line.iter().for_each(|(colour, width, _)| shape.path.rings().for_each(|g| ring(&mut band, first as f32, *colour, *width, g)));
        }
    });
    if let Some((at, size, colour)) = scene.text.filter(|t| t.2.1 > 0.0) {
        write(picture, words, at, size, colour);
    }
}

fn paint(colour: Colour) -> tiny_skia::Paint<'static> {
    let mut paint = tiny_skia::Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(colour.0[0], colour.0[1], colour.0[2], (colour.1 * 255.0).round() as u8);
    paint
}

/// One path of a shape, on a band of the picture that starts `down` rows below its top.
fn draw(over: &mut tiny_skia::PixmapMut, down: f32, shape: &Shape, path: &tiny_skia::Path) {
    let edge = shape.line.map_or(0.0, |l| l.1) + 1.0;
    if path.bounds().bottom() + edge < down || path.bounds().top() - edge > down + over.height() as f32 {
        return;
    }
    let as_is = tiny_skia::Transform::from_translate(0.0, -down);
    if let Some(fill) = shape.fill.filter(|c| c.1 > 0.0) {
        over.fill_path(path, &paint(fill), tiny_skia::FillRule::Winding, as_is, None);
    }
    if let Some((colour, width, round)) = shape.line.filter(|l| l.0.1 > 0.0) {
        let line_cap = if round { tiny_skia::LineCap::Round } else { tiny_skia::LineCap::Butt };
        over.stroke_path(path, &paint(colour), &tiny_skia::Stroke { width, line_cap, ..Default::default() }, as_is, None);
    }
}

/// A streak on a band `down` rows below the top: how far each pixel lies from its line says how much is covered.
fn streak(over: &mut tiny_skia::PixmapMut, down: f32, Colour(rgb, alpha): Colour, s: &Streak) {
    let (w, h, wide) = (over.width() as usize, over.height() as f32, s.half + 1.0);
    let ((tx, ty), (hx, hy)) = ((s.tail.0, s.tail.1 - down), (s.head.0, s.head.1 - down));
    let (top, bottom) = ((ty.min(hy) - wide).max(0.0), (ty.max(hy) + wide).min(h));
    let long = s.long();
    let dot = long < 1.5 * s.half;
    let (cos, sin) = if dot { (1.0, 0.0) } else { ((hx - tx) / long, (hy - ty) / long) };
    let (left, right) = (tx.min(hx) - wide, tx.max(hx) + wide);
    let (colour, alpha) = ([rgb[0], rgb[1], rgb[2], 255].map(u32::from), 256.0 * alpha);
    for y in top as usize..bottom.max(top) as usize {
        let dy = y as f32 + 0.5 - ty;
        // Where the line crosses this row, and how far to its sides it still shows
        let (at, reach) = if sin.abs() > 0.02 { (tx + dy * cos / sin, wide / sin.abs()) } else { (hx, f32::MAX) };
        let from = (at - reach).max(left).max(0.0) as usize;
        let to = ((at + reach).min(right).max(0.0) as usize + 1).min(w);
        let row = &mut over.data_mut()[y * w * 4..][..w * 4].as_chunks_mut::<4>().0;
        for (x, px) in row.iter_mut().enumerate().take(to).skip(from) {
            let dx = x as f32 + 0.5 - tx;
            let covered = if dot {
                let away = (x as f32 + 0.5 - hx).hypot(y as f32 + 0.5 - hy);
                (s.half + 0.5 - away).min(2.0 * s.half)
            } else {
                let (along, away) = (dx * cos + dy * sin, (dy * cos - dx * sin).abs());
                let half = s.half * (along / long).min(1.0);
                // Round where the last of it is
                let end = (along - long + s.half).max(0.0);
                let half = if end > 0.0 { half.min((s.half * s.half - end * end).max(0.0).sqrt()) } else { half };
                (half + 0.5 - away).min(2.0 * half)
            };
            if covered > 0.0 {
                blend(px, colour, covered.min(1.0) * alpha);
            }
        }
    }
}

/// A ring's line, the same way.
fn ring(over: &mut tiny_skia::PixmapMut, down: f32, Colour(rgb, alpha): Colour, width: f32, g: &Ring) {
    let (w, (mx, my), half) = (over.width() as usize, (g.middle.0, g.middle.1 - down), width / 2.0);
    let (outer, inner) = (g.r + half + 0.5, (g.r - half - 0.5).max(0.0));
    let (top, bottom) = ((my - outer).max(0.0) as usize, (my + outer + 1.0).clamp(0.0, over.height() as f32) as usize);
    let (colour, alpha) = ([rgb[0], rgb[1], rgb[2], 255].map(u32::from), 256.0 * alpha);
    let ((s0, c0), (s1, c1), wide) = (g.from.sin_cos(), g.to.sin_cos(), g.to - g.from > std::f32::consts::PI);
    for y in top..bottom.max(top) {
        let dy = y as f32 + 0.5 - my;
        let [far, near] = [outer, inner].map(|r| (r * r - dy * dy).max(0.0).sqrt());
        let row = &mut over.data_mut()[y * w * 4..][..w * 4].as_chunks_mut::<4>().0;
        for (from, to) in [(mx - far, mx - near), (mx + near, mx + far)] {
            let (from, to) = (from.max(0.0) as usize, ((to.max(-1.0) + 1.0) as usize).min(w));
            for (x, px) in row.iter_mut().enumerate().take(to).skip(from) {
                let dx = x as f32 + 0.5 - mx;
                // How far past each end, along the ring
                let (after, before) = (c0 * dy - s0 * dx, dx * s1 - dy * c1);
                let between = if wide { after.max(before) } else { after.min(before) };
                let covered = (half + 0.5 - ((dx * dx + dy * dy).sqrt() - g.r).abs()).min(2.0 * half).min(between + 0.5);
                if covered > 0.0 {
                    blend(px, colour, covered.min(1.0) * alpha);
                }
            }
        }
    }
}

/// `a` of 256 of a colour over a pixel.
fn blend(px: &mut [u8; 4], colour: [u32; 4], a: f32) {
    let a = a as i32 as u32;
    *px = std::array::from_fn(|c| ((px[c] as u32 * (256 - a) + colour[c] * a + 128) >> 8) as u8);
}

fn write(picture: &mut Picture, words: &str, (x, y): (f32, f32), size: f32, colour: Colour) {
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
