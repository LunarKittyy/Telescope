//! What a saved shortcut is called right after a start, with the real plugins in the order they load.

use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telescope_core::config::ConfigFile;
use telescope_core::host::HostUi;
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::testing::scratch_dir;
use telescope_core::ui::ActionSpec;
use telescope_shell::shell::{Effect, State};
use telescope_system::hotkeys::{Hotkey, HotkeyBackend, HotkeyStatus};
use telescope_system::shortcuts::{RemoteActions, ShortcutsPlugin};

/// The desktop's list of global shortcuts.
struct Desktop(Arc<Mutex<Vec<String>>>);

impl HotkeyBackend for Desktop {
    fn apply(&mut self, hotkeys: &[Hotkey]) {
        *self.0.lock().unwrap() = hotkeys.iter().map(|h| h.description.clone()).collect();
    }
    fn status(&self, _id: &str) -> Option<HotkeyStatus> {
        None
    }
    fn name(&self) -> &'static str {
        "Desktop"
    }
}

/// The lenses of a phone, there once it's connected.
struct Lenses(Arc<AtomicBool>);

impl Plugin for Lenses {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "lenses".into(), ..Default::default() }
    }
    fn actions(&mut self) -> Vec<ActionSpec> {
        let lenses: &[(&str, String)] = if self.0.load(Ordering::Relaxed) { &[("2", "24 mm".into())] } else { &[] };
        vec![telescope_core::actions::choice_action("lenses.lens", "Lens", "Camera", "", lenses)]
    }
}

fn settle(s: &mut State) {
    for effect in std::mem::take(&mut s.effects) {
        if let Effect::RefreshActions(plugin) = effect {
            s.list_actions_again(&plugin);
        }
    }
    s.deliver_events();
}

fn menu(s: &State) -> Vec<String> {
    s.shortcut_menu.iter().flat_map(|(_, entries)| entries).map(|e| e.text.split_once(": ").unwrap().1.to_string()).collect()
}

#[test]
fn a_shortcut_keeps_the_name_of_what_it_picks_after_a_restart() {
    let pick = |id: &str, keys: &str, action: &str, option: &str| json!({"id": id, "keys": keys, "action": action, "params": {"op": "set", "option": option}, "global": true});
    let file = ConfigFile::at(scratch_dir("shortcut-names").join("telescope_config.json"));
    file.save(&mut json!({"plugin_configs": {
        "composite": {"layouts": [{"name": "Desk", "tiles": []}]},
        "shortcuts": {"bindings": [pick("a", "F5", "composite.layout", "Desk"), pick("b", "F6", "lenses.lens", "2")]},
    }}));
    let desktop = Arc::new(Mutex::new(Vec::new()));
    let backend = Desktop(desktop.clone());
    let connected = Arc::new(AtomicBool::new(false));
    let mut s = State::new(file);
    let plugins: Vec<Box<dyn Plugin>> = vec![
        Box::new(Lenses(connected.clone())),
        Box::new(telescope_effects::composite_plugin::CompositePlugin::new()),
        Box::new(ShortcutsPlugin::with_backend(RemoteActions::default(), Box::new(move |_| Some(Box::new(backend) as Box<dyn HotkeyBackend>)))),
    ];
    for p in telescope_shell::plugins::in_order(plugins) {
        s.register(p).unwrap();
    }
    s.apply_saved_config();
    settle(&mut s);
    assert_eq!(desktop.lock().unwrap()[0], "Picture layout: Desk", "in the desktop's own settings");
    assert_eq!(menu(&s), ["Picture layout: Desk", "Lens: …"]);

    // The phone connects
    connected.store(true, Ordering::Relaxed);
    let i = s.index("lenses").unwrap();
    s.call(i, |_, host| host.refresh_actions());
    settle(&mut s);
    assert_eq!(menu(&s), ["Picture layout: Desk", "Lens: 24 mm"]);
}
