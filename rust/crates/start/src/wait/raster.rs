//! A screen as pixels, drawing only what changed since the picture before.

use super::{Drawing, Group, Screen, Spot, View};
use crate::raster::{all_of, draw};
use crate::{Colour, Picture, Shape};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

/// Left, top, right and bottom.
type Area = (i32, i32, i32, i32);

/// The letters of whoever draws a screen, for its line of text.
pub trait Letters {
    fn width(&self, text: &str, size: f32) -> f32;
    /// Gives `put` every pixel of the text: where it is, its colour and how much of it there is.
    fn draw(&self, text: &str, size: f32, at: (f32, f32), colour: [u8; 3], put: &mut dyn FnMut(i32, i32, [f32; 3], f32));
}

/// Someone's line and what writes it.
#[derive(Clone, Copy)]
pub struct Words<'a> {
    pub text: &'a str,
    pub letters: &'a dyn Letters,
}

/// One screen at one size. Whoever shows it keeps the picture and gets the parts of it that changed.
#[derive(Default)]
pub struct Painter {
    /// What never changes, under everything that does.
    back: Option<Pixmap>,
    words: Option<(String, Pixmap, (i32, i32))>,
    /// The groups as they were last.
    last: Vec<Ready>,
}

impl Painter {
    /// Gives `put` every part that is other than the last time, RGBA with nothing see-through, and where it goes. Its corners are on even pixels.
    pub fn paint(&mut self, screen: &Screen, view: &View, words: Words, put: &mut dyn FnMut((u32, u32), Picture)) -> Option<()> {
        let (w, h) = (view.size.0 as u32, view.size.1 as u32);
        let line = words.text.trim();
        let Drawing { groups, spot, name } = (screen.draw)(&View { words: !line.is_empty(), ..*view });
        let everything = (0, 0, w as i32, h as i32);
        let fresh = self.back.as_ref().is_none_or(|p| (p.width(), p.height()) != (w, h)) || self.last.len() != groups.len()
            || self.words.as_ref().is_none_or(|t| t.0 != line);
        let mut changed = Vec::new();
        if fresh {
            self.last = groups.into_iter().map(Ready::new).collect();
            let mut back = Pixmap::new(w, h)?;
            self.last.first().into_iter().for_each(|g| g.draw(&mut back, (0, 0)));
            let text = spot.and_then(|s| write(if line.is_empty() { name } else { line }, &s, words.letters));
            let (text, at) = text.unwrap_or((Pixmap::new(1, 1)?, (0, 0)));
            (self.words, self.back) = (Some((line.to_string(), text, at)), Some(back));
            changed.push(everything);
        } else {
            for (i, group) in groups.into_iter().enumerate().skip(1).filter(|(i, g)| self.last[*i].key != g.key).collect::<Vec<_>>() {
                let now = Ready::new(group);
                changed.push(cut(even(around(self.last[i].area, now.area)), everything));
                self.last[i] = now;
            }
            changed.retain(|a| a.0 < a.2 && a.1 < a.3);
            changed = joined(changed);
        }
        let back = self.back.as_ref()?;
        for area in &changed {
            let mut part = Pixmap::new((area.2 - area.0) as u32, (area.3 - area.1) as u32)?;
            copy(back, &mut part, (area.0, area.1));
            self.last.iter().skip(1).filter(|g| touch(g.area, *area)).for_each(|g| g.draw(&mut part, (area.0, area.1)));
            if let Some((_, text, at)) = &self.words {
                part.draw_pixmap(at.0 - area.0, at.1 - area.1, text.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            }
            put((area.0 as u32, area.1 as u32), Picture { width: part.width(), height: part.height(), data: part.take() });
        }
        Some(())
    }
}

fn around(a: Area, b: Area) -> Area {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

fn cut(a: Area, b: Area) -> Area {
    (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3))
}

fn touch(a: Area, b: Area) -> bool {
    a.0 < b.2 && b.0 < a.2 && a.1 < b.3 && b.1 < a.3
}

/// Out to even pixels, where a camera's picture has its colours.
fn even(a: Area) -> Area {
    (a.0 & !1, a.1 & !1, (a.2 + 1) & !1, (a.3 + 1) & !1)
}

/// Areas that overlap become one, so nothing is drawn twice.
fn joined(mut areas: Vec<Area>) -> Vec<Area> {
    let mut i = 0;
    while i < areas.len() {
        match (i + 1..areas.len()).find(|j| touch(areas[i], areas[*j])) {
            Some(j) => {
                areas[i] = around(areas[i], areas.swap_remove(j));
                i = 0;
            }
            None => i += 1,
        }
    }
    areas
}

/// A group ready to draw: where it is and its paths.
struct Ready {
    key: i64,
    area: Area,
    shapes: Vec<(Shape, Option<tiny_skia::Path>)>,
}

impl Ready {
    fn new(group: Group) -> Ready {
        let mut all = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        let shapes: Vec<_> = (group.shapes)().into_iter().map(|shape| {
            let path = shape.path.skia();
            if let Some(b) = path.as_ref().map(|p| p.bounds()) {
                let pen = shape.line.map_or(0.0, |l| l.1 / 2.0) + 1.5;
                all = around(all, ((b.left() - pen).floor() as i32, (b.top() - pen).floor() as i32, (b.right() + pen).ceil() as i32, (b.bottom() + pen).ceil() as i32));
            }
            (shape, path)
        }).collect();
        Ready { key: group.key, area: if all.0 > all.2 { (0, 0, 0, 0) } else { all }, shapes }
    }

    fn draw(&self, onto: &mut Pixmap, from: (i32, i32)) {
        for (shape, path) in &self.shapes {
            match path {
                Some(path) if from != (0, 0) => draw(&mut onto.as_mut(), (from.0 as f32, from.1 as f32), shape, path),
                // The sky of a start's look, which is only ever drawn whole, has shapes of its own
                path => all_of(&mut onto.as_mut(), 0.0, shape, path.as_ref()),
            }
        }
    }
}

/// The part of `from` at `at` that `to` has room for.
fn copy(from: &Pixmap, to: &mut Pixmap, at: (i32, i32)) {
    let (fw, tw) = (from.width() as usize * 4, to.width() as usize * 4);
    for (y, row) in to.data_mut().chunks_exact_mut(tw).enumerate() {
        row.copy_from_slice(&from.data()[(at.1 as usize + y) * fw + at.0 as usize * 4..][..tw]);
    }
}

/// Someone's line in its spot: smaller when it is long, on two lines once it would be under two thirds of its size.
fn write(words: &str, spot: &Spot, letters: &dyn Letters) -> Option<(Pixmap, (i32, i32))> {
    if words.is_empty() {
        return None;
    }
    let width = |text: &str| letters.width(text, spot.size);
    let mut lines = vec![words];
    if width(words) > spot.wide * 1.5 {
        // Where the two halves come out most alike
        let best = words.char_indices().filter(|(_, c)| c.is_whitespace()).map(|(i, _)| i).min_by_key(|i| (width(&words[..*i]) - width(&words[*i..])).abs() as i32);
        if let Some(i) = best {
            lines = vec![words[..i].trim(), words[i..].trim()];
        }
    }
    let longest = lines.iter().map(|l| width(l)).fold(1.0, f32::max);
    let size = spot.size * (spot.wide / longest).min(if lines.len() > 1 { (spot.tall / 2.3 / spot.size).min(0.86) } else { 1.0 });
    let step = size * 1.24;
    let (w, h) = ((longest * size / spot.size + size) as u32 + 2, (step * lines.len() as f32 + size) as u32 + 2);
    let mut text = Pixmap::new(w, h)?;
    if let Some(ground) = spot.clear {
        flat_on(&mut text, &[Shape::filled(super::draw::Pose::new(0.0, 0.0, 1.0).slab((0.0, size * 0.2), (w as f32, h as f32 - size * 0.4), size * 0.4), ground)]);
    }
    let Colour(colour, much) = spot.colour;
    for (i, line) in lines.iter().enumerate() {
        let middle = h as f32 / 2.0 + (i as f32 - (lines.len() - 1) as f32 / 2.0) * step;
        let data = text.data_mut();
        letters.draw(line, size, ((w as f32 - letters.width(line, size)) / 2.0, middle + size * 0.36), colour, &mut |x, y, rgb, a| {
            if x >= 0 && y >= 0 && x < w as i32 && y < h as i32 {
                let (px, a) = (&mut data[((y * w as i32 + x) * 4) as usize..][..4], a.clamp(0.0, 1.0) * much);
                (0..3).for_each(|c| px[c] = (px[c] as f32 * (1.0 - a) + rgb[c] * a).round().min(255.0) as u8);
                px[3] = (px[3] as f32 * (1.0 - a) + 255.0 * a).round() as u8;
            }
        });
    }
    let at = |w: u32, h: u32| ((spot.middle.0 - w as f32 / 2.0).round() as i32, (spot.middle.1 - h as f32 / 2.0).round() as i32);
    if spot.turn == 0.0 {
        return Some((text, at(w, h)));
    }
    let side = (w as f32).hypot(h as f32).ceil() as u32;
    let mut turned = Pixmap::new(side, side)?;
    let half = side as f32 / 2.0;
    let place = Transform::from_translate(-(w as f32) / 2.0, -(h as f32) / 2.0).post_rotate(spot.turn).post_translate(half, half);
    turned.draw_pixmap(0, 0, text.as_ref(), &PixmapPaint { quality: FilterQuality::Bicubic, ..Default::default() }, place, None);
    Some((turned, at(side, side)))
}

fn flat_on(onto: &mut Pixmap, shapes: &[Shape]) {
    shapes.iter().for_each(|shape| all_of(&mut onto.as_mut(), 0.0, shape, shape.path.skia().as_ref()));
}

/// Shapes alone on nothing, as RGBA with the colours times the alpha.
pub(crate) fn flat(width: u32, height: u32, shapes: &[Shape]) -> Option<Vec<u8>> {
    let mut picture = Pixmap::new(width, height)?;
    flat_on(&mut picture, shapes);
    Some(picture.take())
}
