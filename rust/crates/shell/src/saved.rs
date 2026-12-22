//! Compiled windows kept between starts. Compiling the window's .slint is most of a start, and what comes out only changes when the cards,
//! their order, the kit or Telescope itself do. So it goes to a file in English (ComponentDefinition::save in the vendored interpreter), and
//! a later start reads it back and puts the texts in the person's language on the way in.
//!
//! A file is named by a hash of everything the compiler could read, and starts with a hash of what's in it. Without a right one the window
//! is compiled. TELESCOPE_SAVED_WINDOWS=off never saves or reads any, and TELESCOPE_SAVED_WINDOWS=FOLDER keeps them there, also for scenes and tests.

use slint_interpreter::ComponentDefinition;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use telescope_core::i18n::{tr, tr_ctx};

/// How many stay in the folder: the main window, Settings and the small ones, and the main window and Settings of the cards before.
const KEPT: usize = 8;
/// And how many notes that an added plugin's card or settings section compiled. They're empty files.
const NOTES_KEPT: usize = 200;

thread_local! {
    static FOLDER: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Where this thread's windows are saved from now on. Until it's said every window is compiled, which is what tests want.
pub fn use_folder(folder: Option<PathBuf>) {
    FOLDER.set(folder);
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
    use_folder(telescope_core::config::dev_profile().or(cache).map(|folder| folder.join("windows")));
}

/// Where windows are saved, if they are.
pub(crate) fn folder() -> Option<PathBuf> {
    match std::env::var_os("TELESCOPE_SAVED_WINDOWS") {
        Some(off) if off == "off" => None,
        Some(folder) => Some(folder.into()),
        None => FOLDER.with_borrow(Clone::clone),
    }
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
    let mut texts: Vec<(String, String)> = std::env::vars_os().map(|(k, v)| (k.to_string_lossy().into(), v.to_string_lossy().into())).filter(|(k, _): &(String, _)| k.starts_with("SLINT_")).collect();
    for folder in crate::compile::reach(doc).folders() {
        slint_files(&folder, "", &mut texts);
    }
    texts.sort();
    texts.extend(crate::compile::shell_files().into_iter().chain(files.iter().cloned()));
    let made_by = [env!("TELESCOPE_UI_STAMP"), include_str!("compile.rs"), std::env::consts::OS, name, doc, component];
    let texts = texts.iter().flat_map(|(path, text)| [path, text]).map(String::as_str);
    hash(made_by.into_iter().chain(texts).map(str::as_bytes)).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn load(document: &[u8], component: &str) -> Option<ComponentDefinition> {
    let translate = |context: &str, english: &str| if context.is_empty() { tr(english) } else { tr_ctx(context, english) };
    ComponentDefinition::load(document, component, &telescope_ui_kit::library_path().to_string_lossy(), &translate)
}

/// The window in `file`, if that's there and whole.
pub(crate) fn read(file: &Path, component: &str) -> Option<ComponentDefinition> {
    let data = std::fs::read(file).ok()?;
    let (sum, document) = data.split_at_checked(32)?;
    let def = (hash([document]).as_ref() == sum).then(|| load(document, component)).flatten()?;
    // The ones in use are the last to go
    let _ = std::fs::File::options().append(true).open(file).and_then(|f| f.set_modified(std::time::SystemTime::now()));
    Some(def)
}

/// Writes a window that was just compiled in English, and gives it back the way the next start will read it.
pub(crate) fn write(file: &Path, component: &str, def: &ComponentDefinition) -> Result<ComponentDefinition, String> {
    let document = def.save(&telescope_ui_kit::library_path().to_string_lossy()).ok_or("it's already in use")?;
    let back = load(&document, component).ok_or("it can't be read back")?;
    if let Err(e) = put_in_place(file, &[hash([&document[..]]).as_ref(), &document].concat(), KEPT) {
        log::warn!("A compiled window couldn't be saved: {e}");
    }
    Ok(back)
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
    std::fs::write(&half, data)?;
    std::fs::rename(&half, file)?;
    let mut all: Vec<_> = std::fs::read_dir(folder)?.flatten().filter_map(|e| Some((e.metadata().ok().filter(|m| m.is_file())?.modified().ok()?, e.path()))).collect();
    all.sort_by(|a, b| b.cmp(a));
    all.iter().skip(kept).for_each(|(_, path)| drop(std::fs::remove_file(path)));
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

    /// The probe out of `folder`, and whether it was read from its file.
    fn probe(folder: &Path) -> (ComponentDefinition, bool) {
        crate::offscreen::install();
        use_folder(Some(folder.to_path_buf()));
        let before = crate::compile::compiled();
        let def = crate::compile::compile("probe.slint", CARD, Vec::new(), "Probe").unwrap();
        use_folder(None);
        (def, crate::compile::compiled() == before)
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
        assert!(back.save(&kit).is_none(), "an instance takes the expressions out, so there is nothing whole left to save");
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
        let (on, off, again) = (tall(true), tall(false), tall(true));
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
