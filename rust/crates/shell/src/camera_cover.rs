//! The camera off for every picture that goes out, where a phone's own can't go off alone: several cameras, no mic to stream or no phone.
//! The streams run on, sound and all. The wait screen goes over each picture, and soft patches until it's there or when its plugin is off.

use std::cell::Cell;
use std::sync::Arc;
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, Touch};
use telescope_core::hush::{self, Hush};
use telescope_core::image::make_patches;
use telescope_core::media::StagedStep;

/// Whose cover it is, for the host and the Wait screen.
pub const OWNER: &str = "camera_off";

pub struct CameraCover {
    on: Cell<bool>,
    /// On for a plugin that hides things and didn't start, not by a hand: it lasts until a hand lifts it or the next start.
    held: Cell<bool>,
    hush: Arc<Hush>,
}

impl Default for CameraCover {
    fn default() -> Self {
        let hush = Arc::<Hush>::default();
        hush::offer(&hush, &[("streaming.camera", "on"), ("streaming.start_stop", "start")]);
        CameraCover { on: Cell::new(false), held: Cell::new(false), hush }
    }
}

impl CameraCover {
    pub fn on(&self) -> bool {
        self.on.get()
    }

    pub fn set(&self, on: bool) {
        self.on.set(on);
        self.held.set(false);
        self.hush.set(on);
    }

    pub fn hold(&self) {
        self.set(true);
        self.held.set(true);
    }

    pub fn held(&self) -> bool {
        self.held.get()
    }

    /// What every stream has all the time, as a key closes the picture before the window gets to it.
    pub fn step(&self) -> StagedStep {
        StagedStep { owner: OWNER.into(), stage: FrameStage::Privacy, step: FrameStep::Cpu(Box::new(Covers { hush: self.hush.clone(), patches: None })) }
    }
}

struct Covers {
    hush: Arc<Hush>,
    /// The first covered picture's, so nothing moves in them.
    patches: Option<Frame>,
}

impl CpuStep for Covers {
    fn hides(&self) -> bool {
        true
    }

    fn idle(&self, _source_id: Option<&str>, _cut_out: bool) -> bool {
        !self.hush.hushed()
    }

    fn touch(&self, _ctx: &dyn FrameContext) -> Touch {
        if self.hush.hushed() { Touch::Changes } else { Touch::Nothing }
    }

    fn process(&mut self, frame: &mut Frame, _ctx: &dyn FrameContext) {
        if !self.hush.hushed() {
            return;
        }
        let like = |p: &&Frame| (p.width, p.height, p.format) == (frame.width, frame.height, frame.format);
        if let Some(patches) = self.patches.as_ref().filter(like) {
            frame.replace_data(patches.data.to_vec());
            return;
        }
        make_patches(frame);
        self.patches = Some(frame.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::frame::PixelFormat;

    struct Ctx;
    impl FrameContext for Ctx {
        fn source_id(&self) -> &str {
            "a"
        }
        fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
            None
        }
        fn colour_preview(&self, frame: &Frame) -> Frame {
            frame.clone()
        }
    }

    #[test]
    fn a_key_covers_the_picture_at_once_in_every_format_and_nothing_moves_under_it() {
        for format in [PixelFormat::I420, PixelFormat::Nv12, PixelFormat::Rgba, PixelFormat::Bgra] {
            let cover = CameraCover::default();
            let FrameStep::Cpu(mut step) = cover.step().step else { panic!("a CPU step") };
            let stripes = |by: usize| Frame::new(66, 35, format, (0..format.size(66, 35)).map(|i| if (i / by / 4).is_multiple_of(2) { 30 } else { 220 }).collect());
            let mut seen = |of: &Frame| {
                let mut frame = of.clone();
                step.process(&mut frame, &Ctx);
                assert_eq!(frame.data.len(), format.size(66, 35));
                frame
            };
            assert_eq!(seen(&stripes(1)).data, stripes(1).data, "{format:?}");
            let press = hush::arrived("streaming.camera", "off");
            let covered = seen(&stripes(1));
            assert_ne!(covered.data, stripes(1).data, "{format:?}");
            assert_eq!(seen(&stripes(5)).data, covered.data, "{format:?}: the same patches whatever moves");
            cover.set(true);
            drop(press);
            assert_eq!(seen(&stripes(5)).data, covered.data);
            cover.set(false);
            assert_eq!(seen(&stripes(5)).data, stripes(5).data);
        }
    }
}
