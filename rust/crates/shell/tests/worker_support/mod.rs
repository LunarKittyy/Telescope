use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use telescope_core::frame::{Frame, FrameContext, PixelFormat};
use telescope_core::media::{FeedStopper, FramePipeline, FrameSlot, Scaler, StagedStep};

use super::{Opener, WorkerSetup};

pub(super) fn grey(w: u32, h: u32, y: u8) -> Frame {
    let mut data = vec![y; (w * h) as usize];
    data.extend(vec![128; 2 * (w.div_ceil(2) * h.div_ceil(2)) as usize]);
    Frame::new(w, h, PixelFormat::I420, data)
}

pub(super) struct Stop(pub(super) Arc<AtomicBool>);

impl FeedStopper for Stop {
    fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

pub(super) struct Rgb;

impl Scaler for Rgb {
    fn rgb(&mut self, _frame: &Frame, width: u32, height: u32) -> Vec<u8> {
        vec![0; (width * height * 3) as usize]
    }
}

pub(super) struct SlowStep(pub(super) u64);

impl FramePipeline for SlowStep {
    fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
    fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
        std::thread::sleep(Duration::from_millis(self.0));
        frame
    }
    fn is_empty(&self) -> bool {
        false
    }
}

pub(super) fn setup(opener: Opener) -> WorkerSetup {
    WorkerSetup { label: String::new(), url: "http://phone/v1/video".into(), opener, width: None, height: None, fps: 30,
                  canvas: (None, None), slot: 0, source_id: "p".into(), hardware_decode: false, hardware_default: false, waiting_text: None, vision: None,
                  plugin_source: false, steps: Vec::new(), gate: None, idle: None }
}

/// Holds the newest frame and its count, with an optional delay after every other publish.
pub(super) fn telescope_media_free_slot(linger: Duration) -> Arc<dyn FrameSlot> {
    #[derive(Default)]
    struct S(Mutex<(Option<Frame>, u64)>, Condvar, Duration);
    impl FrameSlot for S {
        fn publish(&self, frame: Frame) -> u64 {
            let mut st = self.0.lock().unwrap();
            st.1 += 1;
            st.0 = Some(frame);
            self.1.notify_all();
            let number = st.1;
            drop(st);
            if number.is_multiple_of(2) {
                std::thread::sleep(self.2);
            }
            number
        }
        fn published(&self) -> Option<Frame> {
            self.0.lock().unwrap().0.clone()
        }
        fn replace(&self, _frame: Frame, _number: u64) -> bool {
            false
        }
        fn latest(&self) -> Option<(Frame, u64)> {
            let st = self.0.lock().unwrap();
            st.0.clone().map(|f| (f, st.1))
        }
        fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
            let st = self.0.lock().unwrap();
            self.1.wait_timeout_while(st, timeout, |st| st.1 <= seen).unwrap().0.1 > seen
        }
    }
    Arc::new(S(Mutex::default(), Condvar::new(), linger))
}
