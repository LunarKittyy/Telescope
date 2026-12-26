//! What is behind the person, remembered: wherever nobody is and the picture stands still, it is learnt, so later the model can be told where the picture isn't the room any more. Kept at a quarter of the picture's size, step for step as media's person.wgsl does it.

use crate::avx2_too;
use crate::person_cut::{pixels_in, View};
use crate::person_net::{HEIGHT, WIDTH};
use crate::second_look::{AGAIN, GONE};

/// A pixel is learnt this many pictures long as their mean, and from then on by this much of each new one.
const LEARN: f32 = 0.08;
/// It is known after this many, and counted up to the second.
const KNOWN: f32 = 6.0;
const MOST: f32 = 60.0;
/// Somebody less likely than this, there and within two of the model's pixels, is nobody.
const NOBODY: f32 = 0.05;
/// Up to this much a pixel stood still, and from the second on it isn't what was remembered.
const STILL: f32 = 12.0;
const OTHER: f32 = 14.0;
/// Every seventh pixel is enough to judge the light by.
const SOME: usize = 7;
/// The camera was moved or a door opened when more of the known room than this is something else.
const MOVED_ON: f32 = 0.22;

/// The size the room of a picture this large is kept at.
pub fn room_size((w, h): (u32, u32)) -> (usize, usize) {
    let (w, h) = (w as usize, h as usize);
    let by = (1..).map(|n| 4 * n).find(|by| (w / by) * (h / by) <= 4 * WIDTH * HEIGHT).unwrap_or(4);
    (w / by, h / by)
}

/// By how much two colours differ, chroma counting twice.
pub fn apart(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d: [f32; 3] = std::array::from_fn(|i| (a[i] - b[i]).abs());
    d[0].max(2.0 * d[1].max(d[2]))
}

/// One stream's room: Y, U and V in levels and for how many pictures each pixel was seen.
#[derive(Default)]
pub struct Room {
    size: (usize, usize),
    pixels: Vec<[f32; 4]>,
}

impl Room {
    pub fn forget(&mut self) {
        self.pixels.clear();
    }

    /// Learns from a picture's planes of `size`: `person` is the model's answer (0 to 1) for each pixel of its view, `changed` by how many levels each of them changed.
    pub fn learn(&mut self, planes: &[Vec<u8>; 3], size: (usize, usize), view: View, person: &[f32], changed: &[f32]) {
        let (w, h) = size;
        if self.size != size || self.pixels.len() != w * h {
            (self.size, self.pixels) = (size, vec![[0.0; 4]; w * h]);
        }
        let free = free(person, changed, view.grid.0);
        // Which of the view's pixels each one is in
        let along = |n: usize, at: f32, len: f32, cells: usize| -> Vec<usize> {
            pixels_in(n, at, len).map(|i| ((((i as f32 + 0.5) / n as f32 - at) / len * cells as f32) as usize).min(cells - 1)).collect()
        };
        let (left, top) = (pixels_in(w, view.at.x, view.at.w).start, pixels_in(h, view.at.y, view.at.h).start);
        let (xs, ys) = (along(w, view.at.x, view.at.w, view.grid.0), along(h, view.at.y, view.at.h, view.grid.1));
        let mut now = together(planes);
        for (row, cell) in ys.iter().enumerate() {
            let free = &free[cell * view.grid.0..][..view.grid.0];
            now[(top + row) * w + left..][..xs.len()].iter_mut().zip(&xs).for_each(|(o, x)| o[3] = free[*x]);
        }
        let light = light(&now, &self.pixels);
        take_in(&now, &mut self.pixels, light);
    }

    /// Knows the places that are GONE in `says`, which is of its own size, from this one picture's planes, and nothing of those that are AGAIN.
    pub fn take(&mut self, planes: &[Vec<u8>; 3], size: (usize, usize), says: &[u8], (fw, fh): (usize, usize)) {
        if self.size != size || self.pixels.is_empty() {
            return;
        }
        let (w, h) = size;
        for (i, (o, now)) in self.pixels.iter_mut().zip(together(planes)).enumerate() {
            match says[(2 * (i / w) + 1) * fh / (2 * h) * fw + (2 * (i % w) + 1) * fw / (2 * w)] {
                GONE => *o = [now[0], now[1], now[2], MOST],
                AGAIN => o[3] = 0.0,
                _ => {}
            }
        }
    }

    /// For each pixel of a view with these colours how far it is from the room (0 to 2) and whether that is known there (0 or 1).
    pub fn against(&self, colours: &[Vec<u8>; 3], view: View) -> Option<Vec<[f32; 2]>> {
        let (w, h) = self.size;
        if self.pixels.is_empty() {
            return None;
        }
        // Two places in each of the view's pixels, each between two of the room's
        let along = |cells: usize, at: f32, len: f32, n: usize| -> Vec<[(usize, usize, f32); 2]> {
            (0..cells).map(|i| [0.25, 0.75].map(|part| {
                let p = ((at + (i as f32 + part) / cells as f32 * len) * n as f32 - 0.5).clamp(0.0, n as f32 - 1.0);
                (p as usize, (p as usize + 1).min(n - 1), p.fract())
            })).collect()
        };
        let (gw, gh) = view.grid;
        let (xs, ys) = (along(gw, view.at.x, view.at.w, w), along(gh, view.at.y, view.at.h, h));
        let mut out = Vec::with_capacity(gw * gh);
        let mut line = vec![[0.0f32; 4]; w];
        let mut row = vec![[0.0f32; 4]; gw];
        let across = xs[0][0].0..xs[gw - 1][1].1 + 1;
        for (y, places) in ys.iter().enumerate() {
            line.fill([0.0; 4]);
            for (a, b, t) in places {
                let (a, b) = (&self.pixels[a * w..][across.clone()], &self.pixels[b * w..][across.clone()]);
                blend(a, b, *t, &mut line[across.clone()]);
            }
            read_off(&line, &xs, &mut row);
            out.extend(row.iter().enumerate().map(|(x, room)| {
                let own = colours.each_ref().map(|c| f32::from(c[y * gw + x]));
                if room[3] > 0.99 { [(apart(own, [room[0], room[1], room[2]]) * 8.0 / 255.0).min(2.0), 1.0] } else { [0.0; 2] }
            }));
        }
        Some(out)
    }
}

avx2_too! {
    /// Adds what lies between two rows of the room, how well it is known as 0 to 1.
    fn blend(a: &[[f32; 4]], b: &[[f32; 4]], t: f32, to: &mut [[f32; 4]]) {
        for (o, (a, b)) in to.iter_mut().zip(a.iter().zip(b)) {
            for k in 0..3 {
                o[k] += a[k] + (b[k] - a[k]) * t;
            }
            let (a, b) = ((a[3] / KNOWN).min(1.0), (b[3] / KNOWN).min(1.0));
            o[3] += a + (b - a) * t;
        }
    }
}

avx2_too! {
    /// The four places of each of a view's pixels in a row of the room, together.
    fn read_off(line: &[[f32; 4]], xs: &[[(usize, usize, f32); 2]], row: &mut [[f32; 4]]) {
        for (o, [(a, b, t), (c, d, u)]) in row.iter_mut().zip(xs) {
            let (a, b, c, d) = (&line[*a], &line[*b], &line[*c], &line[*d]);
            *o = std::array::from_fn(|k| (a[k] + (b[k] - a[k]) * t + c[k] + (d[k] - c[k]) * u) / 4.0);
        }
    }
}

avx2_too! {
    /// Three planes as pixels, with nothing known of them yet.
    fn together(planes: &[Vec<u8>; 3]) -> Vec<[f32; 4]> {
        let [y, u, v] = planes;
        let mut out = vec![[0.0f32; 4]; y.len()];
        for (o, ((y, u), v)) in out.iter_mut().zip(y.iter().zip(u).zip(v)) {
            *o = [f32::from(*y), f32::from(*u), f32::from(*v), 0.0];
        }
        out
    }
}

/// For each of the view's pixels 0 where someone may be, 1 where nobody is and 2 where it stood still too.
fn free(person: &[f32], changed: &[f32], w: usize) -> Vec<f32> {
    let h = person.len() / w;
    let maybe: Vec<f32> = person.iter().map(|p| f32::from(u8::from(*p >= NOBODY))).collect();
    let mut wide = vec![0.0f32; person.len()];
    let (near, five) = (|at: usize, n: usize| at.saturating_sub(2)..(at + 3).min(n), w);
    for (o, row) in wide.chunks_exact_mut(five).zip(maybe.chunks_exact(five)) {
        for (x, o) in o.iter_mut().enumerate() {
            *o = row[near(x, w)].iter().fold(0.0, |a, b| a.max(*b));
        }
    }
    let mut out = vec![0.0f32; person.len()];
    for (y, row) in out.chunks_exact_mut(w).enumerate() {
        for from in near(y, h) {
            row.iter_mut().zip(&wide[from * w..][..w]).for_each(|(o, m)| *o = o.max(*m));
        }
    }
    out.iter().zip(changed).map(|(someone, changed)| if *someone > 0.0 { 0.0 } else if *changed < STILL { 2.0 } else { 1.0 }).collect()
}

avx2_too! {
    /// By how much the light on the known room changed; None when it isn't the same room.
    fn light(now: &[[f32; 4]], room: &[[f32; 4]]) -> Option<[f32; 3]> {
        let mut sum = [0.0f32; 4];
        for (n, r) in now.iter().step_by(SOME).zip(room.iter().step_by(SOME)) {
            let known = if n[3] > 0.0 && r[3] > 3.0 { 1.0 } else { 0.0 };
            for k in 0..3 {
                sum[k] += (n[k] - r[k]) * known;
            }
            sum[3] += known;
        }
        if sum[3] <= 0.05 * (now.len() / SOME) as f32 {
            return Some([0.0; 3]);
        }
        let off = [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3]];
        let mut other = 0.0f32;
        for (n, r) in now.iter().step_by(SOME).zip(room.iter().step_by(SOME)) {
            let known = n[3] > 0.0 && r[3] > 3.0;
            let far = apart([n[0], n[1], n[2]], [r[0] + off[0], r[1] + off[1], r[2] + off[2]]) > OTHER;
            other += if known && far { 1.0 } else { 0.0 };
        }
        (other <= MOVED_ON * sum[3]).then_some(off)
    }
}

avx2_too! {
    /// Every pixel changes with the light, and those that are free and still learn.
    fn take_in(now: &[[f32; 4]], room: &mut [[f32; 4]], light: Option<[f32; 3]>) {
        let off = light.unwrap_or_default();
        for (n, r) in now.iter().zip(room) {
            let seen = if light.is_some() { r[3] } else { 0.0 };
            let learnt = (1.0 / (seen + 1.0)).max(LEARN);
            let take = n[3] > 1.0;
            for k in 0..3 {
                let lit = r[k] + off[k] * 0.5;
                r[k] = if take { lit + (n[k] - lit) * learnt } else { lit };
            }
            r[3] = if take { (seen + 1.0).min(MOST) } else { seen };
        }
    }
}

#[cfg(test)]
#[path = "person_room_tests.rs"]
mod tests;
