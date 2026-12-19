//! Draw the lens ring with `RING_SHOTS=dir cargo run --locked -p telescope-shell --example ring_motion_shots`.

#[path = "../tests/motion_film/mod.rs"]
mod motion_film;
#[path = "../tests/ring_motion/fixture.rs"]
mod fixture;

use fixture::*;
use motion_film::*;
use slint::ComponentHandle;
use slint_interpreter::Value;
use telescope_shell::offscreen;

fn ring_film() {
    let Some(dir) = std::env::var_os("RING_SHOTS").map(std::path::PathBuf::from).or_else(shots) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let _still = offscreen::freeze_clock();
    let ui = make(LENSES, 400.0, 80.0);
    step(1000);
    offscreen::draw(ui.window(), 400.0, 80.0, 1.0).unwrap();
    let pics = film(&ui, (400.0, 80.0), 1.0, 24, |i| {
        if i == 0 {
            set(&ui, "lenses", tiles(4));
            set(&ui, "picked", Value::Number(1.0));
        }
    });
    let every: Vec<_> = pics.into_iter().step_by(2).collect();
    save(&dir, &format!("lens-ring-{}.png", std::env::var("RING_TAG").unwrap_or_else(|_| "after".into())), &strip(&every, (0.0, 0.0, 400.0, 60.0), 1.0, 2));
}

fn main() {
    ring_film();
}
