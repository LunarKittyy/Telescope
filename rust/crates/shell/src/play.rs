//! `scenes --play`: a scene's window kept open and driven over stdin, one JSON command per line, so a script can click through the app
//! and take every frame of it, motion included. The clock only moves by what the frames ask for. Dev tool.

use crate::scenes::{built, settle, Scene};
use crate::{offscreen, window};
use serde_json::{json, Value};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::ComponentHandle;
use std::io::{BufRead, Write};
use std::rc::Rc;
use std::time::Duration;

/// How large the settings window opens in a clip.
const SETTINGS_SIZE: (f32, f32) = (940.0, 680.0);

struct Player {
    w: Rc<window::Window>,
    size: (f32, f32),
    scale: f32,
    /// The settings window was up at the last frame, so it has its size.
    settings_up: bool,
}

impl Player {
    /// The settings window while it is up.
    fn settings(&self) -> Option<Rc<crate::settings::Settings>> {
        crate::settings::current().filter(|s| s.ui.window().is_visible())
    }

    /// Runs `act` on the window a command names: "settings", or the main one.
    fn on<T>(&self, command: &Value, act: impl FnOnce(&slint::Window) -> T) -> Result<T, String> {
        if command["window"] == "settings" {
            return self.settings().map(|s| act(s.ui.window())).ok_or_else(|| "the settings window isn't open".into());
        }
        Ok(act(self.w.ui.window()))
    }

    /// Moves the clock on and draws what changed: (window, its picture, None when it looks the same as before).
    fn frame(&mut self, time: Duration, whole: bool) -> Vec<(&'static str, Option<offscreen::Picture>)> {
        offscreen::skip(time);
        self.w.process();
        let mut out = vec![("main", offscreen::repaint(self.w.ui.window(), whole))];
        if let Some(settings) = self.settings() {
            let first = !std::mem::replace(&mut self.settings_up, true);
            out.push(("settings", if first {
                offscreen::draw(settings.ui.window(), SETTINGS_SIZE.0, SETTINGS_SIZE.1, self.scale)
            } else {
                offscreen::repaint(settings.ui.window(), whole)
            }));
        } else {
            self.settings_up = false;
        }
        out
    }

    fn run(&mut self, command: &Value, cue: &dyn Fn(&str) -> bool) -> Result<(Value, Vec<Vec<u8>>), String> {
        let number = |key: &str| command[key].as_f64().map(|v| v as f32).ok_or_else(|| format!("{key} is missing"));
        let done = Ok((json!({}), Vec::new()));
        let button = PointerEventButton::Left;
        let position = || Ok::<_, String>(slint::LogicalPosition::new(number("x")?, number("y")?));
        match command["do"].as_str().unwrap_or_default() {
            "frame" => {
                let time = Duration::from_micros((number("ms")? * 1000.0) as u64);
                let (mut windows, mut pixels) = (Vec::new(), Vec::new());
                for (name, picture) in self.frame(time, command["whole"] == true) {
                    windows.push(json!({"name": name, "size": picture.as_ref().map(|p| [p.width, p.height])}));
                    pixels.extend(picture.map(|p| p.rgba));
                }
                return Ok((json!({"windows": windows}), pixels));
            }
            "controls" => {
                let found: Vec<Value> = self.on(command, |w| crate::controls::of(w).iter().map(|c| c.json()).collect())?;
                return Ok((json!({"controls": found}), Vec::new()));
            }
            "move" => {
                let position = position()?;
                self.on(command, |w| w.dispatch_event(WindowEvent::PointerMoved { position }))?;
                return done;
            }
            "press" => {
                let position = position()?;
                self.on(command, |w| w.dispatch_event(WindowEvent::PointerPressed { position, button }))?;
            }
            "release" => {
                let position = position()?;
                self.on(command, |w| w.dispatch_event(WindowEvent::PointerReleased { position, button }))?;
            }
            "leave" => self.on(command, |w| w.dispatch_event(WindowEvent::PointerExited))?,
            "scroll" => {
                let (position, delta_y) = (position()?, number("by")?);
                self.on(command, |w| w.dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0.0, delta_y }))?;
                return done;
            }
            "key" => {
                let text: slint::SharedString = command["text"].as_str().ok_or("text is missing")?.into();
                self.on(command, |w| {
                    w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                    w.dispatch_event(WindowEvent::KeyReleased { text });
                })?;
            }
            "cue" => {
                let name = command["name"].as_str().unwrap_or_default();
                if !cue(name) {
                    return Err(format!("no cue called {name}"));
                }
            }
            "settle" => {}
            // How the app says an English text in the language it runs in, for captions that name a control
            "say" => return Ok((json!({"text": telescope_core::i18n::tr(command["text"].as_str().unwrap_or_default())}), Vec::new())),
            other => return Err(format!("no command called {other:?}")),
        }
        // What the plugins do about it on their threads comes back before the next frame
        settle(&self.w);
        done
    }
}

/// Opens `scene`'s window and answers commands from `input` until it ends. Each answer is a line of JSON, a frame's followed by the RGBA
/// pixels of every window whose "size" isn't null. `cue` makes something outside the app happen (a phone pairs).
pub fn play(scene: &Scene, scale: f32, cue: &dyn Fn(&str) -> bool, input: impl BufRead, mut output: impl Write) -> Result<(), String> {
    if !offscreen::install() {
        return Err("a window system was already set up".into());
    }
    let (w, _, size) = built(scene)?;
    offscreen::draw(w.ui.window(), size.0, size.1, scale).ok_or("nothing drawn")?;
    w.ui.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
    settle(&w);
    let clock = offscreen::freeze_clock();
    let mut player = Player { w, size, scale, settings_up: false };
    let mut say = |answer: Value, pixels: Vec<Vec<u8>>| -> std::io::Result<()> {
        writeln!(output, "{answer}")?;
        for p in pixels {
            output.write_all(&p)?;
        }
        output.flush()
    };
    say(json!({"ready": true, "size": [player.size.0, player.size.1], "scale": scale}), Vec::new()).map_err(|e| e.to_string())?;
    for line in input.lines() {
        let line = line.map_err(|e| e.to_string())?;
        let answer = serde_json::from_str::<Value>(&line).map_err(|e| format!("not JSON: {e}")).and_then(|c| player.run(&c, cue));
        let (answer, pixels) = answer.unwrap_or_else(|e| (json!({"error": e}), Vec::new()));
        say(answer, pixels).map_err(|e| e.to_string())?;
    }
    drop(clock);
    crate::settings::forget();
    player.w.shut_down();
    window::forget();
    Ok(())
}
