//! The pictures of their own someone opened for a card, newest first: what the window that picks a picture lists before ours. The list never drops one
//! by itself: a full one takes nothing new until a picture is removed.

use crate::config::ConfigFile;
use crate::i18n::tr;
use serde_json::{json, Value};
use std::path::Path;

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

fn same_file(a: &str, b: &str) -> bool {
    a == b || matches!((Path::new(a).canonicalize(), Path::new(b).canonicalize()), (Ok(a), Ok(b)) if a == b)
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
        self.paths.iter().position(|p| same_file(p, path))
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
    pub fn tiles(&self) -> Vec<Value> {
        self.paths.iter().map(|path| {
            let name = Path::new(path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
            json!({"id": id_of(path), "name": name, "detail": "", "own": true, "missing": !Path::new(path).is_file()})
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
        let dir = crate::testing::scratch_dir("own-pictures");
        std::fs::create_dir_all(dir.join("in")).unwrap();
        std::fs::write(dir.join("a.png"), "x").unwrap();
        let (straight, round) = (dir.join("a.png").display().to_string(), dir.join("in/../a.png").display().to_string());
        let mut list = OwnPictures::default();
        assert!(list.add(&straight) && list.add(&round));
        assert_eq!(list.len(), 1);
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
        let tiles = OwnPictures::from_json(&json!([here, "/p/gone.png"])).tiles();
        assert_eq!(tiles[0], json!({"id": id_of(&here), "name": "a.png", "detail": "", "own": true, "missing": false}));
        assert_eq!((&tiles[1]["name"], &tiles[1]["missing"]), (&json!("gone.png"), &json!(true)));
        assert_eq!((path_of(tiles[1]["id"].as_str().unwrap()), path_of("room:books")), (Some("/p/gone.png"), None));
    }
}
