// The status bar takes a running stream's camera and size from the facts, whatever the language and the camera's name.
use crate::rig;

use rig::Rig;
use std::path::Path;
use telescope_core::i18n;

#[test]
fn a_camera_named_like_the_sentence_shows_whole_in_japanese() {
    let r = Rig::new("footer-language");
    i18n::use_folder(Path::new(env!("CARGO_MANIFEST_DIR")).join("../locale"));
    assert_eq!(i18n::load(Some("ja")), "ja");
    r.start();
    let camera = "Cam at 30 fps to go に配信";
    r.worker(0).running(camera, (1920, 1080), 30);
    r.pump();
    assert_eq!(r.text("status-camera"), camera);
    assert_eq!(r.text("status-size"), "1920 × 1080");
    assert!(r.text("status").contains(camera) && !r.text("status").starts_with("Streaming"), "{}", r.text("status"));
}
