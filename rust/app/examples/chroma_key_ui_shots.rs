//! Draw the card with `SHOTS=dir cargo run --locked -p telescope-app --example chroma_key_ui_shots`.

#[allow(dead_code)]
#[path = "../tests/chroma_key_ui/fixture.rs"]
mod fixture;

use fixture::*;
use i_slint_backend_testing::AccessibleRole;
use std::path::PathBuf;

fn shots() {
    let Ok(dir) = std::env::var("SHOTS") else { return };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (look, classic) in [("new", false), ("classic", true)] {
        for (place, top) in [("above", 60.0), ("below", -40.0)] {
            let rig = Rig::new(top, classic);
            rig.draw().save_png(&dir.join(format!("chroma-{look}-{place}-closed.png"))).unwrap();
            rig.open();
            rig.draw().save_png(&dir.join(format!("chroma-{look}-{place}-open.png"))).unwrap();
            let toggle = rig.find("Values", AccessibleRole::Switch);
            rig.click_on(&toggle);
            rig.draw().save_png(&dir.join(format!("chroma-{look}-{place}-values.png"))).unwrap();
        }
    }
}

fn main() {
    shots();
}
