//! Compiling a generated document with slint-interpreter. Plugins' .slint text, the shell's own frame and the kit come
//! through one file loader, which also puts every text in the person's language first (slint_source::translate).

use crate::reach::{normalise, Reach};
use crate::saved;
use crate::slint_source::translate;
use slint_interpreter::{Compiler, ComponentDefinition};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Where the files the shell makes up live. Nothing is read from here; the loader answers for it.
pub const ROOT: &str = "/telescope-ui";

/// The shell's own .slint files, by their path under ROOT.
pub fn shell_files() -> Vec<(String, String)> {
    vec![
        ("shell/frame.slint".into(), include_str!("../ui/frame.slint").into()),
        ("shell/settings.slint".into(), include_str!("../ui/settings.slint").into()),
        ("shell/preview.slint".into(), include_str!("../ui/preview.slint").into()),
        ("shell/restart-bar.slint".into(), include_str!("../ui/restart-bar.slint").into()),
        ("shell/card-order.slint".into(), include_str!("../ui/card-order.slint").into()),
    ]
}

/// Where the compiler gets its files' texts, and how: in the person's language, or as written for a window that's saved.
pub(crate) struct Sources {
    known: HashMap<PathBuf, String>,
    reach: Reach,
    english: bool,
    /// The files read so far that aren't the shell's own, in order, with their text's hash.
    read: RefCell<Vec<(PathBuf, saved::Hash)>>,
}

impl Sources {
    pub(crate) fn new(doc: &str, files: &[(String, String)], english: bool) -> Sources {
        let known = shell_files().into_iter().chain(files.iter().cloned()).map(|(path, text)| (Path::new(ROOT).join(path), text)).collect();
        // Slint reads whatever an import names when the loader says nothing, so every refusal is an answer (Some(Err))
        let reach = Reach::new(&telescope_ui_kit::library_path(), telescope_ui_kit::LIBRARY, doc, Path::new(ROOT));
        Sources { known, reach, english, read: RefCell::default() }
    }

    /// A file for the compiler: the shell's own, the kit's, or an added plugin's (only its own folder and what its files import from it).
    pub(crate) fn load(&self, path: &Path) -> io::Result<String> {
        let text = self.text(path)?;
        Ok(if self.english { text } else { translate(&text) })
    }

    fn text(&self, path: &Path) -> io::Result<String> {
        let missing = || io::Error::new(io::ErrorKind::NotFound, "no such file");
        let slint_file = |path: &Path| path.extension().is_some_and(|e| e == "slint").then(|| std::fs::read_to_string(path).ok()).flatten();
        let path = &normalise(path);
        if path.starts_with(ROOT) {
            return self.known.get(path).cloned().ok_or_else(missing);
        }
        let text = if self.reach.in_kit(path) {
            slint_file(path).ok_or_else(missing)?
        } else {
            let denied = |why: String| io::Error::new(io::ErrorKind::PermissionDenied, why);
            let root = self.reach.plugin_folder(path).ok_or_else(|| denied(format!("{} isn't a file a plugin may use", path.display())))?;
            let text = self.known.get(path).cloned().or_else(|| slint_file(path)).ok_or_else(missing)?;
            self.reach.vet(path, &root, &text).map_err(denied)?;
            text
        };
        if self.english {
            self.read.borrow_mut().push((path.clone(), saved::hash(&[text.as_bytes()])));
        }
        Ok(text)
    }
}

/// Compiles `doc` (as ROOT/<name>) with `files` (paths under ROOT to source text) and returns `component`: read back from an earlier start
/// when nothing it's made from changed (saved.rs).
pub fn compile(name: &str, doc: &str, files: Vec<(String, String)>, component: &str) -> Result<ComponentDefinition, String> {
    let started = std::time::Instant::now();
    let (made, how) = match saved::folders() {
        Some(folders) => saved_or_compiled(name, doc, &files, component, &folders),
        None => (compile_as(name, doc, &files, component, false).map(|(def, _)| def), "compiled"),
    };
    if std::env::var_os("TELESCOPE_T0").is_some() {
        println!("compile-ms {name} {:.1} {how}", started.elapsed().as_secs_f64() * 1e3);
    }
    made
}

fn saved_or_compiled(name: &str, doc: &str, files: &[(String, String)], component: &str, folders: &saved::Folders) -> (Result<ComponentDefinition, String>, &'static str) {
    let kit = telescope_ui_kit::library_path();
    let id = saved::id(name, doc, files, component);
    if let Some(def) = folders.find(&id, component, &kit, || Sources::new(doc, files, true)) {
        return (Ok(def), "saved");
    }
    let (def, read) = match compile_as(name, doc, files, component, true) {
        Ok(made) => made,
        Err(e) => return (Err(e), "failed"),
    };
    // What this start shows is what the next one will read back
    match folders.keep(&id, component, &kit, &def, &read) {
        Ok(def) => (Ok(def), "compiled and saved"),
        Err(e) => {
            log::warn!("{name} couldn't be saved for the next start: {e}");
            (compile_as(name, doc, files, component, false).map(|(def, _)| def), "compiled twice")
        }
    }
}

/// Compiles a window that will be wanted later and saves it, on a thread of its own, unless it's saved already.
pub(crate) fn save_ahead(name: &'static str, doc: String, files: Vec<(String, String)>, component: &'static str) {
    let Some(folders) = saved::folders() else { return };
    let work = move || {
        let kit = telescope_ui_kit::library_path();
        let id = saved::id(name, &doc, &files, component);
        if folders.holds(&id, &kit, || Sources::new(&doc, &files, true)) {
            return;
        }
        let started = std::time::Instant::now();
        let made = compile_as(name, &doc, &files, component, true).and_then(|(def, read)| folders.write(&id, &kit, &def, &read));
        match made {
            Ok(()) => log::info!("{name} was saved for its first opening ({:.0} ms)", started.elapsed().as_secs_f64() * 1e3),
            Err(e) => log::info!("{name} couldn't be saved ahead: {}", e.trim_end()),
        }
    };
    // The compiler recurses deeply, and a thread gets less stack than the main one
    let _ = std::thread::Builder::new().name("save ahead".into()).stack_size(16 << 20).spawn(work);
}

pub(crate) type Made = (ComponentDefinition, Vec<(PathBuf, saved::Hash)>);

/// Runs the compiler. `english` leaves the texts as written, with their contexts, and lists the files that were read.
pub(crate) fn compile_as(name: &str, doc: &str, files: &[(String, String)], component: &str, english: bool) -> Result<Made, String> {
    // The made-up document has texts of its own (the Settings rail, the top bar)
    let text = &if english { doc.to_string() } else { translate(doc) };
    // A plugin may use Slint's own widgets, which need the style's std-widgets-impl and can't have the kit's menus in its place: that
    // window keeps Slint's menus. A file only the loader reads shows it by failing, or by a panic for the widgets that are built in
    let stock = doc.contains("std-widgets") || files.iter().any(|(_, text)| text.contains("std-widgets"));
    let sources = || Rc::new(Sources::new(doc, files, english));
    if !stock {
        let with_menus = std::panic::AssertUnwindSafe(|| build(name, text, sources(), component, true));
        if let Ok(Ok(made)) = std::panic::catch_unwind(with_menus) {
            return Ok(made);
        }
    }
    build(name, text, sources(), component, false)
}

fn build(name: &str, doc: &str, sources: Rc<Sources>, component: &str, kit_menus: bool) -> Result<Made, String> {
    let mut compiler = Compiler::default();
    compiler.set_library_paths([(telescope_ui_kit::LIBRARY.to_string(), telescope_ui_kit::library_path())].into_iter().collect());
    if kit_menus {
        // The kit's menus, in place of the style's (ui/menus/std-widgets-impl.slint)
        compiler.set_include_paths(vec![telescope_ui_kit::library_path().join("menus")]);
    }
    if sources.english {
        // A text without a context of its own has to be told from one with, when it's translated later
        compiler.set_default_translation_context(slint_interpreter::DefaultTranslationContext::None);
    }
    let loader = sources.clone();
    compiler.set_file_loader(move |path: &Path| {
        let found = Some(loader.load(path));
        Box::pin(async move { found })
    });
    let path = Path::new(ROOT).join(name);
    let result = spin_on(compiler.build_from_source(doc.to_string(), path));
    let mut errors = String::new();
    for d in result.diagnostics() {
        if d.level() == slint_interpreter::DiagnosticLevel::Error {
            errors.push_str(&format!("{d}\n"));
        } else {
            log::debug!("{d}");
        }
    }
    match result.component(component) {
        Some(def) if errors.is_empty() => Ok((def, sources.read.take())),
        _ => Err(if errors.is_empty() { format!("{component} isn't in {name}") } else { errors }),
    }
}

/// Compiling never waits on anything (the loader answers straight away), so polling once more is enough.
pub fn spin_on<F: std::future::Future>(f: F) -> F::Output {
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::testing::scratch_dir;

    #[test]
    fn the_made_up_document_is_translated_too() {
        i_slint_backend_testing::init_no_event_loop();
        telescope_core::i18n::set_translator(|m| (m == "Search settings").then(|| "Suchen".to_string()));
        let doc = r#"export component Probe inherits Window { out property <string> says: @tr("Search settings"); }"#;
        let ui = compile("probe.slint", doc, Vec::new(), "Probe").unwrap().create().unwrap();
        assert_eq!(ui.get_property("says").unwrap(), slint_interpreter::Value::String("Suchen".into()));
        telescope_core::i18n::set_translator(|_| None);
    }

    /// Two plugin folders, as a plugin's card file would see them.
    fn folders() -> (PathBuf, PathBuf) {
        let root = scratch_dir("compile-reach");
        let (mine, other) = (root.join("mine"), root.join("other"));
        for dir in [&mine, &other] {
            std::fs::create_dir_all(dir.join("sub")).unwrap();
            std::fs::write(dir.join("plugin.json"), "{}").unwrap();
            std::fs::write(dir.join("helper.slint"), "export component Helper inherits Rectangle { }\n").unwrap();
            std::fs::write(dir.join("sub/image.png"), "").unwrap();
        }
        (mine, other)
    }

    /// Compiles `body` as the card file of the plugin in `mine`, the way the popout window does: the document only imports it.
    fn card(mine: &Path, body: &str) -> Result<(), String> {
        let file = mine.join("card.slint");
        std::fs::write(&file, body).unwrap();
        let doc = format!("export {{ Probe }} from {:?};\n", file.to_string_lossy());
        compile("probe.slint", &doc, Vec::new(), "Probe").map(drop)
    }

    // The vendored interpreter shrinks these (vendor/slint-interpreter/PATCH.txt)
    #[test]
    fn a_compiled_document_keeps_no_spare_room_in_its_lists() {
        // Five of each, since a list filled by pushing would have room for eight
        let properties: String = (0..5).map(|i| format!("in property <length> p{i}; ")).collect();
        let items: String = (0..5).map(|i| format!("Rectangle {{ width: root.p{i}; }} ")).collect();
        let doc = format!("export component Probe inherits Rectangle {{ {properties}{items}}}");
        let result = spin_on(Compiler::default().build_from_source(doc, Path::new(ROOT).join("probe.slint")));
        let unit = result.compilation_unit(i_slint_core::InternalToken).expect("compiles");
        assert!(unit.sub_components.iter().any(|c| c.items.len() > 5 && c.properties.len() >= 5));
        for c in unit.sub_components.iter() {
            assert_eq!(c.properties.capacity(), c.properties.len(), "properties of {}", c.name);
            assert_eq!(c.items.capacity(), c.items.len(), "items of {}", c.name);
            assert_eq!(c.geometries.capacity(), c.geometries.len(), "geometries of {}", c.name);
            assert_eq!(c.property_init.capacity(), c.property_init.len(), "initial values of {}", c.name);
        }
    }

    #[test]
    fn a_plugins_files_reach_its_own_folder_and_the_kit() {
        let (mine, _) = folders();
        let own = "import { Helper } from \"helper.slint\";\nimport { Theme } from \"@ui-kit/ui-kit.slint\";\n\
                   export component Probe inherits Rectangle { Helper { } Image { source: @image-url(\"sub/image.png\"); } }\n";
        card(&mine, own).unwrap();
    }

    #[test]
    fn a_plugins_files_cant_import_another_plugins_or_any_other_file() {
        let (mine, other) = folders();
        let other_helper = other.join("helper.slint");
        for bad in ["import { Helper } from \"../other/helper.slint\";\nexport component Probe inherits Rectangle { Helper { } }\n".to_string(),
                    format!("import {{ Helper }} from {:?};\nexport component Probe inherits Rectangle {{ Helper {{ }} }}\n", other_helper.to_string_lossy()),
                    "import { Helper } from \"/etc/helper.slint\";\nexport component Probe inherits Rectangle { Helper { } }\n".to_string()] {
            let error = card(&mine, &bad).unwrap_err();
            assert!(error.contains("outside the plugin") || error.contains("isn't a file a plugin may use"), "{bad}: {error}");
        }
    }

    #[test]
    fn a_plugins_images_stay_in_its_folder_too() {
        let (mine, _) = folders();
        for path in ["../other/sub/image.png", "/etc/hostname"] {
            let body = format!("export component Probe inherits Rectangle {{ Image {{ source: @image-url({path:?}); }} }}\n");
            let error = card(&mine, &body).unwrap_err();
            assert!(error.contains("outside the plugin"), "{path}: {error}");
        }
    }

    #[test]
    fn a_file_imported_by_a_plugins_file_is_checked_as_well() {
        let (mine, _) = folders();
        std::fs::write(mine.join("sub/inner.slint"), "export component Inner inherits Rectangle { Image { source: @image-url(\"../../other/sub/image.png\"); } }\n").unwrap();
        let body = "import { Inner } from \"sub/inner.slint\";\nexport component Probe inherits Rectangle { Inner { } }\n";
        let error = card(&mine, body).unwrap_err();
        assert!(error.contains("outside the plugin"), "{error}");
    }
}
