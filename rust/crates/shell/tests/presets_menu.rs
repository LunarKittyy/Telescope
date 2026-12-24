// The Presets menu in the real window, clicked with pointer events: save, load, rename and delete take effect.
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

/// Where the pop-up's top left is, since its elements report their place inside it: the menu opens 6px under the Presets button, and
/// the Rename and Delete list is in the same pop-up, beside it.
fn popup_origin(w: &Rc<window::Window>, _beside: Option<usize>) -> (f32, f32) {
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
    press_in(w, label, 0, popup_origin(w, None));
    // The menu eases out after a pick, and a prompt eases in
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
}

#[test]
fn the_menu_loads_renames_and_deletes_a_preset_by_clicking() {
    telescope_shell::offscreen::install();
    let dir = telescope_core::testing::scratch_dir("presets-menu");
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

    // Save the current settings as a preset, then change the setting
    open_menu(&w);
    menu_row(&w, "Save current as…");
    assert!(!labelled(&w, "Save preset").is_empty(), "Save opens its prompt");
    press_in(&w, "Save", 0, (0.0, 0.0));
    // The prompt eases out before its pop-up goes
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    assert!(labelled(&w, "Save preset").is_empty(), "the prompt closes");
    *level.lock().unwrap() = 9;

    // Clicking the preset loads it
    open_menu(&w);
    menu_row(&w, "Preset 1");
    assert_eq!(*level.lock().unwrap(), 3, "clicking the preset loads it");

    // A picture of the menu and of its Rename list, when asked for (CARD_SHOTS=dir)
    if let Ok(dir) = std::env::var("CARD_SHOTS") {
        let shot = |name: &str| {
            telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
            w.process();
            let pic = telescope_shell::offscreen::draw(w.ui.window(), 1300.0, 900.0, 2.0).expect("a picture");
            let (cw, ch) = (pic.width as usize / 2 - 100, 560usize);
            let mut rgba = Vec::new();
            for y in 0..ch {
                rgba.extend_from_slice(&pic.rgba[(y * pic.width as usize) * 4..(y * pic.width as usize + cw) * 4]);
            }
            telescope_shell::offscreen::Picture { width: cw as u32, height: ch as u32, rgba }.save_png(&std::path::Path::new(&dir).join(name)).unwrap();
        };
        open_menu(&w);
        shot("presets-menu.png");
        press_in(&w, "Rename", 0, popup_origin(&w, None));
        shot("presets-menu-rename.png");
        click_at(&w, 900.0, 700.0);
        telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
        w.process();
    }

    // Rename opens its prompt, and typing a name and confirming renames the preset
    open_menu(&w);
    press_in(&w, "Rename", 0, popup_origin(&w, None));
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    press_in(&w, "Preset 1", 1, popup_origin(&w, None));
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    assert!(!labelled(&w, "Rename preset").is_empty(), "Rename opens its prompt");
    for c in "Desk".chars() {
        w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: c.to_string().into() });
        w.ui.window().dispatch_event(WindowEvent::KeyReleased { text: c.to_string().into() });
    }
    press_in(&w, "Rename", 0, (0.0, 0.0));
    // The prompt eases out before its pop-up goes
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    assert!(labelled(&w, "Rename preset").is_empty(), "the prompt closes");
    open_menu(&w);
    assert!(!labelled(&w, "Desk").is_empty() && labelled(&w, "Preset 1").is_empty(), "the preset has its new name");

    // Delete removes it
    menu_row(&w, "Delete");
    press_in(&w, "Desk", 1, popup_origin(&w, None));
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    open_menu(&w);
    assert!(labelled(&w, "Desk").is_empty(), "the preset is gone");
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
        menu_row(&w, "Save current as…");
        press_in(&w, "Save", 0, (0.0, 0.0));
        telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
        w.process();
    }
    (w, level)
}

#[test]
fn the_delete_list_of_many_presets_is_all_inside_the_menu_and_the_last_one_can_be_picked() {
    let (w, _) = many_presets(8);
    open_menu(&w);
    menu_row(&w, "Delete");
    assert!(!labelled(&w, "Preset 8").is_empty());
    press_in(&w, "Preset 8", 1, popup_origin(&w, None));
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    open_menu(&w);
    assert!(labelled(&w, "Preset 8").is_empty(), "the last of eight is gone: the click reached it");
    assert!(!labelled(&w, "Preset 7").is_empty());
}

#[test]
fn the_menu_commands_are_rows_a_screen_reader_can_activate() {
    let (w, _) = many_presets(1);
    open_menu(&w);
    for label in ["Preset 1", "Save current as…", "Rename", "Delete"] {
        let row = labelled(&w, label).into_iter().find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem)).unwrap_or_else(|| panic!("{label} is no row"));
        assert_eq!(row.accessible_label().as_deref(), Some(label));
    }
    // The default action does what a click does: Rename opens its list, whose rows can be activated the same way
    let rename = labelled(&w, "Rename").into_iter().find(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem)).unwrap();
    rename.invoke_accessible_default_action();
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(100));
    w.process();
    let names: Vec<_> = labelled(&w, "Preset 1").into_iter().filter(|e| e.accessible_role() == Some(i_slint_backend_testing::AccessibleRole::ListItem)).collect();
    assert_eq!(names.len(), 2, "the list is up beside the menu");
    names[1].invoke_accessible_default_action();
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    assert!(!labelled(&w, "Rename preset").is_empty(), "activating a name in the Rename list asks for its new name");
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
    menu_row(&w, "Save current as…");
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
        menu_row(&w, "Save current as…");
        assert!(!labelled(&w, "Save preset").is_empty(), "the prompt opens (then {how})");
        press_in(&w, how, 0, (0.0, 0.0));
        settle(&w);
        assert!(labelled(&w, "Save preset").is_empty(), "the prompt closes on {how}");
    }
}

/// A plugin that asks a question when a preset is saved: whether the preset brings its picture along.
struct Picture(Arc<Mutex<Vec<String>>>);

impl Plugin for Picture {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "picture".into(), title: "Picture".into(), in_presets: true, ..Default::default() }
    }
    fn get_config(&self) -> Value {
        json!({"on": true, "layout": "side"})
    }
    fn preset_options(&self) -> Vec<telescope_core::PresetOption> {
        vec![telescope_core::PresetOption {
            id: "layout".into(),
            label: "One picture layout".into(),
            items: vec![("layout".into(), "Bring this layout".into()), ("keep".into(), "Leave the layout".into())],
        }]
    }
    fn preset_config_with(&self, picks: &[(String, String)]) -> Value {
        self.0.lock().unwrap().extend(picks.iter().map(|(id, v)| format!("{id}={v}")));
        self.get_config()
    }
}

#[test]
fn the_save_prompt_shows_a_plugins_question_and_hands_back_the_answer() {
    telescope_shell::offscreen::install();
    let dir = telescope_core::testing::scratch_dir("presets-save-options");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let plugin_asked = asked.clone();
    let w = window::build(
        ConfigFile::at(dir.join(CONFIG_FILENAME)),
        move |_| vec![Box::new(telescope_shell::plugins::presets::PresetsPlugin::new()), Box::new(Picture(plugin_asked))],
        None,
        None,
    )
    .unwrap();
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    w.ui.show().unwrap();
    w.process();
    open_menu(&w);
    menu_row(&w, "Save current as…");
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    telescope_shell::offscreen::draw(w.ui.window(), 1300.0, 900.0, 1.0);
    assert!(!labelled(&w, "One picture layout").is_empty(), "the prompt asks the plugin's question");
    // A picture of the prompt, when asked for (CARD_SHOTS=dir)
    if let Ok(dir) = std::env::var("CARD_SHOTS") {
        let pic = telescope_shell::offscreen::draw(w.ui.window(), 1300.0, 900.0, 2.0).expect("a picture");
        let (x, y, cw, ch) = (pic.width as usize / 2 - 520, pic.height as usize / 2 - 360, 1040usize, 720usize);
        let mut rgba = Vec::new();
        for row in y..y + ch {
            rgba.extend_from_slice(&pic.rgba[(row * pic.width as usize + x) * 4..(row * pic.width as usize + x + cw) * 4]);
        }
        telescope_shell::offscreen::Picture { width: cw as u32, height: ch as u32, rgba }.save_png(&std::path::Path::new(&dir).join("presets-save-options.png")).unwrap();
    }
    assert!(!labelled(&w, "One picture layout: Leave the layout").is_empty(), "with its choices");
    press_in(&w, "One picture layout: Leave the layout", 0, (0.0, 0.0));
    press_in(&w, "Save", 0, (0.0, 0.0));
    telescope_shell::offscreen::skip(std::time::Duration::from_millis(400));
    w.process();
    assert_eq!(*asked.lock().unwrap(), ["layout=keep"], "the choice made in the prompt reaches the plugin");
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
    assert_eq!(focused(&w), names[0], "Enter opens it on its first row");
    press(Key::DownArrow.into());
    assert_eq!(focused(&w), names[1]);

    // Still fading out: the focus is on the button, and Enter opens the menu again in place of loading a preset
    *level.lock().unwrap() = 7;
    press(Key::Escape.into());
    assert_eq!(focused(&w), "Presets");
    press(Key::Return.into());
    press(Key::DownArrow.into());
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
