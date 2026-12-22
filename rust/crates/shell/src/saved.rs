//! Compiled windows kept between starts. Compiling the window's .slint is most of a start, and what comes out only changes when the cards,
//! their order, the kit or Telescope itself do. So the compiled window goes to a file (ComponentDefinition::save in the vendored
//! interpreter) in English, and a later start reads it back and puts the texts in the person's language on the way in.
//!
//! A file is named by everything the shell hands the compiler and lists every other file the compiler read. Any difference and the
//! window is compiled again.

use crate::compile::Sources;
use slint_interpreter::ComponentDefinition;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use telescope_core::i18n::{tr, tr_ctx};

pub type Hash = [u8; 32];

/// The first bytes of a saved window.
const MAGIC: &[u8] = b"telescope window 1\n";
const FOLDER: &str = "saved-windows";
/// How many saved windows stay in the folder: the main window, Settings and the small ones, for a few sets of cards.
const KEPT: usize = 24;
/// No real one is near this big.
const LARGEST: u64 = 64 << 20;
/// Slint's own switches that change what comes out of the compiler: with one of them set nothing is saved or read.
const COMPILER_SWITCHES: &[&str] = &["SLINT_STYLE", "SLINT_INLINING", "SLINT_SCALE_FACTOR", "SLINT_ENABLE_EXPERIMENTAL_FEATURES", "SLINT_EMBED_RESOURCES", "SLINT_EMBED_TEXTURES", "SLINT_EMIT_DEBUG_INFO"];

static FOLDERS: Mutex<Option<Folders>> = Mutex::new(None);
static WRITING: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());

/// Where saved windows are: the ones that came with the program, and this person's own.
#[derive(Clone, Default)]
pub struct Folders {
    pub shipped: Option<PathBuf>,
    pub own: Option<PathBuf>,
}

/// The folders of a normal start: saved-windows beside the program, and the one in the settings folder.
pub fn use_usual_folders() {
    let beside = |path: PathBuf| Some(path.parent()?.join(FOLDER));
    use_folders(Folders { shipped: std::env::current_exe().ok().and_then(beside), own: beside(telescope_core::config::config_path()) });
}

/// Waits until every window saved so far is in its file.
pub fn finish_writing() {
    let writing = std::mem::take(&mut *WRITING.lock().unwrap_or_else(|e| e.into_inner()));
    writing.into_iter().for_each(|t| drop(t.join()));
}

/// Turns saving on. Until this is called every window is compiled, which is what tests want.
pub fn use_folders(folders: Folders) {
    *FOLDERS.lock().unwrap_or_else(|e| e.into_inner()) = Some(folders);
}

pub(crate) fn folders() -> Option<Folders> {
    if COMPILER_SWITCHES.iter().any(|name| std::env::var_os(name).is_some()) {
        return None;
    }
    let chosen = FOLDERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // Runs a whole test suite on saved windows: cargo nextest with TELESCOPE_TEST_SAVED_WINDOWS=FOLDER
    let for_tests = || Some(Folders { shipped: None, own: Some(std::env::var_os("TELESCOPE_TEST_SAVED_WINDOWS")?.into()) });
    chosen.or_else(|| if cfg!(debug_assertions) { for_tests() } else { None })
}

pub fn hash(parts: &[&[u8]]) -> Hash {
    let mut all = ring::digest::Context::new(&ring::digest::SHA256);
    for part in parts {
        all.update(&(part.len() as u64).to_le_bytes());
        all.update(part);
    }
    let mut out = [0; 32];
    out.copy_from_slice(all.finish().as_ref());
    out
}

/// The name of a window's file: the compiler that made it, the system it was made for and everything the shell gave it.
pub(crate) fn id(name: &str, doc: &str, files: &[(String, String)], component: &str) -> String {
    let shell = crate::compile::shell_files();
    let mut parts: Vec<&[u8]> = vec![env!("TELESCOPE_UI_STAMP").as_bytes(), include_bytes!("compile.rs"), std::env::consts::OS.as_bytes(), name.as_bytes(), doc.as_bytes(), component.as_bytes()];
    for (path, text) in shell.iter().chain(files) {
        parts.extend([path.as_bytes(), text.as_bytes()]);
    }
    hash(&parts).iter().map(|b| format!("{b:02x}")).collect()
}

/// A file the compiler read, as a saved window names it: the kit's by its place in the kit, which can be elsewhere on another computer.
fn spelled(path: &Path, kit: &Path) -> String {
    match path.strip_prefix(crate::reach::normalise(kit)) {
        Ok(inside) => format!("kit:{}", inside.to_string_lossy().replace('\\', "/")),
        Err(_) => format!("at:{}", path.to_string_lossy()),
    }
}

fn unspelled(name: &str, kit: &Path) -> Option<PathBuf> {
    match name.split_once(':')? {
        ("kit", inside) => Some(crate::reach::normalise(kit).join(inside)),
        ("at", path) => Some(path.into()),
        _ => None,
    }
}

fn translated(context: &str, english: &str) -> String {
    if context.is_empty() { tr(english) } else { tr_ctx(context, english) }
}

/// Takes `n` bytes off the front.
fn take<'a>(data: &mut &'a [u8], n: usize) -> Result<&'a [u8], &'static str> {
    let (front, rest) = data.split_at_checked(n).ok_or("ends early")?;
    *data = rest;
    Ok(front)
}

fn take_number(data: &mut &[u8]) -> Result<usize, &'static str> {
    Ok(u32::from_le_bytes(take(data, 4)?.try_into().map_err(|_| "ends early")?) as usize)
}

fn written(read: &[(PathBuf, Hash)], kit: &Path, document: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(document.len() + 4096);
    body.extend((read.len() as u32).to_le_bytes());
    for (path, hash) in read {
        let name = spelled(path, kit);
        body.extend((name.len() as u32).to_le_bytes());
        body.extend(name.as_bytes());
        body.extend(hash);
    }
    body.extend(document);
    let mut out = MAGIC.to_vec();
    out.extend(hash(&[&body]));
    out.extend(body);
    out
}

/// A saved window's document, once the file is whole and every file it was made from still says the same.
fn checked<'a>(mut data: &'a [u8], kit: &Path, sources: &Sources) -> Result<&'a [u8], &'static str> {
    if take(&mut data, MAGIC.len())? != MAGIC {
        return Err("isn't a saved window");
    }
    let sum = take(&mut data, 32)?;
    if sum != hash(&[data]) {
        return Err("is damaged");
    }
    for _ in 0..take_number(&mut data)? {
        let len = take_number(&mut data)?;
        let name = std::str::from_utf8(take(&mut data, len)?).map_err(|_| "names a file badly")?;
        let path = unspelled(name, kit).ok_or("names a file badly")?;
        let was = take(&mut data, 32)?;
        // The same loader in the same order, so an added plugin's files are held to its folder again
        let now = sources.load(&path).map_err(|_| "is made from a file that's gone")?;
        if was != hash(&[now.as_bytes()]) {
            return Err("is made from a file that changed");
        }
    }
    Ok(data)
}

impl Folders {
    /// The saved window `id`, when there is one and it still holds.
    pub(crate) fn find(&self, id: &str, component: &str, kit: &Path, sources: impl Fn() -> Sources) -> Option<ComponentDefinition> {
        for folder in [&self.shipped, &self.own].into_iter().flatten() {
            let file = folder.join(id);
            if !std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= LARGEST) {
                continue;
            }
            let Ok(data) = std::fs::read(&file) else { continue };
            let read = checked(&data, kit, &sources()).and_then(|document| read_back(document, component, kit));
            match read {
                Ok(def) => return Some(def),
                Err(e) => log::info!("The saved window {} {e}, it's compiled again", file.display()),
            }
        }
        None
    }

    /// Whether `id` is saved and still holds.
    pub(crate) fn holds(&self, id: &str, kit: &Path, sources: impl Fn() -> Sources) -> bool {
        [&self.shipped, &self.own].into_iter().flatten().any(|folder| std::fs::read(folder.join(id)).is_ok_and(|data| checked(&data, kit, &sources()).is_ok()))
    }

    /// Writes a compiled window to this person's folder, here and now.
    pub(crate) fn write(&self, id: &str, kit: &Path, def: &ComponentDefinition, read: &[(PathBuf, Hash)]) -> Result<(), String> {
        let document = def.save(&kit.to_string_lossy()).ok_or("it's already in use")?;
        let own = self.own.as_ref().ok_or("there is no folder for it")?;
        write(own, id, &written(read, kit, &document)).map_err(|e| e.to_string())
    }

    /// Writes a window that was just compiled, and gives it back the way the next start will read it.
    pub(crate) fn keep(&self, id: &str, component: &str, kit: &Path, def: &ComponentDefinition, read: &[(PathBuf, Hash)]) -> Result<ComponentDefinition, &'static str> {
        let document = def.save(&kit.to_string_lossy()).ok_or("it's already in use")?;
        let back = read_back(&document, component, kit)?;
        if let Some(own) = self.own.clone() {
            let (id, data) = (id.to_string(), written(read, kit, &document));
            let write = move || {
                if let Err(e) = write(&own, &id, &data) {
                    log::info!("The compiled window couldn't be saved: {e}");
                }
            };
            if let Ok(thread) = std::thread::Builder::new().name("save window".into()).spawn(write) {
                WRITING.lock().unwrap_or_else(|e| e.into_inner()).push(thread);
            }
        }
        Ok(back)
    }
}

fn read_back(document: &[u8], component: &str, kit: &Path) -> Result<ComponentDefinition, &'static str> {
    ComponentDefinition::load(document, component, &kit.to_string_lossy(), &translated)
}

/// Puts the file in place in one step, and lets go of the oldest ones.
fn write(folder: &Path, id: &str, data: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let half = folder.join(format!("{id}.{}.part", std::process::id()));
    std::fs::write(&half, data)?;
    std::fs::rename(&half, folder.join(id))?;
    let mut all: Vec<_> = std::fs::read_dir(folder)?.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    all.sort_by(|a, b| b.cmp(a));
    all.iter().skip(KEPT).for_each(|(_, path)| drop(std::fs::remove_file(path)));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint_interpreter::Value;
    use telescope_core::testing::scratch_dir;

    const CARD: &str = r#"
import { Card, Slider, Switch } from "@ui-kit/ui-kit.slint";
export struct Row { name: string, on: bool }
export component Probe inherits Window {
    in property <[Row]> rows: [{ name: "one", on: true }];
    in-out property <float> amount: 0.25;
    in-out property <bool> shown: true;
    out property <string> says: @tr("Search settings");
    out property <string> elsewhere: @tr("menu" => "Search settings");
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

    fn made(folder: &Path) -> (Folders, String, PathBuf) {
        (Folders { shipped: None, own: Some(folder.to_path_buf()) }, id("probe.slint", CARD, &[], "Probe"), telescope_ui_kit::library_path())
    }

    /// Compiles and saves the probe, and gives back its bytes.
    fn save_probe(folder: &Path) -> (Folders, String, PathBuf, Vec<u8>) {
        let (folders, id, kit) = made(folder);
        let (def, read) = crate::compile::compile_as("probe.slint", CARD, &[], "Probe", true).unwrap();
        folders.keep(&id, "Probe", &kit, &def, &read).unwrap();
        finish_writing();
        let data = std::fs::read(folder.join(&id)).unwrap();
        (folders, id, kit, data)
    }

    #[test]
    fn a_window_saves_the_same_after_being_read_back() {
        i_slint_backend_testing::init_no_event_loop();
        let kit = telescope_ui_kit::library_path().to_string_lossy().into_owned();
        let (def, _) = crate::compile::compile_as("probe.slint", CARD, &[], "Probe", true).unwrap();
        let first = def.save(&kit).unwrap();
        let back = ComponentDefinition::load(&first, "Probe", &kit, &|_, english| english.to_string()).unwrap();
        assert!(first == back.save(&kit).unwrap(), "what is read back isn't what was written");
        assert!(!first.windows(kit.len()).any(|w| w == kit.as_bytes()), "it names the kit's folder on this computer");
        let _used = back.create().unwrap();
        assert!(back.save(&kit).is_none(), "an instance takes the expressions out, so there is nothing whole left to save");
    }

    #[test]
    fn a_window_read_back_works_like_a_compiled_one() {
        i_slint_backend_testing::init_no_event_loop();
        let folder = scratch_dir("saved-works");
        let (folders, id, kit, _) = save_probe(&folder);
        let saved = folders.find(&id, "Probe", &kit, || Sources::new(CARD, &[], true)).expect("it's saved").create().unwrap();
        let compiled = crate::compile::compile("probe.slint", CARD, Vec::new(), "Probe").unwrap().create().unwrap();
        for ui in [&saved, &compiled] {
            let heard = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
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
        let (on, off, again) = (tall(true), tall(false), tall(true));
        assert_eq!(on[0], on[1]);
        assert_eq!(off[0], off[1]);
        assert_eq!(on, again);
    }

    #[test]
    fn one_file_serves_every_language() {
        i_slint_backend_testing::init_no_event_loop();
        let folder = scratch_dir("saved-language");
        let (folders, id, kit, _) = save_probe(&folder);
        let says = |name: &str| {
            let ui = folders.find(&id, "Probe", &kit, || Sources::new(CARD, &[], true)).unwrap().create().unwrap();
            ui.get_property(name).unwrap()
        };
        assert_eq!(says("says"), Value::String("Search settings".into()));
        telescope_core::i18n::set_translator(|m| (m == "Search settings").then(|| "Suchen".to_string()));
        let german = says("says");
        telescope_core::i18n::set_translator(|_| None);
        assert_eq!(german, Value::String("Suchen".into()));
    }

    #[test]
    fn a_damaged_or_outdated_file_is_never_used() {
        let folder = scratch_dir("saved-damaged");
        let (folders, id, kit, data) = save_probe(&folder);
        let find = || folders.find(&id, "Probe", &kit, || Sources::new(CARD, &[], true)).is_some();
        assert!(find());
        for bad in [&data[..data.len() / 2], &data[..10], b"", b"something else"] {
            std::fs::write(folder.join(&id), bad).unwrap();
            assert!(!find());
        }
        // A file of the kit that says something else now
        let at = MAGIC.len() + 32;
        let (def, mut read) = crate::compile::compile_as("probe.slint", CARD, &[], "Probe", true).unwrap();
        assert!(read.iter().any(|(path, _)| path.ends_with("theme.slint")), "{read:?}");
        read[0].1 = [7; 32];
        let other = written(&read, &kit, &def.save(&kit.to_string_lossy()).unwrap());
        assert_eq!(other[at..at + 4], data[at..at + 4]);
        std::fs::write(folder.join(&id), other).unwrap();
        assert!(!find());
    }

    #[test]
    fn a_document_with_any_byte_wrong_is_an_error_or_a_document_and_never_a_panic() {
        let kit = telescope_ui_kit::library_path().to_string_lossy().into_owned();
        let doc = "export component Probe inherits Window { in property <int> n: 2; for i in n: Text { text: i + @tr(\"x\"); } }";
        let (def, _) = crate::compile::compile_as("probe.slint", doc, &[], "Probe", true).unwrap();
        let good = def.save(&kit).unwrap();
        let read = |data: &[u8]| ComponentDefinition::load(data, "Probe", &kit, &|_, english| english.to_string()).is_ok();
        assert!(read(&good));
        for at in 0..good.len() {
            assert!(!read(&good[..at]), "cut at {at}");
            for wrong in [0, 0x7f, 0xff] {
                let mut data = good.clone();
                data[at] = wrong;
                read(&data);
            }
        }
    }
}
