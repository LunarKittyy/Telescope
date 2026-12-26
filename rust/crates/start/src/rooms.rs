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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_picture_covers_wide_and_tall_frames_and_none_is_like_another() {
        let mut seen = Vec::new();
        for room in &ROOMS {
            for (w, h) in [(64, 36), (36, 64)] {
                let picture = room.picture(w, h);
                assert_eq!(picture.data.len(), (w * h * 3) as usize);
                let (dark, light) = picture.data.iter().fold((255, 0), |(a, b), v| (a.min(*v), b.max(*v)));
                assert!(light - dark > 20, "{} is one colour at {w} x {h}", room.id);
                seen.push(picture.data);
            }
            assert!(super::room(room.id).is_some_and(|r| r.name == room.name));
        }
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 2 * ROOMS.len());
    }
}
