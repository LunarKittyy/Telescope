//! Draw the Plugins tab badges with `LAB_BADGE_OUT=dir cargo run --locked -p telescope-shell --example lab_badge_shot`.

use telescope_core::host::Look;
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_shell::scenes::{Page, Scene, Setup};

struct Info(PluginInfo);

impl Plugin for Info {
    fn info(&self) -> PluginInfo {
        self.0.clone()
    }
}

// The JSON entries as they are, not the real plugins, so the picture shows what builtins.json says
fn from_json(_: &telescope_core::BusSender) -> Vec<Box<dyn Plugin>> {
    let infos: Vec<PluginInfo> = serde_json::from_str(include_str!("../data/builtins.json")).unwrap();
    // Only the streaming group, so the 3D row and its neighbours fit in the picture
    infos.into_iter().filter(|i| i.category == "sources" || i.category == "streaming" || i.category == "vision" || i.required).map(|i| Box::new(Info(i)) as Box<dyn Plugin>).collect()
}

fn main() {
    let Some(out) = std::env::var_os("LAB_BADGE_OUT").map(std::path::PathBuf::from) else { return };
    let scenes = [("plugins-tab-2", false), ("plugins-tab-2-light", true)].map(|(name, light)| {
        Scene::new(name, move || Setup {
            plugins: Some(from_json),
            page: Page::Settings("plugins".into()),
            every_optional: false,
            then: light.then(|| Box::new(|w: &std::rc::Rc<telescope_shell::window::Window>| {
                w.ui.set_global_property("Theme", "look", slint_interpreter::Value::Number(Look::Light.index() as f64)).unwrap();
                telescope_shell::settings::set_look(Look::Light);
            }) as telescope_shell::scenes::AfterBuilt),
            ..Setup::window(None, serde_json::json!({}), 940.0, 1000.0)
        })
    });
    let (n, failed) = telescope_shell::scenes::render(&scenes, &[1.0], &out).expect("rendered");
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(n, scenes.len(), "both badge scenes were written");
}
