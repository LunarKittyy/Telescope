//! Pictures of ours to stand in front of: places out of focus, lit from one side, with nothing sharp or bright where a head is.
//!
//! Each is a drawing 16 wide and 9 high that covers any shape of picture, made once at the size it is asked for.

mod colours;
mod paint;
mod places;

pub use paint::Rgb8;

pub struct Room {
    pub id: &'static str,
    pub name: &'static str,
    draw: fn(&mut paint::Canvas),
}

/// Round the colours, the light everyday ones first.
pub const ROOMS: [Room; 18] = [
    places::DAYLIGHT, colours::WHITE_ROOM, places::WINDOW, places::HILLS, colours::BLOSSOM, colours::RED_LIGHT, colours::AUTUMN, colours::SUNFLOWERS, colours::GREENHOUSE,
    places::GARDEN, colours::NORTHERN_LIGHTS, colours::BLUE_HOUR, colours::OBSERVATORY, places::MOON_LAMP, places::LILAC, places::BOOKS, colours::RAIN, colours::STUDIO,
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
