//! The pictures in ui-kit's picture window (widgets/pictures.slint). The app says how they are drawn: the shell knows no plugin.

use slint::ComponentHandle;
use slint_interpreter::{ComponentInstance, Value};
use std::cell::{Cell, RefCell};

/// A picture `id`, this large, this many steps into its movement, with someone's line on it: RGBA.
pub type Draw = fn(&str, (u32, u32), u32, &str) -> Option<Vec<u8>>;

/// What was asked for: id, size, step, words.
type Key = (String, (u32, u32), u32, String);

/// More tiles than one window shows at a time.
const KEPT: usize = 60;

thread_local! {
    static DRAW: Cell<Option<Draw>> = const { Cell::new(None) };
    static DRAWN: RefCell<Vec<(Key, slint::Image)>> = const { RefCell::new(Vec::new()) };
}

/// Who draws the pictures from now on.
pub fn drawn_by(draw: Draw) {
    DRAW.set(Some(draw));
}

/// Answers the kit's PictureArt global in this window.
pub fn install(ui: &ComponentInstance) {
    let weak = ui.as_weak();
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
    let [Value::String(id), Value::Number(w), Value::Number(h), Value::Number(round), Value::Number(step), Value::String(words)] = args else { return None };
    let size = ((w * scale).round() as u32, (h * scale).round() as u32);
    if size.0 == 0 || size.1 == 0 {
        return None;
    }
    let key: Key = (id.to_string(), size, *step as u32, words.to_string());
    if let Some(found) = DRAWN.with_borrow(|d| d.iter().find(|(k, _)| *k == key).map(|(_, i)| i.clone())) {
        return Some(found);
    }
    let mut rgba = DRAW.get()?(&key.0, size, key.2, &key.3)?;
    round_off(&mut rgba, size, (round * scale) as f32);
    let image = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&rgba, size.0, size.1));
    DRAWN.with_borrow_mut(|d| {
        if d.len() >= KEPT {
            d.remove(0);
        }
        d.push((key, image.clone()));
    });
    Some(image)
}
