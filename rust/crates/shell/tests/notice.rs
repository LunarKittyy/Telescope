// The message before any window (a start that can't go on): the title and words show, and OK closes it.
use i_slint_backend_testing::ElementHandle;
use slint::ComponentHandle;
use slint_interpreter::Value;

#[test]
fn a_notice_shows_its_words_and_ok_closes_it() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = telescope_shell::notice::build("Telescope can't start", "Something else is holding its lock.\n\nClose that program.").unwrap();
    ui.show().unwrap();
    let labels: Vec<String> = ElementHandle::find_by_element_type_name(&ui, "Text").filter_map(|e| e.accessible_label().map(|l| l.to_string())).collect();
    assert!(ElementHandle::find_by_accessible_label(&ui, "Telescope can't start").next().is_some());
    assert!(labels.iter().any(|l| l.starts_with("Something else is holding its lock.")), "{labels:?}");
    let ok = ElementHandle::find_by_accessible_label(&ui, "OK").next().expect("an OK button");
    assert!(ui.window().is_visible());
    ok.invoke_accessible_default_action();
    assert!(!ui.window().is_visible());
    assert_eq!(ui.get_property("heading").unwrap(), Value::String("Telescope can't start".into()));
}

#[test]
fn enter_and_escape_close_it() {
    use slint::platform::{Key, WindowEvent};
    i_slint_backend_testing::init_no_event_loop();
    for key in [Key::Return, Key::Escape] {
        let ui = telescope_shell::notice::build("Telescope is already running", "Close it there.").unwrap();
        ui.show().unwrap();
        ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: "a".into() });
        assert!(ui.window().is_visible());
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        assert!(!ui.window().is_visible(), "{key:?} did nothing");
    }
}

#[test]
fn it_opens_tall_enough_for_the_ok_button() {
    use i_slint_core::{item_tree::ItemTreeRc, items::Orientation, lengths::LogicalLength, window::WindowInner};
    i_slint_backend_testing::init_no_event_loop();
    let ui = telescope_shell::notice::build("Telescope is already running", "Telescope is already running for another user on this computer. Close it there, then open it again here.").unwrap();
    // How winit finds the size it opens at
    let inner = WindowInner::from_pub(ui.window());
    let component = inner.try_component().unwrap();
    let tree = ItemTreeRc::borrow_pin(&component);
    let item = inner.window_item().unwrap();
    let width = tree.as_ref().layout_info(Orientation::Horizontal).preferred_bounded();
    item.width.set(LogicalLength::new(width));
    let height = tree.as_ref().layout_info(Orientation::Vertical).preferred_bounded();
    ui.window().set_size(slint::LogicalSize::new(width, height));
    ui.show().unwrap();
    let ok = ElementHandle::find_by_accessible_label(&ui, "OK").next().expect("an OK button");
    let below = height - ok.absolute_position().y - ok.size().height;
    assert!(below >= 16.0, "OK has {below} px under it in a window {height} px tall");
}
