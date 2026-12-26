//! What Automatic streaming needs of the main virtual camera, whatever plugins are on: the watch of who reads it and, while the Wait screen plugin isn't there to hold the camera, a black picture so that apps can open it at all.

use crate::shell::State;
use crate::stream_flow::Hook;
use telescope_core::event::Event;
use telescope_core::output::{Held, WaitScreen};

const WAIT_SCREEN: &str = "wait_screen";

#[derive(Default)]
pub(crate) struct MainCamera {
    watch: Option<Box<dyn Held>>,
    /// The black picture; None while Wait screen holds the camera and where nothing has to.
    black: Option<Box<dyn WaitScreen>>,
    /// Other cameras stream and nothing does to this one (Event::IdleOutputs).
    idle: bool,
}

impl MainCamera {
    pub(crate) fn watched(&self, watched: bool) {
        if let Some(black) = &self.black {
            black.set_watched(watched);
        }
    }
}

impl State {
    /// Once every plugin is in: what they hear about readers comes from here (Event::CameraWatched).
    pub(crate) fn watch_main_camera(&mut self) {
        let Some(outputs) = self.outputs.clone() else { return };
        let bus = self.bus.sender();
        self.main_camera.watch = outputs.watch(Box::new(move |watched| bus.emit(Event::CameraWatched { watched })));
        if let Some(watch) = &self.main_camera.watch {
            watch.start();
        }
        if self.index(WAIT_SCREEN).is_none() {
            self.main_camera.black = outputs.blank_screen();
        }
        self.show_black();
    }

    /// Lets the camera go, at quit.
    pub(crate) fn release_main_camera(&mut self) {
        let camera = std::mem::take(&mut self.main_camera);
        if let Some(watch) = camera.watch {
            watch.stop();
        }
        if let Some(black) = camera.black {
            black.stop();
        }
    }

    /// A stream takes the camera and gives it back.
    pub(crate) fn main_camera_hook(&mut self, hook: &Hook) {
        match hook {
            Hook::StreamStarting => {
                if let Some(black) = &self.main_camera.black {
                    black.make_way();
                }
            }
            Hook::StreamStop => self.show_black(),
            _ => {}
        }
    }

    /// With several cameras, or the phone's camera off, the stream can leave this one while it goes on.
    pub(crate) fn idle_outputs(&mut self, slots: &[u32]) {
        let idle = slots.contains(&0);
        let was_idle = std::mem::replace(&mut self.main_camera.idle, idle);
        if idle && !was_idle {
            self.show_black();
        } else if was_idle && !idle && self.streams.streaming {
            // Two starts right after each other: this event comes after the second one's StreamStarting
            if let Some(black) = self.main_camera.black.as_ref().filter(|b| b.running()) {
                black.make_way();
            }
        }
    }

    fn show_black(&self) {
        let Some(black) = &self.main_camera.black else { return };
        if self.streams.streaming && !self.main_camera.idle {
            return;
        }
        let canvas = self.plugin_config("setup").map_or((None, None), |setup| telescope_core::canvas::canvas_dims(&setup));
        let (width, height) = match canvas {
            (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
            _ => (1280, 720),
        };
        black.show(width, height, &Default::default(), false);
    }
}
