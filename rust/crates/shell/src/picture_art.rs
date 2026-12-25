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

    /// A file of someone's own, which may be on a slow drive.
    fn is_file(&self) -> bool {
        telescope_core::own_pictures::path_of(&self.id).is_some()
    }
}

/// More tiles than one window shows at a time.
const KEPT: usize = 60;

/// Threads that draw at once: a large photo takes a tenth of a second.
const THREADS: usize = 2;
/// How long a thread stays for the next step of a tile that moves.
const STAYS: Duration = Duration::from_secs(2);

/// What still has to be drawn, how many threads there are for it, and whether one reads a file.
struct Wanted {
    keys: VecDeque<Key>,
    threads: usize,
    reading: bool,
}

static WANTED: Mutex<Wanted> = Mutex::new(Wanted { keys: VecDeque::new(), threads: 0, reading: false });
static MORE: Condvar = Condvar::new();

thread_local! {
    static DRAW: Cell<Option<(Draw, bool)>> = const { Cell::new(None) };
    static DRAWN: RefCell<Vec<(Key, slint::Image)>> = const { RefCell::new(Vec::new()) };
    /// Asked for and not here yet.
    static ON_ITS_WAY: RefCell<Vec<Key>> = const { RefCell::new(Vec::new()) };
    /// Couldn't be drawn, and isn't asked for again until a picture window opens.
    static FAILED: RefCell<Vec<Key>> = const { RefCell::new(Vec::new()) };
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
    FAILED.take();
}

/// Answers the kit's PictureArt global in this window.
pub fn install(ui: &ComponentInstance) {
    let weak = ui.as_weak();
    WINDOWS.with_borrow_mut(|all| {
        all.retain(|w| w.upgrade().is_some());
        all.push(weak.clone());
    });
    let _ = ui.set_global_callback("PictureArt", "opens", |_| {
        FAILED.take();
        Value::Void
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
    // A decoder that panics on a broken file is one that can't draw it, and its thread goes on
    let mut rgba = std::panic::catch_unwind(|| draw(&key.id, key.size, key.step, &key.words)).unwrap_or_default()?;
    round_off(&mut rgba, key.size, key.round);
    Some(rgba)
}

fn keep(key: Key, rgba: &[u8]) -> slint::Image {
    let image = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(rgba, key.size.0, key.size.1));
    DRAWN.with_borrow_mut(|d| {
        // One step of a tile that moves, and how it is at rest with the line it has now
        d.retain(|(k, _)| !k.same_tile(&key) || k.step == 0 && k.words == key.words);
        if d.len() >= KEPT {
            d.remove(0);
        }
        d.push((key, image.clone()));
    });
    image
}

/// Has it drawn on a thread and shown when it is done.
fn want(draw: Draw, key: Key) {
    if ON_ITS_WAY.with_borrow(|all| all.contains(&key)) || FAILED.with_borrow(|all| all.iter().any(|k| k.same_tile(&key))) {
        return;
    }
    let mut wanted = WANTED.lock().unwrap_or_else(|e| e.into_inner());
    // What a tile was to look like before isn't needed any more
    let late: Vec<Key> = wanted.keys.iter().filter(|k| k.same_tile(&key)).cloned().collect();
    wanted.keys.retain(|k| !late.contains(k));
    ON_ITS_WAY.with_borrow_mut(|all| {
        all.retain(|k| !late.contains(k));
        all.push(key.clone());
    });
    wanted.keys.push_back(key);
    MORE.notify_one();
    if wanted.threads < THREADS && std::thread::Builder::new().name("tiles".into()).spawn(move || while let Some(key) = next() {
        let rgba = drawn(draw, &key);
        if key.is_file() {
            WANTED.lock().unwrap_or_else(|e| e.into_inner()).reading = false;
        }
        let _ = slint::invoke_from_event_loop(move || arrived(key, rgba));
    }).is_ok() {
        wanted.threads += 1;
    }
}

/// The next one to draw; None once a thread has waited long enough for it. One file at a time: a drive that is off holds up no other tiles.
fn next() -> Option<Key> {
    let mut wanted = WANTED.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let at = wanted.keys.iter().position(|k| !(wanted.reading && k.is_file()));
        if let Some(key) = at.and_then(|at| wanted.keys.remove(at)) {
            wanted.reading |= key.is_file();
            return Some(key);
        }
        let (back, waited) = MORE.wait_timeout(wanted, STAYS).unwrap_or_else(|e| e.into_inner());
        wanted = back;
        // The one that reads a file goes on with the others
        if waited.timed_out() && wanted.keys.iter().all(|k| wanted.reading && k.is_file()) {
            wanted.threads -= 1;
            return None;
        }
    }
}

/// A picture is there: the windows ask for it again. One that couldn't be drawn waits for the window to open again.
fn arrived(key: Key, rgba: Option<Vec<u8>>) {
    ON_ITS_WAY.with_borrow_mut(|all| all.retain(|k| *k != key));
    let Some(rgba) = rgba else { return FAILED.with_borrow_mut(|all| all.push(key)) };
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
        says(id, step, "")
    }

    fn says(id: &str, step: u32, words: &str) -> Option<slint::Image> {
        tile(&[Value::String(id.into()), Value::Number(8.0), Value::Number(6.0), Value::Number(2.0), Value::Number(step.into()), Value::String(words.into()), Value::Number(0.0)], 1.0)
    }

    fn key(id: &str) -> Key {
        Key { id: id.into(), size: (8, 6), round: 2.0, step: 0, words: String::new() }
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
        // A long line, letter by letter
        let line = "Back in five minutes, the kettle is on and the clouds are nearly gone from here";
        (1..=line.len()).for_each(|end| assert!(says("moves", 0, &line[..end]).is_some()));
        assert_eq!((ASKED.get(), DRAWN.with_borrow(Vec::len)), (201 + line.len() as u32, 2));
        assert!(asks("still", 0).is_some());
        assert_eq!(ASKED.get(), 201 + line.len() as u32);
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

    #[test]
    fn a_file_that_cant_be_drawn_isnt_asked_for_until_the_window_opens() {
        let on_its_way = || ON_ITS_WAY.with_borrow(Vec::len);
        drawn_by(|_, _, _, _| None, true);
        arrived(key("file:/gone.png"), None);
        for step in 0..5 {
            assert!(asks("file:/gone.png", step).is_none());
        }
        assert_eq!(on_its_way(), 0);
        FAILED.take();
        assert!(asks("file:/gone.png", 0).is_none() && on_its_way() == 1);
    }

    #[test]
    fn a_file_that_breaks_its_decoder_leaves_the_next_one_drawn() {
        static DRAWS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        use std::sync::atomic::Ordering::SeqCst;
        drawn_by(|id, (w, h), _, _| {
            DRAWS.fetch_add(1, SeqCst);
            assert!(!id.contains("broken"), "a decoder's own panic");
            Some(vec![9; (w * h * 4) as usize])
        }, true);
        for (i, id) in ["file:/broken.png", "file:/broken too.png", "file:/fine.png"].into_iter().enumerate() {
            assert!(asks(id, 0).is_none());
            let began = std::time::Instant::now();
            while DRAWS.load(SeqCst) <= i || WANTED.lock().unwrap().reading {
                assert!(began.elapsed() < Duration::from_secs(5), "{id} was never drawn");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        assert!(WANTED.lock().unwrap().threads <= THREADS);
        assert!(drawn(DRAW.get().unwrap().0, &key("file:/broken.png")).is_none());
    }

    #[test]
    fn a_drive_that_is_off_holds_up_no_other_tile() {
        let mut wanted = WANTED.lock().unwrap();
        (wanted.threads, wanted.keys) = (1, ["file:/off/a.png", "file:/off/b.png", "wait:camp"].map(key).into());
        drop(wanted);
        assert!(next() == Some(key("file:/off/a.png")) && next() == Some(key("wait:camp")), "one file at a time");
        WANTED.lock().unwrap().reading = false;
        assert!(next() == Some(key("file:/off/b.png")));
    }
}
