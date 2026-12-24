//! The picture of the press: the video's next picture, which the camera saw before the button went down, is saved straight away. The full
//! photo takes its place when it comes, and if it never does this one stays.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telescope_core::photo::PhotoTransform;
use telescope_core::Frame;

/// A stream that sends nothing for this long has no picture of the press.
const PATIENCE: Duration = Duration::from_millis(500);
const QUALITY: u8 = 92;

enum State {
    Making,
    Here(PathBuf),
    /// The photo ended: a picture that isn't there yet isn't needed.
    Over,
}

pub struct AtOnce(Arc<Mutex<State>>);

impl AtOnce {
    /// Saves the picture that comes over `picture` into `folder` and says where, unless the photo ends first or `hidden` is set.
    pub fn start(picture: Receiver<Frame>, folder: PathBuf, transform: Option<PhotoTransform>, hidden: Option<Arc<AtomicBool>>, say: impl FnOnce(&Path) + Send + 'static) -> AtOnce {
        let state = Arc::new(Mutex::new(State::Making));
        let shared = state.clone();
        let taken = telescope_core::time::local_stamp();
        let spawned = std::thread::Builder::new().name("photo-at-once".into()).spawn(move || {
            let Ok(frame) = picture.recv_timeout(PATIENCE) else { return };
            let covered = || hidden.as_ref().is_some_and(|h| h.load(Ordering::SeqCst));
            if covered() {
                return;
            }
            // The video's picture is zoomed the way the stream is already, so it's only turned
            let turn = transform.map(|t| PhotoTransform { zoom: 1.0, pan_x: 0.0, pan_y: 0.0, ..t });
            let Some(jpeg) = telescope_core::photo::from_frame(&frame.materialise(), QUALITY, &taken) else { return };
            let jpeg = turn.and_then(|t| telescope_core::photo::apply_bytes(&jpeg, &t).ok()).unwrap_or(jpeg);
            let mut state = shared.lock().unwrap();
            if matches!(*state, State::Over) || covered() {
                return;
            }
            match save(&folder, &taken, &jpeg) {
                Ok(path) => {
                    *state = State::Here(path.clone());
                    drop(state);
                    say(&path);
                }
                Err(e) => log::warn!("Couldn't save the picture of the press: {e}"),
            }
        });
        if let Err(e) = spawned {
            log::warn!("Couldn't save the picture of the press: {e}");
        }
        AtOnce(state)
    }

    /// The photo ended with this result: its files take the picture's place, or the picture is what there is and the result says so.
    pub fn settle(self, wanted: bool, data: &mut Value) {
        let was = std::mem::replace(&mut *self.0.lock().unwrap(), State::Over);
        let State::Here(path) = was else { return };
        let files: Vec<PathBuf> = data["files"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect();
        if !wanted || data["code"] == "hidden" {
            let _ = std::fs::remove_file(&path);
        } else if files.is_empty() {
            data["files"] = json!([path]);
            data["at_once"] = json!(true);
        } else if let ([file], true) = (files.as_slice(), files[0].extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg"))) {
            match std::fs::rename(file, &path) {
                Ok(()) => data["files"] = json!([path]),
                Err(e) => {
                    log::info!("The photo keeps its own name: {e}");
                    let _ = std::fs::remove_file(&path);
                }
            }
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn save(folder: &Path, taken: &str, jpeg: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let path = telescope_core::names::reserve_file(folder, |n| if n == 1 { format!("IMG_{taken}_01.jpg") } else { format!("IMG_{taken}_01 ({n}).jpg") })?;
    let part = path.with_extension("jpg.part");
    std::fs::write(&part, jpeg).and_then(|()| std::fs::rename(&part, &path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
        let _ = std::fs::remove_file(&path);
    })?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use telescope_core::frame::PixelFormat;
    use telescope_core::testing::scratch_dir;

    /// A picture that is red on the left and blue on the right.
    fn picture() -> Frame {
        let data = (0..48).flat_map(|_| (0..64).flat_map(|x| if x < 32 { [255, 0, 0, 255] } else { [0, 0, 255, 255] })).collect();
        Frame::new(64, 48, PixelFormat::Rgba, data)
    }

    fn started(folder: &Path, transform: Option<PhotoTransform>) -> (AtOnce, PathBuf) {
        let ((tx, rx), (told, heard)) = (channel(), channel());
        let at_once = AtOnce::start(rx, folder.into(), transform, None, move |path| told.send(path.to_path_buf()).unwrap());
        tx.send(picture()).unwrap();
        (at_once, heard.recv_timeout(Duration::from_secs(10)).unwrap())
    }

    fn there(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(folder).unwrap().flatten().map(|f| f.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn the_full_photo_takes_the_place_of_the_picture_of_the_press() {
        let folder = scratch_dir("at-once").join("Photos");
        let (at_once, path) = started(&folder, None);
        assert_eq!(there(&folder), [path.file_name().unwrap().to_str().unwrap()]);
        let full = folder.join("IMG_from_the_phone.jpg");
        std::fs::write(&full, b"full").unwrap();
        let mut data = json!({"ok": true, "files": [full]});
        at_once.settle(true, &mut data);
        assert_eq!(data, json!({"ok": true, "files": [path]}));
        assert_eq!((there(&folder).len(), std::fs::read(&path).unwrap()), (1, b"full".to_vec()));
    }

    #[test]
    fn a_burst_or_a_raw_photo_keeps_its_own_names() {
        let folder = scratch_dir("at-once-burst");
        for names in [vec!["a.jpg", "b.jpg"], vec!["a.dng"]] {
            let (at_once, path) = started(&folder, None);
            let files: Vec<PathBuf> = names.iter().map(|n| folder.join(n)).collect();
            let mut data = json!({"ok": true, "files": files});
            let before = data.clone();
            at_once.settle(true, &mut data);
            assert!(data == before && !path.exists());
        }
    }

    #[test]
    fn it_stays_when_the_full_photo_never_comes_but_not_when_nobody_wants_it() {
        let folder = scratch_dir("at-once-lost");
        let (at_once, path) = started(&folder, None);
        let mut data = json!({"ok": false, "files": [], "code": "lost"});
        at_once.settle(true, &mut data);
        assert!(path.exists() && data["files"] == json!([path]) && data["at_once"] == true);
        for (wanted, code) in [(true, "hidden"), (false, "interrupted")] {
            let (at_once, path) = started(&folder, None);
            let mut data = json!({"ok": false, "files": [], "code": code});
            at_once.settle(wanted, &mut data);
            assert!(!path.exists() && data["files"] == json!([]));
        }
    }

    #[test]
    fn it_is_turned_like_the_photo_but_not_zoomed_again_and_says_when_it_was_taken() {
        let folder = scratch_dir("at-once-turned");
        let (_at_once, path) = started(&folder, Some(PhotoTransform { rotation: 180, zoom: 3.0, ..Default::default() }));
        let taken = path.file_name().unwrap().to_str().unwrap()[4..19].to_string();
        let plain = telescope_core::photo::from_frame(&picture(), QUALITY, &taken).unwrap();
        let turned = telescope_core::photo::apply_bytes(&plain, &PhotoTransform { rotation: 180, ..Default::default() }).unwrap();
        assert!(turned != plain && std::fs::read(&path).unwrap() == turned);
    }

    #[test]
    fn a_picture_that_comes_after_the_photo_ended_is_not_saved() {
        let folder = scratch_dir("at-once-late");
        let (tx, rx) = channel();
        let at_once = AtOnce::start(rx, folder.clone(), None, None, |_| {});
        at_once.settle(true, &mut json!({"ok": true, "files": []}));
        tx.send(picture()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(there(&folder).is_empty());
        // Nor one that is hidden
        let (tx, rx) = channel();
        let _at_once = AtOnce::start(rx, folder.clone(), None, Some(Arc::new(AtomicBool::new(true))), |_| {});
        tx.send(picture()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(there(&folder).is_empty());
    }
}
