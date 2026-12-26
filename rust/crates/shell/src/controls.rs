//! Where the controls of a drawn window are, for scripts that point at them (`scenes --controls` and `scenes --play`).

use i_slint_core::accessibility::AccessibleStringProperty as Says;
use i_slint_core::item_tree::ItemRc;
use i_slint_core::items::AccessibleRole;
use i_slint_core::window::WindowInner;
use serde_json::{json, Value};
use std::ops::ControlFlow;

/// The components that count as areas (something to zoom to) though they aren't controls.
const AREAS: [&str; 2] = ["Card", "DialogFrame"];

/// One control or area. The rectangle is in logical pixels of the window it is in.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    /// Its English texts, whatever language it is shown in: more than one where a translation says two English texts alike.
    pub names: Vec<String>,
    pub role: String,
    /// The label as shown.
    pub text: String,
    pub value: String,
    /// The component it is made of and its id in the .slint file ("Button", "StreamCard::start").
    pub kind: String,
    pub id: String,
    /// 0 is the window itself, then its open popups from the bottom up.
    pub layer: usize,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Control {
    pub fn json(&self) -> Value {
        json!({"names": self.names, "role": self.role, "text": self.text, "value": self.value, "kind": self.kind, "id": self.id, "layer": self.layer,
               "enabled": self.enabled, "checked": self.checked, "rect": [self.x, self.y, self.width, self.height]})
    }
}

/// A role as scripts write it: "text-input" for TextInput.
fn role_name(role: AccessibleRole) -> String {
    let mut out = String::new();
    for (i, c) in format!("{role:?}").chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('-');
        }
        out.extend(c.to_lowercase());
    }
    out
}

fn read(item: &ItemRc, layer: usize) -> Option<Control> {
    let says = |what| item.accessible_string_property(what).map(|s| s.to_string()).unwrap_or_default();
    let role = item.accessible_role();
    let elements: Vec<(String, String)> = (0..item.element_count().unwrap_or(0))
        .flat_map(|i| item.element_type_names_and_ids(i).unwrap_or_default())
        .map(|(kind, id)| (kind.to_string(), id.to_string())).collect();
    let area = elements.iter().any(|(kind, _)| AREAS.contains(&kind.as_str()));
    if role == AccessibleRole::None && !area {
        return None;
    }
    let geometry = item.geometry();
    let (at, size) = (item.map_to_native_window(geometry.origin), geometry.size);
    if size.width < 1.0 || size.height < 1.0 {
        return None;
    }
    let (kind, id) = elements.first().cloned().unwrap_or_default();
    let text = says(Says::Label);
    let names = if area { vec![kind.clone()] } else if text.is_empty() { Vec::new() } else { telescope_core::i18n::english_texts(&text) };
    Some(Control {
        names, role: if area { "area".into() } else { role_name(role) }, text, value: says(Says::Value), kind, id, layer,
        enabled: says(Says::Enabled) != "false", checked: says(Says::Checked).parse().ok(),
        x: at.x, y: at.y, width: size.width, height: size.height,
    })
}

/// The window and the popups open over it, from the bottom up.
fn trees(window: &slint::Window) -> Vec<ItemRc> {
    let inner = WindowInner::from_pub(window);
    std::iter::once(inner.component()).chain(inner.active_popups().iter().map(|p| p.component.clone())).map(ItemRc::new_root).collect()
}

/// Works out where everything is, as reading the controls or drawing does.
pub(crate) fn lay_out(window: &slint::Window) {
    for tree in trees(window) {
        tree.visit_descendants(|item| {
            item.geometry();
            ControlFlow::<()>::Continue(())
        });
    }
}

/// Every control and area whose middle is in the window, in the order the window has them, then those of its open popups.
pub fn of(window: &slint::Window) -> Vec<Control> {
    let size = window.size().to_logical(window.scale_factor());
    let mut found = Vec::new();
    for (layer, tree) in trees(window).into_iter().enumerate() {
        tree.visit_descendants(|item| {
            if item.is_visible() {
                found.extend(read(item, layer));
            }
            ControlFlow::<()>::Continue(())
        });
    }
    let inside = |c: &Control| (0.0..size.width).contains(&(c.x + c.width / 2.0)) && (0.0..size.height).contains(&(c.y + c.height / 2.0));
    found.retain(|c| c.role == "area" || inside(c));
    // What a dialog lies on can't be seen or clicked
    let dialogs: Vec<Control> = found.iter().filter(|c| c.kind == "DialogFrame" && c.layer > 0).cloned().collect();
    let under = |c: &Control, d: &Control| {
        let (x, y) = (c.x + c.width / 2.0 - d.x, c.y + c.height / 2.0 - d.y);
        d.layer > c.layer && (0.0..d.width).contains(&x) && (0.0..d.height).contains(&y)
    };
    found.retain(|c| !dialogs.iter().any(|d| under(c, d)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_keeps_its_english_name_in_another_language() {
        i_slint_backend_testing::init_no_event_loop();
        let doc = r#"export component Probe inherits Window { width: 200px; height: 100px;
            Rectangle { x: 20px; y: 30px; width: 50px; height: 10px; accessible-role: button; accessible-label: "Hinzufügen"; } }"#;
        let ui = crate::compile::compile("probe.slint", doc, Vec::new(), "Probe").unwrap().create().unwrap();
        use slint_interpreter::ComponentHandle;
        ui.window().set_size(slint::LogicalSize::new(200.0, 100.0));
        let found = of(ui.window());
        let button = found.iter().find(|c| c.role == "button").expect("the button");
        assert_eq!((button.x, button.y, button.width, button.height), (20.0, 30.0, 50.0, 10.0));
        assert_eq!((button.text.as_str(), button.layer), ("Hinzufügen", 0));
        assert_eq!(role_name(AccessibleRole::TextInput), "text-input");
    }
}
