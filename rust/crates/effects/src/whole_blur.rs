//! A whole picture blurred past recognising anyone, for everything that has to hide one.

use crate::cpu::Rgb;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::image::{planes_up_to_420, rgb_planes, small_rgb, spare_bytes};

/// The blur is worked out at a sixteenth of the size.
const SMALL: usize = 16;

/// frame blurred past recognising anyone, at a sixteenth of the size and scaled back up.
pub fn blurred(frame: &Rgb) -> Rgb {
    frame.shrink((frame.w / SMALL).max(1), (frame.h / SMALL).max(1)).blur(2.0).linear_exact(frame.w, frame.h)
}

/// `blurred` for a frame in I420, done on its planes: the frame is shrunk and blurred small as a picture and its planes scaled back up into the new frame, so no RGB picture is made at the frame's size. False for a frame in another format, which the caller blurs as RGB.
pub(crate) fn blur_planes(frame: &mut Frame) -> bool {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if frame.format != PixelFormat::I420 || w < 2 || h < 2 || frame.i420_planes().is_none() {
        return false;
    }
    let (sw, sh) = ((w / SMALL).max(1), (h / SMALL).max(1));
    let Some(small) = small_rgb(frame, sw, sh, false) else { return false };
    let small = Rgb { w: sw, h: sh, data: small }.blur(2.0);
    let mut out = spare_bytes(frame.data.len());
    planes_up_to_420(&rgb_planes(&small.data), (sw, sh), &mut out, (w, h));
    frame.replace_data(out);
    true
}

/// The whole of a frame blurred in place; false for one whose pixels can't be read.
pub fn blur_whole(frame: &mut Frame) -> bool {
    if blur_planes(frame) {
        return true;
    }
    let Some(rgb) = Rgb::from_frame(frame) else { return false };
    blurred(&rgb).write_to(frame);
    true
}
