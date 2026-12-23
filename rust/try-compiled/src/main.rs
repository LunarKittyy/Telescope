//! try-compiled compiled|interpreted WINDOW STATE.json OUT: draws a dumped window in the state it was dumped in and prints what that took.
//! STATE.json is {"size": [w, h], "properties": {...}, "globals": {"Theme": {...}}, "clicks": [[x, y], ...]}.

mod json;
#[allow(warnings)]
mod windows {
    include!(concat!(env!("OUT_DIR"), "/windows.rs"));
}

use serde_json::{json, Value};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PointerEventButton, WindowAdapter, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, Rgb8Pixel};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

thread_local!(static NOW: Cell<Duration> = const { Cell::new(Duration::from_secs(1)) });

struct Screen(Rc<MinimalSoftwareWindow>);

impl Platform for Screen {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
    fn duration_since_start(&self) -> Duration {
        NOW.get()
    }
}

/// Memory that is this process's own, in MB, without the program's file.
fn anon() -> f64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines().find(|l| l.starts_with("RssAnon")).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
}

/// All of this process that is in memory, the program's file included.
fn all_mb() -> f64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    text.lines().find(|l| l.starts_with("VmRSS")).and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
}

thread_local!(static AT_START: Cell<f64> = const { Cell::new(0.0) });

fn ms(since: Instant) -> f64 {
    (since.elapsed().as_secs_f64() * 1e5).round() / 100.0
}

/// Time goes on in steps until every animation is over.
fn settle() {
    for _ in 0..40 {
        NOW.set(NOW.get() + Duration::from_millis(50));
        slint::platform::update_timers_and_animations();
    }
}

struct Drawn {
    pixels: Vec<Rgb8Pixel>,
    size: (u32, u32),
}

impl Drawn {
    fn draw(&mut self, window: &MinimalSoftwareWindow) {
        window.request_redraw();
        window.draw_if_needed(|r| {
            r.render(&mut self.pixels, self.size.0 as usize);
        });
    }

    fn save(&self, path: &str) {
        let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path).unwrap()), self.size.0, self.size.1);
        e.set_color(png::ColorType::Rgb);
        let bytes: Vec<u8> = self.pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
        e.write_header().unwrap().write_image_data(&bytes).unwrap();
    }
}

fn run<C: ComponentHandle>(window: &Rc<MinimalSoftwareWindow>, state: &Value, out: &str, make: impl FnOnce() -> C, set: impl Fn(&C, &str, &str, &Value) -> bool) -> Value {
    let before = AT_START.get();
    let t = Instant::now();
    let ui = make();
    let made = ms(t);
    let made_mb = anon();
    let t = Instant::now();
    let mut unset = Vec::new();
    for (global, values) in state["globals"].as_object().into_iter().flatten() {
        for (name, value) in values.as_object().into_iter().flatten() {
            if !set(&ui, global, name, value) {
                unset.push(format!("{global}.{name}"));
            }
        }
    }
    for (name, value) in state["properties"].as_object().into_iter().flatten() {
        if !set(&ui, "", name, value) {
            unset.push(name.clone());
        }
    }
    let set_ms = ms(t);
    let side = |i: usize| state["size"][i].as_f64().unwrap() as u32;
    let mut drawn = Drawn { pixels: vec![Rgb8Pixel::default(); (side(0) * side(1)) as usize], size: (side(0), side(1)) };
    window.set_size(PhysicalSize::new(side(0), side(1)));
    ui.show().unwrap();
    let t = Instant::now();
    drawn.draw(window);
    let first_paint = ms(t);
    settle();
    drawn.draw(window);
    drawn.save(&format!("{out}.png"));
    let (painted_mb, rss) = (anon(), all_mb());
    let mut clicks = Vec::new();
    for (i, at) in state["clicks"].as_array().into_iter().flatten().enumerate() {
        let position = LogicalPosition::new(at[0].as_f64().unwrap() as f32, at[1].as_f64().unwrap() as f32);
        // The median of eleven, an odd number, so a switch ends up changed
        let mut took: Vec<f64> = (0..11).map(|_| {
            window.dispatch_event(WindowEvent::PointerMoved { position });
            let t = Instant::now();
            window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
            window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
            NOW.set(NOW.get() + Duration::from_millis(16));
            slint::platform::update_timers_and_animations();
            window.draw_if_needed(|r| {
                r.render(&mut drawn.pixels, drawn.size.0 as usize);
            });
            let took = ms(t);
            settle();
            took
        }).collect();
        took.sort_by(f64::total_cmp);
        drawn.draw(window);
        drawn.save(&format!("{out}-click{i}.png"));
        clicks.push(took[5]);
    }
    json!({"made_ms": made, "set_ms": set_ms, "first_paint_ms": first_paint, "clicks_ms": clicks, "before_mb": before, "made_mb": made_mb - before, "painted_mb": painted_mb - before, "all_mb": rss, "unset": unset})
}

macro_rules! compiled {
    ($name:ident, $component:ident, $window:expr, $state:expr, $out:expr) => {
        run(&$window, &$state, &$out, || {
            let ui = windows::$name::$component::new().unwrap();
            // Chosen once a window exists, as the texts come with it
            #[cfg(feature = "languages")]
            slint::select_bundled_translation($state["language"].as_str().unwrap_or("en")).unwrap();
            ui
        }, |ui, global, name, value| windows::$name::set(ui, global, name, value))
    };
}

fn main() {
    let [_, how, name, state, out] = std::env::args().collect::<Vec<_>>().try_into().expect("compiled|interpreted WINDOW STATE OUT");
    AT_START.set(anon());
    let state: Value = serde_json::from_str(&std::fs::read_to_string(state).unwrap()).unwrap();
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(Screen(window.clone()))).unwrap();
    let told: Value = match (how.as_str(), name.as_str()) {
        #[cfg(feature = "popout")]
        ("compiled", "popout") => compiled!(popout, PreviewPopout, window, state, out),
        #[cfg(feature = "list")]
        ("compiled", "list") => compiled!(list, ListWindow, window, state, out),
        #[cfg(feature = "settings")]
        ("compiled", "settings") => compiled!(settings, TelescopeSettings, window, state, out),
        #[cfg(feature = "window")]
        ("compiled", "window") => compiled!(window, TelescopeWindow, window, state, out),
        #[cfg(feature = "all")]
        ("compiled", "all") => compiled!(all, TelescopeWindow, window, state, out),
        #[cfg(feature = "interpreter")]
        ("interpreted", _) => interpreted::run_it(&window, &name, &state, &out),
        _ => panic!("{how} {name} isn't built in"),
    };
    println!("{}", json!({"how": how, "window": name, "out": out, "took": told}));
}

#[cfg(feature = "interpreter")]
mod interpreted {
    use super::*;
    use slint_interpreter::{Compiler, ComponentInstance, DefaultTranslationContext, Struct, Value as V};
    use std::path::PathBuf;

    fn value(v: &Value) -> V {
        match v {
            Value::Bool(b) => V::Bool(*b),
            Value::Number(n) => V::Number(n.as_f64().unwrap()),
            Value::String(s) => V::String(s.as_str().into()),
            Value::Array(all) => V::Model(slint::ModelRc::new(slint::VecModel::from(all.iter().map(value).collect::<Vec<_>>()))),
            Value::Object(o) if o.contains_key("$brush") => V::Brush(json::colour(v).into()),
            Value::Object(o) if o.contains_key("$image") => V::Image(Default::default()),
            Value::Object(o) if o.contains_key("$enum") => V::EnumerationValue(v["$enum"][0].as_str().unwrap().into(), v["$enum"][1].as_str().unwrap().into()),
            Value::Object(o) => V::Struct(o.iter().map(|(k, v)| (k.clone(), value(v))).collect::<Struct>()),
            Value::Null => V::Void,
        }
    }

    pub fn run_it(window: &Rc<MinimalSoftwareWindow>, name: &str, state: &Value, out: &str) -> Value {
        let (file, component) = match name {
            "popout" => ("popout", "PreviewPopout"),
            "list" => ("list", "ListWindow"),
            "settings" => ("settings", "TelescopeSettings"),
            _ => ("window", "TelescopeWindow"),
        };
        let here = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        // A dump in another language has its texts and the kit's already translated
        let dump = here.join("dumps").join(state["dump"].as_str().unwrap_or(name));
        let kit = if dump.join("ui-kit").exists() { dump.join("ui-kit") } else { here.join("../crates/ui-kit/ui") };
        let mut compiler = Compiler::default();
        compiler.set_include_paths(vec![kit.join("menus")]);
        compiler.set_library_paths([("ui-kit".to_string(), kit)].into_iter().collect());
        compiler.set_default_translation_context(DefaultTranslationContext::None);
        let t = Instant::now();
        let path = dump.join(format!("{file}.slint"));
        let mut work = std::pin::pin!(compiler.build_from_path(path));
        let result = loop {
            if let std::task::Poll::Ready(r) = work.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
                break r;
            }
        };
        let compile = ms(t);
        for d in result.diagnostics().filter(|d| d.level() == slint_interpreter::DiagnosticLevel::Error) {
            println!("{d}");
        }
        let definition = result.component(component).expect("the window");
        let mut told = run(window, state, out, || definition.create().unwrap(), |ui: &ComponentInstance, global, name, v| {
            if global.is_empty() { ui.set_property(name, value(v)).is_ok() } else { ui.set_global_property(global, name, value(v)).is_ok() }
        });
        told["compile_ms"] = json!(compile);
        told
    }
}
