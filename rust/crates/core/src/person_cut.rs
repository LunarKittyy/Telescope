//! The person cut out of a picture on the processor, step for step what media's person.wgsl does on the graphics card: person_net says where the person is at 256 x 144, and there the cutout is turned into straight lines of the picture's own Y, U and V, which draw its edge at any size.

use crate::frame::{Frame, PersonCut};
use crate::image::{over_bands, small_yuv, spare_bytes};
use crate::person_net::{Runner, HEIGHT, WIDTH};

const PIXELS: usize = WIDTH * HEIGHT;
/// A last frame older than this isn't the same moment any more.
const FOLLOWS_NS: u64 = 250_000_000;
/// How long a picture that stands still goes with one cutout.
const STILL_FRAMES: u32 = 5;
/// A pixel of the small picture that changed by fewer levels than this, with its neighbours, stood still.
const STILL: f32 = 3.0;
/// Keeps the lines level where the picture has no edge to follow.
const LEVEL: f32 = 1e-4;
/// Chroma counts this much more than luma in what makes an edge.
const COLOUR: f32 = 2.0;

type Plane = Vec<f32>;

/// Finds and cuts out the person in one stream's pictures, one after the other.
#[derive(Default)]
pub struct PersonFinder {
    runner: Runner,
    /// Y, U and V at the model's size and the mask, of this picture and the one before.
    now: ([Vec<u8>; 3], Plane),
    last: ([Vec<u8>; 3], Plane),
    at: Option<(u64, (u32, u32), PersonCut)>,
    /// What the model last said, and for how many pictures that has been used.
    sure: Vec<u8>,
    used: u32,
    /// How much of a pixel is person, as a line of Y, U and V (0 to 1 each) and an offset.
    lines: Vec<[f32; 4]>,
    /// The mask before the lines, for a blur that leaves the person out.
    person: Plane,
    /// Which pixels between four lines are all person, all room or in between, in runs along each row of them.
    runs: Vec<Vec<Run>>,
}

/// Neighbouring gaps between lines, from `from` up to `to`, that are all room, all person or neither.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Run {
    from: usize,
    to: usize,
    all: Option<bool>,
}

/// A picture's Y, U and V, chroma at the same size or half of it.
#[derive(Clone, Copy)]
pub struct Yuv<'a> {
    pub planes: (&'a [u8], &'a [u8], &'a [u8]),
    pub size: (usize, usize),
    pub chroma: (usize, usize),
}

impl PersonFinder {
    /// Finds the person in this picture. False when it's one that can't be read. `effort` is FrameContext's: with it raised the model looks at fewer pictures, while the cutout still follows the edges of every one.
    pub fn find(&mut self, frame: &Frame, cut: &PersonCut, effort: u8) -> bool {
        let Some(small) = small_yuv(frame, WIDTH, HEIGHT) else { return false };
        std::mem::swap(&mut self.now, &mut self.last);
        self.now.0 = small;
        let size = (frame.width, frame.height);
        let before = self.at.replace((frame.time_ns, size, *cut));
        let follows = before.is_some_and(|(at, of, _)| of == size && frame.time_ns.checked_sub(at).is_some_and(|age| age < FOLLOWS_NS));
        let moved = follows.then(|| self.moved());
        self.used += 1;
        if self.used < STILL_FRAMES && before.is_some_and(|(.., by)| by == *cut) && moved.as_ref().is_some_and(|m| m.iter().all(|m| *m < STILL)) {
            self.now.1.clone_from(&self.last.1);
            return true;
        }
        if !follows || self.used > u32::from(effort) {
            self.sure = self.runner.run(&colours(&self.now.0));
            self.used = 0;
        }
        self.now.1 = firm(&self.sure);
        if let Some(moved) = moved {
            self.carry_over(&moved);
        }
        self.person = pulled_in(&self.now.1, cut.pull_in);
        self.fit(cut);
        self.sort_runs();
        true
    }

    /// By how many levels each pixel and its neighbours changed since the last picture, on average.
    fn moved(&self) -> Plane {
        let ([y, u, v], [ly, lu, lv]) = (&self.now.0, &self.last.0);
        let luma = y.iter().zip(ly).map(|(a, b)| a.abs_diff(*b));
        let colour = u.iter().zip(lu).zip(v.iter().zip(lv)).map(|((a, b), (c, d))| a.abs_diff(*b).max(c.abs_diff(*d)));
        let own: Plane = luma.zip(colour).map(|(y, c)| f32::from(y).max(2.0 * f32::from(c))).collect();
        let mut out = vec![0.0; PIXELS];
        for (row, line) in out.as_chunks_mut::<WIDTH>().0.iter_mut().enumerate() {
            let [above, at, below] = [row.saturating_sub(1), row, (row + 1).min(HEIGHT - 1)].map(|r| &own[r * WIDTH..][..WIDTH]);
            let three: Plane = above.iter().zip(at).zip(below).map(|((a, b), c)| a + b + c).collect();
            for (x, o) in line.iter_mut().enumerate() {
                *o = (three[x.saturating_sub(1)] + three[x] + three[(x + 1).min(WIDTH - 1)]) / 9.0;
            }
        }
        out
    }

    /// The mask of the last picture stays where the picture stood still, so an edge doesn't shimmer.
    fn carry_over(&mut self, moved: &[f32]) {
        for ((now, last), moved) in self.now.1.iter_mut().zip(&self.last.1).zip(moved) {
            *now += (last - *now) * 0.6 * (1.0 - (moved - STILL) / 6.0).clamp(0.0, 1.0);
        }
    }

    /// The guided filter: around every pixel the mask as one line of the picture's Y, U and V.
    fn fit(&mut self, cut: &PersonCut) {
        let [y, u, v] = [(0, 1.0), (1, COLOUR), (2, COLOUR)].map(|(i, by)| self.now.0[i].iter().map(|p| f32::from(*p) * by / 255.0).collect::<Plane>());
        let mean = |a: &[f32]| nine(a, true).into_iter().map(|v| v / 81.0).collect::<Plane>();
        let product = |a: &[f32], b: &[f32]| mean(&a.iter().zip(b).map(|(a, b)| a * b).collect::<Plane>());
        let m = &self.person;
        let (my, mu, mv, mm) = (mean(&y), mean(&u), mean(&v), mean(m));
        let with_mask = [product(&y, m), product(&u, m), product(&v, m)];
        let (yy, yu, yv) = (product(&y, &y), product(&y, &u), product(&y, &v));
        let (uu, uv, vv) = (product(&u, &u), product(&u, &v), product(&v, &v));
        let mut lines: [Plane; 4] = std::array::from_fn(|_| vec![0.0; PIXELS]);
        for i in 0..PIXELS {
            let share = mm[i];
            // All person or all room around here: a level line
            if share <= 1e-6 || share >= 1.0 - 1e-6 {
                lines[3][i] = share;
                continue;
            }
            let g = [my[i], mu[i], mv[i]];
            let with: [f32; 3] = std::array::from_fn(|k| with_mask[k][i] - g[k] * share);
            let (a, b, c) = ((yy[i] - g[0] * g[0]).max(0.0) + LEVEL, yu[i] - g[0] * g[1], yv[i] - g[0] * g[2]);
            let (d, e, f) = ((uu[i] - g[1] * g[1]).max(0.0) + LEVEL, uv[i] - g[1] * g[2], (vv[i] - g[2] * g[2]).max(0.0) + LEVEL);
            // The symmetric 3 x 3 inverse, by its cofactors
            let (i0, i1, i2) = (d * f - e * e, c * e - b * f, b * e - c * d);
            let det = (a * i0 + b * i1 + c * i2).max(1e-14);
            let slope = [
                i0 * with[0] + i1 * with[1] + i2 * with[2],
                i1 * with[0] + (a * f - c * c) * with[1] + (b * c - a * e) * with[2],
                i2 * with[0] + (b * c - a * e) * with[1] + (a * d - b * b) * with[2],
            ].map(|s| s / det);
            lines[3][i] = share - (0..3).map(|k| slope[k] * g[k]).sum::<f32>();
            (lines[0][i], lines[1][i], lines[2][i]) = (slope[0], slope[1], slope[2]);
        }
        let [ly, lu, lv, lw] = lines.map(|l| mean(&l));
        let soft = (cut.soft > 0.0).then(|| mean(&mm));
        let steep = 1.0 / (cut.ramp.1 - cut.ramp.0);
        self.lines.clear();
        self.lines.extend((0..PIXELS).map(|i| {
            let line = [ly[i] * steep, lu[i] * COLOUR * steep, lv[i] * COLOUR * steep, (lw[i] - cut.ramp.0) * steep];
            match &soft {
                None => line,
                Some(soft) => {
                    let kept = line.map(|v| v * (1.0 - cut.soft));
                    [kept[0], kept[1], kept[2], kept[3] + soft[i] * cut.soft]
                }
            }
        }));
    }

    /// Sorts the gaps between the lines, so only the pixels along an edge are worked out one by one.
    fn sort_runs(&mut self) {
        // The least and most a line can give for any colour
        let reach: Vec<(f32, f32)> = self.lines.iter().map(|l| l[..3].iter().fold((l[3], l[3]), |(low, high), s| (low + s.min(0.0), high + s.max(0.0)))).collect();
        self.runs.resize_with(HEIGHT + 1, Vec::new);
        for (row, runs) in self.runs.iter_mut().enumerate() {
            runs.clear();
            let rows = [row.saturating_sub(1), row.min(HEIGHT - 1)].map(|r| &reach[r * WIDTH..][..WIDTH]);
            for gap in 0..=WIDTH {
                let corners = [gap.saturating_sub(1), gap.min(WIDTH - 1)];
                let every = |test: fn(&(f32, f32)) -> bool| rows.iter().all(|r| corners.iter().all(|&c| test(&r[c])));
                let all = if every(|r| r.1 <= 0.0) { Some(false) } else if every(|r| r.0 >= 1.0) { Some(true) } else { None };
                match runs.last_mut().filter(|r| r.all == all) {
                    Some(run) => run.to = gap + 1,
                    None => runs.push(Run { from: gap, to: gap + 1, all }),
                }
            }
        }
    }

    /// How much of each pixel is person (0 to 255) in the last picture at any size, given its own colours there.
    pub fn share(&self, picture: Yuv) -> Vec<u8> {
        let ((ys, us, vs), (w, h), (cw, ch)) = (picture.planes, picture.size, picture.chroma);
        let mut out = spare_bytes(w * h);
        // Where a pixel is between two lines, and the first pixel of each gap
        let place = |i: usize, n: usize, lines: usize| (i as f32 + 0.5) * lines as f32 / n as f32 + 0.5;
        let along: Vec<f32> = (0..w).map(|x| place(x, w, WIDTH).fract()).collect();
        let mut starts = vec![w; WIDTH + 2];
        (0..w).rev().for_each(|x| starts[place(x, w, WIDTH) as usize] = x);
        // A picture narrower than the lines leaves gaps with no pixel in them
        (0..=WIDTH).rev().for_each(|gap| starts[gap] = starts[gap].min(starts[gap + 1]));
        over_bands(&mut out, w, |first, part| {
            for (y, line) in (first..).zip(part.chunks_exact_mut(w)) {
                let at = place(y, h, HEIGHT);
                let (row, down) = (at as usize, at.fract());
                let rows = [row.saturating_sub(1), row.min(HEIGHT - 1)].map(|r| &self.lines[r * WIDTH..][..WIDTH]);
                let own = &ys[y * w..][..w];
                let c = (y * ch / h) * cw;
                let (own_u, own_v) = (&us[c..][..cw], &vs[c..][..cw]);
                for run in &self.runs[row] {
                    if let Some(person) = run.all {
                        line[starts[run.from]..starts[run.to]].fill(if person { 255 } else { 0 });
                        continue;
                    }
                    for gap in run.from..run.to {
                        let ends = [gap.saturating_sub(1), gap.min(WIDTH - 1)].map(|i| -> [f32; 4] { std::array::from_fn(|k| rows[0][i][k] + (rows[1][i][k] - rows[0][i][k]) * down) });
                        for x in starts[gap]..starts[gap + 1] {
                            let l: [f32; 4] = std::array::from_fn(|k| ends[0][k] + (ends[1][k] - ends[0][k]) * along[x]);
                            let c = if cw == w { x } else { x / 2 };
                            let share = l[3] * 255.0 + l[0] * f32::from(own[x]) + l[1] * f32::from(own_u[c]) + l[2] * f32::from(own_v[c]);
                            line[x] = (share + 0.5) as u8;
                        }
                    }
                }
            }
        });
        out
    }

    /// `share` for the frame shrunk to w x h.
    pub fn share_at(&self, frame: &Frame, w: usize, h: usize) -> Option<Vec<u8>> {
        let [y, u, v] = small_yuv(frame, w, h)?;
        Some(self.share(Yuv { planes: (&y, &u, &v), size: (w, h), chroma: (w, h) }))
    }

    /// How much of each pixel is person at 256 x 144, 0 to 255, for a blur that leaves the person out.
    pub fn person(&self) -> Vec<u8> {
        self.person.iter().map(|m| (m * 255.0 + 0.5) as u8).collect()
    }
}

/// R, G and B as BT.601 limited reads them.
fn colours([y, u, v]: &[Vec<u8>; 3]) -> Vec<u8> {
    let mut out = vec![0; y.len() * 3];
    for (o, ((y, u), v)) in out.as_chunks_mut::<3>().0.iter_mut().zip(y.iter().zip(u).zip(v)) {
        let (c, u, v) = (1.164383 * (f32::from(*y) - 16.0), f32::from(*u) - 128.0, f32::from(*v) - 128.0);
        *o = [c + 1.596027 * v, c - 0.391762 * u - 0.812968 * v, c + 2.017232 * u].map(|v| (v + 0.5) as u8);
    }
    out
}

/// The model's word made solid inside a body and nothing where it is only guessing (vision's firm_mask), 0 to 1.
fn firm(sure: &[u8]) -> Plane {
    let marked = |least: u8| sure.iter().map(|&v| f32::from(u8::from(v >= least))).collect::<Plane>();
    // Twice nine across reaches eight pixels each way
    let near = nine(&nine(&marked(200), false), false);
    let some = nine(&marked(40), false);
    sure.iter().zip(near.iter().zip(&some)).map(|(&v, (&near, &some))| match v {
        0..20 => 0.0,
        40.. if near > 0.0 && some / 81.0 >= 0.85 => 1.0,
        _ => f32::from(v) / 255.0,
    }).collect()
}

/// The mask with its border `by` pixels further in.
fn pulled_in(mask: &[f32], by: f32) -> Plane {
    if by <= 0.0 {
        return mask.to_vec();
    }
    let whole = by.floor() as usize;
    let inner = least(mask, whole);
    if by.fract() == 0.0 {
        return inner;
    }
    let past = 1.0 - by.fract();
    inner.iter().zip(least(mask, whole + 1)).map(|(a, b)| a.min(b + (1.0 - b) * past)).collect()
}

/// The least of the pixels within `reach` each way.
fn least(mask: &[f32], reach: usize) -> Plane {
    let mut across = mask.to_vec();
    for (line, own) in across.as_chunks_mut::<WIDTH>().0.iter_mut().zip(mask.as_chunks::<WIDTH>().0.iter()) {
        for by in 1..=reach {
            line[by..].iter_mut().zip(own).for_each(|(o, v)| *o = o.min(*v));
            line.iter_mut().zip(&own[by..]).for_each(|(o, v)| *o = o.min(*v));
        }
    }
    let mut out = across.clone();
    for by in 1..=reach {
        out[by * WIDTH..].iter_mut().zip(&across).for_each(|(o, v)| *o = o.min(*v));
        out.iter_mut().zip(&across[by * WIDTH..]).for_each(|(o, v)| *o = o.min(*v));
    }
    out
}

/// The sum of the 9 x 9 pixels around each one; past the picture's edge its last pixels again, or nothing.
fn nine(of: &[f32], repeat: bool) -> Plane {
    let mut across = vec![0.0; (HEIGHT + 8) * WIDTH];
    let mut wide = [0.0f32; WIDTH + 8];
    let mut three = [0.0f32; WIDTH + 6];
    for (line, own) in across[4 * WIDTH..].as_chunks_mut::<WIDTH>().0.iter_mut().zip(of.as_chunks::<WIDTH>().0.iter()) {
        wide[4..WIDTH + 4].copy_from_slice(own);
        if repeat {
            wide[..4].fill(own[0]);
            wide[WIDTH + 4..].fill(own[WIDTH - 1]);
        }
        three.iter_mut().zip(wide.windows(3)).for_each(|(t, w)| *t = w[0] + w[1] + w[2]);
        line.iter_mut().zip(three.windows(7)).for_each(|(o, t)| *o = t[0] + t[3] + t[6]);
    }
    if repeat {
        for row in 0..4 {
            across.copy_within(4 * WIDTH..5 * WIDTH, row * WIDTH);
            across.copy_within((HEIGHT + 3) * WIDTH..(HEIGHT + 4) * WIDTH, (HEIGHT + 4 + row) * WIDTH);
        }
    }
    let sum = |from: &[f32], apart: usize, rows: usize| -> Plane {
        let n = rows * WIDTH;
        from[..n].iter().zip(&from[apart * WIDTH..][..n]).zip(&from[2 * apart * WIDTH..][..n]).map(|((a, b), c)| a + b + c).collect()
    };
    sum(&sum(&across, 1, HEIGHT + 6), 3, HEIGHT)
}

#[cfg(test)]
#[path = "person_cut_tests.rs"]
mod tests;
