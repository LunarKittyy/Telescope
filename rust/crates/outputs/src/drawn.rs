//! The wait screens the app draws (telescope_core::start::wait), as frames that move a little while somebody watches.

use crate::convert::rgb_to_i420;
use crate::wait_screen::Rgb;
use std::sync::Arc;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::start::wait::raster::{Painter, Words};
use telescope_core::start::wait::{moon_age, Screen, View};
use telescope_core::start::{AppLetters, Picture};

fn view(size: (u32, u32), now: f64) -> View<'static> {
    let since_1970 = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    View { size: (size.0 as f32, size.1 as f32), now, words: false, moon: moon_age(since_1970), marks: &[], through: false }
}

/// A screen as it is when somebody starts watching.
pub fn still(screen: &Screen, words: &str, width: u32, height: u32) -> Rgb {
    let mut data = Vec::new();
    let words = Words { text: words, letters: &AppLetters };
    let _ = Painter::default().paint(screen, &view((width, height), 0.0), words, &mut |_, picture| {
        data = picture.data.as_chunks::<4>().0.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
    });
    data.resize(width as usize * height as usize * 3, 0);
    Rgb { width, height, data }
}

/// One screen being drawn at one size. Only the parts that move are drawn again.
pub struct Drawn {
    screen: &'static Screen,
    words: String,
    mirror: bool,
    painter: Painter,
    frame: Frame,
    now: f64,
}

impl Drawn {
    /// None for a format or a size it can't be drawn in.
    pub fn new(screen: &'static Screen, words: &str, (w, h): (u32, u32), format: PixelFormat, mirror: bool) -> Option<Drawn> {
        let fits = match format {
            PixelFormat::I420 => w.is_multiple_of(2) && h.is_multiple_of(2),
            PixelFormat::Rgba => true,
            _ => false,
        };
        let frame = Frame::new(w, h, format, vec![0; format.size(w, h)]);
        let mut drawn = Drawn { screen, words: words.to_string(), mirror, painter: Painter::default(), frame, now: 0.0 };
        fits.then(|| {
            drawn.draw();
            drawn
        })
    }

    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    pub fn go_on(&mut self, seconds: f64) {
        self.now += seconds;
        self.draw();
    }

    /// As it is this many seconds after it began.
    pub fn at(&mut self, seconds: f64) -> &Frame {
        self.now = seconds;
        self.draw();
        &self.frame
    }

    fn draw(&mut self) {
        // In steps of its own pace, so frames that are asked for more often cost nothing
        let pace = f64::from(self.screen.pace.max(0.01));
        let view = view((self.frame.width, self.frame.height), (self.now * pace + 1e-6).floor() / pace);
        let (frame, mirror) = (&mut self.frame, self.mirror);
        let words = Words { text: &self.words, letters: &AppLetters };
        let _ = self.painter.paint(self.screen, &view, words, &mut |at, part| lay(frame, at, part, mirror));
    }
}

/// Puts a part of the picture where it belongs on the frame, the other way round if `mirror`.
fn lay(frame: &mut Frame, (x, y): (u32, u32), part: Picture, mirror: bool) {
    let (w, h, pw, ph) = (frame.width as usize, frame.height as usize, part.width as usize, part.height as usize);
    let (x, y) = (if mirror { w - x as usize - pw } else { x as usize }, y as usize);
    let to = Arc::make_mut(&mut frame.data);
    if frame.format == PixelFormat::I420 {
        let part = rgb_to_i420(&part.data, part.width, part.height, 4, mirror);
        rows(&mut to[..w * h], w, (x, y), &part.data[..pw * ph], pw);
        let (chroma, half) = (w * h / 4, pw * ph / 4);
        for plane in 0..2 {
            rows(&mut to[w * h + plane * chroma..][..chroma], w / 2, (x / 2, y / 2), &part.data[pw * ph + plane * half..][..half], pw / 2);
        }
    } else {
        let mut data = part.data;
        if mirror {
            data.chunks_exact_mut(pw * 4).for_each(|row| row.as_chunks_mut::<4>().0.reverse());
        }
        rows(to, w * 4, (x * 4, y), &data, pw * 4);
    }
}

fn rows(to: &mut [u8], across: usize, (x, y): (usize, usize), from: &[u8], long: usize) {
    from.chunks_exact(long).enumerate().for_each(|(n, row)| to[(y + n) * across + x..][..long].copy_from_slice(row));
}

#[cfg(test)]
mod tests {
    use super::*;
    use telescope_core::start::wait::{screen, SCREENS};

    const SIZE: (u32, u32) = (320, 180);

    #[test]
    fn a_picture_that_moved_on_is_the_one_drawn_afresh() {
        for screen in SCREENS.iter().filter(|s| s.pace > 0.0) {
            for (format, mirror) in [(PixelFormat::I420, true), (PixelFormat::Rgba, false)] {
                let mut moved = Drawn::new(screen, "Back soon", SIZE, format, mirror).unwrap();
                for step in [0.4, 5.4, 6.0, 40.0] {
                    moved.at(step);
                }
                let mut fresh = Drawn::new(screen, "Back soon", SIZE, format, mirror).unwrap();
                let (moved, fresh) = (moved.at(47.2), fresh.at(47.2));
                let most = moved.data.iter().zip(fresh.data.iter()).map(|(a, b)| a.abs_diff(*b)).max();
                // An edge can round differently in a part of the picture than in the whole of it
                assert!(most <= Some(8), "{} in {format:?}: {most:?}", screen.id);
            }
        }
    }

    #[test]
    fn mirrored_it_is_the_same_picture_the_other_way_round() {
        let [plain, mirrored] = [false, true].map(|m| Drawn::new(screen("camp").unwrap(), "", SIZE, PixelFormat::Rgba, m).unwrap().at(5.4).clone());
        let turned: Vec<u8> = plain.data.as_chunks::<{ SIZE.0 as usize * 4 }>().0.iter().flat_map(|row| row.as_chunks::<4>().0.iter().rev().flatten().copied().collect::<Vec<_>>()).collect();
        assert!(*mirrored.data == turned);
    }

    #[test]
    fn what_shows_before_somebody_watches_is_how_the_drawing_begins() {
        for screen in &SCREENS {
            let rgb = still(screen, "", SIZE.0, SIZE.1);
            let first = Drawn::new(screen, "", SIZE, PixelFormat::I420, false).unwrap();
            assert!(first.frame().data == rgb_to_i420(&rgb.data, rgb.width, rgb.height, 3, false).data, "{}", screen.id);
        }
    }

    #[test]
    fn a_format_it_cant_be_drawn_in_has_none() {
        let camp = screen("camp").unwrap();
        assert!(Drawn::new(camp, "", SIZE, PixelFormat::Nv12, false).is_none());
        assert!(Drawn::new(camp, "", (321, 180), PixelFormat::I420, false).is_none());
    }
}
