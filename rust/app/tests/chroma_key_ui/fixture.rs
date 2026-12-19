use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use serde_json::{json, Map, Value as Json};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use slint_interpreter::{ComponentInstance, Value};
use std::cell::RefCell;
use std::rc::Rc;
use telescope_core::event::Event;
use telescope_core::plugin::Plugin;
use telescope_core::testing::FakeHost;
use telescope_core::ui::{SlintSource, UiEvent};
use telescope_effects::chroma_key::ChromaKeyPlugin;
use telescope_shell::slint_source::{from_json, parse_color};
use telescope_shell::{input, offscreen};
pub(super) const WIDTH: f32 = 460.0;
pub(super) const HEIGHT: f32 = 700.0;
pub(super) const LABEL: &str = "Colour behind you";

/// The Slint type a card property of this JSON value gets in the wrapper that forwards them.
fn slint_type(key: &str, value: &Json) -> &'static str {
    match value {
        Json::Bool(_) => "bool",
        Json::Number(_) => "float",
        Json::String(_) if key == "colour-hex" => "string",
        Json::String(s) if s.len() == 7 && s.starts_with('#') && parse_color(s).is_some() => "color",
        Json::String(_) => "string",
        Json::Array(items) if key == "channel-value" => {
            let _ = items;
            "[int]"
        }
        Json::Array(items) if items.iter().all(Json::is_string) => "[string]",
        Json::Array(_) => "[float]",
        _ => "string",
    }
}

type Moves = Rc<RefCell<Vec<UiEvent>>>;

pub(super) struct Rig {
    pub(super) plugin: ChromaKeyPlugin,
    pub(super) host: FakeHost,
    pub(super) w: ComponentInstance,
    /// What the card said to the plugin, in order
    pub(super) said: Moves,
    keys: Vec<String>,
}

impl Rig {
    /// The card `top` pixels down a window, in the look `classic` says.
    pub(super) fn new(top: f32, classic: bool) -> Rig {
        offscreen::install();
        let (mut plugin, mut host) = (ChromaKeyPlugin::new(), FakeHost::new());
        plugin.setup(&mut host);
        plugin.set_config(&json!({"on": true})).unwrap();
        plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
        let card = plugin.card().expect("a card");
        let SlintSource::Text(source) = card.ui.source.clone() else { panic!("source text") };
        let props = card.ui.props.as_object().unwrap().clone();
        let keys: Vec<String> = props.keys().cloned().collect();
        let declared: String = props.iter().map(|(k, v)| format!("    in-out property <{}> {k};\n", slint_type(k, v))).collect();
        let forwarded: String = keys.iter().map(|k| format!("{k}: root.{k}; ")).collect();
        let doc = format!(
            "import {{ Theme, WindowBox, BubbleSpot }} from \"@ui-kit/ui-kit.slint\";\nimport {{ {c} }} from \"plugin/card.slint\";\n\
             export {{ Theme, WindowBox, BubbleSpot }}\n\
             export component W inherits Window {{\n    width: {WIDTH}px;\n    height: {HEIGHT}px;\n    background: Theme.ground;\n{declared}\
             callback colour-moved(float, float, float);\n    callback hex-typed(string);\n    callback channel-typed(int, string);\n    callback pipette-clicked();\n    \
             init => {{ WindowBox.width = self.width; WindowBox.height = self.height; }}\n    \
             changed width => {{ WindowBox.width = self.width; }}\n    changed height => {{ WindowBox.height = self.height; }}\n    \
             {c} {{ x: 20px; y: {top}px; width: parent.width - 40px; hue: Theme.plugin-hue(\"look\"); {forwarded}\
             colour-moved(h, s, v) => {{ root.colour-moved(h, s, v); }} hex-typed(t) => {{ root.hex-typed(t); }} \
             channel-typed(i, t) => {{ root.channel-typed(i, t); }} pipette-clicked => {{ root.pipette-clicked(); }} }}\n}}",
            c = card.ui.component
        );
        let definition = telescope_shell::compile::compile("wrapper.slint", &doc, vec![("plugin/card.slint".to_string(), source)], "W").unwrap_or_else(|e| panic!("{e}"));
        let w = definition.create().unwrap();
        w.set_global_property("Theme", "look", Value::Number(f64::from(u8::from(classic)))).unwrap();
        let said: Moves = Rc::new(RefCell::new(Vec::new()));
        for name in ["colour-moved", "hex-typed", "channel-typed", "pipette-clicked"] {
            let log = said.clone();
            w.set_callback(name, move |args| {
                log.borrow_mut().push(UiEvent { ui: "card".into(), callback: name.into(), args: args.iter().map(telescope_shell::slint_source::to_json).collect() });
                Value::Void
            })
            .unwrap();
        }
        w.show().unwrap();
        let rig = Rig { plugin, host, w, said, keys };
        rig.feed();
        rig
    }

    /// Hands the card what the plugin told it: its first props, then each later update.
    fn feed(&self) {
        let mut props: Map<String, Json> = self.plugin_props();
        for call in &self.host.calls {
            if let Some(json) = call.strip_prefix("set_ui_props card ") {
                if let Ok(Json::Object(update)) = serde_json::from_str::<Json>(json) {
                    props.extend(update);
                }
            }
        }
        for key in &self.keys {
            let Some(value) = props.get(key) else { continue };
            let slint = match (value, parse_color(value.as_str().unwrap_or(""))) {
                (Json::String(s), Some(c)) if s.starts_with('#') && s.len() == 7 && key != "colour-hex" => Value::Brush(slint::Brush::SolidColor(c)),
                _ => from_json(value),
            };
            self.w.set_property(key, slint).unwrap();
        }
    }

    fn plugin_props(&self) -> Map<String, Json> {
        let mut plugin = ChromaKeyPlugin::new();
        plugin.set_config(&self.plugin.get_config()).unwrap();
        plugin.card().unwrap().ui.props.as_object().unwrap().clone()
    }

    /// Replays what the card said to the plugin, then hands the card the result.
    pub(super) fn pass_on(&mut self) {
        let said: Vec<UiEvent> = self.said.borrow_mut().drain(..).collect();
        for event in said {
            self.plugin.on_ui(&mut self.host, &event);
        }
        self.feed();
    }

    pub(super) fn draw(&self) -> offscreen::Picture {
        offscreen::draw(self.w.window(), WIDTH, HEIGHT, 1.0).expect("a picture")
    }

    pub(super) fn swatch(&self) -> ElementHandle {
        self.find(LABEL, AccessibleRole::Button)
    }

    pub(super) fn find(&self, label: &str, role: AccessibleRole) -> ElementHandle {
        ElementHandle::find_by_accessible_label(&self.w, label).find(|e| e.accessible_role() == Some(role)).unwrap_or_else(|| panic!("no {label} ({role:?})"))
    }

    pub(super) fn bubble(&self) -> Option<ElementHandle> {
        ElementHandle::find_by_accessible_label(&self.w, LABEL).find(|e| e.accessible_role() == Some(AccessibleRole::Groupbox))
    }

    pub(super) fn press(&self, x: f32, y: f32) {
        let position = LogicalPosition::new(x, y);
        self.w.window().dispatch_event(WindowEvent::PointerMoved { position });
        input::pressed_at(&self.w, position);
        self.w.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    }

    pub(super) fn release(&self, x: f32, y: f32) {
        self.w.window().dispatch_event(WindowEvent::PointerReleased { position: LogicalPosition::new(x, y), button: PointerEventButton::Left });
    }

    pub(super) fn click(&self, x: f32, y: f32) {
        self.press(x, y);
        self.release(x, y);
        self.draw();
        // A bubble fades out before it goes
        offscreen::skip(std::time::Duration::from_millis(300));
        self.draw();
    }

    pub(super) fn click_on(&self, e: &ElementHandle) {
        let (p, s) = (e.absolute_position(), e.size());
        self.click(p.x + s.width / 2.0, p.y + s.height / 2.0);
    }

    pub(super) fn key(&self, key: Key) {
        let text = slint::SharedString::from(key);
        self.w.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        self.w.window().dispatch_event(WindowEvent::KeyReleased { text });
        self.draw();
        // A bubble fades out before it goes
        offscreen::skip(std::time::Duration::from_millis(300));
        self.draw();
    }

    pub(super) fn open(&self) {
        self.draw();
        self.click_on(&self.swatch());
        assert!(self.bubble().is_some(), "a click on the swatch opens the bubble");
    }

    pub(super) fn colour(&self) -> Json {
        self.plugin.get_config()["colour"].clone()
    }
}

