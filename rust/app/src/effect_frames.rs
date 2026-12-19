//! `telescope-rs effect PLUGIN W H [--config JSON | --config-lines FILE]`: a dev tool for the site's clip tiles. Reads raw RGBA frames
//! of W x H on stdin, pushes each through the real plugin's picture change and writes the changed frames to stdout. A lines file has one
//! JSON settings object per frame (the last one holds on). Works for plugins with a frame step (chroma_key, desk) and for colour
//! grading, whose change is a colour stage.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::Arc;
use telescope_core::frame::{Frame, FrameContext, FrameStage, FrameStep, PixelFormat};
use telescope_core::media::{Media, StagedStep};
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
        "colour_grading" => Box::new(telescope_effects::colour_grading::ColourGradingPlugin::new()),
        other => return Err(format!("no effect called {other} (chroma_key, desk, colour_grading)")),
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

/// The bytes of one RGBA frame, which is never empty (a read of nothing would succeed forever).
fn frame_len(w: u32, h: u32) -> Result<usize, String> {
    if w == 0 || h == 0 {
        return Err("the width and height have to be more than 0".into());
    }
    usize::try_from(w).ok().and_then(|w| w.checked_mul(usize::try_from(h).ok()?)).and_then(|n| n.checked_mul(4)).ok_or_else(|| "that frame size is too big".to_string())
}

pub fn run(words: &[String]) -> Result<(), String> {
    let value = |flag: &str| words.iter().position(|w| w == flag).and_then(|i| words.get(i + 1)).cloned();
    let (name, w, h) = match words {
        [n, w, h, ..] => (n.clone(), w.parse::<u32>().map_err(|_| "bad width")?, h.parse::<u32>().map_err(|_| "bad height")?),
        _ => return Err("usage: telescope-rs effect PLUGIN W H [--config JSON | --config-lines FILE] < frames.rgba > out.rgba".into()),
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
    let mut plugin = make(&name)?;
    let mut host = FakeHost::new();
    plugin.setup(&mut host);
    let mut pipeline = telescope_media::FfmpegMedia.pipeline()?;
    let size = frame_len(w, h)?;
    let (mut stdin, mut stdout) = (std::io::stdin().lock(), std::io::BufWriter::new(std::io::stdout().lock()));
    let mut buf = vec![0u8; size];
    let mut last: Option<usize> = None;
    let mut grade: Option<Grade> = None;
    for n in 0.. {
        if stdin.read_exact(&mut buf).is_err() {
            break;
        }
        let which = n.min(configs.len() - 1);
        if last != Some(which) {
            last = Some(which);
            if name == "colour_grading" {
                grade = grade_for(&configs[which])?;
            } else {
                let mut cfg = configs[which].clone();
                cfg["on"] = json!(true);
                plugin.set_config(&cfg).map_err(|_| "the plugin turned the settings down".to_string())?;
                let step: FrameStep = plugin.frame_step().ok_or("the plugin has no picture change for these settings")?;
                pipeline.set_steps(vec![StagedStep { owner: name.clone(), stage: FrameStage::Background, step }]);
            }
        }
        if name == "colour_grading" {
            if let Some(g) = &grade {
                for px in buf.as_chunks_mut::<4>().0 {
                    let mut rgb = [f32::from(px[0]) / 255.0, f32::from(px[1]) / 255.0, f32::from(px[2]) / 255.0];
                    g(&mut rgb);
                    for c in 0..3 {
                        px[c] = (rgb[c].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                    }
                }
            }
            stdout.write_all(&buf).map_err(|e| e.to_string())?;
        } else {
            let out = pipeline.process(Frame::new(w, h, PixelFormat::Rgba, buf.clone()), &NoContext);
            stdout.write_all(&out.data).map_err(|e| e.to_string())?;
        }
    }
    stdout.flush().map_err(|e| e.to_string())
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
