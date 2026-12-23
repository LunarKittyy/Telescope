//! Where each photo that isn't here yet belongs: written down before the phone is asked, so one left on a phone finds its folder after a restart too.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use telescope_core::photo::PhotoTransform;

/// What a photo's files need once they come over.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    pub source: String,
    /// The plugin that asked for it.
    pub owner: String,
    pub folder: PathBuf,
    pub transform: Option<PhotoTransform>,
    pub lens_ratio: f64,
    /// The phone's names of the files that are saved already.
    pub got: Vec<String>,
    /// All of it is saved, only the phone hasn't heard yet.
    pub done: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Book {
    /// Where the last photo went, for one that has no note.
    folder: PathBuf,
    photos: BTreeMap<String, Note>,
}

#[derive(Default)]
pub struct Notes {
    held: Mutex<(Option<PathBuf>, Book)>,
}

impl Notes {
    /// Keeps the notes in this file from now on, starting with what's in it.
    pub fn keep_in(&self, file: PathBuf) {
        let book = std::fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        *self.held.lock().unwrap() = (Some(file), book);
    }

    fn change(&self, change: impl FnOnce(&mut Book)) {
        let mut held = self.held.lock().unwrap();
        change(&mut held.1);
        let Some(file) = &held.0 else { return };
        let written = serde_json::to_vec(&held.1).map_err(std::io::Error::other).and_then(|text| replace(file, &text));
        if let Err(e) = written {
            log::warn!("Couldn't write down which photos are on their way: {e}");
        }
    }

    pub fn put(&self, id: &str, note: Note) {
        self.change(|book| {
            book.folder = note.folder.clone();
            book.photos.insert(id.into(), note);
        });
    }

    pub fn drop(&self, id: &str) {
        self.change(|book| {
            book.photos.remove(id);
        });
    }

    /// The photo's note, or for one without the folder the last photo went to; None when there never was one.
    pub fn get(&self, id: &str) -> Option<Note> {
        let held = self.held.lock().unwrap();
        held.1.photos.get(id).cloned().or_else(|| {
            (!held.1.folder.as_os_str().is_empty()).then(|| Note { folder: held.1.folder.clone(), lens_ratio: 1.0, ..Note::default() })
        })
    }

    /// Drops the notes of a phone's photos that the phone doesn't have any more.
    pub fn only(&self, source: &str, there: impl Fn(&str) -> bool) {
        let gone = |book: &Book| book.photos.iter().any(|(id, n)| n.source == source && !there(id));
        if gone(&self.held.lock().unwrap().1) {
            self.change(|book| book.photos.retain(|id, n| n.source != source || there(id)));
        }
    }
}

fn replace(file: &Path, text: &[u8]) -> std::io::Result<()> {
    let new = file.with_extension("new");
    std::fs::write(&new, text)?;
    std::fs::rename(new, file)
}
