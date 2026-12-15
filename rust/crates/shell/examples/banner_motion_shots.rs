//! Draw banner filmstrips with `BANNER_SHOTS=dir cargo run --locked -p telescope-shell --example banner_motion_shots`.

#[path = "../tests/motion_film/mod.rs"]
mod motion_film;
#[path = "../tests/banner_motion/fixture.rs"]
mod fixture;

use fixture::*;
use motion_film::*;
use slint::{ComponentHandle, Model};
use slint_interpreter::Value;
use telescope_shell::offscreen;

fn film_strips() {
    let Some(dir) = std::env::var_os("BANNER_SHOTS").map(std::path::PathBuf::from).or_else(shots) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let _still = offscreen::freeze_clock();
    let (ui, model) = up();
    let crop = (0.0, 0.0, 900.0, 170.0);
    let draw = |name: &str, pics: Vec<offscreen::Picture>| {
        let every: Vec<_> = pics.into_iter().step_by(2).collect();
        save(&dir, &format!("banner-{name}.png"), &strip(&every, crop, 1.0, 2));
    };
    let a = |on: bool, text: &str, rev: i32| row("a", "Can't connect to the phone", text, on, rev);
    let pics = film(&ui, (900.0, 300.0), 1.0, 24, |i| {
        if i == 0 {
            model.push(a(true, SHORT, 0));
        }
    });
    draw("open", pics);
    step(600);
    let pics = film(&ui, (900.0, 300.0), 1.0, 24, |i| {
        if i == 0 {
            model.set_row_data(0, a(false, SHORT, 0));
        }
    });
    draw("close", pics);
    step(600);
    model.set_row_data(0, a(true, SHORT, 0));
    step(600);
    let pics = film(&ui, (900.0, 300.0), 1.0, 28, |i| {
        if i == 0 {
            model.set_row_data(0, a(true, LONG, 1));
        }
    });
    save(&dir, "banner-text-change-early.png", &strip(&pics[..8], crop, 1.0, 2));
    draw("text-change", pics);
    step(600);
    model.push(row("b", "The phone stopped streaming", SHORT, true, 0));
    step(600);
    let pics = film(&ui, (900.0, 300.0), 1.0, 28, |i| {
        if i == 0 {
            model.set_row_data(0, a(false, LONG, 1));
        }
    });
    draw("two-one-leaves", pics);
}

fn plugin_banner() {
    let _still = offscreen::freeze_clock();
    let from = |text: &str| match row("a", "Update available", SHORT, true, 0) {
        Value::Struct(s) => {
            let mut s = s;
            s.set_field("from".into(), Value::String(text.into()));
            Value::Struct(s)
        }
        _ => unreachable!(),
    };
    if let Some(dir) = std::env::var_os("BANNER_SHOTS").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir).unwrap();
        for (look, name) in [(3, "light"), (0, "dark")] {
            for (w, h) in [(900.0, 300.0), (320.0, 300.0)] {
                let (ui, model) = up();
                ui.set_global_property("Theme", "look", Value::Number(look as f64)).ok();
                model.push(from("From the plugin \u{201c}Telescope\u{201d}"));
                film(&ui, (900.0, 300.0), 1.0, 60, |_| {});
                ui.window().set_size(slint::LogicalSize::new(w, h));
                offscreen::draw(ui.window(), w, h, 1.0).unwrap().save_png(&dir.join(format!("plugin-banner-{name}-{w}.png"))).unwrap();
            }
        }
    }
}

fn main() {
    film_strips();
    plugin_banner();
}
