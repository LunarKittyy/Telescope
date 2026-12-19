// The 3D card at its narrowest, in every language the desktop has.
use slint::ComponentHandle;
use telescope_core::i18n::{self, tr};
use telescope_core::plugin::Plugin;
use telescope_core::ui::SlintSource;
use telescope_effects::stereo_plugin::StereoPlugin;
use telescope_shell::offscreen;
use telescope_shell::slint_source::to_property;

#[test]
fn reset_match_stays_in_a_narrow_3d_card_in_every_language() {
    offscreen::install();
    let locale = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../locale");
    i18n::use_folder(&locale);
    for file in std::fs::read_dir(&locale).unwrap() {
        let name = file.unwrap().file_name().into_string().unwrap();
        let Some(lang) = name.strip_suffix(".po") else { continue };
        i18n::load(Some(lang));
        let card = StereoPlugin::new().card().expect("a card").ui;
        let SlintSource::Text(mut source) = card.source else { panic!("source text") };
        source.push_str("\nexport { Theme }");
        // As a file of its own, which is what gets translated
        let component = &card.component;
        let doc = format!("import {{ {component}, Theme }} from \"card.slint\";\nexport {{ {component}, Theme }}");
        let def = telescope_shell::compile::compile("doc.slint", &doc, vec![("card.slint".into(), source)], component).expect("the card compiles");
        let ui = def.create().unwrap();
        for (key, value) in card.props.as_object().unwrap() {
            ui.set_property(key, to_property(&ui, key, value)).unwrap();
        }
        ui.window().set_size(slint::LogicalSize::new(300.0, 900.0));
        ui.show().unwrap();
        offscreen::pump();
        let reset = i_slint_backend_testing::ElementHandle::find_by_accessible_label(&ui, &tr("Reset match")).next().expect("Reset match");
        let right = reset.absolute_position().x + reset.size().width;
        assert!(right <= 300.0 - 7.5, "{lang}: Reset match ends at {right}");
        ui.hide().unwrap();
    }
    i18n::load(Some("en"));
}
