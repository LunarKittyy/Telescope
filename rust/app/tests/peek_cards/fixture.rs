use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use serde_json::{json, Map, Value as Json};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model};
use slint_interpreter::{ComponentInstance, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use telescope_core::event::Event;
use telescope_core::plugin::Plugin;
use telescope_core::testing::FakeHost;
use telescope_core::ui::{SlintSource, UiEvent};
use telescope_core::vision;
use telescope_effects::background::BackgroundPlugin;
use telescope_effects::framing::FramingPlugin;
use telescope_effects::notes::NotesPlugin;
use telescope_shell::slint_source::{from_json, parse_color};
use telescope_shell::offscreen;
pub(super) const WIDTH: f32 = 460.0;
pub(super) const HEIGHT: f32 = 760.0;

fn slint_type(value: &Json) -> &'static str {
    match value {
        Json::Bool(_) => "bool",
        Json::Number(_) => "float",
        Json::String(s) if s.len() == 7 && s.starts_with('#') && parse_color(s).is_some() => "color",
        Json::String(_) => "string",
        Json::Array(items) if items.iter().all(Json::is_string) => "[string]",
        Json::Array(_) => "[float]",
        _ => "string",
    }
}

type Said = Rc<RefCell<Vec<UiEvent>>>;

/// A card in a window with the bubbles' layer, its plugin behind it, and what the plugin tells the card carried across.
pub(super) struct Wrap {
    pub(super) plugin: Box<dyn Plugin>,
    pub(super) host: FakeHost,
    pub(super) w: ComponentInstance,
    said: Said,
    keys: Vec<String>,
    fed: usize,
    pictures: HashMap<String, usize>,
    held_at: Option<LogicalPosition>,
}

struct Kind {
    group: &'static str,
    /// Properties the plugin sets later and the card declares, with their Slint types
    extra: &'static [(&'static str, &'static str)],
    images: &'static [&'static str],
    callbacks: &'static [(&'static str, &'static str)],
}

const FRAMING: Kind = Kind {
    group: "vision",
    extra: &[("speed-dots", "[float]"), ("framing-clip", "[float]")],
    images: &["framing-picture"],
    callbacks: &[("framing-peek-open", "bool"), ("speed-peek-open", "bool"), ("framing-moved", "float"), ("speed-moved", "float"), ("switch-toggled-by-hand", "bool"), ("hand-toggled", "bool")],
};
const NOTES: Kind = Kind { group: "on_screen", extra: &[], images: &[], callbacks: &[("size-moved", "float"), ("text-edited", "string")] };
const BACKGROUND: Kind = Kind {
    group: "look",
    extra: &[("blur-peek", "string"), ("vision-text", "string"), ("vision-download", "bool")],
    images: &["blur-picture", "picture-thumb"],
    callbacks: &[("blur-moved", "float"), ("blur-peek-open", "bool"), ("mode-picked", "int")],
};

impl Wrap {
    fn new(mut plugin: Box<dyn Plugin>, mut host: FakeHost, kind: &Kind, top: f32, classic: bool) -> Wrap {
        offscreen::install();
        plugin.setup(&mut host);
        plugin.on_plugins_ready(&mut host);
        plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
        let card = plugin.card().expect("a card");
        let SlintSource::Text(source) = card.ui.source.clone() else { panic!("source text") };
        let props = card.ui.props.as_object().unwrap().clone();
        let mut declared: Vec<(String, &str)> = props.iter().map(|(k, v)| (k.clone(), slint_type(v))).collect();
        for (k, t) in kind.extra {
            if !declared.iter().any(|(d, _)| d == k) {
                declared.push((k.to_string(), t));
            }
        }
        let keys: Vec<String> = declared.iter().map(|(k, _)| k.clone()).collect();
        let mut text: String = declared.iter().map(|(k, t)| format!("    in-out property <{t}> {k};\n")).collect();
        for image in kind.images {
            text.push_str(&format!("    in-out property <image> {image};\n"));
        }
        let mut forwarded: String = declared.iter().map(|(k, _)| format!("{k}: root.{k}; ")).collect();
        for image in kind.images {
            forwarded.push_str(&format!("{image}: root.{image}; "));
        }
        for (name, ty) in kind.callbacks {
            text.push_str(&format!("    callback {name}({ty});\n"));
            forwarded.push_str(&format!("{name}(a) => {{ root.{name}(a); }} "));
        }
        let doc = format!(
            "import {{ Theme, WindowBox, TipLayer, PeekLayer, Peeks }} from \"@ui-kit/ui-kit.slint\";\nimport {{ {c} }} from \"plugin/card.slint\";\n\
             export {{ Theme, WindowBox, Peeks }}\n\
             export component W inherits Window {{\n    width: {WIDTH}px;\n    height: {HEIGHT}px;\n    background: Theme.ground;\n{text}\
             out property <length> card-h: card.height;\n\
             init => {{ WindowBox.width = self.width; WindowBox.height = self.height; }}\n    \
             card := {c} {{ x: 20px; y: {top}px; width: parent.width - 40px; hue: Theme.plugin-hue(\"{g}\"); {forwarded} }}\n    \
             TipLayer {{ }}\n    PeekLayer {{ }}\n}}",
            c = card.ui.component,
            g = kind.group
        );
        let definition = telescope_shell::compile::compile("wrapper.slint", &doc, vec![("plugin/card.slint".to_string(), source)], "W").unwrap_or_else(|e| panic!("{e}"));
        let w = definition.create().unwrap();
        w.set_global_property("Theme", "look", Value::Number(f64::from(u8::from(classic)))).unwrap();
        let said: Said = Rc::default();
        for (name, _) in kind.callbacks {
            let log = said.clone();
            let name = *name;
            w.set_callback(name, move |args| {
                log.borrow_mut().push(UiEvent { ui: "card".into(), callback: name.into(), args: args.iter().map(telescope_shell::slint_source::to_json).collect() });
                Value::Void
            })
            .unwrap();
        }
        w.show().unwrap();
        let mut wrap = Wrap { plugin, host, w, said, keys, fed: 0, pictures: HashMap::new(), held_at: None };
        // Everything the card was first given, then what the plugin said since
        let mut first: Map<String, Json> = props;
        wrap.hand_over(&mut first);
        wrap.feed();
        wrap
    }

    fn hand_over(&self, props: &mut Map<String, Json>) {
        for key in &self.keys {
            let Some(value) = props.get(key) else { continue };
            let slint = match (value, parse_color(value.as_str().unwrap_or(""))) {
                (Json::String(s), Some(c)) if s.starts_with('#') && s.len() == 7 => Value::Brush(slint::Brush::SolidColor(c)),
                _ => from_json(value),
            };
            self.w.set_property(key, slint).unwrap_or_else(|e| panic!("{key}: {e:?}"));
        }
    }

    /// What the plugin said to the card since the last time: properties and pictures.
    pub(super) fn feed(&mut self) {
        let mut update: Map<String, Json> = Map::new();
        for call in &self.host.calls[self.fed..] {
            if let Some(json) = call.strip_prefix("set_ui_props card ") {
                if let Ok(Json::Object(more)) = serde_json::from_str::<Json>(json) {
                    update.extend(more);
                }
            }
        }
        self.fed = self.host.calls.len();
        self.hand_over(&mut update);
        for ((ui, prop), frame) in &self.host.images {
            let id = Arc::as_ptr(&frame.data) as usize;
            if ui != "card" || self.pictures.get(prop) == Some(&id) {
                continue;
            }
            self.pictures.insert(prop.clone(), id);
            let image = slint::Image::from_rgba8(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&frame.data, frame.width, frame.height));
            self.w.set_property(prop, Value::Image(image)).unwrap();
        }
    }

    /// Replays what the card said to the plugin, then hands the card the result.
    fn pass_on(&mut self) {
        let said: Vec<UiEvent> = self.said.borrow_mut().drain(..).collect();
        for event in said {
            self.plugin.on_ui(&mut self.host, &event);
        }
        self.feed();
        offscreen::pump();
    }

    pub(super) fn event(&mut self, event: Event) {
        self.plugin.on_event(&mut self.host, &event);
        self.feed();
    }

    pub(super) fn fire(&mut self, token: &str, times: usize) {
        let owner = self.plugin.info().name;
        for _ in 0..times {
            self.event(Event::TimerFired { owner: owner.clone(), token: token.into() });
        }
    }

    pub(super) fn draw(&self) -> offscreen::Picture {
        offscreen::draw(self.w.window(), WIDTH, HEIGHT, 1.0).expect("a picture")
    }

    fn slider(&self, label: &str) -> ElementHandle {
        ElementHandle::find_by_accessible_label(&self.w, label).find(|e| e.accessible_role() == Some(AccessibleRole::Slider)).unwrap_or_else(|| panic!("no slider {label}"))
    }

    pub(super) fn hold(&mut self, label: &str) {
        self.hold_at(label, 0.5);
    }

    /// Presses the slider this far (0 to 1) along its track and keeps the button down.
    pub(super) fn hold_at(&mut self, label: &str, along: f32) {
        self.draw();
        let e = self.slider(label);
        let (p, s) = (e.absolute_position(), e.size());
        let position = LogicalPosition::new(p.x + HANDLE_INSET + along * (s.width - 2.0 * HANDLE_INSET), p.y + s.height / 2.0);
        self.held_at = Some(position);
        self.w.window().dispatch_event(WindowEvent::PointerMoved { position });
        self.w.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        self.draw();
        // A press on the track of a slider with a default waits out the double-click interval before it lands
        offscreen::skip(std::time::Duration::from_millis(400));
        self.draw();
        self.pass_on();
        self.draw();
    }

    pub(super) fn let_go(&mut self) {
        let position = self.held_at.take().expect("something is held");
        self.w.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        self.draw();
        self.pass_on();
        self.draw();
    }

    pub(super) fn up(&self) -> bool {
        matches!(self.w.get_global_property("Peeks", "shown"), Ok(Value::Bool(true)))
    }

    pub(super) fn peek_kind(&self) -> String {
        match self.w.get_global_property("Peeks", "kind") {
            Ok(Value::String(s)) => s.to_string(),
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn peek_numbers(&self) -> Vec<f64> {
        match self.w.get_global_property("Peeks", "values") {
            Ok(Value::Model(m)) => (0..m.row_count()).map(|i| match m.row_data(i) {
                Some(Value::Number(n)) => n,
                other => panic!("{other:?}"),
            }).collect(),
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn peek_picture(&self) -> (u32, u32) {
        match self.w.get_global_property("Peeks", "picture") {
            Ok(Value::Image(i)) => (i.size().width, i.size().height),
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn peek_text(&self) -> String {
        match self.w.get_global_property("Peeks", "text") {
            Ok(Value::String(s)) => s.to_string(),
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn card_height(&self) -> f64 {
        match self.w.get_property("card-h") {
            Ok(Value::Number(n)) => n,
            other => panic!("{other:?}"),
        }
    }

    pub(super) fn said_names(&self) -> Vec<String> {
        self.host.calls.iter().filter(|c| c.starts_with("schedule ")).cloned().collect()
    }
}

/// Where the handle's centre runs from: half the handle's width in from the track's end.
const HANDLE_INSET: f32 = 7.0;

pub(super) fn framing(top: f32, classic: bool) -> Wrap {
    framing_stepping(top, classic, 0.033)
}

/// The same, with each look at the clock this many seconds on.
pub(super) fn framing_stepping(top: f32, classic: bool, step: f64) -> Wrap {
    let mut host = FakeHost::new();
    host.focused = Some("phone".into());
    host.vision = Some(vision::READY.into());
    host.aspect = 16.0 / 9.0;
    // Every look at the clock is a step of 33 ms on, so ticks run time forward without the test steering it
    let now = Arc::new(std::sync::Mutex::new(10.0f64));
    let mut plugin = FramingPlugin::with_clock(move || {
        let mut t = now.lock().unwrap();
        *t += step;
        *t
    });
    plugin.set_config(&json!({"on": false})).unwrap();
    Wrap::new(Box::new(plugin), host, &FRAMING, top, classic)
}

pub(super) fn notes(top: f32, classic: bool) -> Wrap {
    Wrap::new(Box::new(NotesPlugin::new()), FakeHost::new(), &NOTES, top, classic)
}

pub(super) fn background(top: f32, classic: bool) -> Wrap {
    let mut host = FakeHost::new();
    host.vision = Some(vision::READY.into());
    let mut plugin = BackgroundPlugin::new();
    plugin.set_config(&json!({"mode": "blur"})).unwrap();
    Wrap::new(Box::new(plugin), host, &BACKGROUND, top, classic)
}

