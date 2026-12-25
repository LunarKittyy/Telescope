//! Compiling a generated document with slint-interpreter. Plugins' .slint text, the shell's own frame and the kit come
//! through one file loader. A window that's kept for the next start (saved.rs) is compiled in English and translated as it's read back, any
//! other has every text put in the person's language first (slint_source::translate).

use crate::reach::{normalise, Reach};
use crate::saved;
use crate::slint_source::translate;
use slint_interpreter::{Compiler, ComponentDefinition};
use std::cell::Cell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

/// Where the files the shell makes up live. Nothing is read from here; the loader answers for it.
pub const ROOT: &str = "/telescope-ui";

/// The shell's own .slint files, by their path under ROOT.
pub fn shell_files() -> Vec<(String, String)> {
    vec![
        ("shell/frame.slint".into(), include_str!("../ui/frame.slint").into()),
        ("shell/ask.slint".into(), include_str!("../ui/ask.slint").into()),
        ("shell/settings.slint".into(), include_str!("../ui/settings.slint").into()),
        ("shell/preview.slint".into(), include_str!("../ui/preview.slint").into()),
        ("shell/restart-bar.slint".into(), include_str!("../ui/restart-bar.slint").into()),
        ("shell/card-order.slint".into(), include_str!("../ui/card-order.slint").into()),
        ("shell/edit-buttons.slint".into(), include_str!("../ui/edit-buttons.slint").into()),
        ("shell/cameras.slint".into(), include_str!("../ui/cameras.slint").into()),
    ]
}

thread_local! {
    static COMPILED: Cell<usize> = const { Cell::new(0) };
}

/// How many windows this thread had to compile, for tests.
pub fn compiled() -> usize {
    COMPILED.get()
}

/// Compiles `doc` (as ROOT/<name>) with `files` (paths under ROOT to source text) and returns `component`, out of its saved file when there is one.
pub fn compile(name: &str, doc: &str, files: Vec<(String, String)>, component: &str) -> Result<ComponentDefinition, String> {
    let started = Instant::now();
    let place = saved::place(name, doc, &files, component);
    let read = || {
        let def = place.as_ref()?.read(component)?;
        log::info!("{name} was read from its file in {} ms", started.elapsed().as_millis());
        Some(def)
    };
    if let Some(def) = read() {
        return Ok(def);
    }
    // Settings may be compiling ahead on its thread as it is opened, and then the rest of that is less work than doing it over
    let _turn = place.as_ref().map(saved::Place::turn);
    if let Some(def) = read() {
        return Ok(def);
    }
    compile_into(place.as_ref(), name, doc, &files, component)
}

/// Whether a window compiles, which is only tried once for the same one.
pub(crate) fn check(name: &str, doc: &str, files: Vec<(String, String)>, component: &str) -> Result<(), String> {
    let note = saved::folder().map(|folder| folder.join("checked").join(saved::id(name, doc, &files, component)));
    if note.as_ref().is_some_and(|note| note.exists()) {
        return Ok(());
    }
    compile_into(None, name, doc, &files, component)?;
    note.iter().for_each(|note| saved::note(note));
    Ok(())
}

/// Has a window in its file, compiling it if it isn't there. Nothing of it stays in memory.
pub(crate) fn save(name: &str, doc: &str, files: &[(String, String)], component: &str) -> Result<(), String> {
    let place = saved::place(name, doc, files, component).ok_or("compiled windows aren't saved here")?;
    save_in(&place, name, doc, files, component)
}

fn save_in(place: &saved::Place, name: &str, doc: &str, files: &[(String, String)], component: &str) -> Result<(), String> {
    let _turn = place.turn();
    if !place.is_saved() {
        compile_into(Some(place), name, doc, files, component)?;
    }
    if place.is_saved() { Ok(()) } else { Err(format!("{name} couldn't be saved")) }
}

/// The same on a thread, for a window that will be wanted later.
pub(crate) fn save_ahead(name: &'static str, doc: &str, files: Vec<(String, String)>, component: &'static str) {
    let Some(place) = saved::place(name, doc, &files, component) else { return };
    let doc = doc.to_string();
    // The compiler recurses deeply, and a thread gets less stack than the main one
    let _ = std::thread::Builder::new().name("save ahead".into()).stack_size(16 << 20).spawn(move || {
        if !place.is_saved() {
            let _ = save_in(&place, name, &doc, &files, component);
            // What the compiler used stays with the app until it's handed back
            (crate::window::app_hooks().release_memory)();
        }
    });
}

/// Compiles a window. With a place it's saved there, and what comes back is what the next start will read.
fn compile_into(place: Option<&saved::Place>, name: &str, doc: &str, files: &[(String, String)], component: &str) -> Result<ComponentDefinition, String> {
    let started = Instant::now();
    COMPILED.set(COMPILED.get() + 1);
    let made = (|| {
        if let Some(place) = place {
            match place.write(component, &from_source(name, doc, files, component, true)?) {
                Ok(def) => return Ok(def),
                Err(e) => log::warn!("{name} can't be saved for the next start: {e}"),
            }
        }
        from_source(name, doc, files, component, false)
    })();
    // tools/check_package.py looks for this line
    log::info!("{name} was compiled in {} ms", started.elapsed().as_millis());
    made
}

/// What the document's files may read besides the shell's own.
pub(crate) fn reach(doc: &str) -> Reach {
    Reach::new(&telescope_ui_kit::library_path(), telescope_ui_kit::LIBRARY, doc, Path::new(ROOT))
}

/// Runs the compiler. `english` leaves the texts as they're written, with their contexts.
fn from_source(name: &str, doc: &str, files: &[(String, String)], component: &str, english: bool) -> Result<ComponentDefinition, String> {
    let texts: Texts = if english { str::to_string } else { translate };
    let mut known: HashMap<PathBuf, String> = HashMap::new();
    for (path, text) in shell_files().iter().chain(files) {
        known.insert(Path::new(ROOT).join(path), texts(text));
    }
    let known = Rc::new(known);
    // The made-up document has texts of its own (the Settings rail, the header bar)
    let doc = &texts(doc);
    // A plugin may use Slint's own widgets, which need the style's std-widgets-impl and can't have the kit's menus in its place: that
    // window keeps Slint's menus. A file only the loader reads shows it by failing, or by a panic for the widgets that are built in
    let stock = doc.contains("std-widgets") || known.values().any(|text| text.contains("std-widgets"));
    if !stock {
        let with_menus = std::panic::AssertUnwindSafe(|| build(name, doc, known.clone(), component, true, english));
        if let Ok(Ok(def)) = std::panic::catch_unwind(with_menus) {
            return Ok(def);
        }
    }
    build(name, doc, known, component, false, english)
}

/// Gives a text back in the language the document is compiled in.
type Texts = fn(&str) -> String;

fn build(name: &str, doc: &str, known: Rc<HashMap<PathBuf, String>>, component: &str, kit_menus: bool, english: bool) -> Result<ComponentDefinition, String> {
    let mut compiler = Compiler::default();
    compiler.set_library_paths([(telescope_ui_kit::LIBRARY.to_string(), telescope_ui_kit::library_path())].into_iter().collect());
    if kit_menus {
        // The kit's menus, in place of the style's (ui/menus/std-widgets-impl.slint)
        compiler.set_include_paths(vec![telescope_ui_kit::library_path().join("menus")]);
    }
    if english {
        // Slint puts the component's name on a text without a context of its own, which the translations don't know
        compiler.set_default_translation_context(slint_interpreter::DefaultTranslationContext::None);
    }
    // Slint reads whatever an import names when this loader says nothing, so every refusal is an answer (Some(Err))
    let reach = reach(doc);
    compiler.set_file_loader(move |path: &Path| {
        let found = load(&known, &reach, path, if english { str::to_string } else { translate });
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
        Some(def) if errors.is_empty() => Ok(def),
        _ => Err(if errors.is_empty() { format!("{component} isn't in {name}") } else { errors }),
    }
}

/// A file for the compiler: the shell's own, the kit's, or an added plugin's (only its own folder and what its files import from it).
/// `known` has been through `texts` already.
fn load(known: &HashMap<PathBuf, String>, reach: &Reach, path: &Path, texts: Texts) -> Option<io::Result<String>> {
    let missing = || io::Error::new(io::ErrorKind::NotFound, "no such file");
    let slint_file = |path: &Path| path.extension().is_some_and(|e| e == "slint").then(|| std::fs::read_to_string(path).ok()).flatten();
    let path = &normalise(path);
    if path.starts_with(ROOT) {
        return Some(known.get(path).cloned().ok_or_else(missing));
    }
    if reach.in_kit(path) {
        // A real file of the kit: read it here so its texts get translated too
        return Some(slint_file(path).map(|text| texts(&text)).ok_or_else(missing));
    }
    let Some(root) = reach.plugin_folder(path) else {
        return Some(Err(io::Error::new(io::ErrorKind::PermissionDenied, format!("{} isn't a file a plugin may use", path.display()))));
    };
    let Some(text) = known.get(path).cloned().or_else(|| slint_file(path).map(|text| texts(&text))) else { return Some(Err(missing())) };
    Some(reach.vet(path, &root, &text).map(|()| text).map_err(|why| io::Error::new(io::ErrorKind::PermissionDenied, why)))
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

    #[test]
    fn a_window_saved_ahead_hands_back_the_compilers_memory() {
        static RELEASED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let released = || RELEASED.load(std::sync::atomic::Ordering::SeqCst);
        let count = || {
            RELEASED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        };
        crate::window::use_app_hooks(crate::window::AppHooks {
            build: String::new,
            commit: || "",
            release_memory: count,
            release_memory_soon: || {},
            frames_are_coming: |_| {},
            relaunch: |_| Ok(()),
            save_windows: |_, _| Err(io::ErrorKind::Unsupported.into()),
        });
        saved::use_folder(Some(scratch_dir("compile-ahead")));
        let doc = "export component Probe inherits Window { }";
        save_ahead("probe.slint", doc, Vec::new(), "Probe");
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        while released() == 0 && Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(released() == 1 && saved::place("probe.slint", doc, &[], "Probe").unwrap().is_saved());
        saved::use_folder(None);
    }

    const PROBE: &str = "export component Probe inherits Window { }";

    /// Compiles the probe on a thread of its own, into `folder`: how it went, and how many windows it had to compile for that.
    fn on_a_thread(folder: &Path) -> std::thread::JoinHandle<(Result<(), String>, usize)> {
        let folder = folder.to_path_buf();
        std::thread::spawn(move || {
            crate::offscreen::install();
            saved::use_folder(Some(folder));
            let made = compile("probe.slint", PROBE, Vec::new(), "Probe").map(drop);
            (made, compiled())
        })
    }

    fn place_in(folder: &Path) -> saved::Place {
        saved::use_folder(Some(folder.to_path_buf()));
        saved::place("probe.slint", PROBE, &[], "Probe").unwrap()
    }

    #[test]
    fn a_window_that_is_being_compiled_already_is_waited_for() {
        let place = place_in(&scratch_dir("compile-turns"));
        let turn = place.turn();
        let other = on_a_thread(&saved::folder().unwrap());
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!other.is_finished(), "it didn't wait");
        compile_into(Some(&place), "probe.slint", PROBE, &[], "Probe").unwrap();
        drop(turn);
        assert_eq!(other.join().unwrap(), (Ok(()), 0), "it was compiled twice");
        // One that gives up lets the next one do it
        let place = place_in(&scratch_dir("compile-turns-given-up"));
        let turn = place.turn();
        let other = on_a_thread(&saved::folder().unwrap());
        drop(turn);
        assert_eq!(other.join().unwrap(), (Ok(()), 1));
    }

    /// Another program's lock on the window: the same file, opened once more.
    fn lock_of_another(folder: &Path) -> std::fs::File {
        let id = saved::id("probe.slint", PROBE, &[], "Probe");
        std::fs::create_dir_all(folder.join("turns")).unwrap();
        let file = std::fs::File::create(folder.join("turns").join(id)).unwrap();
        file.lock().unwrap();
        file
    }

    #[test]
    fn a_start_doesnt_wait_for_another_program_that_may_be_stopped() {
        let folder = scratch_dir("compile-other-program");
        let _held = lock_of_another(&folder);
        assert_eq!(on_a_thread(&folder).join().unwrap(), (Ok(()), 1));
        assert!(place_in(&folder).is_saved());
    }

    #[test]
    fn programs_take_turns_in_a_folder_named_by_hand_and_one_that_cant_be_written_keeps_nobody() {
        let folder = scratch_dir("compile-named");
        std::env::set_var("TELESCOPE_SAVED_WINDOWS", &folder);
        let held = lock_of_another(&folder);
        let other = on_a_thread(&folder);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!other.is_finished(), "it didn't wait");
        compile_into(Some(&place_in(&folder)), "probe.slint", PROBE, &[], "Probe").unwrap();
        drop(held);
        assert_eq!(other.join().unwrap(), (Ok(()), 0), "it was compiled twice");
        // A file in the place of the folder, which no system lets anyone write into
        let blocked = folder.join("blocked");
        std::fs::write(&blocked, "").unwrap();
        std::env::set_var("TELESCOPE_SAVED_WINDOWS", &blocked);
        assert_eq!(on_a_thread(&blocked).join().unwrap(), (Ok(()), 1));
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
        // Its folder has another name each time, so nobody could use what it saves
        saved::use_folder(None);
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
