//! Draw the selection outline with `MOTION_SHOTS=dir cargo run --locked -p telescope-shell --example kit_worm_shots`.

#[path = "../tests/motion_film/mod.rs"]
mod motion_film;
#[path = "../tests/kit_worm/fixture.rs"]
mod fixture;

use fixture::*;
use motion_film::*;
use slint::ComponentHandle;
use slint_interpreter::Value;
use telescope_shell::offscreen;

fn shots_of_the_worm() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    let ui = row();
    let mut frames = vec![offscreen::draw(ui.window(), 300.0, 40.0, 3.0).unwrap()];
    set(&ui, "cur", Value::Number(3.0));
    step(FRAME);
    let mut text = String::new();
    for _ in 0..24 {
        let (l, r) = edges(&ui);
        text.push_str(&format!("{l:.1} {r:.1}\n"));
        step(FRAME);
    }
    std::fs::write(dir.join("worm-trace.txt"), text).unwrap();
    for _ in 0..40 {
        step(FRAME);
    }
    set(&ui, "cur", Value::Number(0.0));
    offscreen::draw(ui.window(), 300.0, 40.0, 1.0).unwrap();
    for _ in 0..60 {
        step(FRAME);
    }
    offscreen::draw(ui.window(), 300.0, 40.0, 1.0).unwrap();
    set(&ui, "cur", Value::Number(3.0));
    frames.extend(film(&ui, (300.0, 40.0), 3.0, 23, |_| {}));
    save(&dir, "worm-segmented-far.png", &strip(&frames, (0.0, 0.0, 300.0, 40.0), 3.0, 2));
    let mut back = vec![offscreen::draw(ui.window(), 300.0, 40.0, 3.0).unwrap()];
    step(500);
    set(&ui, "cur", Value::Number(2.0));
    back.extend(film(&ui, (300.0, 40.0), 3.0, 17, |_| {}));
    save(&dir, "worm-segmented-back-one.png", &strip(&back, (0.0, 0.0, 300.0, 40.0), 3.0, 2));
}

fn main() {
    shots_of_the_worm();
}
