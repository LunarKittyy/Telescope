//! The places.

use super::paint::Canvas;
use super::Room;
use crate::i18n::n_;
use crate::start::{Colour, Path, Shape};
use crate::wait::draw::{chance, fill, mix, pen, Pose};

pub const fn rgb(hex: u32) -> Colour {
    Colour([(hex >> 16) as u8, (hex >> 8) as u8, hex as u8], 1.0)
}

pub const DAYLIGHT: Room = Room { id: "daylight", name: n_("Morning light"), draw: daylight };
pub const BOOKS: Room = Room { id: "books", name: n_("Books"), draw: books };
pub const WINDOW: Room = Room { id: "window", name: n_("Evening window"), draw: window };
pub const GARDEN: Room = Room { id: "garden", name: n_("Garden lights"), draw: garden };
pub const HILLS: Room = Room { id: "hills", name: n_("Dusk"), draw: hills };
pub const OBSERVATORY: Room = Room { id: "observatory", name: n_("Observatory"), draw: observatory };
pub const MOON_LAMP: Room = Room { id: "moon_lamp", name: n_("Moon lamp"), draw: moon_lamp };
pub const LILAC: Room = Room { id: "lilac", name: n_("Lilac paper"), draw: lilac };

pub fn slab(at: Pose, x: f32, y: f32, w: f32, h: f32, hex: u32) -> Shape {
    fill(at.slab((x, y), (w, h), 0.04), rgb(hex))
}

/// One long leaf from its stem.
pub fn leaf(at: Pose, x: f32, y: f32, long: f32, turn: f32) -> Path {
    at.part(x, y, long, turn).round(&[(0.0, 0.0), (0.3, -0.13), (0.65, -0.12), (1.0, 0.02), (0.62, 0.1), (0.28, 0.09)])
}

/// A wall with the morning on it, through a window nobody sees.
fn daylight(c: &mut Canvas) {
    c.sky(&[(0.0, 0xcfc4b6), (9.0, 0xc2b3a1)]);
    let at = c.at;
    let mut panes = Vec::new();
    for col in 0..3 {
        for row in 0..3 {
            let (x, y) = (1.1 + col as f32 * 2.35, -0.5 + row as f32 * 2.55 + col as f32 * 0.62);
            panes.push(fill(at.poly(&[(x, y), (x + 2.05, y + 0.54), (x + 2.05 + 0.5, y + 2.75), (x + 0.5, y + 2.21)]), rgb(0xffeccb)));
        }
    }
    c.lay(&panes, 0.13, 1.12);
    // A branch in front of the window
    let mut shade = Vec::new();
    for i in 0..15u32 {
        let t = i as f32 / 14.0;
        let (x, y) = (mix(0.2, 6.4, t), mix(3.4, 0.9, t) + 0.5 * (t * 5.0).sin());
        shade.push(fill(leaf(at, x, y, 1.0 + 0.5 * chance(i, 3), -100.0 + 150.0 * chance(i, 4) + if i % 2 == 0 { 120.0 } else { 0.0 }), rgb(0xa8937b).alpha(0.62)));
    }
    c.lay(&shade, 0.17, 1.0);
    // A plant and a low board on the far side
    c.lay(&[slab(at, 10.6, 7.35, 6.0, 0.32, 0xa27b55), slab(at, 10.9, 7.67, 5.6, 2.0, 0x8c6846)], 0.12, 1.0);
    let mut plant = Vec::new();
    for i in 0..22u32 {
        let turn = -165.0 + 150.0 * (i as f32 / 21.0);
        plant.push(fill(leaf(at, 13.5, 6.35, 1.7 + 0.9 * chance(i, 8), turn + 14.0 * chance(i, 9)), rgb([0x5f7a58, 0x71906a, 0x4e6a4c][i as usize % 3])));
    }
    plant.push(fill(at.round(&[(12.8, 6.3), (14.2, 6.3), (14.05, 7.4), (12.95, 7.4)]), rgb(0xe3d6c5)));
    c.lay(&plant, 0.13, 1.0);
    c.lit((2.5, 2.0), (7.5, 6.0), [1.18, 1.14, 1.05]);
    c.lit((16.0, 9.0), (7.0, 6.5), [0.62, 0.62, 0.68]);
}

/// Shelves, with the window to the left of them.
fn books(c: &mut Canvas) {
    c.sky(&[(0.0, 0x6b503b), (9.0, 0x573f2f)]);
    let at = c.at;
    const COVERS: [u32; 11] = [0x74493c, 0x4a5a5e, 0xa99675, 0x5d664e, 0x826644, 0x514c5c, 0x935e49, 0xb9aa8d, 0x445259, 0x67444a, 0x8a7d66];
    let (mut backs, mut covers, mut boards) = (Vec::new(), Vec::new(), Vec::new());
    for row in 0..5u32 {
        let floor = 1.35 + row as f32 * 2.05;
        backs.push(slab(at, -1.0, floor - 1.85, 18.0, 1.85, 0x3a2a20));
        boards.push(slab(at, -1.0, floor, 18.0, 0.2, 0x95714f));
        let (mut x, mut i) = (-0.6f32, row * 100);
        while x < 16.6 {
            // Now and then a gap with something else in it
            if chance(i, 21) > 0.965 {
                covers.push(fill(at.oval((x + 0.6, floor - 0.42), 0.42, 0.42), rgb([0xc9b18a, 0x7a8f8a, 0xb0765a][i as usize % 3])));
                x += 1.35;
            } else {
                let (wide, tall) = (0.2 + 0.24 * chance(i, 22), 1.05 + 0.52 * chance(i, 23));
                covers.push(slab(at, x, floor - tall, wide * 0.94, tall, COVERS[(chance(i, 24) * 10.99) as usize]));
                x += wide;
            }
            i += 1;
        }
    }
    c.lay(&backs, 0.1, 1.0);
    c.lay(&covers, 0.23, 1.0);
    c.lay(&boards, 0.19, 1.0);
    // The upright boards
    c.lay(&[slab(at, 3.6, -1.0, 0.24, 11.0, 0x86643f), slab(at, 12.2, -1.0, 0.24, 11.0, 0x7a5a3a)], 0.14, 1.0);
    c.haze((8.0, 4.4), (4.8, 4.6), 0x6e5340, 0.58);
    c.lit((-1.0, 2.5), (8.0, 7.0), [1.75, 1.62, 1.4]);
    c.lit((16.5, 7.5), (8.5, 7.5), [0.42, 0.42, 0.5]);
    c.glow((14.2, 5.2), (2.3, 2.0), 0xffb25e, 0.32);
}

/// The room after sunset: the last light in the window, the lamp already on.
fn window(c: &mut Canvas) {
    c.sky(&[(0.0, 0x3c3a4e), (9.0, 0x2c2938)]);
    let at = c.at;
    c.lay(&[slab(at, 8.9, 0.5, 6.4, 6.5, 0x5b5566)], 0.1, 1.0);
    // The sky in it, from violet down to what is left of the sun
    for (y, hex) in [(0.8, 0x5a5f94u32), (2.0, 0x7d6fa0), (3.1, 0xb07f9c), (4.0, 0xdb9584), (4.7, 0xf0b483)] {
        c.lay(&[slab(at, 9.2, y, 5.8, 6.7 - y, hex)], 0.32, 1.0);
    }
    let mut far = Vec::new();
    let mut x = 9.0;
    for i in 0..14u32 {
        let (wide, tall) = (0.35 + 0.4 * chance(i, 31), 0.6 + 0.9 * chance(i, 32));
        far.push(slab(at, x, 6.75 - tall, wide, tall, 0x4a4362));
        x += wide;
    }
    c.lay(&far, 0.12, 1.0);
    let mut lamps = Vec::new();
    for i in 0..13u32 {
        let (x, y) = (9.45 + 5.3 * (i as f32 * 0.618 + 0.1).fract(), 5.75 + 0.8 * chance(i, 34));
        lamps.push(fill(at.oval((x, y), 0.09, 0.09), rgb([0xffc77a, 0xffe0ac, 0xff9f6a][i as usize % 3]).alpha(0.8)));
    }
    c.lay(&lamps, 0.03, 1.2);
    // The frame, and a curtain on each side of it
    c.lay(&[slab(at, 11.95, 0.6, 0.26, 6.3, 0x4b4656), slab(at, 9.0, 3.3, 6.2, 0.2, 0x4b4656), slab(at, 8.7, 6.75, 6.8, 0.36, 0x6d6474)], 0.09, 1.0);
    let mut folds = Vec::new();
    for (from, wide) in [(7.4, 1.9), (14.6, 2.4)] {
        for i in 0..7 {
            let x = from + wide * i as f32 / 7.0;
            folds.push(slab(at, x, -0.4, wide / 7.0 * 1.05, 10.0, if i % 2 == 0 { 0x57506a } else { 0x443f56 }));
        }
    }
    c.lay(&folds, 0.13, 1.0);
    c.glow((1.7, 4.6), (4.6, 4.4), 0xffa65a, 0.42);
    c.lay(&[slab(at, 1.62, 5.2, 0.16, 3.0, 0x2a2430), slab(at, -0.5, 7.9, 4.6, 1.6, 0x3d2f33)], 0.12, 1.0);
    c.lay(&[fill(at.poly(&[(1.05, 3.5), (2.35, 3.5), (2.85, 5.2), (0.55, 5.2)]), rgb(0xffd9a0))], 0.13, 1.35);
}

/// Bulbs on a string over a garden, after dark.
fn garden(c: &mut Canvas) {
    c.sky(&[(0.0, 0x1c2a3c), (4.5, 0x24373c), (9.0, 0x14201d)]);
    let at = c.at;
    for (row, (y, size, blur, colours)) in [(3.4, 1.7, 0.6, [0x2c4540, 0x34504a]), (5.6, 1.5, 0.42, [0x26402f, 0x31503a]), (7.9, 1.3, 0.3, [0x1c3325, 0x27422d])].into_iter().enumerate() {
        let mut heaps = Vec::new();
        for i in 0..18u32 {
            let i = i + row as u32 * 40;
            let (x, up) = (-1.0 + 18.0 * chance(i, 41), 1.5 * (chance(i, 42) - 0.5));
            heaps.push(fill(at.oval((x, y + up), size * mix(0.6, 1.1, chance(i, 43)), size * mix(0.5, 0.9, chance(i, 44))), rgb(colours[i as usize % 2]).alpha(0.8)));
        }
        c.lay(&heaps, blur, 1.0);
    }
    c.glow((3.0, 2.0), (6.5, 3.6), 0xffa040, 0.13);
    // Two strings, the farther one smaller and softer; discs, as a lens makes of a small light
    for (from, to, sag, count, size, much) in [((-0.6, 1.5), (16.8, 0.5), 1.5, 17u32, 0.13, 0.5), ((-0.8, 0.2), (17.0, 1.9), 1.9, 12, 0.24, 0.85)] {
        let on = |t: f32| (mix(from.0, to.0, t), mix(from.1, to.1, t) + sag * 4.0 * t * (1.0 - t));
        let cord: Vec<(f32, f32)> = (0..=20).map(|i| on(i as f32 / 20.0)).collect();
        c.lay(&[pen(at.line(&cord), rgb(0x0e1614).alpha(0.6), 0.05 * at.k)], 0.07, 1.0);
        let (mut discs, mut hearts) = (Vec::new(), Vec::new());
        for i in 0..count {
            let (x, y) = on((i as f32 + 0.5) / count as f32);
            let near = mix(0.85, 1.15, chance(i, 47));
            discs.push(fill(at.oval((x, y + size), size * near, size * near), rgb(0xffb765).alpha(much * 0.8)));
            hearts.push(fill(at.oval((x, y + size), size * near * 0.6, size * near * 0.6), rgb(0xffe2ae).alpha(much * 0.6)));
        }
        c.lay(&discs, 0.022, 1.5);
        c.lay(&hearts, 0.08, 1.4);
    }
    c.lit((16.0, 8.0), (8.0, 6.0), [0.6, 0.62, 0.7]);
}

/// The hills after sunset, one behind the other.
fn hills(c: &mut Canvas) {
    c.sky(&[(0.0, 0x4a4a7c), (1.8, 0x6c5e93), (3.4, 0xa5779f), (4.7, 0xdc988f), (5.5, 0xf4bd8d), (9.0, 0xf4bd8d)]);
    let at = c.at;
    c.glow((3.2, 5.5), (6.0, 2.6), 0xffb070, 0.3);
    let streaks: Vec<Shape> = [(4.0, 2.3, 3.6), (11.5, 1.5, 4.4), (8.5, 3.4, 3.0), (14.0, 3.9, 2.8)].iter()
        .map(|(x, y, w)| fill(at.oval((*x, *y), *w, 0.17), rgb(0xe7a4a0).alpha(0.4))).collect();
    c.lay(&streaks, 0.28, 1.0);
    for (i, (y, hex, blur)) in [(5.5, 0xb98098u32, 0.12), (6.2, 0x8c6489, 0.12), (6.95, 0x5f4a72, 0.14), (7.9, 0x3a3355, 0.2)].into_iter().enumerate() {
        let i = i as f32;
        let mut points: Vec<(f32, f32)> = (0..=9).map(|n| {
            let x = n as f32 / 9.0 * 20.0 - 2.0;
            (x, y + 0.42 * (x * 0.42 + i * 2.3).sin() + 0.2 * (x * 0.95 + i * 1.1).sin())
        }).collect();
        points.extend([(19.0, 11.0), (-3.0, 11.0)]);
        c.lay(&[fill(at.round(&points), rgb(hex))], blur, 1.0);
        c.haze((3.0, y + 0.3), (7.0, 0.9), 0xf0ae90, 0.22 - 0.05 * i);
    }
}

/// Under the dome, its slit open on the night.
fn observatory(c: &mut Canvas) {
    c.sky(&[(0.0, 0x20283f), (9.0, 0x171b2b)]);
    let at = c.at;
    let mut ribs = Vec::new();
    for i in 0..9 {
        let x = -1.0 + i as f32 * 2.25;
        ribs.push(pen(at.line(&[(x, 9.5), (mix(x, 8.0, 0.1), 5.0), (mix(x, 8.0, 0.36), 1.6), (mix(x, 8.0, 0.75), -0.6)]), rgb(0x2a334d), 0.17 * at.k));
    }
    for y in [2.2, 5.4] {
        ribs.push(pen(at.line(&[(-1.0, y + 0.9), (4.0, y + 0.12), (8.0, y - 0.1), (12.0, y + 0.12), (17.0, y + 0.9)]), rgb(0x262f47), 0.13 * at.k));
    }
    c.lay(&ribs, 0.17, 1.0);
    // The slit, to the right of the middle
    let slit = |grow: f32| at.round(&[(9.7 - grow, -0.9), (9.9 - grow, 1.4), (10.5 - grow, 4.6 + grow), (11.9 + grow, 4.8 + grow), (12.0 + grow, 1.6), (11.6 + grow, -0.9)]);
    c.lay(&[fill(slit(0.22), rgb(0x465274))], 0.1, 1.0);
    c.lay(&[fill(slit(0.0), rgb(0x3d5a94))], 0.1, 1.0);
    let mut stars = Vec::new();
    for i in 0..11u32 {
        let y = 0.15 + 0.38 * i as f32;
        let r = mix(0.035, 0.08, chance(i, 63));
        stars.push(fill(at.oval((10.15 + 0.1 * y + 1.3 * ((i as f32 * 0.618).fract()), y), r, r), rgb(0xe8eeff).alpha(0.85)));
    }
    c.lay(&stars, 0.028, 1.2);
    c.glow((10.9, 2.4), (3.2, 4.0), 0x6f8fd0, 0.2);
    // The telescope on its pillar, looking out
    let scope = at.part(13.4, 6.3, 1.0, -58.0);
    c.lay(&[fill(at.poly(&[(12.9, 6.4), (13.9, 6.4), (14.3, 10.0), (12.5, 10.0)]), rgb(0x141826)), fill(scope.slab((-1.9, -0.55), (4.6, 1.1), 0.1), rgb(0x54608a)),
        fill(scope.slab((-1.9, 0.1), (4.6, 0.45), 0.1), rgb(0x3a4468)), fill(scope.slab((2.2, -0.68), (0.6, 1.36), 0.1), rgb(0x66739e)), fill(scope.slab((-2.4, -0.3), (0.7, 0.6), 0.1), rgb(0x232a40))], 0.15, 1.0);
    // A desk lamp down on the left keeps the log readable
    c.glow((1.4, 6.9), (4.4, 3.0), 0xff8a4a, 0.3);
    c.lay(&[slab(at, -0.6, 7.7, 5.0, 1.8, 0x33262a), slab(at, 1.33, 6.8, 0.14, 1.0, 0x241c24), slab(at, 1.0, 7.58, 0.8, 0.14, 0x241c24), slab(at, 2.5, 7.45, 1.3, 0.26, 0x7d6a58)], 0.12, 1.0);
    c.lay(&[fill(at.poly(&[(1.0, 6.3), (1.8, 6.3), (2.25, 6.95), (0.55, 6.95)]), rgb(0xffb778))], 0.11, 1.3);
}

/// A dark room with a moon to see by.
fn moon_lamp(c: &mut Canvas) {
    c.sky(&[(0.0, 0x2c283f), (9.0, 0x231f31)]);
    let at = c.at;
    // Panels on the wall
    let mut panels = Vec::new();
    for col in 0..7 {
        panels.push(slab(at, -0.4 + col as f32 * 2.5, -0.5, 2.3, 7.4, 0x38324f));
    }
    c.lay(&panels, 0.09, 1.0);
    c.lit((0.0, 4.5), (7.0, 7.0), [1.9, 1.55, 2.5]);
    c.lit((9.0, 8.0), (4.0, 4.0), [0.8, 0.8, 0.85]);
    c.lay(&[slab(at, 9.8, 7.0, 7.5, 0.3, 0x5c4a50), slab(at, 10.0, 7.3, 7.2, 2.4, 0x33293a)], 0.12, 1.0);
    c.glow((13.2, 5.8), (3.8, 3.2), 0xffd596, 0.34);
    c.lay(&[fill(at.oval((13.2, 5.95), 1.02, 1.02), rgb(0xffe9c2))], 0.09, 1.25);
    c.lay(&[fill(at.oval((12.95, 5.65), 0.32, 0.26), rgb(0xd3b586).alpha(0.6)), fill(at.oval((13.5, 6.25), 0.25, 0.2), rgb(0xd3b586).alpha(0.6)), fill(at.oval((13.55, 5.55), 0.17, 0.15), rgb(0xd3b586).alpha(0.5))], 0.1, 1.0);
    let mut things = vec![slab(at, 15.0, 5.5, 0.3, 1.5, 0x6a5f8a), slab(at, 15.32, 5.7, 0.26, 1.3, 0x8f6a62), slab(at, 15.6, 5.4, 0.34, 1.6, 0x4b5a70)];
    things.push(fill(at.round(&[(10.6, 6.2), (11.3, 6.2), (11.2, 7.0), (10.7, 7.0)]), rgb(0x7a6b8c)));
    for i in 0..9u32 {
        things.push(fill(leaf(at, 10.95, 6.25, 0.8 + 0.5 * chance(i, 71), -160.0 + 17.0 * i as f32), rgb(0x46604f)));
    }
    c.lay(&things, 0.11, 1.0);
}

/// The paper roll from the pictures on the site.
fn lilac(c: &mut Canvas) {
    c.sky(&[(0.0, 0xa893c8), (6.0, 0xa28cc2), (7.6, 0xab97ca), (9.0, 0xb3a0d1)]);
    c.lit((2.5, 2.4), (7.5, 6.5), [1.3, 1.28, 1.2]);
    c.lit((15.5, 5.5), (7.0, 8.0), [0.66, 0.64, 0.72]);
}
