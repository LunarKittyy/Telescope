//! A window nobody can see is put away: its elements, its compiled document and, when nothing streams, the graphics card. A click reads it back.

use crate::window::{app_hooks, Window};
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// A window opened and hidden again and again isn't put away each time.
const AFTER: Duration = Duration::from_secs(10);

thread_local! {
    static WAITING: slint::Timer = slint::Timer::default();
    static CARD_GONE: Cell<bool> = const { Cell::new(false) };
    static SHOWN_AT: Cell<Option<Instant>> = const { Cell::new(None) };
    static NOTED: RefCell<Vec<(&'static str, f64)>> = const { RefCell::new(Vec::new()) };
}

static CARD_GOES: OnceLock<fn()> = OnceLock::new();

/// What the binary lets go of along with the window's card.
pub fn when_card_goes(then: fn()) {
    let _ = CARD_GOES.set(then);
}

/// TELESCOPE_PUT_AWAY: `off` keeps a hidden window whole, a number is the wait in milliseconds, `keep-card` leaves the card open.
fn setting() -> Option<(Duration, bool)> {
    match std::env::var("TELESCOPE_PUT_AWAY").as_deref() {
        Ok("off") => None,
        Ok("keep-card") => Some((AFTER, true)),
        Ok(ms) => Some((ms.parse().map_or(AFTER, Duration::from_millis), false)),
        Err(_) => Some((AFTER, false)),
    }
}

fn note(part: &'static str, since: Instant) {
    NOTED.with(|n| n.borrow_mut().push((part, since.elapsed().as_secs_f64() * 1e3)));
}

/// The window was hidden: it goes in a while unless it's opened first. What can't go yet (the card of a stream, a window under an open
/// Settings) is tried again until it can.
pub(crate) fn hidden(window: &Rc<Window>) {
    let Some((after, keep_card)) = setting() else { return };
    let weak = Rc::downgrade(window);
    WAITING.with(|t| t.start(slint::TimerMode::Repeated, after, move || {
        if weak.upgrade().is_none_or(|w| put_away(&w, keep_card)) {
            WAITING.with(|t| t.stop());
        }
    }));
}

/// Whether there's nothing left to put away.
fn put_away(window: &Rc<Window>, keep_card: bool) -> bool {
    let settings_open = crate::settings::window().is_some_and(|s| s.window().is_visible());
    if window.ui.window().is_visible() {
        return true;
    }
    if settings_open || window.others_open() {
        return false;
    }
    let started = Instant::now();
    let already = window.ui.is_asleep();
    let streaming = window.state.borrow().streams.streaming;
    if already && streaming {
        return false;
    }
    crate::settings::forget();
    match window.ui.sleep(false) {
        Ok(_) if already => {}
        Ok(kept) => log::info!("The hidden window was put away in {:.1} ms ({kept} values kept, {} KB of the zone left)", started.elapsed().as_secs_f64() * 1e3, telescope_core::zone::held() >> 10),
        Err(why) => {
            log::info!("The hidden window stays: {why}");
            return false;
        }
    }
    // A stream draws on the same card, so it goes once nothing streams
    if !keep_card && !streaming && !CARD_GONE.get() {
        window.drop_painter();
        CARD_GOES.get().iter().for_each(|goes| goes());
        i_slint_core::graphics::wgpu_30::telescope_set_card(None);
        CARD_GONE.set(true);
    }
    (app_hooks().release_memory)();
    keep_card || !streaming
}

/// Before the window is shown: it's built again if it was put away.
pub(crate) fn wake(window: &Rc<Window>) {
    WAITING.with(|t| t.stop());
    let started = Instant::now();
    SHOWN_AT.set(Some(started));
    if !window.ui.is_asleep() {
        return;
    }
    let card_gone = CARD_GONE.replace(false);
    let early_card = card_gone.then(crate::preview::begin_wgpu_backend).flatten();
    let read = window.compile_again();
    note("read", started);
    match read.and_then(|def| telescope_core::zone::with(|| window.ui.wake(Some(def)))) {
        Ok(times) => log::debug!("Building the window again: {times:?}"),
        Err(why) => log::error!("The window couldn't be built again: {why}"),
    }
    note("built", started);
    if card_gone {
        match crate::preview::reopen_wgpu(early_card) {
            Some(painter) => window.use_painter(painter),
            None => window.use_default_painter(),
        }
    }
    note("card", started);
}

/// A frame was drawn: the first after a click goes in the log with where the time went.
pub(crate) fn drawn() {
    if let Some(at) = SHOWN_AT.take() {
        let parts = NOTED.take().iter().map(|(part, ms)| format!(", {part} at {ms:.1}")).collect::<String>();
        log::info!("The window was drawn {:.1} ms after it was asked for{parts}", at.elapsed().as_secs_f64() * 1e3);
    }
}
