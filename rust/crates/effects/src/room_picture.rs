//! Background's pictures of ours (telescope_core::start::rooms): drawn when one is first shown, on a thread, and shared by every stream that has it.

use crate::cpu::Rgb;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use telescope_core::start::rooms::{room, Room};

/// What its id has in front where a file would have its path.
const OURS: &str = "room:";
/// As large as a wide one is drawn. They're out of focus, so a larger frame gets it enlarged.
const WIDE: (u32, u32) = (1920, 1080);

pub fn id_of(room: &Room) -> String {
    format!("{OURS}{}", room.id)
}

pub fn is_ours(path: &str) -> bool {
    path.starts_with(OURS)
}

pub struct RoomPicture {
    pub room: &'static Room,
    /// For wide frames and for tall ones: the drawing covers either.
    made: [OnceLock<Arc<Rgb>>; 2],
    asked: [AtomicBool; 2],
}

fn drawn(room: &Room, (w, h): (u32, u32)) -> Rgb {
    let picture = telescope_core::start::room(room, w, h);
    Rgb { w: picture.width as usize, h: picture.height as usize, data: picture.data }
}

impl RoomPicture {
    /// The one with this id, as it is drawn already while anything else has it.
    pub fn of(id: &str) -> Option<Arc<RoomPicture>> {
        static IN_USE: Mutex<Vec<Weak<RoomPicture>>> = Mutex::new(Vec::new());
        let room = room(id.strip_prefix(OURS)?)?;
        let mut in_use = IN_USE.lock().unwrap_or_else(|e| e.into_inner());
        in_use.retain(|p| p.strong_count() > 0);
        let kept = in_use.iter().filter_map(Weak::upgrade).find(|p| p.room.id == room.id);
        Some(kept.unwrap_or_else(|| {
            let new = Arc::new(RoomPicture { room, made: Default::default(), asked: Default::default() });
            in_use.push(Arc::downgrade(&new));
            new
        }))
    }

    /// A small one for the card.
    pub fn small(&self, columns: usize) -> Rgb {
        drawn(self.room, (columns as u32, columns as u32 * WIDE.1 / WIDE.0))
    }

    /// Any of it that is drawn already.
    pub fn ready(&self) -> Option<Arc<Rgb>> {
        self.made.iter().find_map(|made| made.get().cloned())
    }

    /// Its picture for a wide or a tall frame. While that isn't drawn yet it's the other one, or nothing.
    pub fn get(self: &Arc<Self>, tall: bool) -> Option<Arc<Rgb>> {
        let own = self.made[usize::from(tall)].get();
        if own.is_none() {
            self.make(tall, || {});
        }
        own.or_else(|| self.made[usize::from(!tall)].get()).cloned()
    }

    /// Draws it on a thread, unless one does or did, and calls `done` then.
    pub fn make(self: &Arc<Self>, tall: bool, done: impl FnOnce() + Send + 'static) {
        let which = usize::from(tall);
        if self.asked[which].swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("background-picture".into()).spawn(move || {
            let _ = me.made[which].set(Arc::new(drawn(me.room, if tall { (WIDE.1, WIDE.0) } else { WIDE })));
            done();
        });
        if let Err(e) = spawned {
            log::warn!("Couldn't start drawing the background picture: {e}");
            self.asked[which].store(false, Ordering::SeqCst);
        }
    }
}
