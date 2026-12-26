//! A decoder's picture that is made into the camera's format on the card once somebody uses it, so one nobody uses costs nothing past its decoding.

use super::*;
use telescope_core::media::{CardPicture, PipelineFrame, StandIn};

pub(crate) struct LaterFrame {
    gpu: Arc<Gpu>,
    /// The decoder's picture, until it is on the card in the camera's format.
    frame: Mutex<Option<Frame>>,
    /// The picture on the card; None inside when the card couldn't take it and it comes down the processor's way.
    card: OnceLock<Option<CardFrame>>,
    /// That one, once it landed.
    landed: OnceLock<Frame>,
    shape: (u32, u32, PixelFormat),
    cut_out: bool,
    failed: Arc<AtomicBool>,
    balance: Option<telescope_core::balance::Lane>,
}

impl LaterFrame {
    pub(crate) fn new(gpu: Arc<Gpu>, frame: Frame, failed: Arc<AtomicBool>, balance: Option<telescope_core::balance::Lane>) -> LaterFrame {
        let (shape, cut_out) = ((frame.width, frame.height, frame.format), frame.alpha().is_some());
        LaterFrame { gpu, frame: Mutex::new(Some(frame)), card: OnceLock::new(), landed: OnceLock::new(), shape, cut_out, failed, balance }
    }

    /// The picture in the camera's format, made now if nobody needed it before.
    pub(super) fn card(&self) -> Option<&CardFrame> {
        self.card.get_or_init(|| {
            let mut kept = self.frame.lock().unwrap_or_else(|e| e.into_inner());
            let frame = kept.clone()?;
            match self.gpu.lift(&frame) {
                Ok(held) if held.was_imported() => {
                    // The card's picture has the decoder's from here, and lets it go once it landed
                    *kept = None;
                    Some(CardFrame::new(self.gpu.clone(), held, frame, LandingFailure::LastGood, self.failed.clone(), self.balance.clone()))
                }
                Ok(held) => {
                    self.gpu.put_down(held);
                    None
                }
                Err(why) => {
                    log::warn!("Couldn't take a decoded picture in on the card ({why}); moving this stream to the CPU");
                    self.failed.store(true, Ordering::SeqCst);
                    None
                }
            }
        }).as_ref()
    }

    /// The decoder's picture while nothing has been made of it yet.
    #[cfg(all(target_os = "linux", ffmpeg))]
    pub(crate) fn waiting(&self) -> Option<Frame> {
        if self.card.get().is_some() {
            return None;
        }
        self.frame.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// The picture as one on the card, made there now if it is still the decoder's.
pub(super) fn on_card(picture: &PipelineFrame) -> Option<&CardFrame> {
    let picture = picture.picture()?.as_any();
    picture.downcast_ref::<CardFrame>().or_else(|| picture.downcast_ref::<LaterFrame>()?.card())
}

impl CardPicture for LaterFrame {
    fn land(&self) -> Frame {
        self.land_until(&|| false)
    }

    fn land_until(&self, cancel: &dyn Fn() -> bool) -> Frame {
        if let Some(card) = self.card() {
            return card.land_until(cancel);
        }
        self.landed.get_or_init(|| {
            let frame = self.frame.lock().unwrap_or_else(|e| e.into_inner()).take();
            frame.map_or_else(|| Frame::dark(self.shape.0, self.shape.1, self.shape.2), |f| f.materialise())
        }).clone()
    }

    fn landed(&self) -> Option<Frame> {
        match self.card.get()? {
            Some(card) => card.landed(),
            None => self.landed.get().cloned(),
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn fits_on_card(&self, width: u32, height: u32) -> bool {
        match self.card.get() {
            Some(card) => card.as_ref().is_some_and(|c| c.fits_on_card(width, height)),
            None => fits(&self.gpu, self.shape, (width, height), self.cut_out),
        }
    }

    fn land_fitted(&self, width: u32, height: u32, cancel: &dyn Fn() -> bool) -> Option<Frame> {
        if !self.fits_on_card(width, height) {
            return None;
        }
        self.card()?.land_fitted(width, height, cancel)
    }

    fn stood_in(&self) -> Option<StandIn> {
        self.card.get()?.as_ref()?.stood_in()
    }
}
