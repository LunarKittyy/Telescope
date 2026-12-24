//! Where each photo that isn't here yet belongs: written down before the phone is asked, so one left on a phone finds its folder after a restart too.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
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
    /// Never to be fetched (again): all of it is here, or it was hidden or cancelled. Stays until the phone has confirmed that it's gone there.
    pub done: bool,
    /// The number the window asked for it with. Another run counts from the start again.
    #[serde(skip)]
    pub request: u64,
    /// The video's picture that stands in for it in the folder.
    pub stand_in: Option<StandIn>,
}

/// A picture in the folder, as it was when it was saved.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StandIn {
    pub path: PathBuf,
    size: u64,
    modified: u64,
}

impl StandIn {
    fn of(path: &Path) -> Option<StandIn> {
        let meta = std::fs::metadata(path).ok()?;
        let modified = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos() as u64;
        Some(StandIn { path: path.into(), size: meta.len(), modified })
    }

    /// Nobody edited, replaced or moved it.
    pub fn untouched(&self) -> bool {
        StandIn::of(&self.path).as_ref() == Some(self)
    }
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
    /// Stand-ins by request, for one that is saved before its photo has a note.
    stand_ins: Mutex<HashMap<u64, StandIn>>,
}

impl Notes {
    /// Keeps the notes in this file from now on, starting with what's in it.
    pub fn keep_in(&self, file: PathBuf) {
        let book = std::fs::read(&file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        *self.held.lock().unwrap() = (Some(file), book);
    }

    #[cfg(test)]
    pub fn file(&self) -> PathBuf {
        self.held.lock().unwrap().0.clone().unwrap()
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

    pub fn put(&self, id: &str, mut note: Note) {
        self.change(|book| {
            note.stand_in = self.stand_ins.lock().unwrap().remove(&note.request).or(note.stand_in);
            if !note.folder.as_os_str().is_empty() {
                book.folder = note.folder.clone();
            }
            book.photos.insert(id.into(), note);
        });
    }

    /// The photo is never to be fetched (again). Holds from this moment on, whatever else is still going on with it.
    pub fn over(&self, id: &str, source: &str) {
        if !self.held.lock().unwrap().1.photos.get(id).is_some_and(|note| note.done) {
            self.change(|book| book.photos.entry(id.into()).or_insert_with(|| Note { source: source.into(), ..Note::default() }).done = true);
        }
    }

    /// A file of the photo is on the disk.
    pub fn got(&self, id: &str, name: String) {
        self.change(|book| if let Some(note) = book.photos.get_mut(id) { note.got.push(name) });
    }

    /// The picture that stands in for the photo of this request until it comes.
    pub fn stand_in(&self, request: u64, path: &Path) {
        let Some(stand_in) = StandIn::of(path) else { return };
        let mut early = Some(stand_in);
        self.change(|book| {
            if let Some(note) = book.photos.values_mut().find(|note| note.request == request && !note.done) {
                note.stand_in = early.take();
            }
            if let Some(stand_in) = early {
                let mut waiting = self.stand_ins.lock().unwrap();
                // Its photo may be over already, and then nobody comes for it
                if waiting.len() >= 16 {
                    waiting.clear();
                }
                waiting.insert(request, stand_in);
            }
        });
    }

    /// Whether the photo is still to be fetched.
    pub fn open(&self, id: &str) -> bool {
        self.held.lock().unwrap().1.photos.get(id).is_some_and(|note| !note.done)
    }

    /// Forgets about the photo: the phone doesn't have it.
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
