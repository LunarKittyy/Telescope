//! From `rust/`, run `cargo run --release -p telescope-outputs --example wait_screen_animation_cost`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::output::{Held, VideoOutput, WaitScreen as _};
use telescope_outputs::held::Gate;
use telescope_outputs::wait_screen::{Deps, Pace, WaitScreen};

/// A camera that takes this long over each send and notes when each began.
struct SlowCam(Duration, Arc<Mutex<Vec<Instant>>>);

impl VideoOutput for SlowCam {
    fn send(&mut self, _frame: &Frame) -> Result<(), String> {
        self.1.lock().unwrap().push(Instant::now());
        std::thread::sleep(self.0);
        Ok(())
    }
    fn size(&self) -> (u32, u32) {
        (4, 4)
    }
    fn device(&self) -> String {
        "fake".into()
    }
    fn outdated(&self) -> bool {
        false
    }
}

fn play(seconds: f64, send_ms: u64, run_secs: u64) -> Vec<f64> {
    let sends = Arc::new(Mutex::new(Vec::new()));
    let camera_sends = sends.clone();
    let deps = Deps {
        open_camera: Arc::new(move |_, _, _, _| {
            Ok(Box::new(SlowCam(Duration::from_millis(send_ms), camera_sends.clone())))
        }),
        loader: Arc::new(move |_, _, _, _| {
            let frame = Frame::new(4, 4, PixelFormat::Rgba, vec![0; 64]);
            Ok(vec![(frame.clone(), seconds), (frame, seconds)])
        }),
        locked: Arc::new(|| None),
        filter_probe: None,
        i420: false,
        pace: Pace::default(),
    };
    let gate = Arc::new(Gate::default());
    let screen = WaitScreen::new(deps, &gate);
    screen.set_watched(true);
    screen.show(4, 4, None, false);
    std::thread::sleep(Duration::from_secs(run_secs));
    screen.stop();
    let sends = sends.lock().unwrap();
    assert!(sends.len() > 1, "{seconds}s per frame, {send_ms}ms per send");
    sends.iter().map(|t| t.duration_since(sends[0]).as_secs_f64() * 1000.0).collect()
}

fn main() {
    // A 15 fps animation (the slowest a GIF plays) and a 30 fps one, through cameras taking 1, 5, 10 and 20 ms a send
    for seconds in [1.0 / 15.0, 1.0 / 30.0] {
        for send in [1, 5, 10, 20] {
            let at = play(seconds, send, 4);
            let n = at.len() - 1;
            let drift = at[n] - n as f64 * seconds * 1000.0;
            println!("{:.1} fps animation, send {send} ms: played at {:.2} fps, {drift:.0} ms behind its own timeline after {n} frames", 1.0 / seconds, n as f64 / (at[n] / 1000.0));
        }
    }
}
