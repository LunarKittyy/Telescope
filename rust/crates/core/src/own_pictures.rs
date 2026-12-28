//! The pictures of their own someone opened for a card, newest first: what the window that picks a picture lists before ours. The list never drops one
//! by itself: a full one takes nothing new until a picture is removed. A file may be on a drive that takes seconds to answer or is off, so only
//! threads look for them (Missing) and paths are compared by what they say.

use crate::config::ConfigFile;
use crate::host::Poster;
use crate::i18n::tr;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// The most pictures a list holds.
pub const MOST: usize = 15;
/// What a tile's id starts with, before the file's path.
const FILE: &str = "file:";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnPictures {
    paths: Vec<String>,
}

/// The path in a tile's id, None for one of our pictures.
pub fn path_of(id: &str) -> Option<&str> {
    id.strip_prefix(FILE).filter(|p| !p.is_empty())
}

/// The id of a file's tile.
pub fn id_of(path: &str) -> String {
    format!("{FILE}{path}")
}

/// Why a full list takes no more.
pub fn full_text() -> String {
    tr("{} pictures is the most. Remove one to add another.").replacen("{}", &MOST.to_string(), 1)
}

/// The path without its detours.
fn plain(path: &str) -> PathBuf {
    let path = if cfg!(windows) { path.to_lowercase() } else { path.to_string() };
    Path::new(&path).components().fold(PathBuf::new(), |mut plain, part| {
        match part {
            Component::CurDir => {}
            Component::ParentDir if plain.file_name().is_some() => _ = plain.pop(),
            part => plain.push(part),
        }
        plain
    })
}

/// Whether a file is there. It may wait for a drive.
pub type Lookup = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// Which files of a list are gone, as far as anyone looked.
#[derive(Clone)]
pub struct Missing {
    there: Lookup,
    gone: BTreeSet<String>,
    /// Files still being looked for, each on a thread of its own as one drive may be off and the next not.
    waiting: usize,
    /// The list changed meanwhile.
    again: bool,
}

impl Default for Missing {
    fn default() -> Missing {
        Missing::looked_up_by(Arc::new(Path::is_file))
    }
}

impl Missing {
    pub fn looked_up_by(there: Lookup) -> Missing {
        Missing { there, gone: BTreeSet::new(), waiting: 0, again: false }
    }

    /// Looks for every file of the list; each answer is posted with this token, for hear().
    pub fn look(&mut self, list: &OwnPictures, poster: Option<Arc<dyn Poster>>, token: &'static str) {
        let Some(poster) = poster else { return };
        // A drive that is off holds its threads, and more of them wouldn't know better
        if self.waiting > 0 {
            self.again = true;
            return;
        }
        for path in &list.paths {
            let (there, poster, path) = (self.there.clone(), poster.clone(), path.clone());
            let looks = move || poster.post(token, json!({"path": path, "missing": !there(Path::new(&path))}));
            if std::thread::Builder::new().name("own-picture".into()).spawn(looks).is_ok() {
                self.waiting += 1;
            }
        }
    }

    /// Takes in an answer: whether a tile changed, and whether to look again.
    pub fn hear(&mut self, answer: &Value) -> (bool, bool) {
        self.waiting = self.waiting.saturating_sub(1);
        let path = answer["path"].as_str().unwrap_or_default();
        let changed = if answer["missing"] == true { self.gone.insert(path.to_string()) } else { self.gone.remove(path) };
        (changed, self.waiting == 0 && std::mem::take(&mut self.again))
    }

    pub fn is_looking(&self) -> bool {
        self.waiting > 0
    }

    /// This file was just read.
    pub fn is_there(&mut self, path: &str) {
        self.gone.remove(path);
    }
}

impl OwnPictures {
    /// The list as saved, without what isn't a path, is there twice or is over the most.
    pub fn from_json(saved: &Value) -> OwnPictures {
        let mut paths: Vec<String> = Vec::new();
        for path in saved.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|p| !p.is_empty()) {
            if paths.len() < MOST && !paths.iter().any(|p| p == path) {
                paths.push(path.to_string());
            }
        }
        OwnPictures { paths }
    }

    pub fn to_json(&self) -> Value {
        json!(self.paths)
    }

    /// The list in this file, None without one that can be read.
    pub fn load(file: &Path) -> Option<OwnPictures> {
        let saved: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        saved.is_array().then(|| OwnPictures::from_json(&saved))
    }

    pub fn save(&self, file: &Path) {
        if let Err(e) = ConfigFile::at(file).write_atomically(self.to_json().to_string().as_bytes()) {
            log::error!("Couldn't save the list of own pictures: {e}");
        }
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    fn place(&self, path: &str) -> Option<usize> {
        let path = plain(path);
        self.paths.iter().position(|p| plain(p) == path)
    }

    /// Whether add() has room for this file, or has it already.
    pub fn takes(&self, path: &str) -> bool {
        self.paths.len() < MOST || self.place(path).is_some()
    }

    /// Puts a file at the front, or moves it there. False when the list is full.
    pub fn add(&mut self, path: &str) -> bool {
        if path.is_empty() || !self.takes(path) {
            return false;
        }
        if let Some(at) = self.place(path) {
            self.paths.remove(at);
        }
        self.paths.insert(0, path.to_string());
        true
    }

    /// Takes a picture off the list; its file stays. False when it wasn't there.
    pub fn remove(&mut self, path: &str) -> bool {
        let before = self.paths.len();
        self.paths.retain(|p| p != path);
        self.paths.len() != before
    }

    /// A file that moved was found again: its tile keeps its place, or goes when the found file has one already.
    pub fn found(&mut self, gone: &str, path: &str) {
        let known = self.place(path);
        let Some(at) = self.paths.iter().position(|p| p == gone) else { return };
        if known.is_some_and(|k| k != at) {
            self.paths.remove(at);
        } else {
            self.paths[at] = path.to_string();
        }
    }

    /// The tiles as the window takes them (PictureTile in ui-kit).
    pub fn tiles(&self, missing: &Missing) -> Vec<Value> {
        self.paths.iter().map(|path| {
            let name = Path::new(path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
            json!({"id": id_of(path), "name": name, "detail": "", "own": true, "missing": missing.gone.contains(path)})
        }).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> OwnPictures {
        let mut list = OwnPictures::default();
        for i in 0..MOST {
            assert!(list.add(&format!("/p/{i}.png")));
        }
        list
    }

    #[test]
    fn the_newest_is_first_and_the_same_file_moves_there() {
        let mut list = OwnPictures::default();
        for path in ["/p/a.png", "/p/b.png", "/p/a.png"] {
            assert!(list.add(path));
        }
        assert_eq!(list.paths(), ["/p/a.png", "/p/b.png"]);
        assert!(!list.add(""));
    }

    #[test]
    fn another_way_to_the_same_file_isnt_a_second_tile() {
        let mut list = OwnPictures::default();
        for path in ["/p/a.png", "/p/in/../a.png", "/p/./a.png"] {
            assert!(list.add(path));
        }
        assert_eq!(list.paths(), ["/p/./a.png"]);
        assert!(list.add("/../a.png") && list.add("../a.png") && list.add("a.png"));
        assert_eq!(list.len(), 4);
    }

    #[test]
    fn a_full_list_takes_nothing_new_and_loses_nothing() {
        let mut list = full();
        let before = list.clone();
        assert!(!list.add("/p/new.png"));
        assert_eq!(list, before);
        assert!(list.add("/p/0.png"), "one it has already only moves to the front");
        assert_eq!((list.len(), list.paths()[0].as_str()), (MOST, "/p/0.png"));
        assert!(list.remove("/p/3.png") && list.add("/p/new.png"));
        assert_eq!(full_text(), "15 pictures is the most. Remove one to add another.");
    }

    #[test]
    fn removing_leaves_the_file() {
        let dir = crate::testing::scratch_dir("own-pictures-removed");
        let file = dir.join("a.png");
        std::fs::write(&file, "x").unwrap();
        let path = file.display().to_string();
        let mut list = OwnPictures::default();
        list.add(&path);
        assert!(list.remove(&path) && !list.remove(&path) && list.is_empty());
        assert!(file.is_file());
    }

    #[test]
    fn a_file_found_again_keeps_its_place() {
        let mut list = OwnPictures::from_json(&json!(["/p/a.png", "/p/gone.png", "/p/c.png"]));
        list.found("/p/gone.png", "/q/b.png");
        assert_eq!(list.paths(), ["/p/a.png", "/q/b.png", "/p/c.png"]);
        list.found("/q/b.png", "/p/a.png");
        assert_eq!(list.paths(), ["/p/a.png", "/p/c.png"], "it's there already, so only the missing tile goes");
        list.found("/p/never.png", "/p/d.png");
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn a_damaged_list_keeps_what_it_can() {
        let many: Vec<String> = (0..20).map(|i| format!("/p/{i}.png")).collect();
        assert_eq!(OwnPictures::from_json(&json!(many)).len(), MOST);
        assert_eq!(OwnPictures::from_json(&json!(["/a", 3, "", "/a", null, "/b"])).paths(), ["/a", "/b"]);
        assert!(OwnPictures::from_json(&json!("/a")).is_empty());
    }

    #[test]
    fn the_file_brings_the_list_back() {
        let file = crate::testing::scratch_dir("own-pictures-file").join("list.json");
        assert_eq!(OwnPictures::load(&file), None);
        full().save(&file);
        assert_eq!(OwnPictures::load(&file), Some(full()));
        std::fs::write(&file, "{").unwrap();
        assert_eq!(OwnPictures::load(&file), None);
    }

    #[test]
    fn a_missing_file_says_so_on_its_tile() {
        let file = crate::testing::scratch_dir("own-pictures-tiles").join("a.png");
        std::fs::write(&file, "x").unwrap();
        let here = file.display().to_string();
        let list = OwnPictures::from_json(&json!([here, "/p/gone.png"]));
        let (mut missing, host) = (Missing::default(), crate::testing::FakeHost::new());
        missing.look(&list, crate::host::Host::poster(&host), "looked");
        missing.look(&list, crate::host::Host::poster(&host), "looked");
        let mut answers = Vec::new();
        while answers.len() < 2 {
            answers.extend(host.take_posted());
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let heard: Vec<_> = answers.iter().map(|(_, answer)| missing.hear(answer)).collect();
        assert_eq!((heard.iter().filter(|h| h.0).count(), heard[0].1, heard[1].1), (1, false, true), "one is gone, and it was asked again meanwhile");
        let tiles = list.tiles(&missing);
        assert_eq!(tiles[0], json!({"id": id_of(&here), "name": "a.png", "detail": "", "own": true, "missing": false}));
        assert_eq!((&tiles[1]["name"], &tiles[1]["missing"]), (&json!("gone.png"), &json!(true)));
        assert_eq!((path_of(tiles[1]["id"].as_str().unwrap()), path_of("room:books")), (Some("/p/gone.png"), None));
        missing.is_there("/p/gone.png");
        assert_eq!(list.tiles(&missing)[1]["missing"], json!(false));
    }
}
