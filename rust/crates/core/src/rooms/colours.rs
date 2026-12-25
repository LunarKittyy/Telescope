//! One place for each colour the first ones leave out.

use super::paint::{colour, Canvas};
use super::places::{leaf, rgb, slab};
use super::Room;
use crate::i18n::n_;
use crate::start::Shape;
use crate::wait::draw::{chance, ease, fill, mix, pen, Light, Pose};
use crate::wait::scope;

pub const RED_LIGHT: Room = Room { id: "red_light", name: n_("Red light"), draw: red_light };
pub const AUTUMN: Room = Room { id: "autumn", name: n_("Autumn"), draw: autumn };
pub const SUNFLOWERS: Room = Room { id: "sunflowers", name: n_("Sunflowers"), draw: sunflowers };
pub const GREENHOUSE: Room = Room { id: "greenhouse", name: n_("Greenhouse"), draw: greenhouse };
pub const NORTHERN_LIGHTS: Room = Room { id: "northern_lights", name: n_("Northern lights"), draw: northern_lights };
pub const BLUE_HOUR: Room = Room { id: "blue_hour", name: n_("Blue hour"), draw: blue_hour };
pub const DOME: Room = Room { id: "dome", name: n_("Observatory"), draw: |c| dome(c, false) };
pub const DOME_TUBE: Room = Room { id: "dome_tube", name: n_("Observatory"), draw: |c| dome(c, true) };
pub const BLOSSOM: Room = Room { id: "blossom", name: n_("Blossom"), draw: blossom };
pub const WHITE_ROOM: Room = Room { id: "white_room", name: n_("White room"), draw: white_room };
pub const RAIN: Room = Room { id: "rain", name: n_("Rainy window"), draw: rain };
pub const STUDIO: Room = Room { id: "studio", name: n_("Dark studio"), draw: studio };

/// Soft and never the same twice, about -1 to 1.
fn wander(x: f32, salt: f32) -> f32 {
    ((x * 1.0 + salt).sin() + 0.6 * (x * 2.3 + salt * 1.7).sin() + 0.35 * (x * 5.1 + salt * 2.9).sin()) / 1.95
}

/// Places all over, none on top of another: 0 to 1 each way.
fn spread(i: u32, salt: u32) -> (f32, f32) {
    ((i as f32 * 0.754_878 + chance(1, salt)).fract(), (i as f32 * 0.569_84 + chance(2, salt)).fract())
}

/// A pot, its rim up at y.
fn pot(at: Pose, x: f32, y: f32, wide: f32, hex: u32) -> Shape {
    fill(at.round(&[(x - wide * 0.5, y), (x + wide * 0.5, y), (x + wide * 0.4, y + wide * 0.9), (x - wide * 0.4, y + wide * 0.9)]), rgb(hex))
}

/// A hut at night in the red light that leaves eyes used to the dark.
fn red_light(c: &mut Canvas) {
    c.sky(&[(0.0, 0x541a1c), (9.0, 0x4a171a)]);
    let at = c.at;
    let mut planks = Vec::new();
    for i in 0..11u32 {
        planks.push(slab(at, -0.4 + i as f32 * 1.6, -0.5, 1.5, 11.0, [0x6b2323, 0x642020, 0x722726][(chance(i, 81) * 2.99) as usize]));
    }
    c.lay(&planks, 0.09, 1.0);
    // The night in a round window
    c.lay(&[fill(at.oval((12.7, 2.5), 1.55, 1.55), rgb(0x7f302b))], 0.09, 1.0);
    c.lay(&[fill(at.oval((12.7, 2.5), 1.28, 1.28), rgb(0x2a1424))], 0.08, 1.0);
    let stars: Vec<Shape> = [(12.1, 1.9, 0.055), (13.2, 2.1, 0.07), (12.3, 2.75, 0.05), (13.3, 3.0, 0.045), (12.2, 3.2, 0.06)].iter()
        .map(|(x, y, r)| fill(at.oval((*x, *y), *r, *r), rgb(0xffd9c8).alpha(0.8))).collect();
    c.lay(&stars, 0.03, 1.1);
    c.lay(&[slab(at, 12.62, 1.0, 0.16, 3.0, 0x7f302b), slab(at, 11.2, 2.42, 3.0, 0.16, 0x7f302b)], 0.08, 1.0);
    // The light, and what it falls on
    c.lit((2.6, 5.0), (6.5, 5.5), [2.3, 1.7, 1.5]);
    c.glow((2.6, 5.0), (5.6, 4.6), 0xff4a2c, 0.34);
    c.lay(&[slab(at, -0.6, 6.9, 6.2, 0.26, 0x8f3a2c), slab(at, -0.6, 7.16, 5.9, 2.4, 0x3f1517)], 0.11, 1.0);
    let lamp = [fill(at.slab((2.0, 4.1), (1.2, 0.24), 0.1), rgb(0x5a1d1c)), fill(at.slab((1.95, 6.5), (1.3, 0.4), 0.1), rgb(0x5a1d1c)),
        pen(at.line(&[(2.05, 4.2), (2.0, 3.4), (2.6, 3.05), (3.2, 3.4), (3.15, 4.2)]), rgb(0x5a1d1c), 0.09 * at.k)];
    c.lay(&lamp, 0.07, 1.0);
    c.lay(&[fill(at.round(&[(2.1, 4.35), (3.1, 4.35), (3.3, 5.4), (3.05, 6.5), (2.15, 6.5), (1.9, 5.4)]), rgb(0xff6a4a))], 0.1, 1.1);
    c.lay(&[fill(at.oval((2.6, 5.5), 0.3, 0.62), rgb(0xffd0a0))], 0.14, 1.2);
    // Books and a mug next to it
    c.lay(&[slab(at, 4.0, 6.6, 1.4, 0.3, 0xa8503c), slab(at, 4.1, 6.32, 1.2, 0.28, 0x74302e), slab(at, 0.2, 6.2, 0.75, 0.7, 0xb45a44)], 0.09, 1.0);
    c.lay(&scope::standing(at.part(12.9, 6.1, 1.0, 0.0), 38.0, 3.8, Light([0.36, 0.1, 0.1])), 0.13, 1.0);
    c.lit((16.5, 9.5), (5.0, 5.0), [0.6, 0.55, 0.6]);
}

/// Trees in October with the low sun in them.
fn autumn(c: &mut Canvas) {
    c.sky(&[(0.0, 0xd9963f), (4.5, 0xe0a458), (7.0, 0xb5652a), (9.0, 0x8a4720)]);
    let at = c.at;
    for (row, (y, size, blur, hues)) in [(2.0, 1.9, 0.5, [0xd68435u32, 0xe6a04a, 0xc56a2a]), (1.2, 1.5, 0.34, [0xc75f22, 0xe08a30, 0xa94a1e]), (8.6, 1.2, 0.3, [0xb4541f, 0xd07a2c, 0x8f3f1b])].into_iter().enumerate() {
        let mut heaps = Vec::new();
        for i in 0..34u32 {
            let n = i + row as u32 * 60;
            let mut x = -1.0 + 18.0 * chance(n, 91);
            // The nearer leaves leave the middle alone
            if row == 1 { x = if x < 8.0 { x * 0.62 - 0.4 } else { 16.4 - (16.0 - x) * 0.62 } }
            let r = size * mix(0.35, 1.0, chance(n, 93));
            heaps.push(fill(at.oval((x, y + 3.4 * (chance(n, 92) - 0.5)), r, r * 0.8), rgb(hues[n as usize % 3]).alpha(0.72)));
        }
        c.lay(&heaps, blur, 1.0);
        if row == 0 {
            c.lay(&[slab(at, 1.4, -1.0, 0.75, 9.2, 0x5a3420), slab(at, 3.6, -1.0, 0.34, 8.2, 0x80502f), slab(at, 5.0, -1.0, 0.24, 7.9, 0x93602f), slab(at, 11.4, -1.0, 0.3, 8.0, 0x8a552e), slab(at, 12.6, -1.0, 0.42, 8.4, 0x75452a), slab(at, 14.2, -1.0, 0.9, 10.0, 0x4d2c1c)], 0.18, 1.0);
        }
    }
    c.glow((4.0, 3.4), (6.0, 4.5), 0xffd080, 0.4);
    let mut lights = Vec::new();
    for i in 0..26u32 {
        let (x, y) = spread(i, 95);
        let (x, y) = (16.0 * x, 0.2 + 4.4 * y);
        if (x - 8.0).abs() > 2.4 {
            let r = mix(0.12, 0.34, chance(i, 97));
            lights.push(fill(at.oval((x, y), r, r), rgb(0xffdf9a).alpha(0.34)));
        }
    }
    c.lay(&lights, 0.03, 1.1);
}

/// A field of them, turned to the last sun.
fn sunflowers(c: &mut Canvas) {
    c.sky(&[(0.0, 0xf2b94e), (2.6, 0xf8cf72), (4.7, 0xfde2a2), (9.0, 0xd9a433)]);
    let at = c.at;
    c.glow((3.0, 3.7), (6.0, 3.6), 0xffe0a0, 0.34);
    let hill = |y: f32, hex: u32| fill(at.round(&[(-3.0, y + 0.3), (3.0, y - 0.15), (8.0, y + 0.12), (13.0, y - 0.3), (19.0, y), (19.0, 11.0), (-3.0, 11.0)]), rgb(hex));
    c.lay(&[hill(4.75, 0xeac168)], 0.16, 1.0);
    c.lay(&[hill(5.2, 0xe8b838)], 0.12, 1.0);
    // Row after row of them, nearer and larger
    for (row, (y, r, blur)) in [(5.55, 0.13, 0.05), (5.95, 0.2, 0.06), (6.5, 0.32, 0.08), (7.35, 0.56, 0.09), (8.65, 0.98, 0.12)].into_iter().enumerate() {
        let (mut stems, mut heads, mut hearts) = (Vec::new(), Vec::new(), Vec::new());
        let step = r * [2.1, 2.0, 1.9, 1.75, 1.7][row];
        let count = (17.5 / step) as u32;
        stems.push(fill(at.poly(&[(-1.0, y + r * 0.4), (17.0, y + r * 0.4), (17.0, y + 3.0), (-1.0, y + 3.0)]), rgb([0xc79a30, 0xb08c2f, 0x94822f, 0x7a7630, 0x5f652c][row])));
        for i in 0..count {
            let n = i + row as u32 * 100;
            let (x, up) = (-0.6 + (i as f32 + 0.45 * chance(n, 101)) * step, r * 0.9 * (chance(n, 102) - 0.5));
            let size = r * mix(0.8, 1.05, chance(n, 103));
            let head = at.part(x, y + up, size, 40.0 * chance(n, 104));
            for p in 0..12 {
                heads.push(fill(leaf(head, 0.0, 0.0, 1.12, p as f32 * 30.0), rgb([0xf6bd2c, 0xfccb45, 0xefae20][(p % 3) as usize])));
            }
            heads.push(fill(head.oval((0.0, 0.0), 0.72, 0.72), rgb(0xf6bd2c)));
            // Too far away to have one
            if row > 1 {
                hearts.push(fill(at.oval((x - 0.12 * size, y + up + 0.05 * size), 0.44 * size, 0.42 * size), rgb([0, 0, 0xa8742a, 0x855628, 0x6d4421][row])));
            }
        }
        c.lay(&stems, blur * 2.0, 1.0);
        c.lay(&heads, blur, 1.0);
        c.lay(&hearts, blur, 1.0);
    }
    c.haze((3.0, 5.3), (8.0, 1.3), 0xffdf98, 0.42);
    c.lit((16.0, 9.0), (7.5, 5.0), [0.68, 0.64, 0.6]);
}

/// Glass, wet air and more leaves than anyone waters.
fn greenhouse(c: &mut Canvas) {
    c.sky(&[(0.0, 0xe2efc8), (4.5, 0xcfe4ac), (9.0, 0x9fc077)]);
    let at = c.at;
    // What grows outside
    let mut out = Vec::new();
    for i in 0..22u32 {
        let r = mix(0.8, 1.7, chance(i, 113));
        out.push(fill(at.oval((-1.0 + 18.0 * chance(i, 111), 5.4 + 2.6 * chance(i, 112)), r, r * 0.8), rgb([0xa9cc7c, 0x97bf6b, 0xbcd98f][i as usize % 3]).alpha(0.7)));
    }
    c.lay(&out, 0.5, 1.0);
    c.glow((4.2, 1.6), (6.0, 4.2), 0xfbffd8, 0.4);
    // The frame: a pitched roof and its bars
    let white = 0xf4f7ea;
    let bar = |a: (f32, f32), b: (f32, f32), wide: f32| pen(at.line(&[a, b]), rgb(white), wide * at.k);
    let mut frame = vec![bar((8.0, -0.9), (-1.0, 3.0), 0.2), bar((8.0, -0.9), (17.0, 3.0), 0.2), bar((-1.0, 3.0), (17.0, 3.0), 0.16), bar((-1.0, 6.9), (17.0, 6.9), 0.16)];
    for i in 0..9 {
        let x = i as f32 * 2.0;
        frame.push(bar((x, 3.0), (x, 10.0), 0.11));
        frame.push(bar((x, 3.0), (mix(x, 8.0, 0.55), -1.0), 0.09));
    }
    c.lay(&frame, 0.1, 1.0);
    // A bench of pots on each side, and what hangs from the roof
    let mut plants = Vec::new();
    for (n, (x, y, long, count, from, over)) in [(0.6, 7.4, 2.7, 15u32, -168.0, 150.0), (2.9, 7.6, 1.8, 13, -165.0, 150.0), (15.4, 7.4, 2.8, 15, -170.0, 165.0), (13.2, 7.6, 1.7, 13, -165.0, 145.0), (0.4, -0.3, 2.2, 13, 5.0, 150.0), (14.7, -0.4, 2.0, 13, 20.0, 150.0)].into_iter().enumerate() {
        for i in 0..count {
            let s = i + n as u32 * 40;
            let turn = from + over * (i as f32 / (count - 1) as f32) + 12.0 * chance(s, 115);
            plants.push(fill(leaf(at, x, y, long * mix(0.65, 1.05, chance(s, 114)), turn), rgb([0x6fa04c, 0x8dbb5e, 0x558a40, 0xa3cb70][s as usize % 4])));
        }
    }
    c.lay(&plants, 0.14, 1.0);
    c.lay(&[slab(at, -0.6, 8.1, 4.6, 0.3, 0xb79a6e), slab(at, 12.0, 8.1, 5.0, 0.3, 0xa88b60), pot(at, 0.6, 7.3, 1.0, 0xc98660), pot(at, 2.9, 7.45, 0.8, 0xbf7a54), pot(at, 15.4, 7.2, 1.05, 0xb8764f), pot(at, 13.2, 7.45, 0.8, 0xc28059)], 0.11, 1.0);
    c.lit((3.5, 2.0), (7.0, 6.0), [1.1, 1.1, 1.0]);
    c.lit((16.5, 8.5), (7.0, 6.0), [0.74, 0.8, 0.74]);
}

/// A still lake far up north, and what goes on above it.
fn northern_lights(c: &mut Canvas) {
    const SHORE: f32 = 6.3;
    c.sky(&[(0.0, 0x0c2436), (3.0, 0x0f3a48), (6.3, 0x1c5a60), (6.31, 0x144750), (9.0, 0x0a2430)]);
    let at = c.at;
    let stars: Vec<Shape> = (0..46u32).map(|i| {
        let r = mix(0.018, 0.045, chance(i, 123));
        fill(at.oval((16.0 * chance(i, 121), 3.5 * chance(i, 122)), r, r), rgb(0xdff7f2).alpha(mix(0.3, 0.8, chance(i, 124))))
    }).collect();
    c.lay(&stars, 0.02, 1.0);
    // Curtains: bright at the hem, fading upwards, in folds
    let (teal, high) = (colour(0x37e0b4), colour(0x3f8fd8));
    c.add(|x, y| {
        let (y, much) = if y > SHORE { (2.0 * SHORE - y + 0.12 * wander(y * 9.0 + x * 0.4, 2.0), 0.42) } else { (y, 1.0) };
        let mut out = [0f32; 3];
        for (hem, sway, tall, share, salt) in [(4.3, 0.6, 2.5, 0.62, 0.4), (2.8, 0.75, 2.1, 0.34, 3.1)] {
            let up = hem + sway * wander(x * 0.42, salt) - 0.05 * (x - 8.0) - y;
            let folds = 0.62 + 0.38 * wander(x * 1.7 + 0.5 * wander(x * 0.8, salt), salt * 2.0);
            let body = if up > 0.0 { (-up / tall).exp() } else { (-(up * 1.5).powi(2)).exp() };
            // Quieter where a head is
            let calm = 1.0 - 0.3 * (-((x - 8.0) / 2.2).powi(2)).exp();
            let shade = ease(up / (tall * 1.5));
            (0..3).for_each(|c| out[c] += (teal[c] + (high[c] - teal[c]) * shade) * body * folds.max(0.12) * share * much * calm);
        }
        out
    });
    let ridge = |y: f32, tall: f32, salt: f32, way: f32| {
        let mut p: Vec<(f32, f32)> = (0..=18).map(|i| { let x = i as f32 * 1.1 - 2.0; (x, y - way * tall * (0.55 + 0.45 * wander(x * 0.55, salt))) }).collect();
        p.extend([(19.0, y), (-3.0, y)]);
        p
    };
    c.lay(&[fill(at.round(&ridge(SHORE, 1.75, 1.2, 1.0)), rgb(0x123a46)), fill(at.round(&ridge(SHORE, 1.75, 1.2, -0.8)), rgb(0x0e303b).alpha(0.75))], 0.1, 1.0);
    c.lay(&[fill(at.round(&ridge(SHORE, 0.62, 4.4, 1.0)), rgb(0x0a242e)), fill(at.round(&ridge(SHORE, 0.62, 4.4, -0.8)), rgb(0x091f28).alpha(0.8))], 0.08, 1.0);
    // Someone's cabin on the far side, and its light on the water
    c.lay(&[fill(at.oval((13.15, 6.08), 0.1, 0.1), rgb(0xffc886)), fill(at.oval((13.15, 6.75), 0.07, 0.42), rgb(0xffb870).alpha(0.4))], 0.04, 1.4);
    c.glow((13.15, 6.1), (0.9, 0.7), 0xffa75a, 0.3);
    c.lay(&[fill(at.slab((-1.0, SHORE - 0.02), (18.0, 0.05), 0.0), rgb(0x3f9c94).alpha(0.5))], 0.06, 1.0);
}

/// The coast when the sun is gone and the lighthouse is on.
fn blue_hour(c: &mut Canvas) {
    const SEA: f32 = 6.0;
    c.sky(&[(0.0, 0x2a4c8f), (2.6, 0x4a72b4), (4.6, 0x7fa3d2), (5.9, 0xb7c9e2), (6.12, 0x6f94c6), (7.2, 0x3a62a0), (9.0, 0x23447c)]);
    let at = c.at;
    let bands: Vec<Shape> = [(3.2, 4.3, 3.4, 0.16), (10.5, 3.3, 4.2, 0.18), (6.6, 5.0, 3.6, 0.11), (13.6, 4.8, 3.0, 0.12), (1.5, 2.4, 3.2, 0.15)].iter()
        .map(|(x, y, w, h)| fill(at.oval((*x, *y), *w, *h), rgb(0xa9bfe0).alpha(0.5))).collect();
    c.lay(&bands, 0.24, 1.0);
    c.glow((4.0, 6.0), (6.5, 1.8), 0xffd9c0, 0.18);
    // Slow water
    let swell: Vec<Shape> = (0..40u32).map(|i| {
        let deep = chance(i, 131);
        fill(at.oval((16.0 * chance(i, 132), SEA + 0.15 + 2.8 * deep), mix(0.4, 1.5, deep), mix(0.02, 0.055, deep)), rgb(if i % 3 == 0 { 0x9db9de } else { 0x274a85 }).alpha(0.45))
    }).collect();
    c.lay(&swell, 0.09, 1.0);
    // The headland with the lighthouse
    c.lay(&[fill(at.round(&[(9.9, 6.15), (11.2, 5.72), (12.6, 5.2), (14.2, 4.85), (17.5, 4.5), (18.0, 7.0), (12.0, 6.45)]), rgb(0x22365f))], 0.09, 1.0);
    let tower = [fill(at.poly(&[(13.0, 2.75), (13.6, 2.75), (13.82, 5.2), (12.78, 5.2)]), rgb(0xdfe6f2)), fill(at.poly(&[(12.94, 3.35), (13.66, 3.35), (13.72, 4.05), (12.88, 4.05)]), rgb(0xb85a5c)),
        slab(at, 12.84, 2.62, 0.92, 0.16, 0x2a3d66), fill(at.poly(&[(12.96, 2.1), (13.3, 1.76), (13.64, 2.1)]), rgb(0x2a3d66))];
    c.lay(&tower, 0.09, 1.0);
    c.lit((14.6, 4.6), (1.3, 2.2), [0.72, 0.74, 0.82]);
    c.glow((13.3, 2.36), (3.4, 2.4), 0xffd08a, 0.42);
    c.lay(&[slab(at, 13.03, 2.12, 0.54, 0.48, 0xffe3ae)], 0.06, 1.5);
    c.lay(&[slab(at, 14.5, 4.55, 0.9, 0.5, 0x31487a), fill(at.poly(&[(14.35, 4.58), (14.95, 4.15), (15.55, 4.58)]), rgb(0x1e3058))], 0.07, 1.0);
    c.lay(&[slab(at, 14.72, 4.68, 0.17, 0.2, 0xffcf8c), slab(at, 15.06, 4.68, 0.17, 0.2, 0xffcf8c)], 0.04, 1.4);
    // Boats far out
    c.lay(&[fill(at.oval((2.3, 5.86), 0.06, 0.06), rgb(0xffdca6)), fill(at.oval((5.4, 5.9), 0.045, 0.045), rgb(0xffdca6))], 0.03, 1.4);
    c.lit((0.0, 0.0), (6.0, 5.0), [0.82, 0.85, 0.9]);
}

/// The dome from outside, open and awake.
fn dome(c: &mut Canvas, tube: bool) {
    c.sky(&[(0.0, 0x0e1c46), (3.0, 0x183468), (5.6, 0x32568f), (7.2, 0x6484b4), (9.0, 0x6484b4)]);
    let at = c.at;
    // The Milky Way from corner to corner, behind the dome
    c.add(|x, y| {
        let (along, off) = ((x - 1.0) * 0.8 - (y - 6.0) * 0.6, (x - 1.0) * 0.6 + (y - 6.0) * 0.8 - 1.6);
        let v = (-(off / (0.95 + 0.2 * wander(along, 1.0))).powi(2)).exp() * (0.75 + 0.25 * wander(along * 1.3 + off, 2.2)) * 0.06;
        [v * 0.85, v, v * 1.5]
    });
    let stars: Vec<Shape> = (0..110u32).map(|i| {
        let r = mix(0.016, 0.055, chance(i, 143).powi(3));
        fill(at.oval((16.0 * chance(i, 141), 6.6 * chance(i, 142)), r, r), rgb(0xe9eeff).alpha(mix(0.3, 0.9, chance(i, 144))))
    }).collect();
    c.lay(&stars, 0.022, 1.1);
    let hill = |y: f32, hex: u32| fill(at.round(&[(-3.0, y + 0.7), (2.0, y + 0.55), (6.5, y + 0.45), (10.4, y - 0.2), (13.4, y - 0.55), (19.0, y - 0.1), (19.0, 11.0), (-3.0, 11.0)]), rgb(hex));
    c.lay(&[hill(7.0, 0x2a4274)], 0.12, 1.0);
    // A round wall, the dome on it, its slit with the light on inside
    let (x, y) = (13.0, 4.75);
    c.glow((x - 0.6, y - 0.6), (4.2, 3.4), 0xffb070, 0.1);
    c.lay(&[slab(at, x - 2.3, y - 0.05, 4.6, 2.2, 0x8f97c4), slab(at, x + 0.7, y, 1.6, 2.2, 0x5f689c)], 0.08, 1.0);
    dome_shell(c, (x, y), tube);
    c.lay(&[slab(at, x - 1.75, y + 0.95, 0.62, 1.2, 0xffc98a)], 0.07, 1.1);
    let trees: Vec<Shape> = (0..7u32).map(|i| { let (tx, t) = (0.2 + 0.75 * i as f32, mix(0.9, 1.7, chance(i, 147))); fill(at.poly(&[(tx, 8.2 - t), (tx + 0.5, 8.6), (tx - 0.5, 8.6)]), rgb(0x132248)) }).collect();
    c.lay(&trees, 0.1, 1.0);
    c.lay(&[hill(7.35, 0x152650)], 0.12, 1.0);
}

/// The dome itself, flat pictures of one round thing: `on` is a place on it, at a distance from its middle, this many degrees up along the slit and to one side of the slit's middle.
fn dome_shell(c: &mut Canvas, (x, y): (f32, f32), tube: bool) {
    const ROUND: f32 = 2.55;
    /// Half the slit.
    const WIDE: f32 = 0.56;
    let at = c.at;
    // The slit looks to the left of us
    let (sin, cos) = (-38f32).to_radians().sin_cos();
    let on = |far: f32, up: f32, side: f32| {
        let (level, high) = { let r = (far * far - side * side).sqrt(); (r * up.to_radians().cos(), r * up.to_radians().sin()) };
        (x + level * sin + side * cos, y - high)
    };
    let edge = |far: f32, side: f32, from: f32, to: f32| (0..=16).map(move |i| on(far, mix(from, to, i as f32 / 16.0), side));
    let rim = |from: f32, to: f32| (0..=20).map(move |i| { let a = mix(from, to, i as f32 / 20.0).to_radians(); (x + ROUND * a.cos(), y - ROUND * a.sin()) });
    // Where an edge goes out of sight behind the dome, and where the back of the slit crosses the front of it
    let over = (WIDE * sin / cos / (ROUND * ROUND - WIDE * WIDE).sqrt()).abs().asin().to_degrees();
    let cross = (WIDE * cos / (ROUND * ROUND - WIDE * WIDE).sqrt() / sin.abs()).acos().to_degrees();
    let (low, near, away) = (9.0, WIDE, -WIDE);
    // Inside: the light on the far wall, and how thick the shell is
    let inside: Vec<_> = edge(ROUND, away, low, 180.0 - cross).chain(edge(ROUND, near, cross, low)).collect();
    c.lay(&[fill(at.poly(&inside), rgb(0xe79a5c))], 0.05, 1.0);
    let bright: Vec<_> = edge(ROUND, away * 0.7, low, 58.0).chain(edge(ROUND, near * 0.8, 58.0, low)).collect();
    c.lay(&[fill(at.poly(&bright), rgb(0xffd596))], 0.26, 1.1);
    let thick: Vec<_> = edge(ROUND, away, low, 90.0 - over).chain(edge(ROUND * 0.93, away, 90.0 - over, low)).collect();
    c.lay(&[fill(at.poly(&thick), rgb(0x9c6656))], 0.05, 1.0);
    // The tube turns about the middle of the dome and looks out of the middle of the slit
    let up = 50f32.to_radians();
    let (ahead, high, to_us) = (up.cos() * sin, up.sin(), up.cos() * cos);
    let flat = ahead.hypot(high);
    let along = at.part(x, y, 1.0, (-high).atan2(ahead).to_degrees());
    let round_tube = |from: f32, to: f32, r: f32, light: Light| {
        let (from, to) = (from * flat, to * flat);
        // Across it from the side the light is on, as a round thing takes it
        let mut out = vec![fill(along.poly(&[(from, -r), (to, -r), (to, r), (from, r)]), light.on(rgb(0x7f72cc)))];
        for (a, b, hex) in [(-1.0, -0.72, 0x9488dc), (-0.72, -0.34, 0xb0a4f0), (-0.34, 0.1, 0x9d8fe8), (0.45, 0.76, 0x6658ac), (0.76, 1.0, 0x4e4389)] {
            out.push(fill(along.poly(&[(from, a * r), (to, a * r), (to, b * r), (from, b * r)]), light.on(rgb(hex))));
        }
        out
    };
    let ring = |far: f32, r: f32, hex: u32| fill(along.oval((far * flat, 0.0), r * to_us, r), rgb(hex));
    if tube {
        c.lay(&round_tube(0.2, ROUND * 1.02, 0.31, Light([1.0, 0.88, 0.96])), 0.05, 1.0);
    }
    let arch = |side: f32, from: f32, to: f32| edge(ROUND, side, from, to).chain(edge(ROUND * 1.045, side, to, from)).collect::<Vec<_>>();
    // The arches along the slit run on over the back of the dome
    let (left_arch, right_arch) = (rgb(0xeef0fb), rgb(0x7f88b8));
    c.lay(&[fill(at.poly(&arch(away, 84.0, 128.0)), left_arch.over(right_arch, 0.45)), fill(at.poly(&arch(near, 95.0, 140.0)), right_arch)], 0.045, 1.0);
    // The shell on both sides of the slit and under it
    let (left, right) = (90.0 + (WIDE / cos / ROUND).asin().to_degrees(), 90.0 - (WIDE / cos / ROUND).asin().to_degrees());
    let one: Vec<_> = rim(180.0, left).chain(edge(ROUND, away, 90.0 - over, low)).chain([(on(ROUND, low, away).0, y + 0.12), (x - ROUND, y + 0.12)]).collect();
    let two: Vec<_> = rim(0.0, right).chain(edge(ROUND, near, 90.0 + over, low)).chain([(on(ROUND, low, near).0, y + 0.12), (x + ROUND, y + 0.12)]).collect();
    let under = [on(ROUND, low, away), on(ROUND, low, near), (on(ROUND, low, near).0, y + 0.12), (on(ROUND, low, away).0, y + 0.12)];
    c.lay(&[fill(at.poly(&one), rgb(0xc9cfea)), fill(at.poly(&two), rgb(0xc9cfea)), fill(at.poly(&under), rgb(0xc9cfea))], 0.06, 1.0);
    // The two halves of the shutter, slid apart, and the arches they run on
    let plate = |from: f32, to: f32, end: f32| edge(ROUND * 1.005, from, low, end).chain(edge(ROUND * 1.005, to, end, low)).collect::<Vec<_>>();
    c.lay(&[fill(at.poly(&plate(near, near * 2.1, 90.0)), rgb(0xd9def3)), fill(at.poly(&plate(away * 1.75, away, 66.0)), rgb(0xdfe3f5))], 0.06, 1.0);
    let line: Vec<_> = edge(ROUND * 1.005, near * 2.1, low, 90.0).collect();
    c.lay(&[pen(at.line(&line), rgb(0x99a2cb), 0.05 * at.k)], 0.05, 1.0);
    c.lit((x + 2.4, y + 0.4), (2.1, 3.4), [0.4, 0.44, 0.6]);
    c.lay(&[fill(at.poly(&arch(away, low - 2.0, 94.0)), left_arch), fill(at.poly(&arch(near, low - 2.0, 101.0)), right_arch)], 0.045, 1.0);
    if tube {
        // What is out in the night: the tube, a wider end that keeps the dew off, and its glass
        let night = Light([0.92, 0.92, 1.0]);
        let mut out = round_tube(ROUND * 0.99, ROUND * 1.28, 0.31, night);
        out.push(ring(ROUND * 1.2, 0.37, 0x4e4389));
        out.extend(round_tube(ROUND * 1.2, ROUND * 1.42, 0.37, night));
        out.extend([ring(ROUND * 1.42, 0.37, 0xb9aef2), ring(ROUND * 1.42, 0.31, 0x1e2348), ring(ROUND * 1.41, 0.24, 0x4a68b0)]);
        out.push(fill(along.oval((ROUND * 1.42 * flat, -0.1), 0.05, 0.07), rgb(0xcfe0ff).alpha(0.8)));
        c.lay(&out, 0.045, 1.0);
    } else {
        // What gets out of it hangs in the air for a bit
        c.add(|u, v| {
            let (dx, dy) = (u - (x - 0.75), y - 1.9 - v);
            let wide = 0.5 + 0.28 * dy.max(0.0);
            let much = 0.07 * ease(dy / 0.9 + 0.5) * (-dy.max(0.0) / 1.0).exp() * (-((dx + 0.36 * dy) / wide).powi(2)).exp();
            [much, much * 0.58, much * 0.34]
        });
    }
    c.lay(&[slab(at, x - 2.75, y - 0.12, 5.5, 0.26, 0x7078ab)], 0.07, 1.0);
}

/// Under a cherry tree in the one week it's worth it.
fn blossom(c: &mut Canvas) {
    c.sky(&[(0.0, 0xf2c3d0), (4.5, 0xf7d6dc), (9.0, 0xe9aebf)]);
    let at = c.at;
    let mut far = Vec::new();
    for i in 0..30u32 {
        let r = mix(0.7, 1.7, chance(i, 153));
        far.push(fill(at.oval((-1.0 + 18.0 * chance(i, 151), 9.4 * chance(i, 152)), r, r * 0.8), rgb([0xf0b2c4, 0xf9dfe4, 0xe99fb6][i as usize % 3]).alpha(0.5)));
    }
    c.lay(&far, 0.6, 1.0);
    c.glow((4.5, 2.0), (6.0, 4.5), 0xfff0ea, 0.3);
    // Two boughs from the corners, with their blossom
    for (bough, blur, size, hues) in [
        ([(17.0, 2.9), (14.6, 1.9), (12.6, 1.5), (10.9, 0.5)], 0.16, 0.3, [0xf3b0c4u32, 0xfad3dd, 0xe88fac]),
        ([(-1.0, 0.8), (1.4, 1.5), (3.4, 1.35), (5.6, 0.35)], 0.12, 0.36, [0xf6b7c9, 0xfde4ea, 0xea94b0]),
        ([(-1.0, 6.6), (0.6, 5.6), (1.8, 5.3), (3.0, 4.4)], 0.14, 0.34, [0xf3a9c0, 0xfbdbe3, 0xe587a6]),
    ] {
        c.lay(&[pen(at.line(&bough), rgb(0x8a5a5c), 0.15 * at.k)], blur * 0.7, 1.0);
        let salt = (bough[0].1 * 10.0) as u32;
        let (mut petals, mut hearts) = (Vec::new(), Vec::new());
        for i in 0..44u32 {
            let t = chance(i, 154 + salt) * 2.999;
            let (a, b) = (bough[t as usize], bough[t as usize + 1]);
            let (x, y) = (mix(a.0, b.0, t.fract()) + 1.1 * (chance(i, 155 + salt) - 0.5), mix(a.1, b.1, t.fract()) + 1.3 * (chance(i, 156 + salt) - 0.45));
            let one = at.part(x, y, size * mix(0.7, 1.15, chance(i, 157)), 72.0 * chance(i, 158));
            for p in 0..5 {
                petals.push(fill(one.part(0.0, 0.0, 1.0, p as f32 * 72.0).oval((0.55, 0.0), 0.5, 0.4), rgb(hues[(i % 3) as usize])));
            }
            hearts.push(fill(one.oval((0.0, 0.0), 0.24, 0.24), rgb(0xd4668c)));
        }
        c.lay(&petals, blur * 0.6, 1.0);
        c.lay(&hearts, blur * 0.6, 1.0);
    }
    // A few on their way down
    let loose: Vec<Shape> = (0..13u32).map(|i| {
        let (x, y) = (16.0 * chance(i, 161), 3.0 + 6.0 * chance(i, 162));
        let x = if (x - 8.0).abs() < 1.8 { x + 3.6 } else { x };
        fill(at.part(x, y, 1.0, 180.0 * chance(i, 163)).oval((0.0, 0.0), 0.19, 0.12), rgb(0xfdeef1).alpha(0.8))
    }).collect();
    c.lay(&loose, 0.05, 1.0);
    c.lit((16.5, 8.5), (7.5, 6.0), [0.82, 0.76, 0.8]);
}

/// Nothing but a wall, a curtain and good light.
fn white_room(c: &mut Canvas) {
    c.sky(&[(0.0, 0xdcdedf), (9.0, 0xcdd0d2)]);
    let at = c.at;
    c.lit((3.5, 3.0), (7.0, 7.0), [1.32, 1.32, 1.3]);
    c.lit((16.5, 6.0), (7.0, 8.0), [0.66, 0.68, 0.72]);
    // The window's light through a thin curtain
    c.lay(&[slab(at, -1.0, -1.0, 3.1, 11.0, 0xf4f6f6)], 0.25, 1.05);
    let folds: Vec<Shape> = (0..9u32).map(|i| slab(at, -0.7 + i as f32 * 0.36 + 0.1 * chance(i, 171), -1.0, 0.17, 11.0, if i % 2 == 0 { 0xdfe4e6 } else { 0xffffff })).collect();
    c.lay(&folds, 0.1, 1.0);
    // Its shape on the wall, hardly there
    c.lay(&[fill(at.poly(&[(4.2, 0.7), (6.6, 1.2), (6.9, 6.2), (4.5, 5.7)]), rgb(0xffffff).alpha(0.24)), fill(at.poly(&[(6.9, 1.26), (9.3, 1.76), (9.6, 6.76), (7.2, 6.26)]), rgb(0xffffff).alpha(0.18))], 0.24, 1.0);
    // A low white board, a vase with two twigs, a book
    c.lay(&[fill(at.oval((13.3, 7.32), 3.4, 0.2), rgb(0x9aa0a5).alpha(0.5))], 0.2, 1.0);
    c.lay(&[slab(at, 10.7, 7.3, 6.4, 0.26, 0xeff1f1), slab(at, 10.9, 7.56, 6.0, 2.2, 0xc3c8cb)], 0.1, 1.0);
    let mut twigs = Vec::new();
    for (turn, long) in [(-104.0, 3.4), (-78.0, 2.9), (-62.0, 2.3)] {
        let twig = at.part(13.5, 6.2, long, turn);
        twigs.push(pen(twig.line(&[(0.0, 0.0), (0.5, 0.04), (1.0, 0.0)]), rgb(0x8b948c), 0.05 * at.k));
        for i in 0..11 {
            let t = 0.22 + 0.075 * i as f32;
            let side = if i % 2 == 0 { 1.0 } else { -1.0 };
            twigs.push(fill(twig.part(t, 0.03, 1.0, side * 55.0).oval((0.075, 0.0), 0.085, 0.052), rgb([0x9fada2, 0xb0bdb2][i % 2])));
        }
    }
    c.lay(&twigs, 0.09, 1.0);
    c.lay(&[fill(at.round(&[(13.2, 5.9), (13.8, 5.9), (13.95, 6.5), (14.1, 7.0), (13.85, 7.4), (13.15, 7.4), (12.9, 7.0), (13.05, 6.5)]), rgb(0xf0f1f0)), slab(at, 15.0, 7.0, 1.6, 0.2, 0xa9b0b6), slab(at, 15.1, 6.82, 1.4, 0.18, 0xd8dcde)], 0.09, 1.0);
    c.lit((14.3, 6.9), (0.6, 1.1), [0.84, 0.85, 0.88]);
}

/// A town behind a wet window.
fn rain(c: &mut Canvas) {
    c.sky(&[(0.0, 0x7e878f), (4.0, 0x737c85), (9.0, 0x4c545c)]);
    let at = c.at;
    for (y, wide, blur, hex, salt) in [(3.6, 1.5, 0.45, 0x666f78u32, 181u32), (4.9, 1.2, 0.3, 0x4f5861, 191)] {
        let houses: Vec<Shape> = (0..15u32).map(|i| slab(at, -1.0 + i as f32 * 1.2, y + 1.6 * (chance(i, salt) - 0.5), wide * mix(0.8, 1.2, chance(i, salt + 1)), 9.0, hex)).collect();
        c.lay(&houses, blur, 1.0);
    }
    // Lamps and windows, out of focus
    let (mut lights, mut hearts) = (Vec::new(), Vec::new());
    for i in 0..14u32 {
        // Seven to a side and none behind the shoulders, the lower ones nearer
        let (near, side) = ((i % 7 > 2) as u32 as f32, i / 7);
        let from_edge = 0.75 + 1.02 * ((i % 7) as f32 * 0.62 + 0.5 * chance(i, 183)) + 0.2 * near;
        let (x, y) = (if side == 0 { from_edge } else { 16.0 - from_edge }, 5.0 + 1.5 * near + 0.9 * chance(i, 184));
        let (r, hue) = (mix(0.13, 0.22, chance(i, 185)) + 0.08 * near, (chance(i, 194) * 5.99) as usize);
        lights.push(fill(at.oval((x, y), r, r), rgb([0xffb765, 0xffc98a, 0xffb765, 0xf0906a, 0xffd9a8, 0xc4dbe8][hue]).alpha(0.36)));
        hearts.push(fill(at.oval((x, y), r * 0.6, r * 0.6), rgb([0xffe2ae, 0xfff0d4, 0xffe2ae, 0xffc0a0, 0xfff4e0, 0xeaf5fb][hue]).alpha(0.28)));
    }
    c.glow((8.0, 6.6), (11.0, 2.4), 0xffb070, 0.07);
    c.lay(&lights, 0.04, 1.1);
    c.lay(&hearts, 0.08, 1.1);
    c.haze((8.0, 2.6), (6.0, 3.0), 0x7e878f, 0.35);
    // Drops on the glass, and where some ran down
    let (mut runs, mut drops, mut shine) = (Vec::new(), Vec::new(), Vec::new());
    for i in 0..8u32 {
        // Each left a crooked trail behind and is still at its end
        let (x, y) = (0.9 + 2.05 * i as f32 + 0.9 * (chance(i, 186) - 0.5), 1.0 + 6.0 * chance(i, 187));
        let trail: Vec<(f32, f32)> = (0..8).map(|n| (x + 0.1 * wander(n as f32 * 0.9, i as f32), y - 0.55 * n as f32)).collect();
        runs.push(pen(at.line(&trail), rgb(0xb4bec6).alpha(0.22), 0.05 * at.k));
        let r = mix(0.07, 0.11, chance(i, 192));
        drops.push(fill(at.oval((trail[0].0, y), r, r * 1.35), rgb(0x46505a).alpha(0.5)));
        shine.push(fill(at.oval((trail[0].0, y + r * 0.6), r * 0.6, r * 0.45), rgb(0xf0f5f8).alpha(0.65)));
    }
    for i in 0..230u32 {
        let ((x, y), r) = (spread(i, 188), mix(0.022, 0.085, chance(i, 190).powi(3)));
        let (x, y) = (16.0 * x + 0.5 * chance(i, 189), 8.4 * y + 0.5 * chance(i, 193));
        drops.push(fill(at.oval((x, y), r, r * 1.15), rgb(0x4e5862).alpha(0.4)));
        shine.push(fill(at.oval((x, y + r * 0.45), r * 0.6, r * 0.5), rgb(0xe4ecf1).alpha(0.5)));
    }
    c.lay(&runs, 0.05, 1.0);
    c.lay(&drops, 0.035, 1.0);
    c.lay(&shine, 0.03, 1.0);
    // The frame and the sill
    c.lay(&[slab(at, -1.0, -1.0, 1.5, 11.0, 0x3c434a), slab(at, 15.6, -1.0, 1.5, 11.0, 0x343a41), slab(at, -1.0, 8.2, 18.0, 1.4, 0x464d54), slab(at, -1.0, 8.05, 18.0, 0.2, 0x6d767e)], 0.12, 1.0);
}

/// A dark wall, one lamp turned to it, and a stool.
fn studio(c: &mut Canvas) {
    c.sky(&[(0.0, 0x26272a), (7.0, 0x222326), (7.35, 0x161618), (9.0, 0x101012)]);
    let at = c.at;
    // What the lamp makes of the wall
    c.lit((5.0, 3.4), (4.4, 3.5), [2.5, 2.42, 2.3]);
    c.lit((6.5, 4.2), (7.5, 5.0), [1.25, 1.24, 1.22]);
    c.lit((16.5, 4.0), (5.0, 8.0), [0.58, 0.58, 0.62]);
    c.lay(&[slab(at, -1.0, 7.05, 18.0, 0.3, 0x1d1e20)], 0.1, 1.0);
    // The lamp stands to the left of it, seen from behind and to the side
    let head = at.part(1.7, 2.5, 1.0, 12.0);
    let dark = 0x0f1011;
    c.lay(&[slab(at, 1.62, 2.9, 0.14, 5.4, dark), pen(at.line(&[(1.69, 7.0), (0.7, 8.6)]), rgb(dark), 0.12 * at.k), pen(at.line(&[(1.69, 7.0), (2.7, 8.6)]), rgb(dark), 0.12 * at.k),
        fill(head.slab((-0.95, -0.55), (1.35, 1.1), 0.12), rgb(dark)), fill(head.poly(&[(0.4, -0.55), (1.0, -0.95), (1.0, 0.95), (0.4, 0.55)]), rgb(0x17181a))], 0.09, 1.0);
    c.glow((2.75, 2.75), (2.2, 2.0), 0xffe2b8, 0.13);
    c.lay(&[fill(head.poly(&[(0.95, -0.9), (1.12, -0.86), (1.12, 0.86), (0.95, 0.9)]), rgb(0xffefd6))], 0.08, 1.4);
    // Somebody was sitting here
    let leg = |x: f32, to: f32| fill(at.limb((x, 6.3), 0.07, (to, 8.7), 0.06), rgb(0x3c3026));
    c.lay(&[leg(13.1, 12.8), leg(14.3, 14.6), leg(13.5, 13.4), leg(13.95, 14.05), slab(at, 12.85, 7.4, 1.7, 0.1, 0x3c3026), fill(at.oval((13.7, 6.2), 0.92, 0.2), rgb(0x6b5440))], 0.1, 1.0);
}
