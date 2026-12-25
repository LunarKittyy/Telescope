//! The cards' .slint compile against ui-kit the way the shell builds plugin UI, and every property the plugin sets and
//! callback it listens for is really there.

use std::path::Path;
use telescope_core::plugin::Plugin;
use telescope_core::ui::{SlintSource, UiSpec};
use telescope_effects::background::BackgroundPlugin;
use telescope_effects::chroma_key::ChromaKeyPlugin;
use telescope_effects::cinema::CinemaPlugin;
use telescope_effects::colour_grading::ColourGradingPlugin;
use telescope_effects::composite_plugin::CompositePlugin;
use telescope_effects::desk::DeskPlugin;
use telescope_effects::face_exposure::FaceExposurePlugin;
use telescope_effects::framing::FramingPlugin;
use telescope_effects::name_tag::NameTagPlugin;
use telescope_effects::notes::NotesPlugin;
use telescope_effects::fun_pack::FunPackPlugin;
use telescope_effects::on_air_plugin::OnAirPlugin;
use telescope_effects::photos::PhotosPlugin;
use telescope_effects::privacy_blur::PrivacyBlurPlugin;
use telescope_effects::phototrap::PhototrapPlugin;
use telescope_effects::stargazer::StargazerPlugin;
use telescope_effects::qr_reader::QrReaderPlugin;
use telescope_effects::stereo_plugin::StereoPlugin;
use telescope_effects::transforms::TransformsPlugin;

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

    /// A piece that isn't a card: it only has to compile.
    fn add_piece(&mut self, component: &str, source: String) {
        let n = self.sources.len();
        self.doc += &format!("import {{ {component} }} from \"plugin/{n}.slint\";\nexport component Wrapper{n} inherits Window {{ {component} {{ }} }}\n");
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
    cards.add(&ColourGradingPlugin::new().card().expect("a card").ui, &[]);
    cards.add(&TransformsPlugin::new().card().expect("a card").ui, &[]);
    cards.add(&ChromaKeyPlugin::new().card().expect("a card").ui, &["reset-clicked"]);
    cards.add(&FunPackPlugin::new().card().expect("a card").ui, &["reset-clicked"]);
    let mut notes = NotesPlugin::new();
    cards.add(&notes.card().expect("a card").ui, &[
        "set-picked", "new-clicked", "delete-clicked", "text-edited", "size-moved", "scroll-picked", "speed-moved", "back-clicked",
        "play-toggled", "next-clicked", "send-clicked", "clear-clicked", "reset-clicked",
    ]);
    let mut tag = NameTagPlugin::new();
    cards.add(&tag.card().expect("a card").ui, &["switch-toggled-by-hand", "text-edited", "choice-picked", "reset-clicked"]);
    let mut desk = DeskPlugin::new();
    cards.add(&desk.card().expect("a card").ui, &[
        "switch-toggled-by-hand", "mark-clicked", "done-clicked", "cancel-clicked", "reset-clicked", "clean-picked", "shape-picked", "stretch-moved",
    ]);
    let mut photos = PhotosPlugin::new();
    cards.add(&photos.card().expect("a card").ui, &[
        "take-clicked", "open-clicked", "tile-picked", "tile-step", "tile-hold-down", "tile-hold-up", "quality-moved", "timer-picked", "best-toggled", "folder-clicked", "reset-clicked",
        "shot-focus-moved", "shot-focus-reset",
    ]);
    let mut trap = PhototrapPlugin::new();
    cards.add(&trap.card().expect("a card").ui, &["switch-toggled-by-hand", "draw-clicked", "clear-clicked", "sensitivity-moved", "count-moved", "pause-moved", "night-toggled", "shot-focus-moved", "shot-focus-reset"]);
    let mut stargazer = StargazerPlugin::new();
    cards.add(&stargazer.card().expect("a card").ui, &["mode-picked", "input-picked", "frames-moved", "keep-moved", "trail-moved", "photo-count-moved", "photo-every-moved", "run-clicked", "save-clicked", "reset-clicked", "settings-reset-clicked", "camera-toggled", "open-clicked", "customize-toggled", "shutter-picked", "iso-picked"]);
    let mut composite = CompositePlugin::new();
    cards.add(&composite.card().expect("a card").ui, &["edit-clicked"]);
    cards.add_piece("CompositeEditor", concat!(include_str!("../ui/parts.slint"), "\n", include_str!("../ui/composite_editor.slint")).to_string());
    let mut stereo = StereoPlugin::new();
    cards.add(&stereo.card().expect("a card").ui, &[
        "switch-toggled-by-hand", "look-picked", "depth-moved", "height-moved", "size-moved", "tilt-left-moved", "tilt-right-moved", "timing-moved", "fine-toggled", "swap-toggled",
        "match-clicked", "reset-match-clicked", "reset-clicked",
    ]);
    let mut qr = QrReaderPlugin::new();
    cards.add(&qr.card().expect("a card").ui, &["switch-toggled-by-hand", "notify-toggled", "copy-clicked"]);
    let mut background = BackgroundPlugin::new();
    cards.add(&background.card().expect("a card").ui, &["mode-picked", "blur-moved", "edges-moved", "cut-in-moved", "picture-clicked", "high-quality-toggled", "cutout-download-clicked", "reset-clicked"]);
    let mut privacy = PrivacyBlurPlugin::new();
    cards.add(&privacy.card().expect("a card").ui, &["control", "download-clicked", "reset-clicked"]);
    let mut filters = telescope_effects::filters::FiltersPlugin::new();
    cards.add(&filters.card().expect("a card").ui, &["control", "download-clicked", "reset-clicked"]);
    let mut framing = FramingPlugin::new();
    cards.add(&framing.card().expect("a card").ui, &[
        "switch-toggled-by-hand", "framing-moved", "speed-moved", "room-moved", "hand-toggled", "download-clicked", "reset-clicked",
    ]);
    let mut face = FaceExposurePlugin::new();
    cards.add(&face.card().expect("a card").ui, &["switch-toggled-by-hand", "follow-clicked", "download-clicked"]);
    // Cinema tools has a card, and its colours and sliders in the Video tab
    let mut cinema = CinemaPlugin::new();
    cards.add(&cinema.card().expect("a card").ui, &["control", "reset-clicked"]);
    let section = cinema.settings_sections().remove(0);
    cards.add(&section.ui, &["control", "reset-clicked"]);
    // Every kind of control with everything a script can write about it, on a card and in Settings
    let row = |key: &str, more: serde_json::Value| {
        let mut c = serde_json::json!({"key": key, "tip": "Tip", "icon": "blur", "shortcut": "Do it", "needs": "on", "section": "Heading"});
        c.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        c
    };
    let all = serde_json::json!({"title": "All {of} \"them\"", "tip": "Tip", "icon": "blur", "reset": "Back", "controls": [
        {"key": "on", "switch": "On", "header": true}, row("plain", serde_json::json!({"switch": "Switch"})), row("much", serde_json::json!({"slider": "Slider", "unit": " %"})),
        row("more", serde_json::json!({"slider": "Under it", "under": "much"})), row("mode", serde_json::json!({"choice": "Choice", "options": [["a", "A"], ["b", "B"]]})), row("now", serde_json::json!({"button": "Button"})),
    ]});
    let all = telescope_core::controls::Controls::from_json("all", &all, telescope_ui_kit::has_icon).unwrap().note("Note", "Detail");
    cards.add(&all.card().unwrap().ui, &["control", "reset-clicked"]);
    cards.add(&all.in_settings("video", 1, "vision", "words".into()).settings_sections()[0].ui, &["control", "reset-clicked"]);
    a_control_can_have_any_key(&mut cards);
    // On Air has no card: a button in the header bar and its tab in Settings
    let mut on_air = OnAirPlugin::new(std::sync::Arc::new(telescope_core::testing::FakeWeb::default()));
    cards.add(&on_air.header_widget().expect("a header button"), &["clicked"]);
    let section = on_air.settings_sections().remove(0);
    cards.add(&section.ui, &[
        "trigger-picked", "page-toggled", "new-link-clicked", "address-picked", "copy-clicked", "url-edited", "method-picked", "on-edited",
        "off-edited", "test-clicked", "sign-reset-clicked", "webhook-reset-clicked",
    ]);
    cards.check();
}

/// A script's keys can be words that Card, the card's own text or Slint already have, or another control's key with an ending.
fn a_control_can_have_any_key(cards: &mut Cards) {
    let keys = ["strength", "strength_text", "text", "value", "width", "height", "x", "title", "tip", "icon", "hue", "visible", "active", "enabled", "idle", "blocked", "reset_shown", "reset_clicked", "control", "vision_text", "problem", "root", "parent", "self", "if", "in", "property", "float"];
    for kind in ["switch", "slider", "choice", "button"] {
        let list: Vec<serde_json::Value> = keys.iter().map(|key| {
            let mut c = serde_json::json!({"key": key, "options": [["a", "A"], ["b", "B"]]});
            c[kind] = serde_json::json!("Label");
            if kind == "slider" && *key != "width" {
                c["under"] = serde_json::json!("width");
            }
            if ["switch", "button"].contains(&kind) {
                c["needs"] = serde_json::json!("visible");
            }
            c
        }).collect();
        let card = telescope_core::controls::Controls::from_json("any", &serde_json::json!({"title": "Any", "reset": "Back", "controls": list}), telescope_ui_kit::has_icon).unwrap();
        cards.add(&card.card().unwrap().ui, &["control", "reset-clicked"]);
    }
}

/// Desk's Width and Height sliders go back to 100% by a double-click (slider.set_snaps([100]) in desk.py).
#[test]
fn desks_width_and_height_sliders_have_100_for_their_default() {
    let card = include_str!("../ui/desk.slint");
    for line in ["has-default: true;", "default-value: 100;"] {
        assert_eq!(card.matches(line).count(), 2, "{line}");
    }
    assert!(!card.contains("Pad {"), "no card uses the pad now");
}
