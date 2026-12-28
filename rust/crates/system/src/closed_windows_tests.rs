//! What Linux screen readers get over the bus from the vendored AccessKit crates: a closed window takes everything with it (vendor/accesskit_unix), and
//! values in words and open or shut come across (vendor/accesskit_atspi_common). Their PATCH.txt says why.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use accesskit::{Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node, NodeId, Role, Tree, TreeId, TreeUpdate};
use zbus::blocking::Connection;
use zbus::zvariant::OwnedObjectPath;

use crate::test_bus::Bus;

const HERE: &str = "TELESCOPE_TEST_CLOSED_WINDOWS";
const NODES: &str = "/org/a11y/atspi/accessible";

struct Switch;

#[zbus::interface(name = "org.a11y.Status")]
impl Switch {
    #[zbus(property)]
    fn is_enabled(&self) -> bool {
        true
    }
}

/// Stands in for the screen reader's side, and learns the app's name on the bus when it says hello.
struct Registry(Arc<Mutex<Option<String>>>);

#[zbus::interface(name = "org.a11y.atspi.Socket")]
impl Registry {
    fn embed(&self, plug: (String, OwnedObjectPath)) -> (String, OwnedObjectPath) {
        *self.0.lock().unwrap() = Some(plug.0.clone());
        plug
    }
}

struct Window(&'static str);

impl ActivationHandler for Window {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        let mut root = Node::new(Role::Window);
        root.set_label(self.0);
        root.set_children(vec![NodeId(1), NodeId(2), NodeId(3)]);
        let mut button = Node::new(Role::Button);
        button.set_label("Stop");
        button.add_action(Action::Click);
        button.set_disabled();
        let mut slider = Node::new(Role::Slider);
        slider.set_label("Zoom");
        slider.set_value("30%");
        slider.set_expanded(true);
        // A list whose picked item is a number, as Slint hands it over
        let mut list = Node::new(Role::ComboBox);
        list.set_label("Frame rate");
        list.set_numeric_value(30.0);
        Some(TreeUpdate { nodes: vec![(NodeId(0), root), (NodeId(1), button), (NodeId(2), slider), (NodeId(3), list)], tree: Some(Tree::new(NodeId(0))), tree_id: TreeId::ROOT, focus: NodeId(0) })
    }
}

impl ActionHandler for Window {
    fn do_action(&mut self, _: ActionRequest) {}
}

impl DeactivationHandler for Window {
    fn deactivate_accessibility(&mut self) {}
}

fn open(name: &'static str) -> accesskit_unix::Adapter {
    accesskit_unix::Adapter::new(Window(name), Window(name), Window(name))
}

/// The paths the app has below NODES, without its own root.
fn paths(reader: &Connection, app: &str) -> usize {
    let text: String = reader.call_method(Some(app), NODES, Some("org.freedesktop.DBus.Introspectable"), "Introspect", &()).unwrap().body().deserialize().unwrap();
    text.matches("<node name=").count() - 1
}

/// The names of the windows a screen reader is told about, empty for one that is listed but not on the bus yet, or just gone.
fn windows(reader: &Connection, app: &str) -> Vec<String> {
    let children: Vec<(String, OwnedObjectPath)> =
        reader.call_method(Some(app), format!("{NODES}/root"), Some("org.a11y.atspi.Accessible"), "GetChildren", &()).unwrap().body().deserialize().unwrap();
    children.iter().map(|(_, path)| zbus::blocking::Proxy::new(reader, app, path, "org.a11y.atspi.Accessible").unwrap().get_property("Name").unwrap_or_default()).collect()
}

fn wait_for<T: PartialEq + std::fmt::Debug>(what: &str, wanted: T, now: impl Fn() -> T) {
    let until = Instant::now() + Duration::from_secs(10);
    let mut is = now();
    while is != wanted {
        assert!(Instant::now() < until, "{what}: {is:?} and not {wanted:?}");
        std::thread::sleep(Duration::from_millis(5));
        is = now();
    }
}

/// Runs the test again in a process of its own with a bus of its own, since accesskit reads the bus from the environment. True: this is that process.
fn alone(test: &str) -> bool {
    if std::env::var_os(HERE).is_some() {
        return true;
    }
    let Some(bus) = Bus::start() else {
        assert!(std::env::var_os("CI").is_none(), "needs dbus-daemon");
        eprintln!("needs dbus-daemon");
        return false;
    };
    let done = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("closed_windows_tests::{test}"), "--nocapture"])
        .envs([(HERE, "1"), ("DBUS_SESSION_BUS_ADDRESS", &bus.1), ("AT_SPI_BUS_ADDRESS", &bus.1)]).output().unwrap();
    assert!(done.status.success(), "{}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    false
}

/// The screen reader's side of the bus, and where the app's name turns up.
fn reader() -> (Connection, Arc<Mutex<Option<String>>>) {
    let app = Arc::new(Mutex::new(None));
    let reader = zbus::blocking::connection::Builder::session().unwrap().serve_at("/org/a11y/bus", Switch).unwrap()
        .serve_at(format!("{NODES}/root"), Registry(app.clone())).unwrap()
        .name("org.a11y.Bus").unwrap().name("org.a11y.atspi.Registry").unwrap().build().unwrap();
    (reader, app)
}

#[test]
fn a_value_in_words_and_open_or_shut_reach_a_screen_reader() {
    if !alone("a_value_in_words_and_open_or_shut_reach_a_screen_reader") {
        return;
    }
    let (reader, app) = reader();
    let _window = open("Telescope");
    wait_for("the app says hello", true, || app.lock().unwrap().is_some());
    let app = app.lock().unwrap().clone().unwrap();
    wait_for("the window's paths", 5, || paths(&reader, &app));
    let inside = |path: &str| -> Vec<OwnedObjectPath> {
        let children: Vec<(String, OwnedObjectPath)> =
            reader.call_method(Some(app.as_str()), path, Some("org.a11y.atspi.Accessible"), "GetChildren", &()).unwrap().body().deserialize().unwrap();
        children.into_iter().map(|(_, path)| path).collect()
    };
    let controls = inside(&inside(&format!("{NODES}/root"))[0]);
    // The bits of AT-SPI's states: enabled 8, expandable 9, expanded 10, sensitive 24
    let states = |path: &OwnedObjectPath| -> Vec<u32> {
        let words: Vec<u32> = reader.call_method(Some(app.as_str()), path, Some("org.a11y.atspi.Accessible"), "GetState", &()).unwrap().body().deserialize().unwrap();
        [8, 9, 10, 24].into_iter().filter(|bit| words[0] & (1 << bit) != 0).collect()
    };
    assert_eq!((states(&controls[0]), states(&controls[1])), (vec![], vec![8, 9, 10, 24]), "the button is off, the slider is on and open");
    let said: std::collections::HashMap<String, String> =
        reader.call_method(Some(app.as_str()), &controls[1], Some("org.a11y.atspi.Accessible"), "GetAttributes", &()).unwrap().body().deserialize().unwrap();
    assert_eq!(said.get("valuetext").map(String::as_str), Some("30%"));
    let number: f64 = zbus::blocking::Proxy::new(&reader, app.as_str(), &controls[1], "org.a11y.atspi.Value").unwrap().get_property("CurrentValue").unwrap();
    assert_eq!(number, 30.0);
    let interfaces: Vec<String> = reader.call_method(Some(app.as_str()), &controls[2], Some("org.a11y.atspi.Accessible"), "GetInterfaces", &()).unwrap().body().deserialize().unwrap();
    assert!(!interfaces.iter().any(|i| i.ends_with(".Value")), "no range, so no number to read one for: {interfaces:?}");
}

#[test]
fn a_control_stays_when_what_it_was_in_goes() {
    if !alone("a_control_stays_when_what_it_was_in_goes") {
        return;
    }
    let (reader, app) = reader();
    let mut window = open("Telescope");
    wait_for("the app says hello", true, || app.lock().unwrap().is_some());
    let app = app.lock().unwrap().clone().unwrap();
    wait_for("the window's paths", 5, || paths(&reader, &app));
    let named = |role: Role, name: &str, children: &[u64]| {
        let mut node = Node::new(role);
        node.set_label(name);
        node.set_children(children.iter().map(|n| NodeId(*n)).collect::<Vec<_>>());
        node
    };
    let mut show = |nodes: Vec<(NodeId, Node)>| window.update_if_active(|| TreeUpdate { nodes, tree: None, tree_id: TreeId::ROOT, focus: NodeId(0) });
    show(vec![(NodeId(0), named(Role::Window, "Telescope", &[1, 4])), (NodeId(4), named(Role::Group, "Cameras", &[5])), (NodeId(5), named(Role::Button, "Add", &[]))]);
    wait_for("the window with a group", 5, || paths(&reader, &app));
    // The group is out of sight and its button's id belongs to one beside it, as with Slint, which gives a gone component's id to the next one
    let mut hidden = named(Role::Group, "Cameras", &[]);
    hidden.set_hidden();
    show(vec![(NodeId(0), named(Role::Window, "Telescope", &[1, 4, 5])), (NodeId(4), hidden), (NodeId(5), named(Role::Button, "Done", &[]))]);
    wait_for("the window, Stop and Done", 4, || paths(&reader, &app));
}

#[test]
fn a_closed_window_leaves_nothing_for_screen_readers_behind() {
    if !alone("a_closed_window_leaves_nothing_for_screen_readers_behind") {
        return;
    }
    let (reader, app) = reader();
    let first = open("First");
    wait_for("the app says hello", true, || app.lock().unwrap().is_some());
    let app = app.lock().unwrap().clone().unwrap();
    // The window's own path and its four nodes
    wait_for("an open window's paths", 5, || paths(&reader, &app));
    drop(first);
    wait_for("paths after one window", 0, || paths(&reader, &app));

    for n in 0..50 {
        // A name of its own, or the one before could be taken for it while it goes
        let name = format!("Window {n}");
        let window = open(name.clone().leak());
        wait_for("the open window is announced", vec![name], || windows(&reader, &app));
        drop(window);
        // Closed before anyone could look at it
        drop(open("Gone"));
    }
    let last = open("Settings");
    wait_for("a window after a hundred others is announced", vec!["Settings".to_string()], || windows(&reader, &app));
    wait_for("only the open window's paths are left", 5, || paths(&reader, &app));
    drop(last);
    wait_for("paths after all windows", 0, || paths(&reader, &app));
}
