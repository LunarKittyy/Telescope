// The phone's own turn, from a /v1/changes poll to the picture's rotation, with the real Transforms plugin and window.
use crate::rig;

use rig::{state_with, Listener, Rig};
use serde_json::json;
use std::sync::Arc;
use telescope_core::frame::{Frame, FrameContext, FrameStep, PixelFormat};
use telescope_core::plugin::Plugin;
use telescope_core::ui::UiEvent;
use telescope_effects::transforms::TransformsPlugin;
use telescope_shell::sources::Report;

struct Plain;

impl FrameContext for Plain {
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

/// A picture with a bright corner, through the steps the worker runs now, as bytes.
fn through(r: &Rig) -> Vec<u8> {
    let (w, h) = (8, 4);
    let mut data: Vec<u8> = (0..w * h).map(|i| (i * 7) as u8).collect();
    data.extend(std::iter::repeat_n(128, w * h / 2));
    let mut frame = Frame::new(w as u32, h as u32, PixelFormat::I420, data);
    let worker = r.worker(0);
    let mut steps = worker.staged.lock().unwrap();
    for staged in steps.iter_mut() {
        if let FrameStep::Cpu(step) = &mut staged.step {
            step.process(&mut frame, &Plain);
        }
    }
    frame.data.to_vec()
}

#[test]
fn turning_the_phone_turns_the_picture_when_a_poll_reports_it() {
    let r = Rig::with("auto-rotate", |link, heard| vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(rig::Picker(link.clone()))]);
    r.w.state.borrow_mut().register(Box::new(TransformsPlugin::new())).unwrap();
    r.start();
    let phone = |orientation: i32| state_with(json!({"orientation": orientation, "cameras": [{"id": "0", "facing": "back", "sensorOrientation": 90, "current": true}]}));
    r.phone_says("pixel", phone(270));
    r.pump();
    let poll = |orientation: i32| {
        r.w.phone_report(Report::Polled { source_id: "pixel".into(), session_id: r.session_id("pixel"), state: phone(orientation) });
        r.pump();
        r.w.state.borrow().view.rotation
    };
    let upright = through(&r);
    assert_eq!(poll(180), None, "the default only follows a half turn");
    assert_eq!(through(&r), upright);
    assert_eq!(poll(90), Some(180));
    assert_ne!(through(&r), upright, "the worker turns the picture");
    r.w.state.borrow_mut().ui_event("transforms", UiEvent { ui: "card".into(), callback: "auto-rotate-picked".into(), args: vec![json!(2)] });
    r.pump();
    assert_eq!(poll(180), Some(270));
    r.w.stop_all_streams();
    r.pump();
}
