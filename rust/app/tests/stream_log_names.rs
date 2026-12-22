// The log says which stream a "Status:" line is about.
use crate::rig;

use rig::Rig;

fn notes() -> Vec<String> {
    telescope_core::diagnostics::events().lines(10_000).into_iter().filter(|l| l.contains("NOTE")).collect()
}

#[test]
fn a_status_line_names_its_stream_and_output() {
    let r = Rig::new("log-names");
    r.start();
    r.worker(0).running("Telescope", (4, 4), 24);
    r.pump();
    r.add("oneplus");
    r.pump();
    r.worker(1).running("Telescope 2", (4, 4), 24);
    r.pump();
    let lines = notes();
    assert!(lines.iter().any(|l| l.contains("Pixel -> Telescope: Status: Streaming")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("OnePlus -> Telescope #2: Status: Streaming")), "{lines:?}");
}
