//! `telescope-rs effect PLUGIN W H [--config JSON | --config-lines FILE]`: a dev tool for the site's clip tiles. Reads raw RGBA frames
//! of W x H on stdin, pushes each through the real plugin's picture change and writes the changed frames to stdout. A lines file has one
//! JSON settings object per frame (the last one holds on). Works for plugins with a frame step (chroma_key, desk, fun_pack), for colour
//! grading, whose change is a colour stage, for framing (the vision download finds the people) and for composite (`--second RGBA_FILE` is
//! the other camera, a line is `{"layout": "big_and_small"}` or `{"layout": "side_by_side"}`). The last two take the frames as 30 a second.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::Arc;
use telescope_core::frame::{Frame, FrameContext, FrameStage, FrameStep, PixelFormat};
use telescope_core::media::{Media, StagedStep};
use telescope_core::host::View;
use telescope_core::plugin::Plugin;
use telescope_core::testing::FakeHost;

struct NoContext;

impl FrameContext for NoContext {
    fn source_id(&self) -> &str {
        ""
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn make(name: &str) -> Result<Box<dyn Plugin>, String> {
    Ok(match name {
        "chroma_key" => Box::new(telescope_effects::chroma_key::ChromaKeyPlugin::with_reader(telescope_effects::shared::picture_reader(Arc::new(telescope_media::FfmpegMedia)))),
        "desk" => Box::new(telescope_effects::desk::DeskPlugin::new()),
        "fun_pack" => Box::new(telescope_effects::fun_pack::FunPackPlugin::new()),
        other => return Err(format!("no effect called {other} (chroma_key, desk, colour_grading, fun_pack, framing, composite, cinema)")),
    })
}

/// The bytes of one RGBA frame, which is never empty (a read of nothing would succeed forever).
fn frame_len(w: u32, h: u32) -> Result<usize, String> {
    if w == 0 || h == 0 {
        return Err("the width and height have to be more than 0".into());
    }
    usize::try_from(w).ok().and_then(|w| w.checked_mul(usize::try_from(h).ok()?)).and_then(|n| n.checked_mul(4)).ok_or_else(|| "that frame size is too big".to_string())
}

const FRAME_MS: u64 = 33;

/// Hands every frame from stdin to `change` and writes what comes back.
fn each_frame(w: u32, h: u32, mut change: impl FnMut(usize, Frame) -> Result<Frame, String>) -> Result<(), String> {
    let mut buf = vec![0u8; frame_len(w, h)?];
    let (mut stdin, mut stdout) = (std::io::stdin().lock(), std::io::BufWriter::new(std::io::stdout().lock()));
    for n in 0.. {
        if stdin.read_exact(&mut buf).is_err() {
            break;
        }
        let out = change(n, Frame::new(w, h, PixelFormat::Rgba, buf.clone()))?;
        stdout.write_all(&out.data).map_err(|e| e.to_string())?;
    }
    stdout.flush().map_err(|e| e.to_string())
}

/// Auto framing as the app runs it: the pose model looks at every third frame and the plugin steers the view.
fn framing(w: u32, h: u32, configs: &[Value]) -> Result<(), String> {
    use std::sync::Mutex;
    use telescope_vision::{ops, pack, service::Backend};
    let folder = std::env::var_os("TELESCOPE_VISION_PACK").map(std::path::PathBuf::from)
        .or_else(|| pack::PackInfo::current().usable(&pack::default_dir()).map(|p| p.folder(&pack::default_dir())))
        .ok_or("framing needs the vision download: get it in the app or set TELESCOPE_VISION_PACK")?;
    let backend = telescope_vision::mediapipe::MediaPipe::load(&folder).map_err(|e| format!("{e:?}"))?;
    let mut pose = backend.pose().map_err(|e| format!("{e:?}"))?;
    let clock = Arc::new(Mutex::new(0.0));
    let now = clock.clone();
    let mut plugin = telescope_effects::framing::FramingPlugin::with_clock(move || *now.lock().unwrap());
    let mut host = FakeHost::new();
    (host.focused, host.aspect) = (Some("phone".into()), w as f32 / h as f32);
    plugin.setup(&mut host);
    let mut pipeline = telescope_media::FfmpegMedia.pipeline()?;
    let (mut last, mut seen, mut looked) = (None, 0, 0);
    each_frame(w, h, |n, frame| {
        *clock.lock().unwrap() = n as f64 / 30.0;
        let which = n.min(configs.len() - 1);
        if last != Some(which) {
            last = Some(which);
            if n == 0 || configs[which] != configs[which - 1] {
                plugin.set_config(&configs[which]).map_err(|_| "the plugin turned the settings down".to_string())?;
                host.steered.clear();
            }
        }
        if n % 3 == 0 {
            let rgb = ops::Rgb::new(w as usize, h as usize, frame.data.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect());
            let (pw, ph) = ops::people_size(w as usize, h as usize, telescope_vision::service::PEOPLE_WIDTH);
            let people = pose.detect(&rgb.area(pw, ph), n as i64 * FRAME_MS as i64).map_err(|e| format!("{e:?}"))?;
            (looked, seen) = (looked + 1, seen + usize::from(!people.is_empty()));
            plugin.on_event(&mut host, &telescope_core::event::Event::PeopleSeen { source_id: "phone".into(), people: people.iter().map(|p| p.to_value()).collect() });
        }
        for (_, token) in std::mem::take(&mut host.scheduled) {
            plugin.on_event(&mut host, &telescope_core::event::Event::TimerFired { owner: "framing".into(), token });
        }
        let (zoom, pan_x, pan_y) = host.steered.last().copied().unwrap_or((1.0, 0.0, 0.0));
        let steps = telescope_core::view_step::steps(&View { zoom, pan_x, pan_y, ..View::default() });
        pipeline.set_steps(steps.into_iter().map(|step| StagedStep { owner: "view".into(), stage: FrameStage::View, step }).collect());
        Ok(pipeline.process(frame, &NoContext))
    })?;
    let (zoom, x, y) = host.steered.last().copied().unwrap_or((1.0, 0.0, 0.0));
    eprintln!("framing: a person in {seen} of {looked} looks, ended at zoom {zoom:.3}, pan {x:.3} {y:.3}");
    Ok(())
}

/// One picture from two cameras, changing between the starting layouts with the app's own transition.
fn composite(w: u32, h: u32, configs: &[Value], second: &str) -> Result<(), String> {
    use telescope_effects::{composite as tiles, compositor, transition::Spec};
    let data = std::fs::read(second).map_err(|e| format!("{second}: {e}"))?;
    if data.len() != frame_len(w, h)? {
        return Err(format!("{second} isn't one raw RGBA frame of {w} x {h}"));
    }
    let (second, aspect) = (Frame::new(w, h, PixelFormat::Rgba, data), w as f64 / h as f64);
    let streams = [("a".to_string(), String::new(), aspect), ("b".to_string(), String::new(), aspect)];
    let mut drawn = compositor::Compositor::default();
    let mut last = None;
    each_frame(w, h, |n, frame| {
        let which = n.min(configs.len() - 1);
        let name = configs[which]["layout"].as_str().unwrap_or("big_and_small");
        let now = n as u64 * 1_000_000_000 / 30;
        if last != Some(name) {
            last = Some(name);
            let layout = tiles::Layout::of(match name {
                "big_and_small" => tiles::big_and_small(&streams, aspect),
                "side_by_side" => tiles::side_by_side(&streams, aspect),
                other => return Err(format!("no layout called {other}")),
            });
            drawn.prepare_with(&layout, (w, h), Spec::clean(configs[which].get("transition")), now);
        }
        let frames = compositor::Frames::from([("a".to_string(), (frame, None)), ("b".to_string(), (second.clone(), None))]);
        drawn.render_at(&frames, PixelFormat::Rgba, now).ok_or_else(|| "nothing to draw".to_string())
    })
}

type Grade = Arc<dyn Fn(&mut [f32]) + Send + Sync>;

/// The picture change Colour grading makes with these settings, or None when they change nothing. The plugin isn't set up with a host,
/// which would bake the grade on a thread and hand it over later.
fn grade_for(cfg: &Value) -> Result<Option<Grade>, String> {
    let mut plugin = telescope_effects::colour_grading::ColourGradingPlugin::new();
    plugin.set_config(cfg).map_err(|_| "the plugin turned the settings down".to_string())?;
    Ok(plugin.stage().and_then(|s| s.eval.0))
}

fn grading(w: u32, h: u32, configs: &[Value]) -> Result<(), String> {
    let (mut last, mut now) = (None, None);
    each_frame(w, h, |n, mut frame| {
        let which = n.min(configs.len() - 1);
        if last != Some(which) {
            (last, now) = (Some(which), grade_for(&configs[which])?);
        }
        if let Some(g) = &now {
            for px in Arc::make_mut(&mut frame.data).as_chunks_mut::<4>().0 {
                let mut rgb = [f32::from(px[0]) / 255.0, f32::from(px[1]) / 255.0, f32::from(px[2]) / 255.0];
                g(&mut rgb);
                for c in 0..3 {
                    px[c] = (rgb[c].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                }
            }
        }
        Ok(frame)
    })
}

/// Cinema tools as the preview shows them: the tint on the picture and the lines painted over it.
fn cinema(w: u32, h: u32, configs: &[Value]) -> Result<(), String> {
    use telescope_core::preview::PreviewPass;
    let mut plugin = telescope_effects::cinema::CinemaPlugin::new();
    plugin.set_config(&configs[0]).map_err(|_| "the plugin turned the settings down".to_string())?;
    plugin.on_plugins_ready(&mut FakeHost::new());
    let layer = plugin.layer();
    each_frame(w, h, |_, mut frame| {
        layer.tint(&mut frame);
        if let Some(over) = layer.paint(w, h, w as f32 / 800.0) {
            let mut data = frame.data.to_vec();
            for (p, o) in data.as_chunks_mut::<4>().0.iter_mut().zip(over.data.as_chunks::<4>().0) {
                let a = o[3] as u32;
                for c in 0..3 {
                    p[c] = ((o[c] as u32 * a + p[c] as u32 * (255 - a) + 127) / 255) as u8;
                }
            }
            frame = Frame::new(w, h, PixelFormat::Rgba, data);
        }
        Ok(frame)
    })
}

fn switched_on(config: &Value) -> Value {
    let mut config = config.clone();
    config["on"] = json!(true);
    config
}

pub fn run(words: &[String]) -> Result<(), String> {
    let value = |flag: &str| words.iter().position(|w| w == flag).and_then(|i| words.get(i + 1)).cloned();
    let (name, w, h) = match words {
        [n, w, h, ..] => (n.clone(), w.parse::<u32>().map_err(|_| "bad width")?, h.parse::<u32>().map_err(|_| "bad height")?),
        _ => return Err("usage: telescope-rs effect PLUGIN W H [--config JSON | --config-lines FILE] [--second FILE] < frames.rgba > out.rgba".into()),
    };
    let parse = |t: &str| serde_json::from_str::<Value>(t).map_err(|e| format!("settings aren't JSON: {e}")).and_then(|v| if v.is_object() { Ok(v) } else { Err("settings have to be a JSON object".to_string()) });
    let configs: Vec<Value> = match (value("--config-lines"), value("--config")) {
        (Some(f), _) => std::fs::read_to_string(&f).map_err(|e| format!("{f}: {e}"))?.lines().filter(|l| !l.trim().is_empty()).map(parse).collect::<Result<_, _>>()?,
        (None, Some(j)) => vec![parse(&j)?],
        _ => vec![json!({})],
    };
    if configs.is_empty() {
        return Err("no settings".into());
    }
    match name.as_str() {
        "framing" => return framing(w, h, &configs),
        "colour_grading" => return grading(w, h, &configs),
        "cinema" => return cinema(w, h, &configs),
        "composite" => return composite(w, h, &configs, &value("--second").ok_or("composite needs --second FILE, the other camera's frame")?),
        _ => {}
    }
    let mut plugin = make(&name)?;
    let mut host = FakeHost::new();
    plugin.setup(&mut host);
    let mut pipeline = telescope_media::FfmpegMedia.pipeline()?;
    let mut last = None;
    each_frame(w, h, |n, frame| {
        let which = n.min(configs.len() - 1);
        if last != Some(which) {
            last = Some(which);
            plugin.set_config(&switched_on(&configs[which])).map_err(|_| "the plugin turned the settings down".to_string())?;
            // a plugin whose settings were loaded puts them to use on the next event it hears
            plugin.on_event(&mut host, &telescope_core::event::Event::PhonesChanged { count: 1 });
            let step: FrameStep = plugin.frame_step().ok_or("the plugin has no picture change for these settings")?;
            pipeline.set_steps(vec![StagedStep { owner: name.clone(), stage: FrameStage::Background, step }]);
        }
        Ok(pipeline.process(frame, &NoContext))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_four_bytes_a_pixel_and_never_empty_or_overflowing() {
        assert_eq!(frame_len(2, 3), Ok(24));
        assert!(frame_len(0, 10).is_err() && frame_len(10, 0).is_err());
        assert!(frame_len(u32::MAX, u32::MAX).is_err(), "too big rather than wrapped");
        let words: Vec<String> = ["desk", "2", "2", "--config", "[]"].iter().map(|s| s.to_string()).collect();
        assert!(run(&words).unwrap_err().contains("JSON object"));
    }

    #[test]
    fn a_colour_wheel_changes_the_picture_and_a_neutral_grade_leaves_it() {
        assert!(grade_for(&json!({})).unwrap().is_none());
        let grade = grade_for(&json!({"wheels": {"gain": [-0.5, 0.5]}})).unwrap().expect("a grade");
        let mut grey = [0.5f32; 3];
        grade(&mut grey);
        assert!((grey[0] - grey[2]).abs() > 0.02, "the grey stayed grey: {grey:?}");
    }
}
