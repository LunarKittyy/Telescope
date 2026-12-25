//! The start animation people in a call see (telescope_core::start): over the wait screen while a stream someone asked for starts, then opening onto its first pictures.
//!
//! The wait screen's thread draws it while it still holds the camera, so nothing jumps, and goes on until the stream opens that camera. From
//! there the stream's own thread passes each picture it was about to send through [`Opened`]: only pictures that may be seen get there.

use crate::convert::{i420_to_rgba_into, rgb_to_i420_into};
use crate::held::Held;
use crate::wait_screen::ScreenJob;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Instant;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::i18n::tr;
use telescope_core::output::{Opening, MAX_SLOTS};
use telescope_core::start::{ease, raster::Canvas, Colours, Look, Moment, Picture, COMES, LIVE, WORDS};

/// A start on one camera: what it looks like and when each step came.
#[derive(Clone)]
pub struct Show {
    look: &'static Look,
    began: Instant,
    marks: Vec<(f64, usize)>,
}

impl Show {
    fn now(&self) -> f64 {
        self.began.elapsed().as_secs_f64()
    }

    /// When the start came to nothing, if it has.
    fn ended(&self) -> Option<f64> {
        self.marks.last().filter(|m| m.1 == 0).map(|m| m.0)
    }

    fn paint(&self, now: f64, canvas: &mut Canvas, picture: &mut Picture) {
        let m = Moment { size: (picture.width as f32, picture.height as f32), now, marks: &self.marks, still: false, colours: Colours::default(), through: true };
        canvas.paint(self.look, &m, &tr(WORDS), picture);
    }
}

/// One virtual camera's start, shared by whoever says how far it is, its wait screen and the stream that takes over.
#[derive(Default)]
pub struct StartOn {
    show: Mutex<Option<Show>>,
    /// The camera's wait screen, which draws it and keeps the camera until the stream opens it.
    screen: Mutex<Weak<Held<ScreenJob>>>,
    /// What that showed before, once it has let go with the start under way.
    under: Mutex<Option<Picture>>,
}

impl StartOn {
    fn show(&self) -> MutexGuard<'_, Option<Show>> {
        self.show.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How far the start is (telescope_core::output::Outputs::start_step).
    pub fn step(&self, look: Option<&'static Look>, step: usize) {
        {
            let mut show = self.show();
            match (look, show.as_mut().filter(|s| s.ended().is_none())) {
                (Some(look), None) if step == 1 => *show = Some(Show { look, began: Instant::now(), marks: vec![(0.0, 1)] }),
                (_, Some(going)) if step == 0 || step < LIVE && going.marks.last().is_some_and(|m| m.1 < step) => going.marks.push((going.now(), step)),
                _ => return,
            }
        }
        if let Some(screen) = self.screen().upgrade() {
            screen.job().look_again();
        }
    }

    fn screen(&self) -> MutexGuard<'_, Weak<Held<ScreenJob>>> {
        self.screen.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn drawn_by(&self, screen: &Arc<Held<ScreenJob>>) {
        *self.screen() = Arc::downgrade(screen);
    }

    /// Whether `screen` draws a start now, in which case it keeps the camera when asked to let it go.
    pub fn keeps(&self, screen: &Held<ScreenJob>) -> bool {
        screen.job().is_watched() && screen.alive_and_wanted() && self.show().as_ref().is_some_and(|s| s.ended().is_none())
    }

    /// The wait screen lets go of the camera while it draws.
    pub fn left(&self, waiting: Waiting) {
        *self.under.lock().unwrap_or_else(|e| e.into_inner()) = Some(waiting.under);
    }

    /// The start to draw over the wait screen, None once there is none or it has faded away again.
    pub fn going(&self) -> Option<Show> {
        let mut show = self.show();
        if show.as_ref().is_some_and(|s| s.ended().is_some_and(|at| s.now() > at + COMES)) {
            *show = None;
            *self.under.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        show.clone()
    }

    /// Before the stream opens the camera: the wait screen lets it go.
    pub fn make_room(&self) {
        let screen = self.screen().upgrade();
        if let Some(screen) = screen {
            screen.stop();
        }
    }

    /// What opens onto the stream's pictures, if a wait screen drew this start until now.
    pub fn opens(&self) -> Option<Opened> {
        let show = self.show().take().filter(|s| s.ended().is_none());
        let under = self.under.lock().unwrap_or_else(|e| e.into_inner()).take()?;
        show.map(|show| Opened { show, under, canvas: Canvas::default(), picture: Picture::default(), live: false })
    }
}

/// Every virtual camera's start.
#[derive(Default)]
pub struct Starts([Arc<StartOn>; MAX_SLOTS as usize]);

impl Starts {
    /// slot's, None for a stream that goes to no virtual camera.
    pub fn on(&self, slot: u32) -> Option<&Arc<StartOn>> {
        self.0.get(slot as usize)
    }
}

/// A wait screen's drawing of a start, over the picture it showed when it began.
pub struct Waiting {
    under: Picture,
    canvas: Canvas,
    picture: Picture,
}

impl Waiting {
    pub fn over(shown: &Frame) -> Waiting {
        let mut under = Picture::default();
        take(shown, &mut under);
        Waiting { under, canvas: Canvas::default(), picture: Picture::default() }
    }

    /// What the camera shows now, in the wait screen's format.
    pub fn draw(&mut self, show: &Show, format: PixelFormat) -> Frame {
        let now = show.now();
        let gone = show.ended().map_or(0.0, |at| (now - at) / COMES);
        self.picture.clone_from(&self.under);
        show.paint(now, &mut self.canvas, &mut self.picture);
        come(&mut self.picture, &self.under, now / COMES - gone);
        give(&self.picture, format)
    }
}

/// `picture` as far as it has come up over `under`, 0 to 1.
fn come(picture: &mut Picture, under: &Picture, there: f64) {
    if there < 1.0 && picture.data.len() == under.data.len() {
        let there = (ease(there.max(0.0) as f32) * 256.0) as u16;
        picture.data.iter_mut().zip(&under.data).for_each(|(to, from)| *to = ((*to as u16 * there + *from as u16 * (256 - there)) >> 8) as u8);
    }
}

/// The start opening onto a stream's pictures.
pub struct Opened {
    show: Show,
    /// The wait screen's picture, which a quick start may not have left behind yet.
    under: Picture,
    canvas: Canvas,
    picture: Picture,
    live: bool,
}

impl Opening for Opened {
    fn over(&mut self, frame: &Frame) -> Option<Frame> {
        let now = self.show.now();
        if !std::mem::replace(&mut self.live, true) {
            self.show.marks.push((now, LIVE));
        }
        let since = now - self.show.marks.last()?.0;
        if since >= self.show.look.opens as f64 || !matches!(frame.format, PixelFormat::I420 | PixelFormat::Rgba) {
            return None;
        }
        let here = frame.materialise();
        take(&here, &mut self.picture);
        self.show.paint(now, &mut self.canvas, &mut self.picture);
        come(&mut self.picture, &self.under, now / COMES);
        let mut out = give(&self.picture, frame.format);
        out.take_stamps(frame);
        Some(out)
    }
}

fn take(frame: &Frame, picture: &mut Picture) {
    (picture.width, picture.height) = (frame.width, frame.height);
    if frame.format == PixelFormat::I420 {
        i420_to_rgba_into(frame, &mut picture.data);
    } else {
        picture.data.clear();
        picture.data.extend_from_slice(&frame.data);
    }
}

fn give(picture: &Picture, format: PixelFormat) -> Frame {
    let mut data = Vec::new();
    if format == PixelFormat::I420 {
        rgb_to_i420_into(&picture.data, picture.width, picture.height, 4, false, &mut data);
    } else {
        data.clone_from(&picture.data);
    }
    Frame::new(picture.width, picture.height, format, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::held::Gate;
    use crate::wait_screen::{black_loader, Deps, Pace, WaitScreen};
    use std::time::Duration;
    use telescope_core::output::{Held as _, VideoOutput, WaitScreen as _};
    use telescope_core::start;

    type Sent = Arc<Mutex<Vec<Frame>>>;

    struct Camera(Sent);

    impl VideoOutput for Camera {
        fn send(&mut self, frame: &Frame) -> Result<(), String> {
            self.0.lock().unwrap().push(frame.clone());
            Ok(())
        }
        fn size(&self) -> (u32, u32) {
            (64, 36)
        }
        fn device(&self) -> String {
            "fake".into()
        }
    }

    fn screen(watched: bool) -> (WaitScreen, Arc<StartOn>, Sent) {
        let (start, sent) = (Arc::<StartOn>::default(), Sent::default());
        let to = sent.clone();
        let deps = Deps {
            open_camera: Arc::new(move |_, _, _, _| Ok(Box::new(Camera(to.clone())))), loader: black_loader(), locked: Arc::new(|| None), filter_probe: None, i420: true,
            pace: Pace::default(), start: start.clone(),
        };
        let screen = WaitScreen::new(deps, &Arc::<Gate>::default());
        screen.set_watched(watched);
        screen.show(64, 36, None, false);
        until(|| !sent.lock().unwrap().is_empty());
        (screen, start, sent)
    }

    fn until(done: impl Fn() -> bool) {
        let began = Instant::now();
        while !done() {
            assert!(began.elapsed() < Duration::from_secs(10), "it never came");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn brightest(frame: &Frame) -> u8 {
        *frame.data[..64 * 36].iter().max().unwrap()
    }

    fn live() -> Frame {
        Frame::new(64, 36, PixelFormat::I420, [vec![180; 64 * 36], vec![128; 32 * 18 * 2]].concat())
    }

    fn drawn(sent: &Sent) {
        until(|| sent.lock().unwrap().iter().any(|f| brightest(f) > 30));
    }

    #[test]
    fn a_start_is_drawn_until_the_stream_opens_the_camera_and_opens_onto_its_pictures() {
        let (screen, start, sent) = screen(true);
        start.step(start::look("simple"), 1);
        drawn(&sent);
        screen.stop();
        assert!(screen.running(), "the wait screen let the camera go before the stream was there");
        start.step(None, 3);
        start.make_room();
        assert!(!screen.running());
        let mut opened = start.opens().expect("nothing opens");
        let first = opened.over(&live()).expect("no opening at the first picture");
        assert!(brightest(&first) < 180, "the first picture is there at once");
        std::thread::sleep(Duration::from_secs_f32(start::look("simple").unwrap().opens));
        assert!(opened.over(&live()).is_none(), "it still covers the picture");
        assert!(start.opens().is_none(), "the next stream would open again");
    }

    #[test]
    fn nobody_reading_the_camera_means_nothing_is_drawn_and_nothing_opens() {
        let (screen, start, sent) = screen(false);
        start.step(start::look("warp"), 1);
        std::thread::sleep(Duration::from_millis(200));
        assert!(sent.lock().unwrap().iter().all(|f| brightest(f) <= 16));
        screen.stop();
        assert!(!screen.running());
        start.make_room();
        assert!(start.opens().is_none());
    }

    #[test]
    fn a_start_that_comes_to_nothing_goes_back_to_the_wait_screen() {
        let (screen, start, sent) = screen(true);
        start.step(start::look("simple"), 1);
        drawn(&sent);
        start.step(None, 0);
        until(|| start.going().is_none());
        sent.lock().unwrap().clear();
        until(|| !sent.lock().unwrap().is_empty());
        assert!(sent.lock().unwrap().iter().all(|f| brightest(f) <= 16));
        screen.stop();
        assert!(!screen.running());
    }

    #[test]
    fn only_a_first_step_with_a_look_begins_one() {
        let start = StartOn::default();
        start.step(start::look("warp"), 2);
        start.step(None, 1);
        assert!(start.going().is_none());
    }
}
