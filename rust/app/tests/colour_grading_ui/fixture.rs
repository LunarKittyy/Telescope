use serde_json::{json, Value as Json};
use slint_interpreter::{Compiler, ComponentHandle, ComponentInstance};
use std::path::Path;
use telescope_core::event::Event;
use telescope_core::plugin::Plugin;
use telescope_core::testing::FakeHost;
use telescope_core::ui::{SlintSource, UiEvent};
use telescope_effects::colour_grading::ColourGradingPlugin;
use telescope_shell::offscreen;
use telescope_shell::slint_source::from_json;
/// The card's width; CARD_WIDTH tries another for a look at how it lays out.
pub(super) fn width() -> f32 {
    std::env::var("CARD_WIDTH").ok().and_then(|v| v.parse().ok()).unwrap_or(460.0)
}
pub(super) const HEIGHT: f32 = 900.0;

fn spin_on<F: std::future::Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// The card in a window; a wrapper hands down the properties these tests set.
pub(super) fn window(plugin: &mut ColourGradingPlugin) -> ComponentInstance {
    offscreen::install();
    let card = plugin.card().expect("a card");
    let SlintSource::Text(source) = card.ui.source.clone() else { panic!("source text") };
    let doc = format!(
        "import {{ Theme }} from \"@ui-kit/ui-kit.slint\";\nimport {{ {c}, CurvePoint }} from \"plugin/card.slint\";\n\
         export component W inherits Window {{\n    width: {width}px;\n    height: {HEIGHT}px;\n    \
         in-out property <int> page;\n    in-out property <int> curve;\n    in-out property <int> channel;\n    in-out property <string> curve-line;\n    in-out property <[CurvePoint]> curve-points;\n    in-out property <int> curve-picked;\n    out property <length> card-h: card.preferred-height;\n    \
         card := {c} {{ hue: Theme.hue-camera; page: root.page; curve: root.curve; channel: root.channel; curve-line: root.curve-line; curve-points: root.curve-points; curve-picked: root.curve-picked; }}\n}}",
        c = card.ui.component,
        width = width()
    );
    let mut compiler = Compiler::default();
    compiler.set_library_paths([(telescope_ui_kit::LIBRARY.to_string(), telescope_ui_kit::library_path())].into_iter().collect());
    compiler.set_file_loader(move |path: &Path| {
        let found = path.ends_with("plugin/card.slint").then(|| Ok(source.clone()));
        Box::pin(async move { found })
    });
    let result = spin_on(compiler.build_from_source(doc, Path::new("/root/wrapper.slint").to_path_buf()));
    let errors: Vec<String> = result.diagnostics().filter(|d| d.level() == slint_interpreter::DiagnosticLevel::Error).map(|d| d.to_string()).collect();
    assert!(errors.is_empty(), "{}", errors.join("\n"));
    let w = result.component("W").unwrap().create().unwrap();
    w.show().unwrap();
    w
}

pub(super) fn card() -> (ColourGradingPlugin, FakeHost) {
    let (mut plugin, mut host) = (ColourGradingPlugin::new(), FakeHost::new());
    plugin.setup(&mut host);
    plugin.set_config(&json!({})).unwrap();
    plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
    (plugin, host)
}

pub(super) fn ui(plugin: &mut ColourGradingPlugin, host: &mut FakeHost, callback: &str, arg: usize) {
    plugin.on_ui(host, &UiEvent { ui: "card".into(), callback: callback.into(), args: vec![json!(arg)] });
}

/// What the plugin last told the card for a property.
pub(super) fn told(host: &FakeHost, key: &str) -> Json {
    host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props card ")).filter_map(|j| serde_json::from_str::<Json>(j).ok())
        .find_map(|v| v.get(key).cloned()).unwrap_or(Json::Null)
}

/// Hands the card what the plugin told it.
pub(super) fn feed(w: &ComponentInstance, host: &FakeHost) {
    for key in ["page", "curve", "channel", "curve-line", "curve-points", "curve-picked"] {
        let value = told(host, key);
        if value.is_null() {
            continue;
        }
        w.set_property(key, from_json(&value)).unwrap();
    }
}

