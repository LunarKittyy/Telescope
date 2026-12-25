//! The pictures in ui-kit's picture window (widgets/pictures.slint). The app says how they are drawn: the shell knows no plugin.

use slint::ComponentHandle;
use slint_interpreter::{ComponentInstance, Value};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// A picture `id`, this large, this many steps into its movement, with someone's line on it: RGBA.
pub type Draw = fn(&str, (u32, u32), u32, &str) -> Option<Vec<u8>>;

/// What was asked for.
#[derive(Clone, PartialEq)]
struct Key {
    id: String,
    size: (u32, u32),
    round: f32,
    step: u32,
    words: String,
}

impl Key {
    /// The same tile, whatever it moved on to or says.
    fn same_tile(&self, other: &Key) -> bool {
        (&self.id, self.size, self.round) == (&other.id, other.size, other.round)
    }
}

/// More tiles than one window shows at a time.
const KEPT: usize = 60;

/// Threads that draw at once: a large photo takes a tenth of a second.
const THREADS: usize = 2;
/// How long a thread stays for the next step of a tile that moves.
const STAYS: Duration = Duration::from_secs(2);

/// What still has to be drawn, and how many threads there are for it.
static WANTED: Mutex<(VecDeque<Key>, usize)> = Mutex::new((VecDeque::new(), 0));
static MORE: Condvar = Condvar::new();

thread_local! {
    static DRAW: Cell<Option<(Draw, bool)>> = const { Cell::new(None) };
    static DRAWN: RefCell<Vec<(Key, slint::Image)>> = const { RefCell::new(Vec::new()) };
    /// Asked for and not here yet.
    static ON_ITS_WAY: RefCell<Vec<Key>> = const { RefCell::new(Vec::new()) };
    static ARRIVED: Cell<u32> = const { Cell::new(0) };
    static WINDOWS: RefCell<Vec<slint::Weak<ComponentInstance>>> = const { RefCell::new(Vec::new()) };
}

/// Who draws the pictures from now on: on other threads if `meanwhile`, with the tile left as it was until its picture is there.
pub fn drawn_by(draw: Draw, meanwhile: bool) {
    DRAW.set(Some((draw, meanwhile)));
}

/// Lets go of the pictures while no window shows them.
pub(crate) fn forget() {
    DRAWN.take();
}

/// Answers the kit's PictureArt global in this window.
pub fn install(ui: &ComponentInstance) {
    let weak = ui.as_weak();
    WINDOWS.with_borrow_mut(|all| {
        all.retain(|w| w.upgrade().is_some());
        all.push(weak.clone());
    });
    let _ = ui.set_global_callback("PictureArt", "tile", move |args| {
        let scale = weak.upgrade().map_or(1.0, |ui| ui.window().scale_factor()) as f64;
        Value::Image(tile(args, scale).unwrap_or_default())
    });
}

/// Takes the corners off: the software renderer doesn't clip them round.
fn round_off(rgba: &mut [u8], (w, h): (u32, u32), radius: f32) {
    let radius = radius.min(w.min(h) as f32 / 2.0);
    let past = |at: u32, size: u32| (radius - (at.min(size - 1 - at) as f32 + 0.5)).max(0.0);
    for (i, p) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (dx, dy) = (past(i as u32 % w, w), past(i as u32 / w, h));
        if dx > 0.0 && dy > 0.0 {
            p[3] = ((radius + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0) * 255.0) as u8;
        }
    }
}

fn tile(args: &[Value], scale: f64) -> Option<slint::Image> {
    let [Value::String(id), Value::Number(w), Value::Number(h), Value::Number(round), Value::Number(step), Value::String(words), ..] = args else { return None };
    let size = ((w * scale).round() as u32, (h * scale).round() as u32);
    if size.0 == 0 || size.1 == 0 || id.is_empty() {
        return None;
    }
    let key = Key { id: id.to_string(), size, round: (round * scale) as f32, step: *step as u32, words: words.to_string() };
    if let Some(found) = DRAWN.with_borrow(|d| d.iter().find(|(k, _)| *k == key).map(|(_, i)| i.clone())) {
        return Some(found);
    }
    let (draw, meanwhile) = DRAW.get()?;
    if meanwhile {
        let before = DRAWN.with_borrow(|d| d.iter().rev().find(|(k, _)| k.same_tile(&key)).map(|(_, i)| i.clone()));
        want(draw, key);
        return before;
    }
    let rgba = drawn(draw, &key)?;
    Some(keep(key, &rgba))
}

fn drawn(draw: Draw, key: &Key) -> Option<Vec<u8>> {
    let mut rgba = draw(&key.id, key.size, key.step, &key.words)?;
    round_off(&mut rgba, key.size, key.round);
    Some(rgba)
}

fn keep(key: Key, rgba: &[u8]) -> slint::Image {
    let image = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(rgba, key.size.0, key.size.1));
    DRAWN.with_borrow_mut(|d| {
        // One step of a tile that moves, and how it is at rest
        d.retain(|(k, _)| k.step == 0 || !k.same_tile(&key));
        if d.len() >= KEPT {
            d.remove(0);
        }
        d.push((key, image.clone()));
    });
    image
}

/// Has it drawn on a thread and shown when it is done.
fn want(draw: Draw, key: Key) {
    if ON_ITS_WAY.with_borrow(|all| all.contains(&key)) {
        return;
    }
    let mut wanted = WANTED.lock().unwrap_or_else(|e| e.into_inner());
    // What a tile was to look like before isn't needed any more
    let late: Vec<Key> = wanted.0.iter().filter(|k| k.same_tile(&key)).cloned().collect();
    wanted.0.retain(|k| !late.contains(k));
    ON_ITS_WAY.with_borrow_mut(|all| {
        all.retain(|k| !late.contains(k));
        all.push(key.clone());
    });
    wanted.0.push_back(key);
    MORE.notify_one();
    if wanted.1 < THREADS && std::thread::Builder::new().name("tiles".into()).spawn(move || while let Some(key) = next() {
        let rgba = drawn(draw, &key);
        let _ = slint::invoke_from_event_loop(move || arrived(key, rgba));
    }).is_ok() {
        wanted.1 += 1;
    }
}

/// The next one to draw; None once a thread has waited long enough for it.
fn next() -> Option<Key> {
    let mut wanted = WANTED.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(key) = wanted.0.pop_front() {
            return Some(key);
        }
        let (back, waited) = MORE.wait_timeout(wanted, STAYS).unwrap_or_else(|e| e.into_inner());
        wanted = back;
        if waited.timed_out() && wanted.0.is_empty() {
            wanted.1 -= 1;
            return None;
        }
    }
}

/// A picture is there: the windows ask for it again.
fn arrived(key: Key, rgba: Option<Vec<u8>>) {
    ON_ITS_WAY.with_borrow_mut(|all| all.retain(|k| *k != key));
    let Some(rgba) = rgba else { return };
    keep(key, &rgba);
    ARRIVED.set(ARRIVED.get() + 1);
    let windows = WINDOWS.with_borrow(|all| all.iter().filter_map(slint::Weak::upgrade).collect::<Vec<_>>());
    for ui in windows {
        let _ = ui.set_global_property("PictureArt", "arrived", Value::Number(f64::from(ARRIVED.get())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(id: &str, step: u32) -> Option<slint::Image> {
        tile(&[Value::String(id.into()), Value::Number(8.0), Value::Number(6.0), Value::Number(2.0), Value::Number(step.into()), Value::String("".into()), Value::Number(0.0)], 1.0)
    }

    #[test]
    fn a_tile_that_moves_for_long_leaves_the_others_drawn() {
        thread_local!(static ASKED: Cell<u32> = const { Cell::new(0) });
        drawn_by(|_, (w, h), step, _| {
            ASKED.set(ASKED.get() + 1);
            Some(vec![step as u8; (w * h * 4) as usize])
        }, false);
        assert!(asks("still", 0).is_some() && asks("moves", 0).is_some());
        (1..200).for_each(|step| assert!(asks("moves", step).is_some()));
        assert_eq!(ASKED.get(), 201);
        assert!(asks("still", 0).is_some() && asks("moves", 0).is_some());
        assert_eq!((ASKED.get(), DRAWN.with_borrow(Vec::len)), (201, 3));
    }

    #[test]
    fn while_a_picture_is_drawn_the_one_before_stays() {
        drawn_by(|_, (w, h), step, _| (step < 2).then(|| vec![9; (w * h * 4) as usize]), false);
        assert!(asks("a", 0).is_some() && asks("a", 5).is_none());
        drawn_by(|_, _, _, _| None, true);
        assert!(asks("a", 5).is_some() && asks("a", 6).is_some(), "the last one drawn");
        assert!(asks("b", 0).is_none());
        let coming = |id: &str, step| ON_ITS_WAY.with_borrow(|all| all.iter().any(|k| k.id == id && k.step == step));
        assert!(coming("a", 6) && coming("b", 0));
    }
}
