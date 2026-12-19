//! Draw the card with `SHOTS=dir cargo run --locked -p telescope-app --example colour_grading_ui_shots`.

#[allow(dead_code)]
#[path = "../tests/colour_grading_ui/fixture.rs"]
mod fixture;

use fixture::*;
use serde_json::json;
use slint::ComponentHandle;
use std::path::PathBuf;
use telescope_core::event::Event;
use telescope_core::plugin::Plugin;
use telescope_core::testing::FakeHost;
use telescope_shell::offscreen;

fn shots() {
    let Ok(dir) = std::env::var("SHOTS") else { return };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let bent = json!({
        "curves": {"all": [[0.0, 0.1], [0.3, 0.2], [0.7, 0.9], [1.0, 0.9]], "r": [[0.0, 0.0], [0.5, 0.8], [1.0, 1.0]], "g": [[0.0, 0.2], [0.4, 0.3], [1.0, 1.0]], "b": [[0.0, 0.0], [0.6, 0.3], [1.0, 0.8]]},
        "hue_sat": [[0.0, 0.5], [0.2, 0.9], [0.5, 0.1], [0.8, 0.5]],
        "hue_hue": [[0.0, 0.5], [0.5, 0.5], [0.55, 1.0], [0.6, 0.5], [0.8, 0.0]],
    });
    for (name, config) in [("flat", json!({})), ("bent", bent)] {
        let (mut plugin, mut host) = card();
        plugin.set_config(&config).unwrap();
        plugin.on_event(&mut host, &Event::StreamStopped);
        let w = window(&mut plugin);
        let take = |host: &FakeHost, file: &str| {
            feed(&w, host);
            for scale in [1.0f32, 2.0] {
                let pic = offscreen::draw(w.window(), width(), HEIGHT, scale).expect("a picture");
                pic.save_png(&dir.join(format!("{name}-{file}-{scale}x.png"))).unwrap();
            }
        };
        take(&host, "primaries");
        if std::env::var("PRIMARIES_ONLY").is_ok() {
            continue;
        }
        ui(&mut plugin, &mut host, "page-picked", 1);
        for ch in 0..4 {
            ui(&mut plugin, &mut host, "channel-picked", ch);
            take(&host, &format!("rgb{ch}"));
        }
        for c in [1, 2] {
            ui(&mut plugin, &mut host, "curve-picked-by-hand", c);
            take(&host, &format!("hue{c}"));
        }
    }
}

fn main() {
    shots();
}
