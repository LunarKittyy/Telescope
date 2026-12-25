//! A screen as pixels, drawing only what changed since the picture before.

use super::{Drawing, Group, Screen, Spot, View};
use crate::start::{Colour, Path, Shape};
use crate::text::{app_font, Face, Weight};
use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform};

type Area = (i32, i32, i32, i32);

/// Keeps the last picture of one screen.
#[derive(Default)]
pub struct Painter {
    /// What never changes, under everything that does.
    back: Option<Pixmap>,
    now: Option<Pixmap>,
    words: Option<(String, Pixmap, (i32, i32))>,
    /// The groups as they were last.
    last: Vec<Ready>,
    /// The rows drawn again for the newest picture.
    pub rows: Vec<(u32, u32)>,
}

impl Painter {
    /// The picture now, RGBA with nothing see-through.
    pub fn paint(&mut self, screen: &Screen, view: &View, words: &str) -> Option<&Pixmap> {
        let (w, h) = (view.size.0 as u32, view.size.1 as u32);
        let Drawing { groups, spot, name } = (screen.draw)(&View { words: !words.trim().is_empty(), ..*view });
        let everything = (0, 0, w as i32, h as i32);
        let fresh = self.now.as_ref().is_none_or(|p| (p.width(), p.height()) != (w, h)) || self.last.len() != groups.len()
            || self.words.as_ref().is_none_or(|t| t.0 != words);
        let mut changed = Vec::new();
        if fresh {
            self.last = groups.into_iter().map(Ready::new).collect();
            let mut back = Pixmap::new(w, h)?;
            self.last.first().into_iter().for_each(|g| g.draw(&mut back, (0, 0)));
            let text = spot.and_then(|s| write(if words.trim().is_empty() { name } else { words.trim() }, &s));
            let (text, at) = text.map_or((Pixmap::new(1, 1)?, (0, 0)), |t| t);
            self.words = Some((words.to_string(), text, at));
            (self.now, self.back) = (Some(back.clone()), Some(back));
            changed.push(everything);
        } else {
            for (i, group) in groups.into_iter().enumerate().filter(|(i, g)| self.last[*i].key != g.key).collect::<Vec<_>>() {
                let now = Ready::new(group);
                changed.push(cut(around(self.last[i].area, now.area), everything));
                self.last[i] = now;
                if i == 0 {
                    // The ground itself moves: a start is under way
                    self.back.iter_mut().for_each(|back| self.last[0].draw(back, (0, 0)));
                }
            }
            changed.retain(|a| a.0 < a.2 && a.1 < a.3);
            changed = joined(changed);
        }
        let (back, now) = (self.back.as_ref()?, self.now.as_mut()?);
        for area in &changed {
            let mut part = Pixmap::new((area.2 - area.0) as u32, (area.3 - area.1) as u32)?;
            copy(back, &mut part, (area.0, area.1), (0, 0));
            self.last.iter().skip(1).filter(|g| touch(g.area, *area)).for_each(|g| g.draw(&mut part, (area.0, area.1)));
            if let Some((_, text, at)) = &self.words {
                part.draw_pixmap(at.0 - area.0, at.1 - area.1, text.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            }
            copy(&part, now, (0, 0), (area.0, area.1));
        }
        self.rows = changed.iter().map(|a| (a.1 as u32, a.3 as u32)).collect();
        self.now.as_ref()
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
    shapes: Vec<(tiny_skia::Path, Option<Colour>, Option<(Colour, f32, bool)>)>,
}

impl Ready {
    fn new(group: Group) -> Ready {
        let mut all = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        let shapes: Vec<_> = (group.shapes)().into_iter().filter_map(|shape| {
            let path = skia(&shape.path)?;
            let (b, pen) = (path.bounds(), shape.line.map_or(0.0, |l| l.1 / 2.0) + 1.5);
            all = around(all, ((b.left() - pen).floor() as i32, (b.top() - pen).floor() as i32, (b.right() + pen).ceil() as i32, (b.bottom() + pen).ceil() as i32));
            Some((path, shape.fill.filter(|c| c.1 > 0.0), shape.line.filter(|l| l.0.1 > 0.0)))
        }).collect();
        Ready { key: group.key, area: if all.0 > all.2 { (0, 0, 0, 0) } else { all }, shapes }
    }

    fn draw(&self, onto: &mut Pixmap, from: (i32, i32)) {
        self.shapes.iter().for_each(|(path, fill, line)| draw_one(onto, path, *fill, *line, from));
    }
}

/// The part of `from` at `at` over `to` at `onto`, as large as the smaller of the two.
fn copy(from: &Pixmap, to: &mut Pixmap, at: (i32, i32), onto: (i32, i32)) {
    let (fw, tw) = (from.width() as usize, to.width() as usize);
    let (w, h) = ((fw - at.0 as usize).min(tw - onto.0 as usize), (from.height() as usize - at.1 as usize).min(to.height() as usize - onto.1 as usize));
    for y in 0..h {
        let (a, b) = (((at.1 as usize + y) * fw + at.0 as usize) * 4, ((onto.1 as usize + y) * tw + onto.0 as usize) * 4);
        to.data_mut()[b..b + w * 4].copy_from_slice(&from.data()[a..a + w * 4]);
    }
}

/// The path for tiny-skia. The start animations keep their own way there to themselves, so this reads the text both renderers share.
fn skia(path: &Path) -> Option<tiny_skia::Path> {
    let text = path.svg();
    let mut out = PathBuilder::new();
    let mut numbers = [0f32; 6];
    for piece in text.split_inclusive(|c: char| c == 'Z').flat_map(|s| split_commands(s)) {
        let (what, rest) = piece.split_at(1);
        let n = rest.split_ascii_whitespace().zip(numbers.iter_mut()).filter_map(|(t, slot)| t.parse().ok().map(|v| *slot = v)).count();
        match (what, n) {
            ("M", 2) => out.move_to(numbers[0], numbers[1]),
            ("L", 2) => out.line_to(numbers[0], numbers[1]),
            ("C", 6) => out.cubic_to(numbers[0], numbers[1], numbers[2], numbers[3], numbers[4], numbers[5]),
            ("Z", _) => out.close(),
            _ => {}
        }
    }
    out.finish()
}

fn split_commands(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest[1..].find(|c: char| c.is_ascii_uppercase()).map_or(rest.len(), |i| i + 1);
        let (piece, after) = rest.split_at(end);
        rest = after;
        Some(piece)
    })
}

fn draw(onto: &mut Pixmap, shapes: &[Shape], from: (i32, i32)) {
    for shape in shapes {
        if let Some(path) = skia(&shape.path) {
            draw_one(onto, &path, shape.fill.filter(|c| c.1 > 0.0), shape.line.filter(|l| l.0.1 > 0.0), from);
        }
    }
}

fn draw_one(onto: &mut Pixmap, path: &tiny_skia::Path, fill: Option<Colour>, line: Option<(Colour, f32, bool)>, from: (i32, i32)) {
    let place = Transform::from_translate(-from.0 as f32, -from.1 as f32);
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    if let Some(c) = fill {
        paint.set_color_rgba8(c.0[0], c.0[1], c.0[2], (c.1 * 255.0).round() as u8);
        onto.fill_path(path, &paint, FillRule::Winding, place, None);
    }
    if let Some((c, width, round)) = line {
        paint.set_color_rgba8(c.0[0], c.0[1], c.0[2], (c.1 * 255.0).round() as u8);
        let (line_cap, line_join) = if round { (LineCap::Round, LineJoin::Round) } else { (LineCap::Butt, LineJoin::Miter) };
        onto.stroke_path(path, &paint, &Stroke { width, line_cap, line_join, ..Default::default() }, place, None);
    }
}

/// Someone's line in its spot: smaller when it is long, on two lines once it would be under two thirds of its size.
fn write(words: &str, spot: &Spot) -> Option<(Pixmap, (i32, i32))> {
    let font = app_font(Weight::SemiBold).filter(|_| !words.is_empty())?;
    let width = |text: &str, size: f32| Face::em(font.clone(), size).layout(text, 0.0).width;
    let full = width(words, spot.size);
    let mut lines = vec![words.to_string()];
    if full > spot.wide * 1.5 {
        // Where the two halves come out most alike
        let best = words.char_indices().filter(|(_, c)| c.is_whitespace()).map(|(i, _)| i)
            .min_by_key(|i| (width(&words[..*i], spot.size) - width(&words[*i..], spot.size)).abs() as i32);
        if let Some(i) = best {
            lines = vec![words[..i].trim().to_string(), words[i..].trim().to_string()];
        }
    }
    let longest = lines.iter().map(|l| width(l, spot.size)).fold(1.0, f32::max);
    let size = spot.size * (spot.wide / longest).min(if lines.len() > 1 { (spot.tall / 2.3 / spot.size).min(0.86) } else { 1.0 });
    let face = Face::em(font, size);
    let step = size * 1.24;
    let (w, h) = ((longest * size / spot.size + size) as u32 + 2, (step * lines.len() as f32 + size) as u32 + 2);
    let mut text = Pixmap::new(w, h)?;
    if let Some(ground) = spot.clear {
        draw(&mut text, &[Shape::filled(super::draw::Pose::new(0.0, 0.0, 1.0).slab((0.0, size * 0.2), (w as f32, h as f32 - size * 0.4), size * 0.4), ground)], (0, 0));
    }
    for (i, line) in lines.iter().enumerate() {
        let line = face.layout(line, 0.0);
        let middle = h as f32 / 2.0 + (i as f32 - (lines.len() - 1) as f32 / 2.0) * step;
        let data = std::cell::RefCell::new(text.data_mut());
        let put = |x: i32, y: i32, rgb: [f32; 3], a: f32| {
            if x >= 0 && y >= 0 && x < w as i32 && y < h as i32 {
                let px = &mut data.borrow_mut()[((y * w as i32 + x) * 4) as usize..][..4];
                (0..3).for_each(|c| px[c] = (px[c] as f32 * (1.0 - a) + rgb[c]).round().min(255.0) as u8);
                px[3] = (px[3] as f32 * (1.0 - a) + 255.0 * a).round() as u8;
            }
        };
        face.draw_coloured(&line, (w as f32 - line.width) / 2.0, middle + size * 0.36, spot.colour.0, |x, y, cover| {
            let a = cover.clamp(0.0, 1.0) * spot.colour.1;
            put(x, y, spot.colour.0.map(|v| v as f32 * a), a);
        }, |x, y, px| put(x, y, [px[0] as f32, px[1] as f32, px[2] as f32], px[3] as f32 / 255.0));
    }
    let at = |w: u32, h: u32| ((spot.middle.0 - w as f32 / 2.0).round() as i32, (spot.middle.1 - h as f32 / 2.0).round() as i32);
    if spot.turn == 0.0 {
        return Some((text, at(w, h)));
    }
    let side = (w as f32).hypot(h as f32).ceil() as u32;
    let mut turned = Pixmap::new(side, side)?;
    let half = side as f32 / 2.0;
    let place = Transform::from_translate(-(w as f32) / 2.0, -(h as f32) / 2.0).post_rotate(spot.turn).post_translate(half, half);
    turned.draw_pixmap(0, 0, text.as_ref(), &PixmapPaint { quality: tiny_skia::FilterQuality::Bicubic, ..Default::default() }, place, None);
    Some((turned, at(side, side)))
}

/// Shapes alone on nothing, as RGBA with the colours times the alpha.
pub(crate) fn flat(width: u32, height: u32, shapes: &[Shape]) -> Option<Vec<u8>> {
    let mut picture = Pixmap::new(width, height)?;
    draw(&mut picture, shapes, (0, 0));
    Some(picture.take())
}
