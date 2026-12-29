//! Every list a person can make long, with as many entries as asked for. `--check` goes to the last one with the wheel and from the keyboard.

use super::*;
use telescope_core::plugin_admin::{AddedPlugin, PluginAdmin};
use telescope_core::ui::{Issue, IssueAction, IssueDoes, Until};
use telescope_core::Event;

/// How many entries the scenes have.
pub const MANY: usize = 100;

/// The lists there are, by the end of their scenes' ids.
pub const LISTS: &[&str] = &["shortcuts", "presets", "edit-presets", "menu", "choices", "mics", "picker", "found", "plugins", "addresses", "banners", "search", "cameras"];

type Window = std::rc::Rc<telescope_shell::window::Window>;

/// Entry i's name: long, and like no other one's.
pub fn name(i: usize) -> String {
    format!("Evening stream, desk from above no. {i:04}")
}

/// Added plugins that are there, and nothing else to say about them.
pub struct Installed(pub Vec<AddedPlugin>);

/// One added plugin that's on, with an update that needs new permissions.
pub struct Updating;

impl telescope_core::plugin::Plugin for Updating {
    fn info(&self) -> telescope_core::plugin::PluginInfo {
        telescope_core::plugin::PluginInfo { name: "curtain".into(), title: "Curtain".into(), added: true, ..Default::default() }
    }
}

impl PluginAdmin for Updating {
    fn builtin_off(&self) -> std::collections::BTreeSet<String> {
        Default::default()
    }
    fn set_builtin_off(&self, _: &str, _: bool) -> std::io::Result<()> {
        Ok(())
    }
    fn reset_to_defaults(&self) -> std::io::Result<()> {
        Ok(())
    }
    fn optional_on(&self) -> std::collections::BTreeSet<String> {
        Default::default()
    }
    fn set_optional_on(&self, _: &str, _: bool) -> std::io::Result<()> {
        Ok(())
    }
    fn switch(&self, _: &str, _: bool) -> bool {
        true
    }
    fn set_switch(&self, _: &str, _: bool) -> std::io::Result<()> {
        Ok(())
    }
    fn find_installed(&self) -> Vec<AddedPlugin> {
        vec![AddedPlugin { name: "curtain".into(), title: "Curtain".into(), version: "1.0".into(), author: "Someone".into(), enabled: true, ..Default::default() }]
    }
    fn waiting_update(&self, _: &str) -> Option<telescope_core::plugin_admin::WaitingUpdate> {
        let asks = telescope_plugin_host::manifest::PERMISSIONS.iter().filter(|(id, _)| ["phone", "streams"].contains(id));
        Some(telescope_core::plugin_admin::WaitingUpdate { version: "1.1".into(), asks: asks.map(|(id, what)| (id.to_string(), telescope_core::i18n::tr(what))).collect() })
    }
}

impl PluginAdmin for Installed {
    fn builtin_off(&self) -> std::collections::BTreeSet<String> {
        Default::default()
    }
    fn set_builtin_off(&self, _: &str, _: bool) -> std::io::Result<()> {
        Ok(())
    }
    fn reset_to_defaults(&self) -> std::io::Result<()> {
        Ok(())
    }
    fn optional_on(&self) -> std::collections::BTreeSet<String> {
        Default::default()
    }
    fn set_optional_on(&self, _: &str, _: bool) -> std::io::Result<()> {
        Ok(())
    }
    fn switch(&self, _: &str, default: bool) -> bool {
        default
    }
    fn set_switch(&self, _: &str, _: bool) -> std::io::Result<()> {
        Ok(())
    }
    fn find_installed(&self) -> Vec<AddedPlugin> {
        self.0.clone()
    }
}

/// n shortcuts: most for a preset with a long name, some with the keys of another one, some for something this version doesn't have.
pub fn bindings(n: usize) -> Value {
    (1..=n).map(|i| {
        let key = char::from(b'A' + (i % 26) as u8);
        let keys = format!("{}{key}", ["Ctrl+Alt+", "Ctrl+Shift+", "Alt+Shift+", "Ctrl+Alt+Shift+"][i / 26 % 4]);
        let action = if i % 10 == 5 { "gone.action" } else { "presets.apply" };
        json!({"id": format!("many{i}"), "keys": keys, "action": action, "params": {"name": name(i)}, "global": i % 3 != 0})
    }).collect()
}

fn presets(config: &mut Value, n: usize) {
    let presets: Vec<Value> = (1..=n).map(|i| json!({"name": name(i)})).collect();
    config["selected_device"] = json!("phone-1");
    config["devices"] = json!({"phone-1": {"plugin_configs": {"presets": {"presets": presets}, "microphone": {"enabled": true}}}});
    config["plugin_configs"]["onboarding"] = json!({"streamed": true, "picked": true});
}

pub fn microphones(w: &Window, n: usize) {
    let mics: Vec<Value> = (1..=n).map(|i| json!({"id": format!("builtin:{i}"), "name": name(i)})).collect();
    w.emit(Event::PhonePolled { source_id: "phone-1".into(), session: 1, shown: true, state: json!({"cameras": [], "mics": mics, "mic": "builtin:1"}) });
}

pub fn webcams(w: &Window, n: usize) {
    let sources = (1..=n).map(|i| telescope_core::event::SourceName { id: format!("webcam:cam{i:04}"), name: name(i), about: SourceAbout::found("video", tr("Webcam")) }).collect();
    w.emit(Event::StreamSourcesChanged { sources });
}

pub fn found(w: &Window, n: usize) {
    let sources = (1..=n).map(|i| telescope_core::event::FoundSource {
        id: format!("found:{i}"), name: name(i), kind: "Phone with Telescope".into(), address: format!("192.0.2.{}", i % 250), icon: String::new() }).collect();
    w.emit(Event::FoundKindSources { kind: "found".into(), sources });
}

pub fn banner(w: &Window, i: usize) {
    let issue = Issue { title: name(i), text: "Something went wrong and this says what to do about it.".into(), kind: "warn".into(), details: String::new(), tell_dismiss: false,
                        actions: vec![IssueAction { label: format!("Fix {i}"), does: IssueDoes::OpenSettings { tab: "general".into() } }] };
    telescope_shell::host::Ctx { state: &mut w.state.borrow_mut(), me: "shortcuts".into() }.show_issue(&format!("many-{i}"), issue, Until::Cleared);
    w.process();
}

/// A list with n entries, open in a window of this size.
pub fn many(list: &'static str, n: usize, (width, height): (f32, f32)) -> Setup {
    let mut config = main_window_config(true);
    let changes = Changes { on_air: list == "addresses", addresses: n, four_cameras: (list == "cameras").then_some(4), ..Changes::default() };
    match list {
        "shortcuts" => config["plugin_configs"]["shortcuts"] = json!({"bindings": bindings(n)}),
        "menu" => {
            config = mic_config();
            let last = json!("Ctrl+F12");
            let mute: Vec<Value> = bindings(n).as_array().unwrap().iter().enumerate().map(|(i, b)| json!({"id": b["id"], "keys": if i + 1 == n { &last } else { &b["keys"] }, "action": "microphone.mute", "params": {}})).collect();
            config["plugin_configs"]["shortcuts"] = json!({"bindings": mute});
        }
        "presets" | "edit-presets" | "choices" | "mics" => presets(&mut config, n),
        "addresses" => config["plugin_configs"]["on_air"] = json!({"token": "example-token-example-to"}),
        _ => {}
    }
    // The first phone has the first camera, the others are there to pick
    let paired = if list == "cameras" { n + 1 } else { 0 };
    let mut services = services_with(SceneLink { paired, ..quiet() }, changes);
    if let (true, Some(s)) = (matches!(list, "plugins" | "search"), Arc::get_mut(&mut services)) {
        s.plugin_admin = Some(Arc::new(Installed((1..=n).map(|i| AddedPlugin { name: format!("added_{i}"), title: name(i), version: "1.0".into(), author: "Someone".into(), ..Default::default() }).collect())));
    }
    let tab = match list {
        "shortcuts" | "choices" => Some("shortcuts"),
        "found" => Some("sources"),
        "plugins" => Some("plugins"),
        "search" => Some("general"),
        "addresses" => Some("on_air"),
        _ => None,
    };
    let then = move |w: &Window| match list {
        "mics" => {
            start_stream(w, "phone-1", None);
            microphones(w, n);
            w.only_card("microphone");
        }
        "menu" => {
            w.only_card("microphone");
        }
        "picker" => webcams(w, n),
        "found" => found(w, n),
        "choices" => {
            telescope_shell::settings::open(w, "shortcuts");
            let Some(settings) = telescope_shell::settings::current() else { return };
            settings.call("shortcuts", "shortcuts", "add");
            for (callback, arg) in [("search", json!("apply preset")), ("control-picked", json!(1))] {
                settings.call_with("shortcuts", "shortcuts", callback, &[telescope_shell::slint_source::from_json(&arg)]);
            }
        }
        "search" => {
            telescope_shell::settings::open(w, "general");
            let Some(settings) = telescope_shell::settings::current() else { return };
            let typed = telescope_shell::slint_source::from_json(&json!("evening stream desk from above"));
            let _ = settings.ui.set_property("query", typed.clone());
            let _ = settings.ui.invoke("query-changed", &[typed]);
        }
        "banners" => (1..=n).for_each(|i| banner(w, i)),
        _ => {}
    };
    let end = match list {
        "menu" => telescope_system::keys::native_keys("Ctrl+F12:"),
        "addresses" => format!("192.0.2.{n}"),
        // As many as a search shows
        "search" => name(n.min(12)),
        // So few phones have short names (SceneLink::phones)
        "cameras" if paired <= CAMERA_PHONES.len() => CAMERA_PHONES[n].1.to_string(),
        _ => name(n),
    };
    let click = |label: &str| (label.to_string(), false);
    let open = match list {
        "presets" => vec![click("Presets")],
        "edit-presets" => vec![click("Presets"), click("Edit presets")],
        "menu" => vec![("Mute".to_string(), true)],
        "choices" => vec![click("Preset")],
        "mics" => vec![click("Phone mic input")],
        "picker" => vec![click("Source")],
        "cameras" => vec![click("Cameras"), click("Telescope #2")],
        "addresses" => vec![click("Address")],
        _ => Vec::new(),
    };
    Setup { page: Page::List { tab: tab.map(String::from), open, end, few: (n > 1).then(|| Box::new(move || many(list, 1, (width, height))) as Box<dyn Fn() -> Setup>) }, then: Some(Box::new(then)), ..Setup::window(Some(services), config, width, height) }
}

/// The narrowest and lowest window each list has (On Air's address needs the height to be in sight).
fn size(list: &str) -> (f32, f32) {
    match list {
        "addresses" => (720.0, 680.0),
        "shortcuts" | "choices" | "found" | "plugins" | "search" => (720.0, 480.0),
        _ => SMALLEST,
    }
}

pub fn scenes() -> Vec<Scene> {
    LISTS.iter().map(|&list| Scene::new(format!("many-{list}"), move || many(list, MANY, size(list)))).collect()
}
