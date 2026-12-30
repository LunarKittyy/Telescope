//! The start animation people in a call see (telescope_core::start): over the wait screen while a stream someone asked for starts, then opening onto its first pictures.
//!
//! The wait screen's thread draws it while it still holds the camera, so nothing jumps, and goes on until the stream opens that camera. From
//! there the stream's own thread passes each picture it was about to send through [`Opened`]: only pictures that may be seen get there.

use crate::held::Held;
use crate::wait_screen::ScreenJob;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Instant;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::i18n::tr;
use telescope_core::output::{Opening, MAX_SLOTS};
use telescope_core::start::{self, i420, raster::Canvas, Clock, Colour, Colours, Look, Moment, Picture, COMES, LIVE, WORDS};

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
        canvas.paint(self.look, &m, Some(&|picture, line| start::write(&tr(WORDS), picture, line)), picture);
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

    /// The wait screen has a drawing of its own for the look that is under way: its figures stay in the picture.
    pub fn carried_by(&self, own: &'static Look) {
        self.show().iter_mut().filter(|show| show.look.id == own.id).for_each(|show| show.look = own);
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
        show.map(|show| Opened { show, clock: Clock::default(), under, canvas: start::canvas(), picture: Picture::default(), live: None })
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
        Waiting { under, canvas: start::canvas(), picture: Picture::default() }
    }

    /// What the camera shows now, in the wait screen's format.
    pub fn draw(&mut self, show: &Show, format: PixelFormat) -> Frame {
        let now = show.now();
        let gone = show.ended().map_or(0.0, |at| (now - at) / COMES);
        self.picture.clone_from(&self.under);
        show.paint(now, &mut self.canvas, &mut self.picture);
        self.picture.come_over(&self.under, (now / COMES - gone) as f32);
        give(&self.picture, format)
    }
}

/// The start opening onto a stream's pictures.
pub struct Opened {
    show: Show,
    /// Goes from the first picture on: a stream's first ones come unevenly, which mustn't make it jump.
    clock: Clock,
    /// The wait screen's picture, which a quick start may not have left behind yet.
    under: Picture,
    canvas: Canvas,
    picture: Picture,
    /// When the first picture came.
    live: Option<f64>,
}

impl Opening for Opened {
    fn over(&mut self, frame: &Frame) -> Option<Frame> {
        let real = self.show.now();
        self.clock.frame(real);
        let live = *self.live.get_or_insert_with(|| {
            self.show.marks.push((real, LIVE));
            real
        });
        let now = live + self.clock.now();
        if self.clock.now() >= self.show.look.opens as f64 || !matches!(frame.format, PixelFormat::I420 | PixelFormat::Rgba) {
            return None;
        }
        let here = frame.materialise();
        take(&here, &mut self.picture);
        self.show.paint(now, &mut self.canvas, &mut self.picture);
        self.picture.come_over(&self.under, (now / COMES) as f32);
        let mut out = give(&self.picture, frame.format);
        out.take_stamps(frame);
        Some(out)
    }
}

fn take(frame: &Frame, picture: &mut Picture) {
    let size = (frame.width, frame.height);
    if frame.format != PixelFormat::I420 {
        (picture.width, picture.height) = size;
        picture.data.clone_from(&frame.data);
    } else if !i420::read(&frame.data, size, picture) {
        picture.fill(size, Colour([0; 3], 1.0));
    }
}

fn give(picture: &Picture, format: PixelFormat) -> Frame {
    let data = if format == PixelFormat::I420 { i420::write(picture) } else { picture.data.clone() };
    Frame::new(picture.width, picture.height, format, data)
}

#[cfg(test)]
#[path = "start_show_tests.rs"]
mod tests;
