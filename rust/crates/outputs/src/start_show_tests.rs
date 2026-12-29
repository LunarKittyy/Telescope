use super::*;
use crate::held::Gate;
use crate::wait_screen::{black_loader, Deps, Pace, WaitScreen};
use std::time::Duration;
use telescope_core::output::{Held as _, Shown, VideoOutput, WaitScreen as _};

type Sent = Arc<Mutex<Vec<Frame>>>;

/// A camera that keeps what it was sent, for as long as somebody has it open.
struct Camera(Sent, (u32, u32));

impl VideoOutput for Camera {
    fn send(&mut self, frame: &Frame) -> Result<(), String> {
        self.0.lock().unwrap().push(frame.clone());
        Ok(())
    }
    fn size(&self) -> (u32, u32) {
        self.1
    }
    fn device(&self) -> String {
        "fake".into()
    }
}

struct Rig {
    screen: WaitScreen,
    start: Arc<StartOn>,
    sent: Sent,
    gate: Arc<Gate>,
}

impl Rig {
    /// The camera is open: whoever holds it holds its end of `sent` too, next to the rig's and the opener's.
    fn held(&self) -> bool {
        Arc::strong_count(&self.sent) > 2
    }

    /// With a start on the camera that can be seen.
    fn starting() -> Rig {
        let rig = screen(true);
        rig.start.step(start::look("simple"), 1);
        drawn(&rig.sent);
        rig
    }

    /// Whether the start is drawn on the camera now.
    fn draws(&self) -> bool {
        self.sent.lock().unwrap().clear();
        until(|| !self.sent.lock().unwrap().is_empty());
        self.sent.lock().unwrap().iter().all(|f| brightest(f) > 18)
    }
}

/// what it does, which has to be over within 2 s: a wait for a thread that never ends takes 3.
fn soon<T>(what: &str, does: impl FnOnce() -> T) -> T {
    let began = Instant::now();
    let out = does();
    assert!(began.elapsed() < Duration::from_secs(2), "{what} took {:?}", began.elapsed());
    out
}

fn screen(watched: bool) -> Rig {
    let (start, sent, gate) = (Arc::<StartOn>::default(), Sent::default(), Arc::<Gate>::default());
    let to = sent.clone();
    let deps = Deps {
        open_camera: Arc::new(move |w, h, _, _| Ok(Box::new(Camera(to.clone(), (w, h))))), loader: black_loader(), locked: Arc::new(|| None), filter_probe: None, i420: true,
        pace: Pace::default(), start: start.clone(),
    };
    let screen = WaitScreen::new(deps, &gate);
    screen.set_watched(watched);
    screen.show(64, 36, &Shown::default(), false);
    until(|| !sent.lock().unwrap().is_empty());
    Rig { screen, start, sent, gate }
}

fn until(mut done: impl FnMut() -> bool) {
    let began = Instant::now();
    while !done() {
        assert!(began.elapsed() < Duration::from_secs(10), "it never came");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn brightest(frame: &Frame) -> u8 {
    *frame.data[..(frame.width * frame.height) as usize].iter().max().unwrap()
}

fn live() -> Frame {
    Frame::new(64, 36, PixelFormat::I420, [vec![180; 64 * 36], vec![128; 32 * 18 * 2]].concat())
}

fn drawn(sent: &Sent) {
    until(|| sent.lock().unwrap().iter().any(|f| brightest(f) > 18));
}

#[test]
fn a_start_is_drawn_until_the_stream_opens_the_camera_and_opens_onto_its_pictures() {
    let Rig { screen, start, .. } = Rig::starting();
    screen.make_way();
    assert!(screen.running(), "the wait screen let the camera go before the stream was there");
    start.step(None, 3);
    start.make_room();
    assert!(!screen.running());
    let mut opened = start.opens().expect("nothing opens");
    let first = opened.over(&live()).expect("no opening at the first picture");
    assert!(brightest(&first) < 180, "the first picture is there at once");
    std::thread::sleep(Duration::from_secs_f32(start::look("simple").unwrap().opens));
    assert!(opened.over(&live()).is_some(), "a picture that came late cut it off");
    until(|| {
        std::thread::sleep(Duration::from_millis(10));
        opened.over(&live()).is_none()
    });
    assert!(start.opens().is_none(), "the next stream would open again");
}

#[test]
fn a_start_that_goes_with_the_wait_screen_keeps_what_stands_in_it() {
    let rig = screen(true);
    let camp = Shown { screen: Some("camp".into()), ..Shown::default() };
    let begins = |look: &str| {
        rig.start.step(start::look(look), 1);
        until(|| rig.start.going().is_some());
        rig.sent.lock().unwrap().clear();
        until(|| rig.sent.lock().unwrap().len() > 1);
        let look = rig.start.going().unwrap().look;
        rig.start.step(None, 0);
        until(|| rig.start.going().is_none());
        look
    };
    rig.screen.show(64, 36, &camp, false);
    let own = camp.drawn().unwrap().start.unwrap();
    assert!(std::ptr::eq(begins("star_trails"), own));
    assert!(std::ptr::eq(begins("warp"), start::look("warp").unwrap()), "another one is as it always is");
}

#[test]
fn nobody_reading_the_camera_means_nothing_is_drawn_and_nothing_opens() {
    let Rig { screen, start, sent, .. } = screen(false);
    start.step(start::look("warp"), 1);
    std::thread::sleep(Duration::from_millis(200));
    assert!(sent.lock().unwrap().iter().all(|f| brightest(f) <= 16));
    screen.make_way();
    assert!(!screen.running());
    start.make_room();
    assert!(start.opens().is_none());
}

#[test]
fn a_start_that_comes_to_nothing_goes_back_to_the_wait_screen() {
    let Rig { screen, start, sent, .. } = Rig::starting();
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

/// Quitting, or switching the Wait screen plugin off.
#[test]
fn stopping_lets_the_camera_go_in_the_middle_of_a_start() {
    for on_its_way in [false, true] {
        let rig = Rig::starting();
        if on_its_way {
            rig.screen.make_way();
            assert!(rig.held());
        }
        soon("stopping", || rig.screen.stop());
        assert!(!rig.screen.running() && !rig.held(), "it still has the camera");
        let rig = Rig::starting();
        if on_its_way {
            rig.screen.make_way();
        }
        let sent = rig.sent.clone();
        soon("dropping it", move || drop(rig));
        assert_eq!(Arc::strong_count(&sent), 1, "something still has the camera");
    }
}

/// Virtual cameras that are removed or set up again, and a driver that is reloaded.
#[test]
fn a_released_camera_is_let_go_in_the_middle_of_a_start() {
    let rig = Rig::starting();
    let released = soon("letting go", || rig.gate.release());
    assert!(!rig.held(), "it still has the camera");
    drop(released);
    assert!(rig.draws(), "the start isn't on the camera again");
    rig.screen.make_way();
    let released = soon("letting go", || rig.gate.release());
    assert!(!rig.held());
    drop(released);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!rig.held(), "it took the camera from the stream");
    // The stream that takes the camera then still opens
    rig.start.make_room();
    assert!(rig.start.opens().is_some());
}

#[test]
fn a_new_size_in_the_middle_of_a_start_goes_on_with_it_at_that_size() {
    let rig = Rig::starting();
    soon("the new size", || rig.screen.show(128, 72, &Shown::default(), false));
    until(|| rig.sent.lock().unwrap().last().is_some_and(|f| (f.width, f.height) == (128, 72)));
    assert!(rig.draws());
    // The stream may still open at the size before
    soon("making room", || rig.start.make_room());
    assert!(!rig.held());
    let first = rig.start.opens().expect("nothing opens").over(&live()).expect("no opening at the first picture");
    assert_eq!((first.width, first.height), (64, 36));
}

/// The phone never answers and Stop is pressed, or the start fails.
#[test]
fn a_start_that_ends_before_the_stream_takes_the_camera_lets_it_go() {
    let rig = Rig::starting();
    rig.screen.make_way();
    rig.start.step(None, 3);
    assert!(rig.draws());
    rig.start.step(None, 0);
    // Its thread ends a moment after the camera is closed
    until(|| !rig.screen.running());
    assert!(!rig.held());
    // Nothing streams any more: the wait screen is asked for again
    rig.screen.show(64, 36, &Shown::default(), false);
    until(|| rig.held());
}

/// The same with the wait screen asked for again while the start is still fading away.
#[test]
fn a_wait_screen_asked_for_during_the_end_of_a_start_keeps_the_camera() {
    let rig = Rig::starting();
    rig.screen.make_way();
    rig.start.step(None, 0);
    rig.screen.show(64, 36, &Shown::default(), false);
    until(|| rig.start.going().is_none());
    std::thread::sleep(Duration::from_millis(100));
    assert!(rig.held() && rig.screen.running(), "nothing holds the camera");
    soon("stopping", || rig.screen.stop());
    assert!(!rig.held());
}

#[test]
fn an_app_that_closes_the_camera_ends_the_wait_for_a_stream() {
    let rig = Rig::starting();
    rig.screen.make_way();
    rig.screen.set_watched(false);
    until(|| !rig.held());
}
