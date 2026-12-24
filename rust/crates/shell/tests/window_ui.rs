// The window built from the real plugins, driven through Slint's testing backend: nothing reaches the desktop.
use i_slint_backend_testing::ElementHandle;
use slint::ComponentHandle;
use telescope_core::config::{ConfigFile, CONFIG_FILENAME};
use telescope_shell::window;

#[test]
fn controls_are_named_and_cards_fold_from_the_keyboard() {
    i_slint_backend_testing::init_no_event_loop();
    let dir = telescope_core::testing::scratch_dir("window-ui");
    let w = window::build(ConfigFile::at(dir.join(CONFIG_FILENAME)), |bus| telescope_shell::plugins::builtins(None, bus), None, None).unwrap();
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));

    for label in ["Settings", "Start streaming", "Exposure", "Stabilisation", "Get set up"] {
        assert!(ElementHandle::find_by_accessible_label(&w.ui, label).next().is_some(), "nothing named {label}");
    }
    let camera: Vec<ElementHandle> = ElementHandle::find_by_accessible_label(&w.ui, "Camera").collect();
    let title = camera.iter().find(|e| e.accessible_expandable() == Some(true)).expect("the Camera title folds");
    assert_eq!(title.accessible_expanded(), Some(true));
    title.invoke_accessible_default_action();
    assert!(w.state.borrow().collapse.is_folded("camera_control/Camera"));
    assert_eq!(title.accessible_expanded(), Some(false));
}

/// Hears every key; takes "k" and anything pressed while typing is off.
struct Keys(std::sync::Arc<std::sync::Mutex<Vec<telescope_core::ui::KeyInput>>>);

impl telescope_core::plugin::Plugin for Keys {
    fn info(&self) -> telescope_core::plugin::PluginInfo {
        telescope_core::plugin::PluginInfo { name: "keys".into(), ..Default::default() }
    }
    fn on_key(&mut self, host: &mut dyn telescope_core::host::Host, key: &telescope_core::ui::KeyInput) -> bool {
        self.0.lock().unwrap().push(key.clone());
        if key.text == "c" && !key.released {
            host.copy_text("adb kill-server");
        }
        key.text == "k"
    }
}

#[test]
fn plugins_hear_keys_before_the_focused_control_and_can_copy_text() {
    use slint::platform::WindowEvent;
    i_slint_backend_testing::init_no_event_loop();
    let dir = telescope_core::testing::scratch_dir("window-keys");
    let heard: std::sync::Arc<std::sync::Mutex<Vec<telescope_core::ui::KeyInput>>> = Default::default();
    let keys = Keys(heard.clone());
    let w = window::build(ConfigFile::at(dir.join(CONFIG_FILENAME)), move |_| vec![Box::new(keys)], None, None).unwrap();
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    w.ui.show().unwrap();
    let press = |t: &str| {
        w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: t.into() });
        w.ui.window().dispatch_event(WindowEvent::KeyReleased { text: t.into() });
    };
    press("k");
    let got = heard.lock().unwrap().clone();
    assert_eq!(got.iter().map(|k| (k.text.as_str(), k.released, k.typing, k.modal)).collect::<Vec<_>>(),
               [("k", false, false, false), ("k", true, false, false)]);
    press("c");
    let copied = i_slint_core::context::with_global_context(|| unreachable!(), |c| c.platform().clipboard_text(i_slint_core::platform::Clipboard::DefaultClipboard)).unwrap();
    assert_eq!(copied.as_deref(), Some("adb kill-server"));
}

#[test]
fn f6_goes_from_card_to_card_and_the_menu_key_opens_a_controls_menu() {
    use i_slint_core::accessibility::AccessibleStringProperty::Label;
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    let dir = telescope_core::testing::scratch_dir("window-cards");
    let w = window::build(ConfigFile::at(dir.join(CONFIG_FILENAME)), |bus| telescope_shell::plugins::builtins(None, bus), None, None).unwrap();
    w.ui.window().set_size(slint::LogicalSize::new(1300.0, 900.0));
    w.ui.show().unwrap();
    let press = |keys: &[Key]| {
        keys.iter().for_each(|k| w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: (*k).into() }));
        keys.iter().rev().for_each(|k| w.ui.window().dispatch_event(WindowEvent::KeyReleased { text: (*k).into() }));
    };
    let focused = || telescope_shell::walk::focused(&w.ui).and_then(|i| i.accessible_string_property(Label)).unwrap_or_default().to_string();
    let mut went = Vec::new();
    for _ in 0..30 {
        press(&[Key::F6]);
        if went.contains(&focused()) {
            break;
        }
        went.push(focused());
    }
    assert!(went.len() > 2 && went.contains(&"Camera".to_string()), "each card's title in turn: {went:?}");
    press(&[Key::F6]);
    press(&[Key::Shift, Key::F6]);
    assert_eq!(focused(), went[0], "and back");
    // "Reorder cards" on a card's title, which a right-click opens
    while focused() != "Camera" {
        press(&[Key::F6]);
    }
    press(&[Key::Menu]);
    let popups = i_slint_core::window::WindowInner::from_pub(w.ui.window()).active_popups().len();
    assert_eq!(popups, 1, "the menu is open");
    // Its dialog has the focus once the menu has faded out, and gives it back to the title
    let settle = || (0..20).for_each(|_| i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(50)));
    press(&[Key::Return]);
    settle();
    assert_eq!(focused(), "Card order");
    press(&[Key::Escape]);
    settle();
    assert_eq!(focused(), "Camera");
}
