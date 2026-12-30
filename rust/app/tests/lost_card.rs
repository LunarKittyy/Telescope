// The graphics card is lost under the window (a driver reset): the windows come up again and the stream doesn't notice.
use crate::rig;

use rig::Rig;
use slint::ComponentHandle;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use telescope_core::frame::Frame;
use telescope_core::preview::TintSpec;
use telescope_shell::asleep;
use telescope_shell::preview::{wgpu, GpuPainter, TexturePainter};

struct Card(Arc<AtomicBool>);

impl TexturePainter for Card {
    fn paint(&mut self, _frame: &Frame, _width: u32, _height: u32, _tint: Option<&TintSpec>) -> Option<wgpu::Texture> {
        None
    }

    fn lost(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Has the window draw on a card, and gives what loses it.
fn on_a_card(r: &Rig) -> Arc<AtomicBool> {
    let lost = Arc::new(AtomicBool::new(false));
    r.w.use_painter(Box::new(GpuPainter::new(Box::new(Card(lost.clone())))));
    assert!(!r.w.card_lost());
    lost
}

#[test]
fn the_window_comes_back_and_the_stream_goes_on() {
    let r = Rig::new("lost-card");
    r.w.show_window();
    r.w.toggle_stream();
    r.until("a worker", |r| !r.workers.lock().unwrap().is_empty());
    for _ in 0..2 {
        on_a_card(&r).store(true, Ordering::SeqCst);
        assert!(r.w.card_lost());
        // No card is looked for in tests, so the processor draws from here on and the window says there is no new one
        assert!(!asleep::on_a_new_card(&r.w));
        assert!(!r.w.card_lost() && r.w.ui.window().is_visible());
    }
    assert!(r.w.is_streaming());
    assert_eq!(r.workers.lock().unwrap().len(), 1, "the same stream");
    assert!(!r.workers.lock().unwrap()[0].is_stopped());
    r.w.shut_down();
}

#[test]
fn a_card_lost_in_the_tray_is_changed_before_the_window_opens() {
    let r = Rig::with_tray("lost-card-tray");
    r.w.show_window();
    let lost = on_a_card(&r);
    r.w.ui.hide().unwrap();
    lost.store(true, Ordering::SeqCst);
    r.w.show_window();
    assert!(!r.w.card_lost() && r.w.ui.window().is_visible());
    r.w.shut_down();
}
