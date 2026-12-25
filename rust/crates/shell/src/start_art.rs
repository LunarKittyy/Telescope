//! What a window's stage draws before a stream's picture and while it opens onto it (telescope_core::start, ui-kit's widgets/start.slint).

use slint::{ComponentHandle, VecModel};
use slint_interpreter::{ComponentInstance, Struct, Value};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use telescope_core::start::{self, raster::Canvas, Colour, Colours, Look, Moment, Picture, Shape, LIVE};

/// One stage (the card's, the pop-out's): what happened on it when, and what an opening works with.
#[derive(Default)]
struct Stage {
    marks: Vec<(f64, usize)>,
    now: f64,
    canvas: Canvas,
    /// The newest picture as it lies on the stage, only while an opening works on it.
    picture: Option<Picture>,
    size: (u32, u32),
    opens: Option<&'static Look>,
}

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
    STAGES.with_borrow(|s| s.get(&stage).filter(|s| s.opens.is_some() && s.size.0 > 0).map(|s| s.size))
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

/// Answers the kit's StartArt global in this window.
pub fn install(ui: &ComponentInstance) {
    let _ = ui.set_global_callback("StartArt", "layers", |args| {
        let look = if let Some(Value::String(id)) = args.first() { start::look(id) } else { None };
        let m = Moment { size: (160.0, 90.0), now: 0.0, marks: &[], still: true, colours: Colours::default(), through: false };
        Value::Number(look.map_or(0, |l| (l.draw)(&m).shapes.len()) as f64)
    });
    let weak = ui.as_weak();
    let _ = ui.set_global_callback("StartArt", "sample", move |args| {
        let scale = weak.upgrade().map_or(1.0, |ui| ui.window().scale_factor());
        Value::Image(sample(args, scale).unwrap_or_default())
    });
    let weak = ui.as_weak();
    let _ = ui.set_global_callback("StartArt", "scene", move |args| {
        let scale = weak.upgrade().map_or(1.0, |ui| ui.window().scale_factor());
        scene(args, scale).unwrap_or_else(|| Value::Struct(Struct::default()))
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

fn brush(c: Option<Colour>) -> Value {
    let c = c.unwrap_or(Colour([0; 3], 0.0));
    Value::Brush(slint::Color::from_argb_u8((c.1 * 255.0).round() as u8, c.0[0], c.0[1], c.0[2]).into())
}

fn colours(given: Option<&Value>, light: Option<&Value>) -> Option<Colours> {
    let Some(Value::Model(given)) = given else { return None };
    let given: Vec<Colour> = slint::Model::iter(given).map(colour_of).collect();
    let &[ground, ink, accent, warm, card, edge] = given.as_slice() else { return None };
    Some(Colours { ground, ink, accent, warm, card, edge, light: light == Some(&Value::Bool(true)) })
}

/// StartArt.sample(look, w, h, ms, colours, light): a small picture of a look, for where one is picked. Off is the picture's place left empty.
fn sample(args: &[Value], scale: f32) -> Option<slint::Image> {
    let [w, h] = [1, 2].map(|i| (number(args.get(i)) as f32 * scale).round() as u32);
    let (played, colours) = (number(args.get(3)) / 1000.0, colours(args.get(4), args.get(5))?);
    let Some(Value::String(id)) = args.first() else { return None };
    if w == 0 || h == 0 || w.max(h) > 2000 {
        return None;
    }
    let ground = colours.ground.0;
    let mut picture = Picture { width: w, height: h, data: [ground[0], ground[1], ground[2], 255].repeat((w * h) as usize) };
    if let Some(look) = start::look(id) {
        start::sample(look, (played >= 0.0).then_some(played), colours, &mut picture);
    }
    Some(slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&picture.data, w, h)))
}

/// StartArt.scene(stage, look, mark, ms, moving, w, h, colours, light, still): what lies on the stage now.
fn scene(args: &[Value], scale: f32) -> Option<Value> {
    let Some(Value::String(id)) = args.get(1) else { return None };
    let look = start::look(id)?;
    let (mark, moving) = (number(args.get(2)) as usize, args.get(4) == Some(&Value::Bool(true)));
    let size = (number(args.get(5)) as f32, number(args.get(6)) as f32);
    let colours = colours(args.get(7), args.get(8))?;
    let still = args.get(9) == Some(&Value::Bool(true)) || SOFTWARE.get();
    STAGES.with_borrow_mut(|stages| {
        let stage = stages.entry(number(args.first()) as i32).or_default();
        if moving {
            stage.now = number(args.get(3)) / 1000.0;
        }
        // What happened before this window looked is over
        let new = stage.marks.is_empty();
        if stage.marks.last().map_or(0, |m| m.1) != mark {
            stage.marks.push((if new && mark == LIVE { f64::MIN / 4.0 } else { stage.now }, mark));
        }
        let mut m = Moment { size, now: stage.now, marks: &stage.marks, still, colours, through: false };
        let open = m.passed(look.opens);
        let busy = moving && (mark > 0 && mark < LIVE || open > 0.0 && open < 1.0);
        stage.size = ((size.0 * scale).round() as u32, (size.1 * scale).round() as u32);
        stage.opens = (look.carry.is_some() && !still && busy).then_some(look);
        if stage.opens.is_none() {
            (stage.picture, stage.canvas) = (None, Canvas::default());
        }
        let seen = stage.picture.as_ref().filter(|p| open > 0.0 && (p.width, p.height) == stage.size).map(|picture| {
            m.size = (stage.size.0 as f32, stage.size.1 as f32);
            m.through = true;
            let mut picture = picture.clone();
            stage.canvas.paint(look, &m, "", &mut picture);
            slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&picture.data, picture.width, picture.height))
        });
        let drawn = if seen.is_some() { Default::default() } else { (look.draw)(&m) };
        let ((x, y), text, tint) = drawn.text.unwrap_or(((0.0, 0.0), 0.0, Colour([0; 3], 0.0)));
        let shapes: Vec<Value> = drawn.shapes.iter().map(shape).collect();
        Some(Value::Struct(Struct::from_iter([
            ("shapes".to_string(), Value::Model(slint::ModelRc::new(VecModel::from(shapes)))),
            ("carried".to_string(), Value::Bool(seen.is_some())),
            ("seen".to_string(), Value::Image(seen.unwrap_or_default())),
            ("open".to_string(), Value::Number(open as f64)),
            ("text-x".to_string(), Value::Number(x as f64)),
            ("text-y".to_string(), Value::Number(y as f64)),
            ("text-size".to_string(), Value::Number(text as f64)),
            ("text-color".to_string(), brush(Some(tint))),
        ])))
    })
}

fn shape(s: &Shape) -> Value {
    let (stroke, pen, round) = s.line.map_or((None, 0.0, false), |(c, w, r)| (Some(c), w, r));
    Value::Struct(Struct::from_iter([
        ("commands".to_string(), Value::String(s.path.svg().into())),
        ("fill".to_string(), brush(s.fill)),
        ("stroke".to_string(), brush(stroke)),
        ("pen".to_string(), Value::Number(pen as f64)),
        ("round".to_string(), Value::Bool(round)),
    ]))
}
