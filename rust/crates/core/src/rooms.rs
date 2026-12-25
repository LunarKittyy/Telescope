//! Pictures of ours to stand in front of: places out of focus, lit from one side, with nothing sharp or bright where a head is.
//!
//! Each is a drawing 16 wide and 9 high that covers any shape of picture, made once at the size it is asked for.

mod paint;
mod places;

pub use paint::Rgb8;

pub struct Room {
    pub id: &'static str,
    pub name: &'static str,
    draw: fn(&mut paint::Canvas),
}

pub const ROOMS: [Room; 8] = [
    places::DAYLIGHT, places::BOOKS, places::WINDOW, places::GARDEN, places::HILLS, places::OBSERVATORY, places::MOON_LAMP, places::LILAC,
];

pub fn room(id: &str) -> Option<&'static Room> {
    ROOMS.iter().find(|r| r.id == id)
}

impl Room {
    pub fn picture(&self, width: u32, height: u32) -> Rgb8 {
        let mut canvas = paint::Canvas::new(width, height);
        (self.draw)(&mut canvas);
        canvas.finish()
    }
}
