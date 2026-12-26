//! A name a person typed or a phone gave itself can always be read whole: where it's cut short, a tooltip says it.
use crate::plugin_removal::every_plugin_on;
use crate::rig::Rig;
use crate::stand_ins::OneCamera;

use i_slint_backend_testing::ElementHandle;
use serde_json::json;
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalPosition};
use std::sync::Arc;
use telescope_shell::plugins::{in_order, ORDER};

/// As long as each may be: 64 characters for a phone, 40 for a preset or a layout.
const PHONE: &str = "MMMMMMMM phone on the kitchen shelf next to the window and lamp ";
const PRESET: &str = "WWWWWWWW calls with the BIG LAMP, DESK";
const LAYOUT: &str = "MMMMMMMM side by side with the BIG SHELF";

fn long_name(id: &str) -> String {
    let name = format!("{PHONE}{id}");
    name[name.len() - 64..].trim().to_string()
}

fn window(name: &str) -> Rig {
    let phone = |id: &str| json!({"id": id, "name": long_name(id), "token": "t", "ips": ["10.0.0.2"], "cert_sha256": "ab".repeat(32)});
    let tile = |id: &str, x: f64| json!({"source_id": id, "name": phone(id)["name"], "x": x, "y": 0.2, "w": 0.4, "h": 0.4, "radius": 0});
    let layout = json!({"name": LAYOUT, "tiles": [tile("pixel", 0.0), tile("oneplus", 0.5)]});
    let seed = json!({"version": 3, "plugins": {"on": ORDER}, "selected_device": "pixel",
        "cameras": [{"source": "pixel", "output": 0, "name": phone("pixel")["name"]}, {"source": "oneplus", "name": phone("oneplus")["name"]}, {"source": "third", "output": 1, "name": phone("third")["name"]}],
        "devices": {"pixel": {"plugin_configs": {"presets": {"in_use": PRESET, "presets": [{"name": PRESET, "transforms": {"zoom": 1.4}}]}}}},
        "plugin_configs": {"connection": {"phones": [phone("pixel"), phone("oneplus"), phone("third")], "selected_phone": "pixel"},
            "composite": {"on": true, "layout": layout, "layouts": [layout]}}});
    let r = Rig::seeded_on_bus(name, seed, |link, bus| {
        link.pair("third", "Third");
        ["pixel", "oneplus", "third"].iter().for_each(|id| link.rename(id, &long_name(id)));
        in_order(every_plugin_on(bus, Arc::new(OneCamera), link.clone()))
    });
    r.w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    r.w.ui.show().unwrap();
    r.pump();
    r
}

/// What the tooltip says with the pointer resting there, "" for none.
fn tip(r: &Rig, position: LogicalPosition) -> String {
    r.w.ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(1.0, 1.0) });
    r.tick(500);
    r.w.ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    (0..20).for_each(|_| r.tick(100));
    let get = |name: &str| r.w.ui.get_global_property("Tips", name).unwrap();
    match (get("shown"), get("says"), get("detail")) {
        (slint_interpreter::Value::Bool(true), slint_interpreter::Value::String(says), slint_interpreter::Value::String(detail)) => format!("{says}\n{detail}"),
        _ => String::new(),
    }
}

/// The tooltip over the first piece of the window with this id.
fn tip_over(r: &Rig, id: &str) -> String {
    let e = ElementHandle::find_by_element_id(&r.w.ui, id).find(|e| e.size().width > 0.0 && e.size().height > 0.0).unwrap_or_else(|| panic!("no {id}"));
    let (at, size) = (e.absolute_position(), e.size());
    tip(r, LogicalPosition::new(at.x + size.width * 0.3, at.y + size.height / 2.0))
}

#[test]
fn a_name_that_is_cut_short_is_whole_in_a_tooltip() {
    let r = window("long-names");
    let phone = long_name("pixel");
    assert!(tip_over(&r, "PresetsHeader::button").starts_with(PRESET));
    r.start();
    r.last_worker().says("ok", "Streaming");
    r.pump();
    // The first tile is One picture's; the next is a stream of its own
    let tile = ElementHandle::find_by_element_id(&r.w.ui, "StreamTile::stream-name").nth(1).unwrap();
    let (at, size) = (tile.absolute_position(), tile.size());
    assert_eq!(tip(&r, LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)), format!("{phone}\n"), "the big tile of a stream");
    r.w.switch_from_bar("name_tag", true);
    r.skip(500);
    r.w.ui.invoke("open-whats-on", &[]).unwrap();
    r.skip(500);
    assert_eq!(tip_over(&r, "OnHeading::words"), format!("{phone}\n"), "the camera over the active cards");
    r.w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
    r.skip(600);
    r.w.open_cameras();
    r.skip(600);
    assert_eq!(tip_over(&r, "PlaceTile::camera-name"), format!("{phone}\n"), "a camera of One picture in the Cameras window");
    r.w.open_picture_editor();
    r.skip(600);
    assert_eq!(tip_over(&r, "LayoutLine::layout-name"), format!("{LAYOUT}\n"), "a saved layout");
}
