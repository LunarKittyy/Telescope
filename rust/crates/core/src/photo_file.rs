//! A photo on its way into a folder. Until it's whole it's a hidden file that says it's Telescope's, so a kill never leaves something that looks like a photo.

use std::fs::OpenOptions;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What a photo's file starts with until it's whole, before the id of its process. Phones and other programs don't name files like this.
const UNFINISHED: &str = ".telescope-";
/// The most folders remembered, the ones used last.
const MOST_FOLDERS: usize = 50;

/// Holds the name of a photo that isn't whole yet. Dropped before finish(), nothing of it stays.
pub struct PhotoFile {
    part: PathBuf,
    path: PathBuf,
}

fn part_of(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!("{UNFINISHED}{}-{name}.part", std::process::id()))
}

/// `name`, or `name (2)` and so on before its extension.
fn numbered(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        _ if n == 1 => name.into(),
        Some((stem, ext)) => format!("{stem} ({n}).{ext}"),
        None => format!("{name} ({n})"),
    }
}

/// Whether a photo has this name or is about to get it.
pub fn is_taken(path: &Path) -> bool {
    path.exists() || part_of(path).exists()
}

impl PhotoFile {
    /// Holds this name for a photo; AlreadyExists when another one has it.
    pub fn named(folder: &Path, name: &str) -> Result<PhotoFile> {
        let path = folder.join(name);
        let part = part_of(&path);
        OpenOptions::new().write(true).create_new(true).open(&part)?;
        let held = PhotoFile { part, path };
        // Looked at once the name is held, or a photo that got it in between would be missed
        if held.path.exists() {
            return Err(ErrorKind::AlreadyExists.into());
        }
        remember(folder);
        Ok(held)
    }

    /// Holds the first of `name`, `name (2)`, `name (3)` and so on that is free.
    pub fn free(folder: &Path, name: &str) -> Result<PhotoFile> {
        let mut denied = 0;
        for n in 1..1000 {
            match PhotoFile::named(folder, &numbered(name, n)) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                // Windows also says this about a file that is being removed right then; a folder that can't be written says it for every name
                Err(e) if cfg!(windows) && e.kind() == ErrorKind::PermissionDenied && denied < 20 => denied += 1,
                done => return done,
            }
        }
        Err(Error::other(format!("no free name for {name}")))
    }

    /// Where to write it.
    pub fn part(&self) -> &Path {
        &self.part
    }

    /// The photo is whole and gets its name, or the next free one if another program took it meanwhile.
    pub fn finish(self) -> Result<PathBuf> {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        for n in 1..1000 {
            let path = self.path.with_file_name(numbered(&name, n));
            match std::fs::hard_link(&self.part, &path) {
                Ok(()) => return Ok(path),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(_) if path.exists() => continue,
                // Some drives and network folders have no links
                Err(_) => return unblocked(|| std::fs::rename(&self.part, &path)).map(|()| path),
            }
        }
        Err(Error::other(format!("no free name for {name}")))
    }
}

/// On Windows a virus scanner or indexer looking at a new file blocks this for a moment, which mustn't cost the photo.
fn unblocked(change: impl Fn() -> Result<()>) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        match change() {
            // Access denied and sharing violation
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) && Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            done => return done,
        }
    }
}

impl Drop for PhotoFile {
    fn drop(&mut self) {
        let _ = unblocked(|| std::fs::remove_file(&self.part));
    }
}

/// The folders photos went to, and the file they are written down in.
struct Folders {
    file: PathBuf,
    all: Vec<PathBuf>,
    /// Whether the ones written down earlier are among them yet. Nothing is written before that.
    read: bool,
}

impl Folders {
    fn write(&self) {
        if let Err(e) = serde_json::to_vec(&self.all).map_err(Error::from).and_then(|text| std::fs::write(&self.file, text)) {
            log::warn!("Couldn't write down where photos go, a killed Telescope may leave half of one there: {e}");
        }
    }
}

/// None until the app says where, so tests leave no files.
static FOLDERS: Mutex<Option<Folders>> = Mutex::new(None);

fn remember(folder: &Path) {
    let mut folders = FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(known) = folders.as_mut() else { return };
    if folder.to_str().is_none() || known.all.iter().any(|f| f == folder) {
        return;
    }
    known.all.push(folder.into());
    known.all.drain(..known.all.len().saturating_sub(MOST_FOLDERS));
    if known.read {
        known.write();
    }
}

/// Whether a file is a photo that isn't whole, or the copy of one that is being turned (photo::apply_file).
fn is_unfinished(name: &str) -> bool {
    let name = name.strip_prefix('.').and_then(|n| n.strip_suffix(".edit")).unwrap_or(name);
    name.starts_with(UNFINISHED) && name.ends_with(".part")
}

/// Removes, on a thread, what a killed Telescope left of photos in the folders listed in `file`, which from now on gets every folder a photo goes to.
pub fn clear_after_kill(file: PathBuf) -> std::thread::JoinHandle<()> {
    let folders = || FOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    *folders() = Some(Folders { file: file.clone(), all: Vec::new(), read: false });
    // Read here too: the settings can be on a server that doesn't answer, and the window mustn't wait for it
    std::thread::spawn(move || {
        let before: Vec<PathBuf> = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        if let Some(known) = folders().as_mut().filter(|known| known.file == file) {
            let new: Vec<PathBuf> = known.all.drain(..).filter(|f| !before.contains(f)).collect();
            known.all = before.iter().cloned().chain(new.iter().cloned()).collect();
            known.read = true;
            if !new.is_empty() {
                known.write();
            }
        }
        before.iter().for_each(|folder| crate::system::clear_unfinished(folder, is_unfinished));
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::scratch_dir;

    fn there(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_photo_has_its_name_only_once_it_is_whole() {
        let dir = scratch_dir("photo-file");
        let (a, b) = (PhotoFile::free(&dir, "IMG_1.jpg").unwrap(), PhotoFile::free(&dir, "IMG_1.jpg").unwrap());
        assert!(is_taken(&dir.join("IMG_1.jpg")) && PhotoFile::named(&dir, "IMG_1.jpg").is_err());
        assert!(there(&dir).iter().all(|n| is_unfinished(n)), "{:?}", there(&dir));
        std::fs::write(a.part(), b"a").unwrap();
        assert_eq!(a.finish().unwrap(), dir.join("IMG_1.jpg"));
        assert_eq!(b.finish().unwrap(), dir.join("IMG_1 (2).jpg"));
        drop(PhotoFile::free(&dir, "IMG_1.jpg").unwrap());
        assert_eq!(there(&dir), ["IMG_1 (2).jpg", "IMG_1.jpg"], "given up on, it leaves nothing");
        assert_eq!(std::fs::read(dir.join("IMG_1.jpg")).unwrap(), b"a");
    }

    #[test]
    fn a_photo_never_goes_over_a_file_another_program_made_meanwhile() {
        let dir = scratch_dir("photo-file-taken");
        let photo = PhotoFile::free(&dir, "notes").unwrap();
        std::fs::write(photo.part(), b"photo").unwrap();
        std::fs::write(dir.join("notes"), b"theirs").unwrap();
        assert_eq!(photo.finish().unwrap(), dir.join("notes (2)"));
        assert_eq!((std::fs::read(dir.join("notes")).unwrap(), there(&dir).len()), (b"theirs".to_vec(), 2));
    }

    #[cfg(windows)]
    #[test]
    fn a_photo_is_saved_though_another_program_holds_the_file_for_a_moment() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = scratch_dir("photo-file-held");
        let photo = PhotoFile::free(&dir, "stack.png").unwrap();
        std::fs::write(photo.part(), b"picture").unwrap();
        let read_only_for_others = 1;
        let held = OpenOptions::new().read(true).share_mode(read_only_for_others).open(photo.part()).unwrap();
        assert!(std::fs::remove_file(photo.part()).is_err(), "the hold has to block this for the test to say anything");
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        photo.finish().unwrap();
        holder.join().unwrap();
        assert_eq!((there(&dir), std::fs::read(dir.join("stack.png")).unwrap()), (vec!["stack.png".to_string()], b"picture".to_vec()));
    }

    #[test]
    fn the_next_start_clears_what_a_kill_left_and_nothing_else() {
        let (dir, settings) = (scratch_dir("photo-file-left"), scratch_dir("photo-file-settings"));
        let list = settings.join("photo-folders.json");
        let reading = clear_after_kill(list.clone());
        // Held while the list is still being read or just after, it has to be written down either way. forget() is what a kill does: nothing is tidied up
        let left = PhotoFile::free(&dir, "IMG_1.jpg").unwrap();
        let turned = dir.join(format!(".{}.edit", left.part().file_name().unwrap().to_str().unwrap()));
        let long_ago = std::time::SystemTime::now() - Duration::from_secs(7200);
        let old = |path: &Path| std::fs::File::create(path).unwrap().set_modified(long_ago).unwrap();
        for path in [left.part(), &turned, &dir.join("IMG_2.jpg.part"), &dir.join("IMG_3.jpg")] {
            old(path);
        }
        std::mem::forget(left);
        reading.join().unwrap();
        let running = PhotoFile::free(&dir, "IMG_4.jpg").unwrap();
        clear_after_kill(list).join().unwrap();
        let mut stay = vec!["IMG_2.jpg.part".to_string(), "IMG_3.jpg".into(), running.part().file_name().unwrap().to_string_lossy().into_owned()];
        stay.sort();
        assert_eq!(there(&dir), stay, "a browser's download, an empty photo and one on its way aren't leftovers");
    }
}
