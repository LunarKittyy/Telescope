//! Compiled windows kept between starts. Compiling the window's .slint is most of a start, and what comes out only changes when the cards,
//! their order, the kit or Telescope itself do. So it goes to a file in English (ComponentDefinition::save in the vendored interpreter), and
//! a later start reads it back and puts the texts in the person's language on the way in.
//!
//! A file is named by a hash of everything the compiler could read, and starts with a hash of that name and what's in it. Without a right one
//! the window is compiled. TELESCOPE_SAVED_WINDOWS=off never saves or reads any, and TELESCOPE_SAVED_WINDOWS=FOLDER keeps them there, also for
//! scenes and tests, which is how CI compiles the windows many tests share only once and keeps them for the next run. A test that says where
//! (use_folder) isn't asked again.
//!
//! A package comes with a fresh start's windows, in the kit's `compiled` folder under fixed names so an update replaces them. One that was made
//! from anything else than this start's doesn't match and isn't used.

use slint_interpreter::ComponentDefinition;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use telescope_core::i18n::{tr, tr_ctx};

/// How many stay in the folder: the main window, Settings and the small ones, and the main window and Settings of the cards before.
const KEPT: usize = 8;
/// And how many notes that an added plugin's card or settings section compiled. They're empty files.
const NOTES_KEPT: usize = 200;
/// A half-written file this old was left behind. A younger one may be another Telescope's, still being written.
const LEFTOVER_AFTER: Duration = Duration::from_secs(600);

/// How long another program's compiling is waited for in a folder named by hand. A slow computer needs about 20 s for the largest window.
const TURN_AT_MOST: Duration = Duration::from_secs(60);

thread_local! {
    /// What use_folder said, if it was called.
    static FOLDER: RefCell<Option<Option<PathBuf>>> = const { RefCell::new(None) };
}

/// Where this thread's windows are saved from now on, or None to compile each one. Until it's said TELESCOPE_SAVED_WINDOWS decides.
pub fn use_folder(folder: Option<PathBuf>) {
    FOLDER.set(Some(folder));
}

/// The folder in TELESCOPE_SAVED_WINDOWS: Some(None) for off.
fn named_folder() -> Option<Option<PathBuf>> {
    std::env::var_os("TELESCOPE_SAVED_WINDOWS").map(|named| (named != "off").then(|| named.into()))
}

/// The real app's: this computer's cache folder, or the dev profile's own.
pub fn use_usual_folder() {
    let env = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = if cfg!(windows) {
        env("LOCALAPPDATA").map(|p| p.join("Telescope").join("cache"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|p| p.join("Library/Caches/Telescope"))
    } else {
        env("XDG_CACHE_HOME").or_else(|| Some(env("HOME")?.join(".cache"))).map(|p| p.join("telescope"))
    };
    use_folder(named_folder().unwrap_or_else(|| telescope_core::config::dev_profile().or(cache).map(|folder| folder.join("windows"))));
    folder().iter().for_each(|folder| clear_leftovers(folder));
}

/// Removes the half-written files that earlier starts left behind (named after the process that wrote them).
fn clear_leftovers(folder: &Path) {
    for entry in [folder.to_path_buf(), folder.join("checked")].iter().flat_map(|f| std::fs::read_dir(f).into_iter().flatten().flatten()) {
        let half = entry.path().extension().is_some_and(|e| e.as_encoded_bytes().iter().all(u8::is_ascii_digit));
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > LEFTOVER_AFTER);
        if half && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Where a package has the windows it comes with.
pub fn shipped_folder() -> PathBuf {
    telescope_ui_kit::library_path().join("compiled")
}

/// Where windows are saved, if they are.
pub(crate) fn folder() -> Option<PathBuf> {
    FOLDER.with_borrow(Clone::clone).or_else(named_folder).flatten()
}

fn hash<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> ring::digest::Digest {
    let mut all = ring::digest::Context::new(&ring::digest::SHA256);
    for part in parts {
        all.update(&(part.len() as u64).to_le_bytes());
        all.update(part);
    }
    all.finish()
}

/// Every .slint file under `folder`, by its place in it.
fn slint_files(folder: &Path, inside: &str, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), format!("{inside}/{}", entry.file_name().to_string_lossy()));
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            slint_files(&path, &name, found);
        } else if path.extension().is_some_and(|e| e == "slint") {
            found.push((name, std::fs::read_to_string(path).unwrap_or_default()));
        }
    }
}

/// A window's file name: a hash of the compiler that made it, what steers that, and every text it could read.
pub(crate) fn id(name: &str, doc: &str, files: &[(String, String)], component: &str) -> String {
    let mut texts: Vec<(String, String)> = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into(), v.to_string_lossy().into()))
        // The menus' switch is set by the app as it starts and steers nothing in the compiler
        .filter(|(k, _): &(String, _)| k.starts_with("SLINT_") && k != crate::window::OWN_MENUS).collect();
    for folder in crate::compile::reach(doc).folders() {
        slint_files(&folder, "", &mut texts);
    }
    texts.sort();
    texts.extend(crate::compile::shell_files().into_iter().chain(files.iter().cloned()));
    let made_by = [env!("TELESCOPE_UI_STAMP"), include_str!("compile.rs"), std::env::consts::OS, name, doc, component];
    let texts = texts.iter().flat_map(|(path, text)| [path, text]).map(String::as_str);
    hash(made_by.into_iter().chain(texts).map(str::as_bytes)).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn load(document: Vec<u8>, component: &str) -> Option<ComponentDefinition> {
    let translate = |context: &str, english: &str| if context.is_empty() { tr(english) } else { tr_ctx(context, english) };
    ComponentDefinition::load(document, component, &telescope_ui_kit::library_path().to_string_lossy(), &translate)
}

/// Where one window is saved.
pub(crate) struct Place {
    id: String,
    own: PathBuf,
    shipped: PathBuf,
}

/// None while windows aren't saved.
pub(crate) fn place(name: &str, doc: &str, files: &[(String, String)], component: &str) -> Option<Place> {
    let (folder, shipped) = (folder()?, shipped_folder());
    let id = id(name, doc, files, component);
    let fixed = shipped.join(format!("{name}.saved"));
    Some(Place { own: if folder == shipped { fixed.clone() } else { folder.join(&id) }, shipped: fixed, id })
}

/// The windows this program is compiling into their files right now.
static COMPILING: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
static ONE_IS_DONE: Condvar = Condvar::new();

fn compiling() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    COMPILING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Held while a window is compiled into its file, so nobody else does the same work meanwhile.
pub(crate) struct Turn {
    file: PathBuf,
    _lock: Option<std::fs::File>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        compiling().remove(&self.file);
        ONE_IS_DONE.notify_all();
    }
}

impl Place {
    /// Whether it's kept in the folder TELESCOPE_SAVED_WINDOWS names.
    fn is_named(&self) -> bool {
        named_folder().flatten().is_some_and(|named| self.own.parent() == Some(&named))
    }

    /// Waits while another thread of this program compiles this window, which has less left to do than starting over would be. Another program
    /// may be stopped or run behind everything else on the computer, so a start doesn't wait for one. Only in a folder named by hand they take turns.
    pub(crate) fn turn(&self) -> Turn {
        let mut busy = compiling();
        while busy.contains(&self.own) {
            busy = ONE_IS_DONE.wait(busy).unwrap_or_else(PoisonError::into_inner);
        }
        busy.insert(self.own.clone());
        drop(busy);
        let mut turn = Turn { file: self.own.clone(), _lock: None };
        turn._lock = self.is_named().then(|| self.lock()).flatten();
        turn
    }

    /// The lock on this window that other programs respect: None where there can't be one, or when another program keeps it too long. Its empty
    /// file stays, since a program that waits for it has it open.
    fn lock(&self) -> Option<std::fs::File> {
        let file = self.own.parent()?.join("turns").join(&self.id);
        std::fs::create_dir_all(file.parent()?).ok()?;
        let lock = std::fs::File::create(&file).ok()?;
        let started = std::time::Instant::now();
        while let Err(e) = lock.try_lock() {
            if matches!(e, std::fs::TryLockError::Error(_)) || started.elapsed() > TURN_AT_MOST {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Some(lock)
    }

    /// What `file` holds, if it's whole and this window.
    fn document(&self, file: &Path) -> Option<Vec<u8>> {
        let mut data = std::fs::read(file).ok()?;
        let (sum, document) = data.split_at_checked(32)?;
        (hash([self.id.as_bytes(), document]).as_ref() == sum).then(|| data.split_off(32))
    }

    pub(crate) fn read(&self, component: &str) -> Option<ComponentDefinition> {
        if let Some(def) = self.document(&self.own).and_then(|document| load(document, component)) {
            // The ones in use are the last to go
            let _ = std::fs::File::options().append(true).open(&self.own).and_then(|f| f.set_modified(std::time::SystemTime::now()));
            return Some(def);
        }
        load(self.document(&self.shipped)?, component)
    }

    pub(crate) fn is_saved(&self) -> bool {
        [&self.own, &self.shipped].into_iter().any(|file| self.document(file).is_some())
    }

    /// Writes a window that was just compiled in English, and gives it back the way the next start will read it.
    pub(crate) fn write(&self, component: &str, def: &ComponentDefinition) -> Result<ComponentDefinition, String> {
        let document = def.save(&telescope_ui_kit::library_path().to_string_lossy()).ok_or("it's already in use")?;
        let file = [hash([self.id.as_bytes(), &document]).as_ref(), &document].concat();
        let back = load(document, component).ok_or("it can't be read back")?;
        // One named by hand serves many different starts, so there none makes another go
        let kept = if self.is_named() { usize::MAX } else { KEPT };
        if let Err(e) = put_in_place(&self.own, &file, kept) {
            log::warn!("A compiled window couldn't be saved in {}: {e}", self.own.display());
        }
        Ok(back)
    }
}

/// Notes that what `file` would hold compiled, for a check that doesn't need the window itself.
pub(crate) fn note(file: &Path) {
    let _ = put_in_place(file, b"", NOTES_KEPT);
}

/// The file appears whole or not at all, and the ones used longest ago go.
fn put_in_place(file: &Path, data: &[u8], kept: usize) -> std::io::Result<()> {
    let folder = file.parent().unwrap_or(Path::new(""));
    std::fs::create_dir_all(folder)?;
    let half = file.with_extension(std::process::id().to_string());
    std::fs::write(&half, data).and_then(|()| std::fs::rename(&half, file)).inspect_err(|_| {
        // A full disk or a refused rename leaves half a file that nothing reads again
        let _ = std::fs::remove_file(&half);
    })?;
    let mut all: Vec<_> = std::fs::read_dir(folder)?.flatten().filter_map(|e| Some((e.metadata().ok().filter(|m| m.is_file())?.modified().ok()?, e.path()))).collect();
    all.sort_by(|a, b| b.cmp(a));
    all.iter().skip(kept).for_each(|(_, path)| drop(std::fs::remove_file(path)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint_interpreter::{ComponentHandle, Value};
    use telescope_core::testing::scratch_dir;

    const CARD: &str = r#"
import { Card, Slider, Switch } from "@ui-kit/ui-kit.slint";
export struct Row { name: string, on: bool }
export component Probe inherits Window {
    in property <[Row]> rows: [{ name: "one", on: true }];
    in-out property <float> amount: 0.25;
    in-out property <bool> shown: true;
    out property <string> says: @tr("Search settings");
    out property <string> elsewhere: @tr("plugins" => "All");
    out property <length> tall: card.preferred-height;
    out property <float> doubled: amount * 2;
    callback picked(string, float);
    public function pick() { picked(rows[0].name, doubled); }
    card := Card {
        title: @tr("Settings");
        visible: shown;
        for row in rows: Text { text: row.name; height: row.on ? 20px : 10px; animate height { duration: 100ms; easing: ease-in-out; } }
        if shown: Switch { }
        Slider { }
    }
}
"#;

    #[test]
    fn the_menus_switch_leaves_a_saved_windows_name_alone_and_other_slint_switches_dont() {
        let name = || id("a.slint", "export component A { }", &[], "A");
        let before = name();
        std::env::set_var(crate::window::OWN_MENUS, "1");
        assert_eq!(name(), before, "a first start opens the windows the package came with");
        std::env::set_var("SLINT_STYLE", "cosmic");
        assert_ne!(name(), before);
    }

    /// The probe out of `folder`, and whether it was read from its file.
    fn probe(folder: &Path) -> (ComponentDefinition, bool) {
        crate::offscreen::install();
        use_folder(Some(folder.to_path_buf()));
        let before = crate::compile::compiled();
        let def = crate::compile::compile("probe.slint", CARD, Vec::new(), "Probe").unwrap();
        use_folder(None);
        (def, crate::compile::compiled() == before)
    }

    /// Has the probe where a package keeps its windows, and gives that place back.
    fn shipped_probe(folder: &Path) -> Place {
        use_folder(Some(folder.to_path_buf()));
        let mut place = place("probe.slint", CARD, &[], "Probe").unwrap();
        use_folder(None);
        place.shipped = folder.join("probe.slint.saved");
        probe(&folder.join("made"));
        std::fs::rename(only_file(&folder.join("made")), &place.shipped).unwrap();
        place
    }

    #[test]
    fn a_window_that_came_with_the_program_is_used_until_it_is_of_another_start() {
        let folder = scratch_dir("saved-shipped");
        let mut place = shipped_probe(&folder);
        assert!(place.is_saved() && place.read("Probe").is_some());
        assert!(!place.own.exists(), "and it isn't copied");
        place.id = id("probe.slint", &format!("{CARD} "), &[], "Probe");
        assert!(!place.is_saved() && place.read("Probe").is_none());
    }

    #[test]
    fn a_save_that_fails_leaves_nothing_and_an_earlier_starts_leftovers_go() {
        let folder = scratch_dir("saved-leftovers");
        std::fs::create_dir_all(folder.join("taken").join("inside")).unwrap();
        assert!(put_in_place(&folder.join("taken"), b"window", KEPT).is_err(), "a folder is in the way");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "no half file stays");

        let hour_old = |name: &str| {
            let file = std::fs::File::create(folder.join(name)).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600)).unwrap();
            folder.join(name)
        };
        std::fs::create_dir_all(folder.join("checked")).unwrap();
        let (left, note, window) = (hour_old("abc.4711"), hour_old("checked/abc.4712"), hour_old("abc"));
        let writing = folder.join("abc.4713");
        std::fs::write(&writing, b"half").unwrap();
        clear_leftovers(&folder);
        assert!(!left.exists() && !note.exists());
        assert!(window.exists() && writing.exists(), "a saved window stays, and so does one being written now");
    }

    fn only_file(folder: &Path) -> PathBuf {
        let files: Vec<_> = std::fs::read_dir(folder).unwrap().flatten().map(|e| e.path()).collect();
        let [file] = &files[..] else { panic!("{files:?}") };
        file.clone()
    }

    #[test]
    fn a_window_saves_the_same_after_being_read_back() {
        let folder = scratch_dir("saved-same");
        probe(&folder);
        let file = only_file(&folder);
        let first = std::fs::read(&file).unwrap();
        let (back, read) = probe(&folder);
        assert!(read);
        let kit = telescope_ui_kit::library_path().to_string_lossy().into_owned();
        assert!(first[32..] == back.save(&kit).unwrap(), "what is read back isn't what was written");
        assert!(!first.windows(kit.len()).any(|w| w == kit.as_bytes()), "it names the kit's folder on this computer");
        let _used = back.create().unwrap();
        assert!(first[32..] == back.save(&kit).unwrap(), "using it changes what it's made of");
    }

    #[test]
    fn a_window_read_back_works_like_a_compiled_one() {
        let folder = scratch_dir("saved-works");
        probe(&folder);
        let (saved, read) = probe(&folder);
        assert!(read);
        let saved = saved.create().unwrap();
        let compiled = crate::compile::compile("probe.slint", CARD, Vec::new(), "Probe").unwrap().create().unwrap();
        for ui in [&saved, &compiled] {
            let root = i_slint_core::item_tree::ItemRc::new_root(i_slint_core::window::WindowInner::from_pub(ui.window()).component());
            let silent = root.visit_descendants(|item| if item.element_count().is_none() { std::ops::ControlFlow::Break(item.index()) } else { std::ops::ControlFlow::Continue(()) });
            assert_eq!(silent, None, "Slint's testing backend prints a line for each such item, a test with a window up to 180 MB of them");
            let heard = std::rc::Rc::new(RefCell::new(Vec::new()));
            let into = heard.clone();
            ui.set_callback("picked", move |args| { into.borrow_mut().extend(args.to_vec()); Value::Void }).unwrap();
            ui.set_property("amount", Value::Number(3.0)).unwrap();
            let row = slint_interpreter::Struct::from_iter([("name".to_string(), Value::String("two".into())), ("on".to_string(), Value::Bool(false))]);
            ui.set_property("rows", Value::Model(slint::ModelRc::new(slint::VecModel::from(vec![Value::Struct(row)])))).unwrap();
            ui.invoke("pick", &[]).unwrap();
            assert_eq!(*heard.borrow(), [Value::String("two".into()), Value::Number(6.0)]);
        }
        let tall = |shown: bool| [&saved, &compiled].map(|ui| {
            ui.set_property("shown", Value::Bool(shown)).unwrap();
            ui.get_property("tall").unwrap()
        });
        let (on, off) = (tall(true), tall(false));
        // What ran since the last time stays unpacked, the rest is unpacked again when it's needed
        assert!(slint_interpreter::let_go_of_idle_code() == 0 && slint_interpreter::let_go_of_idle_code() > 0);
        let again = tall(true);
        assert_eq!(on[0], on[1]);
        assert_eq!(off[0], off[1]);
        assert_eq!(on, again);
    }

    #[test]
    fn one_file_serves_every_language() {
        let folder = scratch_dir("saved-language");
        let says = || {
            let (def, read) = probe(&folder);
            let ui = def.create().unwrap();
            (["says", "elsewhere"].map(|name| ui.get_property(name).unwrap()), read)
        };
        assert_eq!(says(), (["Search settings", "All"].map(|t| Value::String(t.into())), false));
        telescope_core::i18n::set_translator(|m| match m {
            "Search settings" => Some("Suchen".into()),
            m if m.ends_with("All") => Some("Alle".into()),
            _ => None,
        });
        let german = says();
        telescope_core::i18n::set_translator(|_| None);
        assert_eq!(german, (["Suchen", "Alle"].map(|t| Value::String(t.into())), true));
    }

    #[test]
    fn a_window_keeps_the_language_it_was_read_in() {
        let folder = scratch_dir("saved-one-language");
        probe(&folder);
        telescope_core::i18n::set_translator(|m| (m == "Search settings").then(|| "Suchen".into()));
        let def = probe(&folder).0;
        telescope_core::i18n::set_translator(|m| Some(format!("{m} in Swedish")));
        // The second round is of the ones that were packed away again
        for _ in 0..2 {
            let ui = def.create().unwrap();
            assert_eq!(["says", "elsewhere"].map(|name| ui.get_property(name).unwrap()), ["Suchen", "All"].map(|t| Value::String(t.into())));
            slint_interpreter::let_go_of_idle_code();
            slint_interpreter::let_go_of_idle_code();
        }
        telescope_core::i18n::set_translator(|_| None);
    }

    #[test]
    fn a_slot_read_the_wrong_way_still_runs_and_tests_hear_of_it() {
        let folder = scratch_dir("saved-misread");
        probe(&folder);
        let def = probe(&folder).0;
        for function in def.compilation_unit(i_slint_core::InternalToken).sub_components.iter().flat_map(|sub| sub.functions.iter()).filter(|f| f.name == "pick") {
            // What a reader finds that borrows the slot and never asks the unit
            let found = function.code.borrow().clone();
            *function.code.borrow_mut() = i_slint_compiler::llr::Expression::CodeBlock(vec![found]);
        }
        let ui = def.create().unwrap();
        let heard = std::rc::Rc::new(RefCell::new(Vec::new()));
        let into = heard.clone();
        ui.set_callback("picked", move |args| { into.borrow_mut().push(args.to_vec()); Value::Void }).unwrap();
        let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ui.invoke("pick", &[]).unwrap()));
        assert_eq!(first.is_err(), cfg!(debug_assertions));
        ui.invoke("pick", &[]).unwrap();
        assert_eq!(heard.borrow().last().unwrap()[..], [Value::String("one".into()), Value::Number(0.5)]);
    }

    #[test]
    fn a_window_that_is_gone_leaves_nothing_behind() {
        let folder = scratch_dir("saved-gone");
        probe(&folder);
        for _ in 0..20 {
            let (def, read) = probe(&folder);
            let ui = def.create().unwrap();
            ui.show().unwrap();
            ui.invoke("pick", &[]).unwrap();
            ui.hide().unwrap();
            assert!(read && slint_interpreter::packed_windows() == 1);
        }
        assert_eq!(slint_interpreter::packed_windows(), 0);
    }

    #[test]
    fn a_damaged_file_is_compiled_again() {
        let folder = scratch_dir("saved-damaged");
        assert!(!probe(&folder).1);
        let file = only_file(&folder);
        let good = std::fs::read(&file).unwrap();
        let mut flipped = good.clone();
        flipped[good.len() / 2] ^= 1;
        for bad in [&good[..good.len() / 2], &flipped, b"", b"something else"] {
            std::fs::write(&file, bad).unwrap();
            assert!(!probe(&folder).1);
            assert!(std::fs::read(&file).unwrap() == good, "and the file is whole again");
        }
    }

    #[test]
    fn any_change_to_what_a_window_is_made_of_is_another_file() {
        let plugin = scratch_dir("saved-plugin");
        std::fs::create_dir(plugin.join("parts")).unwrap();
        std::fs::write(plugin.join("plugin.json"), "{}").unwrap();
        let part = plugin.join("parts/part.slint");
        std::fs::write(&part, "export component Part { }").unwrap();
        let doc = format!("export {{ Card }} from {:?};", plugin.join("card.slint").to_string_lossy());
        let files = vec![("plugins/a/card.slint".to_string(), "one".to_string())];
        let first = id("main.slint", &doc, &files, "Main");
        assert_eq!(first, id("main.slint", &doc, &files, "Main"));
        assert_ne!(first, id("main.slint", &format!("{doc} "), &files, "Main"));
        assert_ne!(first, id("main.slint", &doc, &[(files[0].0.clone(), "two".into())], "Main"));
        std::fs::write(&part, "export component Part { width: 1px; }").unwrap();
        assert_ne!(first, id("main.slint", &doc, &files, "Main"), "a file the plugin's card imports");
        assert!(crate::compile::reach("").folders().iter().any(|kit| kit.join("ui-kit.slint").is_file()), "and the kit's");
    }

    #[test]
    fn only_the_last_ones_used_are_kept() {
        let folder = scratch_dir("saved-kept");
        for n in 0..KEPT + 3 {
            put_in_place(&folder.join(n.to_string()), b"window", KEPT).unwrap();
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(100 - n as u64);
            std::fs::File::options().append(true).open(folder.join(n.to_string())).unwrap().set_modified(old).unwrap();
        }
        let mut left: Vec<usize> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().parse().unwrap()).collect();
        left.sort();
        assert_eq!(left, (3..KEPT + 3).collect::<Vec<_>>());
    }
}
