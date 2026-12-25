//! The small pictures of the saved layouts in the editor's list. The compositor draws them, as it does what goes out, with one plain tone in
//! place of each camera, so a box, a corner, a border or the background can't be anywhere else than in the real picture.

use crate::composite::Layout;
use crate::compositor::{Compositor, Frames};
use crate::cpu::Rgb;
use crate::peek::sample_scene;
use crate::pixels::to_rgb;
use crate::shared::PictureReader;
use std::collections::BTreeMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use telescope_core::frame::{Alpha, Frame, PixelFormat};

/// It's drawn this many times bigger and then shrunk, so an edge between two pixels is half of each.
const OVER: u32 = 8;
/// The tones the cameras have, far enough apart to tell one over another.
const TONES: [[u8; 3]; 4] = [[84, 146, 204], [190, 222, 246], [44, 82, 122], [128, 188, 232]];
/// The frame that stands in for a camera.
const STAND_IN: (usize, usize) = (160, 90);

/// The biggest size with the output's shape that fits the room.
pub(crate) fn fit(room: (u32, u32), output: (u32, u32)) -> (u32, u32) {
    let (w, h) = (f64::from(output.0.max(1)), f64::from(output.1.max(1)));
    let scale = (f64::from(room.0) / w).min(f64::from(room.1) / h);
    (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1))
}

/// A frame in one tone for every camera of the layout. A cut-out one is a person's shape, as only that is drawn of it.
pub(crate) fn stand_ins(layout: &Layout, tones: &[[u8; 3]]) -> Frames {
    let (w, h) = STAND_IN;
    layout.tiles.iter().zip(tones).map(|(tile, [r, g, b])| {
        let mut frame = Frame::new(w as u32, h as u32, PixelFormat::Rgba, [*r, *g, *b, 255].repeat(w * h));
        if tile.cut_out {
            frame.set_alpha(Arc::new(Alpha::new(w as u32, h as u32, sample_scene(w, h).1.data.clone(), false)));
        }
        (tile.source_id.clone(), (frame, None))
    }).collect::<BTreeMap<_, _>>()
}

/// The layout as it goes out, `size` big.
fn draw(layout: &Layout, size: (u32, u32), tones: &[[u8; 3]], reader: &PictureReader) -> Option<Rgb> {
    let mut compositor = Compositor::new(reader.clone());
    compositor.prepare(layout, (size.0 * OVER, size.1 * OVER));
    let picture = compositor.render(&stand_ins(layout, tones), PixelFormat::Rgba)?;
    let data = to_rgb(&picture)?;
    Some(Rgb { w: picture.width as usize, h: picture.height as usize, data }.shrink(size.0 as usize, size.1 as usize))
}

/// What a small picture is drawn from: the layout with no name, its size and the tones.
type Key = (Layout, (u32, u32), Vec<[u8; 3]>);

struct Drawn {
    key: Key,
    /// The layout it was last shown for, which keeps it until a new one is drawn.
    name: String,
    /// Its background file may have changed since.
    old: bool,
    picture: Arc<Rgb>,
}

pub(crate) struct Thumbs {
    /// The room for one in the list, in pixels of the screen.
    room: (u32, u32),
    /// Every camera seen so far, which keeps its tone that way.
    cameras: Vec<String>,
    drawn: Vec<Drawn>,
    /// Those a thread is at.
    drawing: Vec<Key>,
    done: (Sender<(Key, Rgb)>, Receiver<(Key, Rgb)>),
    /// What the list shows now, and whether each is drawn from what the layout is now.
    shown: Vec<(Key, bool)>,
}

impl Default for Thumbs {
    fn default() -> Thumbs {
        Thumbs { room: (60, 34), cameras: Vec::new(), drawn: Vec::new(), drawing: Vec::new(), done: channel(), shown: Vec::new() }
    }
}

impl Thumbs {
    pub(crate) fn set_room(&mut self, width: f64, height: f64) {
        self.room = (width.round().clamp(8.0, 400.0) as u32, height.round().clamp(8.0, 400.0) as u32);
        self.shown.clear();
    }

    /// The list is a new one with no pictures yet, and the background files are looked at again.
    pub(crate) fn show_again(&mut self) {
        self.shown.clear();
        self.drawn.iter_mut().for_each(|d| d.old |= !d.key.0.picture.is_empty());
    }

    pub(crate) fn size(&self, output: (u32, u32)) -> (u32, u32) {
        fit(self.room, output)
    }

    /// A camera's own tone, or the next free one when another camera of this layout has that.
    fn tones(&mut self, layout: &Layout) -> Vec<[u8; 3]> {
        let mut taken = Vec::new();
        for tile in &layout.tiles {
            let own = self.cameras.iter().position(|c| *c == tile.source_id).unwrap_or_else(|| {
                self.cameras.push(tile.source_id.clone());
                self.cameras.len() - 1
            });
            let free = (0..TONES.len()).map(|n| (own + n) % TONES.len()).find(|n| !taken.contains(n));
            taken.push(free.unwrap_or(own % TONES.len()));
        }
        taken.into_iter().map(|n| TONES[n]).collect()
    }

    /// Takes the pictures drawn since. True if there are any.
    pub(crate) fn take_drawn(&mut self) -> bool {
        let done: Vec<(Key, Rgb)> = self.done.1.try_iter().collect();
        let any = !done.is_empty();
        for (key, picture) in done {
            self.drawing.retain(|k| *k != key);
            self.drawn.retain(|d| d.key != key);
            self.drawn.push(Drawn { key, name: String::new(), old: false, picture: Arc::new(picture) });
        }
        any
    }

    /// The layouts' pictures one under another, when that isn't what the list shows already. A new one is drawn next to all this. Until it's
    /// there the layout keeps its last one, or has none.
    pub(crate) fn sheet(&mut self, layouts: &[Layout], output: (u32, u32), reader: &PictureReader) -> Option<Frame> {
        let size = self.size(output);
        let keys: Vec<Key> = layouts.iter().map(|l| (Layout { name: String::new(), ..l.clone() }, size, self.tones(l))).collect();
        let mut wanted: Vec<Key> = Vec::new();
        let rows: Vec<Option<usize>> = keys.iter().zip(layouts).map(|(key, layout)| {
            let own = self.drawn.iter().position(|d| d.key == *key);
            if own.is_none_or(|n| self.drawn[n].old) && !self.drawing.contains(key) && !wanted.contains(key) {
                wanted.push(key.clone());
            }
            own.or_else(|| self.drawn.iter().position(|d| d.name == layout.name && d.key.1 == size))
        }).collect();
        if !wanted.is_empty() {
            self.drawing.extend(wanted.iter().cloned());
            self.start_drawing(wanted, reader.clone());
        }
        let showing: Vec<(Key, bool)> = keys.into_iter().zip(&rows).map(|(key, row)| {
            let there = row.is_some_and(|n| self.drawn[n].key == key && !self.drawn[n].old);
            (key, there)
        }).collect();
        if showing == self.shown || layouts.is_empty() {
            return None;
        }
        let one = (size.0 * size.1) as usize;
        let mut pixels = Vec::with_capacity(one * 4 * rows.len());
        for row in &rows {
            match row {
                Some(n) => pixels.extend(self.drawn[*n].picture.data.as_chunks::<3>().0.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255])),
                None => pixels.resize(pixels.len() + one * 4, 0),
            }
        }
        for (row, layout) in rows.iter().zip(layouts) {
            if let Some(n) = row {
                self.drawn[*n].name.clone_from(&layout.name);
            }
        }
        let mut n = 0;
        self.drawn.retain(|_| {
            n += 1;
            rows.contains(&Some(n - 1))
        });
        self.shown = showing;
        Some(Frame::new(size.0, size.1 * rows.len() as u32, PixelFormat::Rgba, pixels))
    }

    /// Draws them on a thread of its own: many layouts take a while, and so does a big file or a network drive.
    fn start_drawing(&self, mut wanted: Vec<Key>, reader: PictureReader) {
        let tell = self.done.0.clone();
        // Those that wait for a file come last
        wanted.sort_by_key(|key| !key.0.picture.is_empty());
        let work = move || {
            telescope_core::priority::behind_the_frames_unless_testing();
            for key in wanted {
                if let Some(picture) = draw(&key.0, key.1, &key.2, &reader) {
                    if tell.send((key, picture)).is_err() {
                        return;
                    }
                }
            }
        };
        if let Err(e) = std::thread::Builder::new().name("layout-pictures".into()).spawn(work) {
            log::error!("The layouts in the list have no pictures: {e}");
        }
    }
}

#[cfg(test)]
#[path = "layout_thumbs_tests.rs"]
mod tests;
