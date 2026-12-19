//! Sending a smaller picture than the one picked while frames run late: the camera never gets more than its own size, so a bigger
//! stream is only extra work for the decoder. Which size is still enough is worked out here; Stream output decides when to use it.

/// How long after Telescope changed the size itself a late reading counts for nothing: the phone is reopening its camera.
pub const SETTLE_NS: u64 = 15_000_000_000;
/// How long after a restore of the pick the phone's own report of an older size is still taken for the phone not having caught up.
pub const RESTORE_GRACE_NS: u64 = 20_000_000_000;
/// A crop on this computer above this much wants the whole picture (zoom 1 with a hair of rounding).
pub const CROP_ABOVE: f64 = 1.02;

/// The size picked while a smaller one is sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trim {
    pub picked: (u32, u32),
}

/// The smallest of `listed` (the sizes with the picture's shape) that still gives a camera of `fit` all the pixels it can use from a
/// `from` picture, and isn't bigger than `from`. None when nothing smaller does. `turned` is a view that turns the picture a quarter
/// before it is fitted, so the camera sees the sizes the other way round.
pub fn smallest_enough(listed: &[(u32, u32)], from: (u32, u32), fit: (u32, u32), turned: bool) -> Option<(u32, u32)> {
    let seen = |s: (u32, u32)| if turned { (s.1, s.0) } else { s };
    let from_seen = seen(from);
    let scale = (fit.0 as f64 / from_seen.0 as f64).min(fit.1 as f64 / from_seen.1 as f64).min(1.0);
    let (need_w, need_h) = (from_seen.0 as f64 * scale, from_seen.1 as f64 * scale);
    let area = |s: &(u32, u32)| s.0 as u64 * s.1 as u64;
    listed.iter().copied()
        .filter(|s| seen(*s).0 as f64 >= need_w - 0.5 && seen(*s).1 as f64 >= need_h - 0.5 && area(s) < area(&from))
        .min_by_key(area)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(u32, u32); 4] = [(3840, 2160), (1920, 1080), (1280, 720), (640, 360)];

    #[test]
    fn picks_the_smallest_stream_size_that_still_fills_the_camera() {
        let sizes = SIZES.as_slice();
        let four_k = (3840, 2160);
        let full_hd = (1920, 1080);
        let hd = (1280, 720);
        for (listed, from, fit, turned, expected) in [
            (sizes, four_k, full_hd, false, Some(full_hd)),
            (sizes, four_k, (1600, 900), false, Some(full_hd)),
            (sizes, full_hd, full_hd, false, None),
            (sizes, full_hd, four_k, false, None),
            (sizes, four_k, (1280, 960), false, Some(hd)),
            (sizes, four_k, (720, 1280), false, Some(hd)),
            (&sizes[..1], four_k, full_hd, false, None),
            (sizes, four_k, (1080, 1920), true, Some(full_hd)),
            (sizes, four_k, (1080, 1920), false, Some(hd)),
        ] {
            assert_eq!(smallest_enough(listed, from, fit, turned), expected,
                       "from {from:?} into {fit:?}, turned={turned}, sizes={listed:?}");
        }
    }
}
