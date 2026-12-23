//! Several pictures laid out in one, as plain data: what is drawn where, for whoever does the drawing (the graphics card in media). All in I420.

use std::sync::Arc;

/// (x, y, width, height) in pixels of the finished picture.
pub type Area = (usize, usize, usize, usize);

/// (first source, second source, their weights out of 2048) of one pixel along an axis.
pub type Tap = (usize, usize, i32, i32);

/// A finished picture: one drawing, or two on their way from one to the other.
#[derive(Clone, Debug, PartialEq)]
pub enum Scene {
    Drawn(Drawing),
    Mixed { from: Box<Scene>, to: Drawing, how: Mix },
}

impl Scene {
    /// Every tile in it.
    pub fn tiles(&self) -> Vec<&Tile> {
        match self {
            Scene::Drawn(d) => d.tiles.iter().collect(),
            Scene::Mixed { from, to, .. } => from.tiles().into_iter().chain(&to.tiles).collect(),
        }
    }
}

/// A backdrop with tiles on it, back to front.
#[derive(Clone, Debug, PartialEq)]
pub struct Drawing {
    pub backdrop: Backdrop,
    /// More backdrops over it, each by a share of 256, for one that turns into another.
    pub over: Vec<(Backdrop, u32)>,
    pub tiles: Vec<Tile>,
}

#[derive(Clone, Debug)]
pub enum Backdrop {
    /// Y, U and V.
    Colour([u8; 3]),
    /// The planes of a picture of the finished size.
    Picture(Arc<Vec<u8>>),
}

impl PartialEq for Backdrop {
    fn eq(&self, other: &Backdrop) -> bool {
        match (self, other) {
            (Backdrop::Colour(a), Backdrop::Colour(b)) => a == b,
            (Backdrop::Picture(a), Backdrop::Picture(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// One stream's picture in its box.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub source: String,
    /// (x0, y0, x1, y1) of the stream's picture that shows.
    pub crop: Area,
    /// The box with its border, and the radius of its corners.
    pub outer: (Area, usize),
    /// The box the picture fills.
    pub inner: (Area, usize),
    /// The border's Y, U and V.
    pub border: Option<[u8; 3]>,
    /// How much of 256 it covers what is under it.
    pub share: u32,
}

/// How two drawings become one.
#[derive(Clone, Debug, PartialEq)]
pub enum Mix {
    /// This share of 256 of the new one everywhere.
    Even(u32),
    /// For the luma plane and the colour planes: where each column and each row reads the old and the new one, and its share of the new.
    Lines { columns: [Vec<(usize, usize, u32)>; 2], rows: [Vec<(usize, usize, u32)>; 2] },
}

/// INTER_LINEAR's taps along an axis of n scaled to n2, as OpenCV works them out.
pub fn linear_taps(n: usize, n2: usize) -> Vec<Tap> {
    let scale = 1.0 / (n2 as f64 / n as f64);
    (0..n2).map(|d| {
        let mut f = ((d as f64 + 0.5) * scale - 0.5) as f32;
        let mut s = f.floor() as i64;
        f -= s as f32;
        if s < 0 {
            (f, s) = (0.0, 0);
        }
        if s >= n as i64 - 1 {
            (f, s) = (0.0, n as i64 - 1);
        }
        let s = s as usize;
        (s, (s + 1).min(n - 1), ((1.0 - f) * 2048.0).round_ties_even() as i32, (f * 2048.0).round_ties_even() as i32)
    }).collect()
}

/// How often a region is halved each way before the rest is scaled by linear_taps, and its size then: while it is at least twice the size it goes to.
pub fn halvings((mut w, mut h): (usize, usize), (to_w, to_h): (usize, usize)) -> (u32, (usize, usize)) {
    let mut times = 0;
    while to_w > 0 && to_h > 0 && w >= 2 * to_w && h >= 2 * to_h {
        (w, h, times) = (w / 2, h / 2, times + 1);
    }
    (times, (w, h))
}

/// The samples of a half-size colour plane an area touches: (x0, y0, x1, y1).
pub fn chroma_area((x, y, w, h): Area) -> Area {
    (x / 2, y / 2, (x + w).div_ceil(2), (y + h).div_ceil(2))
}

/// The samples of a colour plane of (w, h) samples that a crop (x0, y0, x1, y1) of the picture shows, never none.
pub fn chroma_crop((x0, y0, x1, y1): Area, (w, h): (usize, usize)) -> Area {
    (x0 / 2, y0 / 2, x1.div_ceil(2).min(w).max(x0 / 2 + 1), y1.div_ceil(2).min(h).max(y0 / 2 + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_region_is_halved_while_twice_the_size_fits() {
        assert_eq!(halvings((1920, 1080), (480, 270)), (2, (480, 270)));
        assert_eq!(halvings((1920, 1080), (640, 360)), (1, (960, 540)));
        assert_eq!(halvings((1920, 1080), (1920, 540)), (0, (1920, 1080)), "both ways or not at all");
        assert_eq!(halvings((1921, 1081), (960, 540)), (1, (960, 540)));
    }

    #[test]
    fn a_colour_crop_always_has_a_sample() {
        assert_eq!(chroma_crop((3, 3, 4, 4), (2, 2)), (1, 1, 2, 2));
        assert_eq!(chroma_area((1, 0, 3, 2)), (0, 0, 2, 1));
    }
}
