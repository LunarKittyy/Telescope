//! The Phone card and Setup's sections compile against ui-kit the way the shell builds plugin UI, and every property the plugins
//! set and callback they listen for is really there.

use crate::common;

use std::path::Path;
use telescope_core::plugin::Plugin;
use telescope_core::ui::{SlintSource, UiSpec};
use telescope_setup::monitoring::MonitoringPlugin;

fn spin_on<F: std::future::Future>(f: F) -> F::Output {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// Pieces of UI built together in one go, so ui-kit is read once for all of them instead of once for each.
#[derive(Default)]
struct Cards {
    sources: Vec<String>,
    doc: String,
}

impl Cards {
    /// One piece of UI with every property the plugin sets and every callback it listens for.
    fn add(&mut self, ui: &UiSpec, callbacks: &[&str]) {
        let (n, name) = (self.sources.len(), &ui.component);
        let SlintSource::Text(source) = ui.source.clone() else { panic!("source text") };
        let set: String = ui.props.as_object().expect("props").keys().map(|p| format!("card.{p} = card.{p}; ")).collect();
        let listen: String = callbacks.iter().map(|c| format!("{c} => {{ }} ")).collect();
        self.doc += &format!(
            "import {{ {name} as Card{n} }} from \"plugin/{n}.slint\";\n\
             export component Wrapper{n} inherits Window {{ init => {{ {set}}} VerticalLayout {{ card := Card{n} {{ {listen}}} }} }}\n"
        );
        self.sources.push(source);
    }

    /// Compiles them the way the shell builds plugin UI and shows each one.
    fn check(self) {
        let count = self.sources.len();
        let mut compiler = slint_interpreter::Compiler::default();
        compiler.set_library_paths([(telescope_ui_kit::LIBRARY.to_string(), telescope_ui_kit::library_path())].into_iter().collect());
        let sources = self.sources;
        compiler.set_file_loader(move |path: &Path| {
            let ours = path.parent().is_some_and(|folder| folder.ends_with("plugin"));
            let n = path.file_stem().and_then(|stem| stem.to_str()).and_then(|stem| stem.parse::<usize>().ok());
            let found = n.filter(|_| ours).map(|n| Ok(sources[n].clone()));
            Box::pin(async move { found })
        });
        let result = spin_on(compiler.build_from_source(self.doc, Path::new("/root/cards.slint").to_path_buf()));
        let errors: Vec<String> = result.diagnostics().filter(|d| d.level() == slint_interpreter::DiagnosticLevel::Error).map(|d| d.to_string()).collect();
        assert!(errors.is_empty(), "{}", errors.join("\n"));
        i_slint_backend_testing::init_no_event_loop();
        for n in 0..count {
            result.component(&format!("Wrapper{n}")).expect("the wrapper").create().expect("an instance");
        }
    }
}

/// One test, because Slint's platform lives on the thread that first builds an instance.
#[test]
fn the_cards_have_what_their_plugins_use() {
    let mut cards = Cards::default();
    let mut monitoring = MonitoringPlugin::new();
    cards.add(&monitoring.card().expect("a card").ui, &["batt-moved", "temp-moved", "alert-toggled"]);

    let mut stats = telescope_setup::stats::StatsPlugin::new();
    cards.add(&stats.card().expect("a card").ui, &["view-picked"]);

    let callbacks: [(&str, &[&str]); 7] = [
        ("virtual-camera", &["check-clicked", "load-clicked", "unload-clicked", "persist-toggled", "extras-clicked", "uc-clicked",
                             "adb-clicked", "own-adb-clicked", "copy"]),
        ("video", &["hw-toggled", "gpu-picked", "restart-clicked", "saving-toggled", "zoom-committed", "zoom-step", "canvas-picked", "custom-committed", "custom-step",
                    "apply-clicked", "copy"]),
        ("frame-rate", &["overdrive-toggled"]),
        ("microphone", &["gain-picked", "limiter-toggled"]),
        ("phone-app", &["apk-clicked", "pick-done", "pick-cancelled"]),
        ("look", &["hues-picked", "lang-picked", "restart-clicked", "translate-clicked", "corners-picked", "text-picked", "density-picked", "contrast-picked",
                   "motion-picked", "tip-delay-moved", "tip-warm-toggled"]),
        ("about", &["author-clicked", "diag-clicked", "bug-clicked", "log-clicked", "help-clicked"]),
    ];
    for linux in [true, false] {
        let mut setup = common::setup_plugin().for_platform(linux);
        let sections = setup.settings_sections();
        assert_eq!(sections.len(), callbacks.len());
        for (section, (id, callbacks)) in sections.iter().zip(callbacks) {
            assert_eq!(section.id, id);
            cards.add(&section.ui, callbacks);
        }
    }
    cards.check();
}
