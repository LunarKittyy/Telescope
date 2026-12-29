//! What a window's stage draws before a stream's picture and while it opens onto it (telescope_core::start, ui-kit's widgets/start.slint).

use slint::ComponentHandle;
use slint_interpreter::{ComponentInstance, Struct, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};
use telescope_core::media::Scaler;
use telescope_core::start::{self, raster::Canvas, Clock, Colour, Colours, Moment, Picture, LIVE};
use telescope_core::Frame;

use crate::preview_passes::Worker;

/// One stage (the card's, the pop-out's): what happened on it when, and what an opening works with.
#[derive(Default)]
struct Stage {
    marks: Vec<(f64, usize)>,
    clock: Clock,
    canvas: Canvas,
    drawn: Picture,
    /// The newest picture as it lies on the stage, only while a start opens onto it.
    picture: Option<Picture>,
    size: (u32, u32),
    opens: bool,
}

/// The longest side it is drawn at: more than that doesn't show in something that moves.
const LARGEST: f32 = 1920.0;

thread_local! {
    static STAGES: RefCell<BTreeMap<i32, Stage>> = const { RefCell::new(BTreeMap::new()) };
    static SOFTWARE: Cell<bool> = const { Cell::new(false) };
}

/// The window is drawn by the processor: the looks stand still in it.
pub fn drawn_in_software() {
    SOFTWARE.set(true);
}

/// The size of the stage whose opening wants the stream's pictures in memory, None when it doesn't.
pub fn wants_picture(stage: i32) -> Option<(u32, u32)> {
    STAGES.with_borrow(|s| s.get(&stage).filter(|s| s.opens && s.size.0 > 0).map(|s| s.size))
}

/// The stream's newest picture for the opening: RGBA of this size, put in the middle of the stage.
pub fn give_picture(stage: i32, rgba: &[u8], (w, h): (u32, u32), ground: [u8; 3]) {
    STAGES.with_borrow_mut(|stages| {
        let Some(stage) = stages.get_mut(&stage) else { return };
        let (sw, sh) = stage.size;
        if w > sw || h > sh || rgba.len() != (w * h * 4) as usize || w == 0 {
            return;
        }
        let picture = stage.picture.get_or_insert_with(Picture::default);
        if (picture.width, picture.height) != (sw, sh) {
            *picture = Picture { width: sw, height: sh, data: [ground[0], ground[1], ground[2], 255].repeat((sw * sh) as usize) };
        }
        let (left, top) = (((sw - w) / 2 * 4) as usize, ((sh - h) / 2) as usize);
        for (y, row) in rgba.chunks_exact(w as usize * 4).enumerate() {
            picture.data[(top + y) * sw as usize * 4 + left..][..row.len()].copy_from_slice(row);
        }
    });
}

/// What a start opens onto, scaled to its stage on a thread of its own: the window would wait for the graphics card with every picture.
/// Only there while a stage opens.
pub(crate) struct Opener {
    stage: i32,
    worker: Worker<(Frame, (u32, u32))>,
    made: Arc<Mutex<Option<Picture>>>,
    /// The picture last asked for, by its number and size.
    asked: Option<(u64, (u32, u32))>,
    /// One was made or couldn't be: the start opens either way, without a picture as a fade.
    ready: bool,
}

impl Opener {
    /// `tell` is called on that thread when a picture is there.
    pub(crate) fn new(stage: i32, mut scaler: Box<dyn Scaler>, tell: impl Fn() + Send + 'static) -> Opener {
        let made = Arc::<Mutex<Option<Picture>>>::default();
        let out = made.clone();
        let worker = Worker::start("start-opening", move |(frame, (width, height)): (Frame, _)| {
            let data = catch_unwind(AssertUnwindSafe(|| scaler.rgba(&frame, width, height))).unwrap_or_default();
            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(Picture { width, height, data });
            tell();
        });
        Opener { stage, worker, made, asked: None, ready: false }
    }

    pub(crate) fn is_for(&self, stage: i32) -> bool {
        self.stage == stage
    }

    /// Asks for the stream's newest picture at this size and puts the last one that was made on the stage. Whether the start can open.
    pub(crate) fn show(&mut self, frame: &Frame, size: (u32, u32), ground: [u8; 3]) -> bool {
        if self.asked.replace((frame.number, size)) != Some((frame.number, size)) {
            self.worker.put((frame.clone(), size));
        }
        let made = self.made.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(made) = made {
            give_picture(self.stage, &made.data, (made.width, made.height), ground);
            self.ready = true;
        }
        self.ready
    }
}

/// Drops what the stages have seen and draw with, which is as big as a few pictures. What they see next was there before.
pub fn forget() {
    STAGES.with_borrow_mut(BTreeMap::clear);
}

/// The same for one stage, which went with its window or is there anew.
pub(crate) fn forget_stage(stage: i32) {
    STAGES.with_borrow_mut(|s| s.remove(&stage));
}

/// Answers the kit's StartArt global in this window.
pub fn install(ui: &ComponentInstance) {
    let _ = ui.set_global_property("StartArt", "still", Value::Bool(SOFTWARE.get()));
    let _ = ui.set_global_callback("StartArt", "clock", |_| Value::Number(i_slint_core::animations::current_tick().0 as f64));
    let _ = ui.set_global_callback("StartArt", "fresh", |args| {
        forget_stage(number(args.first()) as i32);
        Value::Void
    });
    let weak = ui.as_weak();
    let _ = ui.set_global_callback("StartArt", "sample", move |args| {
        let scale = weak.upgrade().map_or(1.0, |ui| ui.window().scale_factor());
        Value::Image(sample(args, scale).unwrap_or_default())
    });
    let weak = ui.as_weak();
    let _ = ui.set_global_callback("StartArt", "scene", move |args| {
        let scale = weak.upgrade().map_or(1.0, |ui| ui.window().scale_factor());
        let nothing = || {
            Value::Struct(Struct::from_iter([("shown".to_string(), Value::Bool(false)), ("moves".to_string(), Value::Bool(false)), ("words".to_string(), Value::Number(1.0))]))
        };
        scene(args, scale).unwrap_or_else(nothing)
    });
}

fn number(v: Option<&Value>) -> f64 {
    if let Some(Value::Number(n)) = v { *n } else { 0.0 }
}

fn colour_of(v: Value) -> Colour {
    let Value::Brush(b) = v else { return Colour([0; 3], 0.0) };
    let c = b.color();
    Colour([c.red(), c.green(), c.blue()], c.alpha() as f32 / 255.0)
}

fn colours(given: Option<&Value>, light: Option<&Value>) -> Option<Colours> {
    let Some(Value::Model(given)) = given else { return None };
    let given: Vec<Colour> = slint::Model::iter(given).map(colour_of).collect();
    let &[ground, ink, accent, warm, card, edge] = given.as_slice() else { return None };
    Some(Colours { ground, ink, accent, warm, card, edge, light: light == Some(&Value::Bool(true)) })
}

/// Opaque, so already multiplied.
fn image(picture: &Picture) -> slint::Image {
    slint::Image::from_rgba8_premultiplied(slint::SharedPixelBuffer::clone_from_slice(&picture.data, picture.width, picture.height))
}

/// StartArt.sample(look, w, h, ms, colours, light): a small picture of a look, for where one is picked. Off is the picture's place left empty.
fn sample(args: &[Value], scale: f32) -> Option<slint::Image> {
    let [w, h] = [1, 2].map(|i| (number(args.get(i)) as f32 * scale).round() as u32);
    let (played, colours) = (number(args.get(3)) / 1000.0, colours(args.get(4), args.get(5))?);
    let Some(Value::String(id)) = args.first() else { return None };
    if w == 0 || h == 0 || w.max(h) > 2000 {
        return None;
    }
    let mut picture = Picture::plain((w, h), colours.ground);
    if let Some(look) = start::look(id) {
        start::sample(look, (played >= 0.0).then_some(played), colours, &mut picture);
    }
    Some(image(&picture))
}

/// StartArt.scene(stage, look, mark, ms, moving, w, h, colours, light, still): what lies on the stage now.
fn scene(args: &[Value], scale: f32) -> Option<Value> {
    let Some(Value::String(id)) = args.get(1) else { return None };
    let look = start::look(id)?;
    let (mark, moving) = (number(args.get(2)) as usize, args.get(4) == Some(&Value::Bool(true)));
    let size = (number(args.get(5)) as f32, number(args.get(6)) as f32);
    let (colours, still) = (colours(args.get(7), args.get(8))?, args.get(9) == Some(&Value::Bool(true)));
    STAGES.with_borrow_mut(|stages| {
        let stage = stages.entry(number(args.first()) as i32).or_default();
        // A change is noted before anything moves for it, so the clock stands until it does
        if moving {
            stage.clock.frame(number(args.get(3)) / 1000.0);
        } else {
            stage.clock.rest();
        }
        let now = stage.clock.now();
        // What happened before this window looked is over
        let new = stage.marks.is_empty();
        if stage.marks.last().map_or(0, |m| m.1) != mark {
            stage.marks.push((if new && mark == LIVE { f64::MIN / 4.0 } else { now }, mark));
        }
        let scale = scale.min(LARGEST / size.0.max(size.1).max(1.0));
        stage.size = ((size.0 * scale).round() as u32, (size.1 * scale).round() as u32);
        let live = mark == LIVE;
        let m = Moment { size: (stage.size.0 as f32, stage.size.1 as f32), now, marks: &stage.marks, still, colours, through: live };
        let open = m.passed(look.opens);
        stage.opens = moving && !still && (1..=LIVE).contains(&mark) && open < 1.0;
        if !stage.opens {
            (stage.picture, stage.canvas) = (None, start::canvas());
        }
        if live && (!moving || open >= 1.0) || stage.size.0 == 0 || stage.size.1 == 0 {
            stage.drawn = Picture::default();
            return None;
        }
        // Without the stream's picture the look fades over whatever is there
        let over = stage.picture.as_ref().filter(|p| live && (p.width, p.height) == stage.size);
        match over {
            Some(picture) => stage.drawn.clone_from(picture),
            None => stage.drawn.fill(stage.size, colours.ground),
        }
        let text = stage.canvas.paint(look, &m, None, &mut stage.drawn);
        let ((x, y), high, tint) = text.unwrap_or(((0.0, 0.0), 0.0, Colour([0; 3], 0.0)));
        let (seen, tint) = (image(&stage.drawn), slint::Color::from_argb_u8((tint.1 * 255.0).round() as u8, tint.0[0], tint.0[1], tint.0[2]));
        if !moving {
            stage.drawn = Picture::default();
        }
        Some(Value::Struct(Struct::from_iter([
            ("shown".to_string(), Value::Bool(true)),
            ("moves".to_string(), Value::Bool(m.moves(look.opens))),
            ("words".to_string(), Value::Number(m.words(look.opens) as f64)),
            ("seen".to_string(), Value::Image(seen)),
            ("there".to_string(), Value::Number(if over.is_some() { 1.0 } else { 1.0 - open as f64 })),
            ("text-x".to_string(), Value::Number((x / scale) as f64)),
            ("text-y".to_string(), Value::Number((y / scale) as f64)),
            ("text-size".to_string(), Value::Number((high / scale) as f64)),
            ("text-color".to_string(), Value::Brush(tint.into())),
        ])))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};
    use telescope_core::frame::PixelFormat;

    /// A graphics card that is gone.
    struct Gone;

    impl Scaler for Gone {
        fn rgb(&mut self, _frame: &Frame, _width: u32, _height: u32) -> Vec<u8> {
            panic!("the card is gone")
        }
    }

    #[test]
    fn a_start_opens_even_when_its_picture_cant_be_made() {
        let (tell, told) = channel();
        let mut opener = Opener::new(8, Box::new(Gone), move || { let _ = tell.send(()); });
        let frame = Frame::new(4, 2, PixelFormat::Rgba, vec![200; 32]);
        assert!(!opener.show(&frame, (8, 4), [10; 3]));
        told.recv().unwrap();
        assert!(opener.show(&frame, (8, 4), [10; 3]));
    }

    /// A graphics card that takes until the test says so.
    struct Slow(Receiver<()>);

    impl Scaler for Slow {
        fn rgb(&mut self, frame: &Frame, width: u32, height: u32) -> Vec<u8> {
            let _ = self.0.recv();
            vec![frame.data[0]; (width * height * 3) as usize]
        }
    }

    #[test]
    fn the_window_never_waits_for_the_picture_a_start_opens_onto() {
        const STAGE: i32 = 7;
        STAGES.with_borrow_mut(|s| s.insert(STAGE, Stage { size: (8, 6), opens: true, ..Default::default() }));
        let ((go, wait), (tell, told)) = (channel(), channel());
        let mut opener = Opener::new(STAGE, Box::new(Slow(wait)), move || { let _ = tell.send(()); });
        let frame = Frame::new(4, 2, PixelFormat::Rgba, vec![200; 32]);
        assert!(!opener.show(&frame, (8, 4), [10; 3]), "there is no picture before the card is done");
        assert!(!opener.show(&frame, (8, 4), [10; 3]));
        go.send(()).unwrap();
        told.recv().unwrap();
        assert!(opener.show(&frame, (8, 4), [10; 3]));
        let seen = STAGES.with_borrow_mut(|s| s.remove(&STAGE)).unwrap().picture.unwrap();
        assert_eq!((seen.data[0], seen.data[8 * 4 * 3]), (10, 200), "in the middle, with the ground round it");
        // The same picture isn't made twice
        drop(opener);
        assert!(told.recv().is_err());
    }
}
