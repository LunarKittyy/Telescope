// The Presets menu in the real window, clicked with pointer events: save, load and update take effect, and so does what the Presets window does.
use i_slint_backend_testing::ElementHandle;
use serde_json::{json, Value};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo};
use telescope_shell::window;

/// A plugin with one setting that presets save and load.
struct Dial(Arc<Mutex<i64>>);

impl Plugin for Dial {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "dial".into(), title: "Dial".into(), in_presets: true, ..Default::default() }
    }
    fn get_config(&self) -> Value {
        json!({"level": *self.0.lock().unwrap()})
    }
    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        *self.0.lock().unwrap() = cfg.get("level").and_then(Value::as_i64).unwrap_or(0);
        Ok(())
    }
}

fn click_at(w: &Rc<window::Window>, x: f32, y: f32) {
    let window = w.ui.window();
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    w.process();
    telescope_shell::offscreen::pump();
}

fn labelled(w: &window::Window, label: &str) -> Vec<ElementHandle> {
    ElementHandle::find_by_accessible_label(&w.ui, label).collect()
}

/// Where the menu's top left is, since its elements report their place inside it: 6px under the Presets button.
fn popup_origin(w: &Rc<window::Window>) -> (f32, f32) {
    let button = labelled(w, "Presets").into_iter().find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)).unwrap();
    let (p, s) = (button.absolute_position(), button.size());
    (p.x, p.y + s.height + 6.0)
}

/// Clicks the nth element with this label at its centre, like a mouse would; origin is where its pop-up starts.
fn press_in(w: &Rc<window::Window>, label: &str, nth: usize, origin: (f32, f32)) {
    telescope_shell::offscreen::draw(w.ui.window(), 1300.0, 900.0, 1.0);
    let all = labelled(w, label);
    let e = all.get(nth).unwrap_or_else(|| panic!("nothing named {label} #{nth}"));
    let (p, s) = (e.absolute_position(), e.size());
    click_at(w, origin.0 + p.x + s.width / 2.0, origin.1 + p.y + s.height / 2.0);
}

fn open_menu(w: &Rc<window::Window>) {
    press_in(w, "Presets", 0, (0.0, 0.0));
}

fn menu_row(w: &Rc<window::Window>, label: &str) {
    press_in(w, label, 0, popup_origin(w));
    // The menu eases out after a pick, and a prompt eases in
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
}

/// One frame's worth of rest for what eases in or out.
fn rest(w: &Rc<window::Window>) {
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
}

#[test]
fn the_menu_loads_updates_and_edits_a_preset_by_clicking() {
    let (w, level) = many_presets(1);
    *level.lock().unwrap() = 9;
    open_menu(&w);
    menu_row(&w, "Preset 1");
    assert_eq!(*level.lock().unwrap(), 3, "clicking the preset loads it");

    // Changed by hand: the button says so once the settings are saved, and Update puts it in the preset
    *level.lock().unwrap() = 5;
    assert!(w.state.borrow_mut().save_now());
    w.process();
    let button = labelled(&w, "Presets").into_iter().find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)).unwrap();
    assert_eq!(button.accessible_value().as_deref(), Some("Preset 1, changed"));
    open_menu(&w);
    menu_row(&w, "Update Preset 1");
    assert_eq!(labelled(&w, "Presets")[0].accessible_value().as_deref(), Some("Preset 1"));
    *level.lock().unwrap() = 1;
    open_menu(&w);
    menu_row(&w, "Preset 1");
    assert_eq!(*level.lock().unwrap(), 5);

    // The window: rename in place, delete and undo
    open_menu(&w);
    menu_row(&w, "Edit presets");
    press_in(&w, "Rename", 0, (0.0, 0.0));
    for c in "Desk".chars() {
        key(&w, c.to_string());
    }
    key(&w, "\n");
    rest(&w);
    assert!(!labelled(&w, "Desk").is_empty() && labelled(&w, "Preset 1").is_empty(), "the preset has its new name");
    press_in(&w, "Delete", 0, (0.0, 0.0));
    assert!(labelled(&w, "Delete").is_empty());
    press_in(&w, "Undo delete", 0, (0.0, 0.0));
    press_in(&w, "Delete", 0, (0.0, 0.0));
    press_in(&w, "Done", 0, (0.0, 0.0));
    rest(&w);
    open_menu(&w);
    assert!(labelled(&w, "Desk").is_empty(), "the preset is gone");
}

/// The keys alone: pick, move, switch a card off, rename, delete.
#[test]
fn the_window_works_with_the_keyboard() {
    use slint::platform::Key;
    let (w, _) = many_presets(3);
    let press = |k: slint::SharedString| telescope_shell::walk::press(&w.ui, k);
    let names = || w.state.borrow().plugin_config("presets").unwrap()["presets"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    tab_to_the_button(&w);
    press(Key::Return.into());
    press(Key::End.into());
    press(Key::Return.into());
    rest(&w);
    assert_eq!(focused(&w), "Preset 3", "the window opens on the one in use");
    press(Key::UpArrow.into());
    assert_eq!(focused(&w), "Preset 2");
    w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: Key::Alt.into() });
    press(Key::UpArrow.into());
    w.ui.window().dispatch_event(WindowEvent::KeyReleased { text: Key::Alt.into() });
    assert_eq!((names(), focused(&w)), (vec!["Preset 2".to_string(), "Preset 1".into(), "Preset 3".into()], "Preset 2".into()));
    press(Key::F2.into());
    for c in "Desk".chars() {
        key(&w, c.to_string());
    }
    press(Key::Return.into());
    rest(&w);
    assert_eq!((names()[0].as_str(), focused(&w).as_str()), ("Desk", "Desk"), "renamed, and the list has the keys again");
    // Every control in it can be reached, and Tab stays in the window
    let mut stops = Vec::new();
    for _ in 0..12 {
        press(Key::Tab.into());
        stops.push(focused(&w));
    }
    for want in ["Save as new", "Update", "Rename", "Copy", "Delete", "Dial: Saved", "Done", "Desk"] {
        assert!(stops.iter().any(|s| s == want), "{want} is no stop: {stops:?}");
    }
    while focused(&w) != "Desk" {
        press(Key::Tab.into());
    }
    press(Key::Delete.into());
    assert_eq!(names(), ["Preset 1", "Preset 3"]);
    press(Key::Escape.into());
    rest(&w);
    assert_eq!(names(), ["Preset 1", "Preset 3"]);
}

/// A name typed after Save as new is kept by Done, and Update and its Undo share a button that keeps the keys.
#[test]
fn done_keeps_a_typed_name_and_an_update_can_be_undone() {
    use slint::platform::Key;
    let (w, level) = many_presets(2);
    let presets = || w.state.borrow().plugin_config("presets").unwrap();
    open_menu(&w);
    menu_row(&w, "Edit presets");
    press_in(&w, "Save as new", 0, (0.0, 0.0));
    rest(&w);
    for c in "Evening".chars() {
        key(&w, c.to_string());
    }
    press_in(&w, "Done", 0, (0.0, 0.0));
    rest(&w);
    assert_eq!((&presets()["presets"][2]["name"], &presets()["in_use"]), (&json!("Evening"), &json!("Evening")));

    *level.lock().unwrap() = 8;
    open_menu(&w);
    menu_row(&w, "Edit presets");
    telescope_shell::walk::press(&w.ui, Key::Home);
    w.process();
    for _ in 0..12 {
        telescope_shell::walk::press(&w.ui, Key::Tab);
        if focused(&w) == "Update" {
            break;
        }
    }
    // Held a moment too long, Enter doesn't undo it at once
    for _ in 0..3 {
        key(&w, Key::Return);
    }
    assert_eq!((&presets()["presets"][0]["dial"], &presets()["in_use"], focused(&w).as_str()), (&json!({"level": 8}), &json!("Preset 1"), "Undo update"));
    rest(&w);
    rest(&w);
    key(&w, Key::Return);
    assert_eq!((&presets()["presets"][0]["dial"], &presets()["in_use"], focused(&w).as_str()), (&json!({"level": 3}), &json!("Evening"), "Update"));
}

/// The button's tooltip has the preset in use and whether it was changed, also where the button is only an icon.
#[test]
fn the_tooltip_says_which_preset_is_in_use() {
    let (w, level) = many_presets(1);
    let says = |width: f32| {
        w.ui.window().set_size(slint::LogicalSize::new(width, 900.0));
        telescope_shell::offscreen::draw(w.ui.window(), width, 900.0, 1.0);
        rest(&w);
        labelled(&w, "Presets").into_iter().find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::Button)).unwrap().accessible_description().unwrap_or_default().to_string()
    };
    for width in [1300.0, 480.0] {
        *level.lock().unwrap() = 3;
        assert!(w.state.borrow_mut().save_now());
        w.process();
        let text = says(width);
        assert!(text.contains("Preset 1") && text.contains("Nothing has changed"), "{width}: {text}");
        *level.lock().unwrap() = 5;
        assert!(w.state.borrow_mut().save_now());
        w.process();
        let text = says(width);
        assert!(text.contains("Preset 1") && text.contains("Something was changed"), "{width}: {text}");
        assert_eq!(text.contains("Preset: Preset 1"), width < 500.0, "only the icon says it's a preset: {text}");
    }
}

/// Somebody with a hundred presets: the menu and the window open fast and the last one can be reached.
#[test]
fn a_hundred_presets_open_fast() {
    telescope_shell::offscreen::install();
    let dir = telescope_core::testing::scratch_dir("presets-hundred");
    let file = dir.join(CONFIG_FILENAME);
    let presets: Vec<Value> = (1..=100).map(|n| json!({"name": format!("Preset {n}"), "dial": {"level": n}})).collect();
    std::fs::write(&file, json!({"version": 3, "selected_device": "phone-1", "devices": {"phone-1": {"plugin_configs": {"presets": {"presets": presets}}}}}).to_string()).unwrap();
    let level = Arc::new(Mutex::new(0));
    let plugin_level = level.clone();
    let w = window::build(ConfigFile::at(file), move |_| vec![Box::new(telescope_shell::plugins::presets::PresetsPlugin::new()), Box::new(Dial(plugin_level))], None, None).unwrap();
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    w.ui.show().unwrap();
    w.process();
    let timed = |what: &str, f: &dyn Fn()| {
        let began = std::time::Instant::now();
        f();
        telescope_shell::offscreen::draw(w.ui.window(), 1300.0, 900.0, 1.0);
        let took = began.elapsed();
        println!("{what}: {took:?}");
        assert!(took < std::time::Duration::from_secs(5), "{what} took {took:?}");
    };
    tab_to_the_button(&w);
    timed("menu", &|| telescope_shell::walk::press(&w.ui, slint::platform::Key::Return));
    telescope_shell::walk::press(&w.ui, slint::platform::Key::End);
    timed("window", &|| telescope_shell::walk::press(&w.ui, slint::platform::Key::Return));
    rest(&w);
    timed("last", &|| {
        telescope_shell::walk::press(&w.ui, slint::platform::Key::End);
        w.process();
    });
    assert_eq!(focused(&w), "Preset 100");
}

fn many_presets(count: usize) -> (Rc<window::Window>, Arc<Mutex<i64>>) {
    telescope_shell::offscreen::install();
    let dir = telescope_core::testing::scratch_dir("presets-menu-many");
    let level = Arc::new(Mutex::new(3));
    let plugin_level = level.clone();
    let w = window::build(
        ConfigFile::at(dir.join(CONFIG_FILENAME)),
        move |_| vec![Box::new(telescope_shell::plugins::presets::PresetsPlugin::new()), Box::new(Dial(plugin_level))],
        None,
        None,
    )
    .unwrap();
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    w.ui.show().unwrap();
    w.process();
    for _ in 0..count {
        open_menu(&w);
        menu_row(&w, "Save as new");
        press_in(&w, "Save", 0, (0.0, 0.0));
        telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
        w.process();
    }
    (w, level)
}

#[test]
fn the_menu_commands_are_rows_a_screen_reader_can_activate() {
    let (w, _) = many_presets(1);
    open_menu(&w);
    let row = |label: &str| labelled(&w, label).into_iter().find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem)).unwrap_or_else(|| panic!("{label} is no row"));
    assert_eq!(row("Preset 1").accessible_description().as_deref(), Some("In use"));
    for label in ["Update Preset 1", "Save as new"] {
        row(label);
    }
    row("Edit presets").invoke_accessible_default_action();
    rest(&w);
    assert!(!labelled(&w, "Done").is_empty(), "the default action does what a click does");
}

fn key(w: &Rc<window::Window>, text: impl Into<slint::SharedString>) {
    let text: slint::SharedString = text.into();
    w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    w.ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    w.process();
}

fn settle(w: &Rc<window::Window>) {
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    telescope_shell::offscreen::pump();
}

#[test]
fn a_save_prompt_still_closes_after_the_replace_question_took_its_place() {
    let (w, _) = many_presets(1);
    // Save under the name that is taken: the replace question opens where the name prompt was going out
    open_menu(&w);
    menu_row(&w, "Save as new");
    for c in "Preset 1".chars() {
        key(&w, c.to_string());
    }
    key(&w, "\n");
    settle(&w);
    assert!(!labelled(&w, "Replace preset").is_empty(), "the taken name asks whether to replace");
    press_in(&w, "Cancel", 0, (0.0, 0.0));
    settle(&w);
    assert!(labelled(&w, "Replace preset").is_empty(), "Cancel closes the question");
    // The next Save prompt must still close on Cancel, again on Cancel, and on Save
    for how in ["Cancel", "Cancel", "Save"] {
        open_menu(&w);
        menu_row(&w, "Save as new");
        assert!(!labelled(&w, "Save preset").is_empty(), "the prompt opens (then {how})");
        press_in(&w, how, 0, (0.0, 0.0));
        settle(&w);
        assert!(labelled(&w, "Save preset").is_empty(), "the prompt closes on {how}");
    }
}

/// What has the focus, as a screen reader names it.
fn focused(w: &Rc<window::Window>) -> String {
    use i_slint_core::accessibility::AccessibleStringProperty::Label;
    telescope_shell::walk::focused(&w.ui).and_then(|i| i.accessible_string_property(Label)).unwrap_or_default().to_string()
}

fn tab_to_the_button(w: &Rc<window::Window>) {
    for _ in 0..100 {
        telescope_shell::walk::press(&w.ui, slint::platform::Key::Tab);
        if focused(w) == "Presets" {
            return;
        }
    }
    panic!("Tab never got to Presets");
}

/// On a slow computer the next key comes before the menu has been drawn, or while it is still fading out.
#[test]
fn the_menu_has_the_keys_as_soon_as_it_opens_and_not_once_it_goes() {
    use slint::platform::Key;
    let (w, level) = many_presets(3);
    let _still = telescope_shell::offscreen::freeze_clock();
    let names: Vec<String> = (1..=3).map(|n| format!("Preset {n}")).collect();
    let press = |k: slint::SharedString| telescope_shell::walk::press(&w.ui, k);
    tab_to_the_button(&w);
    press(Key::Return.into());
    assert_eq!(focused(&w), names[2], "Enter opens it on the one in use");
    press(Key::UpArrow.into());
    assert_eq!(focused(&w), names[1]);

    // Still fading out: the focus is on the button, and Enter opens the menu again in place of loading a preset
    *level.lock().unwrap() = 7;
    press(Key::Escape.into());
    assert_eq!(focused(&w), "Presets");
    press(Key::Return.into());
    press(Key::UpArrow.into());
    settle(&w);
    assert_eq!((focused(&w), *level.lock().unwrap()), (names[1].clone(), 7));
    // Enter held down since it opened the menu
    w.ui.window().dispatch_event(WindowEvent::KeyPressRepeated { text: Key::Return.into() });
    w.process();
    assert_eq!((focused(&w), *level.lock().unwrap()), (names[1].clone(), 7));

    // Tab leaves it too, and who has gone on by the time it is gone isn't pulled back
    press(Key::Tab.into());
    assert_eq!(focused(&w), "Presets");
    press(Key::Tab.into());
    let next = focused(&w);
    assert!(next != "Presets" && !next.is_empty(), "{next}");
    settle(&w);
    assert_eq!(focused(&w), next);
}
