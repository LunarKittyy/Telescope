//! The person cut out of a picture on the processor, step for step what media's person.wgsl does on the graphics card: person_net says where the person is at 256 x 144, and there the cutout is turned into straight lines of the picture's own Y, U and V, which draw its edge at any size.

use crate::frame::{Frame, PersonCut};
use crate::image::{keep_bytes, over_bands, resize_area, resize_linear_fixed, small_rgb, small_yuv, spare_bytes, yuv_to_rgb, Enlarged, EnlargedRows};
use crate::avx2_too;
use std::ops::Range;
use crate::person_net::{Runner, HEIGHT, WIDTH};

const PIXELS: usize = WIDTH * HEIGHT;
/// A last frame older than this isn't the same moment any more.
const FOLLOWS_NS: u64 = 250_000_000;
/// How long a picture that stands still goes with one cutout.
const STILL_FRAMES: u32 = 5;
/// A pixel of the small picture that changed by fewer levels than this, with its neighbours, stood still.
const STILL: f32 = 3.0;
/// One that changed by this many moved for sure.
const MOVED: f32 = 9.0;
/// With fewer of the pixels moving than this someone sits and talks, and every second picture is enough for the model.
const CALM: f32 = 0.02;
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
    /// The last picture at a quarter of its size, for a blur to start from.
    quarter: Option<([Vec<u8>; 3], (usize, usize))>,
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

/// What goes behind the person, one for each plane of a picture.
pub enum Behind<'a> {
    /// A small plane, scaled up where it shows.
    Small(Enlarged<'a>),
    /// A plane of the picture's own size.
    Whole(&'a [u8]),
}

/// One thread's place in a Behind.
enum BehindRows<'a> {
    Small(EnlargedRows<'a>),
    Whole(&'a [u8], usize, usize),
}

impl BehindRows<'_> {
    fn go_to(&mut self, y: usize) {
        match self {
            BehindRows::Small(rows) => rows.go_to(y),
            BehindRows::Whole(_, w, at) => *at = y * *w,
        }
    }

    fn write(&self, from: usize, out: &mut [u8]) {
        match self {
            BehindRows::Small(rows) => rows.write(from, out),
            BehindRows::Whole(plane, _, at) => out.copy_from_slice(&plane[at + from..][..out.len()]),
        }
    }
}

/// Where the lines are for the pixels of a plane: how far each pixel is past the line before it, and the first pixel of each gap between two.
struct Places {
    size: (usize, usize),
    along: Vec<f32>,
    starts: Vec<usize>,
}

fn place(i: usize, n: usize, lines: usize) -> f32 {
    (i as f32 + 0.5) * lines as f32 / n as f32 + 0.5
}

impl Places {
    fn new((w, h): (usize, usize)) -> Places {
        let mut starts = vec![w; WIDTH + 2];
        (0..w).rev().for_each(|x| starts[place(x, w, WIDTH) as usize] = x);
        // A picture narrower than the lines leaves gaps with no pixel in them
        (0..=WIDTH).rev().for_each(|gap| starts[gap] = starts[gap].min(starts[gap + 1]));
        Places { size: (w, h), along: (0..w + LANES).map(|x| place(x, w, WIDTH).fract()).collect(), starts }
    }
}

/// A stretch of a row.
enum Piece {
    Person(Range<usize>),
    Room(Range<usize>),
    /// Along the person's edge, as gaps between lines and as pixels.
    Edge(Run, Range<usize>),
}

/// How many pixels along the edge are worked out together.
const LANES: usize = 8;

/// A row's pixels along the edge: their colours, their lines and how much of each is person. A little longer than the row, so the last pixels go together too.
struct EdgeRow {
    colours: [Plane; 3],
    lines: [Plane; 4],
    share: Vec<u8>,
}

impl EdgeRow {
    fn new(w: usize) -> EdgeRow {
        EdgeRow { colours: std::array::from_fn(|_| vec![0.0; w + LANES]), lines: std::array::from_fn(|_| vec![0.0; w + LANES]), share: vec![0; w + LANES] }
    }

    fn colours(&mut self, at: &Range<usize>) -> [&mut [f32]; 3] {
        self.colours.each_mut().map(|c| &mut c[at.clone()])
    }
}

avx2_too! {
    fn floats(from: &[u8], to: &mut [f32]) {
        to.iter_mut().zip(from).for_each(|(o, v)| *o = f32::from(*v));
    }
}

avx2_too! {
    /// Each of a row's values twice, from pixel `start` on.
    fn doubled(row: &[u8], start: usize, to: &mut [f32]) {
        let odd = (start % 2).min(to.len());
        let (first, to) = to.split_at_mut(odd);
        first.fill(f32::from(row[start / 2]));
        let row = &row[start.div_ceil(2)..];
        let (pairs, last) = to.as_chunks_mut::<2>();
        pairs.iter_mut().zip(row).for_each(|(pair, v)| *pair = [f32::from(*v); 2]);
        if let ([last], Some(v)) = (last, row.get(pairs.len())) {
            *last = f32::from(*v);
        }
    }
}

avx2_too! {
    /// The lines between two rows of them, laid over the colours of a run of gaps.
    fn shares(rows: [&[[f32; 4]]; 2], down: f32, run: Run, places: &Places, edge: &mut EdgeRow) {
        let between = |i: usize| -> [f32; 4] { std::array::from_fn(|k| rows[0][i][k] + (rows[1][i][k] - rows[0][i][k]) * down) };
        let mut after = between(run.from.saturating_sub(1));
        for gap in run.from..run.to {
            let before = after;
            after = between(gap.min(WIDTH - 1));
            for at in (places.starts[gap]..places.starts[gap + 1]).step_by(LANES) {
                let along: &[f32; LANES] = places.along[at..].first_chunk().unwrap();
                for (k, line) in edge.lines.iter_mut().enumerate() {
                    let line: &mut [f32; LANES] = line[at..].first_chunk_mut().unwrap();
                    for i in 0..LANES {
                        line[i] = before[k] + (after[k] - before[k]) * along[i];
                    }
                }
            }
        }
        let all = places.starts[run.from]..places.starts[run.to];
        let [a, b, c, d] = edge.lines.each_ref().map(|l| &l[all.clone()]);
        let [y, u, v] = edge.colours.each_ref().map(|l| &l[all.clone()]);
        let share = &mut edge.share[all];
        let n = share.len();
        let (a, b, c, d, y, u, v) = (&a[..n], &b[..n], &c[..n], &d[..n], &y[..n], &u[..n], &v[..n]);
        for i in 0..n {
            share[i] = (d[i] * 255.0 + a[i] * y[i] + b[i] * u[i] + c[i] * v[i] + 0.5).clamp(0.0, 255.0) as i32 as u8;
        }
    }
}

avx2_too! {
    /// The line's own pixels over the room's by how much person each is.
    fn mix(line: &mut [u8], room: &[u8], share: &[u8]) {
        for ((o, r), s) in line.iter_mut().zip(room).zip(share) {
            let mixed = u16::from(*o) * u16::from(*s) + u16::from(*r) * (255 - u16::from(*s)) + 128;
            *o = ((mixed + (mixed >> 8)) >> 8) as u8;
        }
    }
}

impl PersonFinder {
    /// Finds the person in this picture. False when it's one that can't be read. `effort` is FrameContext's: with it raised the model looks at fewer pictures, while the cutout still follows the edges of every one.
    pub fn find(&mut self, frame: &Frame, cut: &PersonCut, effort: u8) -> bool {
        let quarter = (frame.width as usize / 4, frame.height as usize / 4);
        // One read of a big picture is enough for the model and the blur both
        self.quarter = if quarter.0 >= WIDTH && quarter.1 >= HEIGHT { small_yuv(frame, quarter.0, quarter.1).map(|planes| (planes, quarter)) } else { None };
        let small = match &self.quarter {
            Some((planes, (w, h))) => Some(planes.each_ref().map(|p| if *w < 2 * WIDTH { resize_linear_fixed(p, *w, *h, 1, WIDTH, HEIGHT) } else { resize_area(p, *w, *h, 1, WIDTH, HEIGHT) })),
            None => small_yuv(frame, WIDTH, HEIGHT),
        };
        let Some(small) = small else { return false };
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
        let calm = moved.as_ref().is_some_and(|m| (m.iter().filter(|m| **m >= MOVED).count() as f32) < CALM * PIXELS as f32);
        if !follows || self.used > u32::from(effort.max(u8::from(calm))) {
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
        let m = &self.person;
        let (my, mu, mv, mm) = (mean(&y), mean(&u), mean(&v), mean(m));
        let with_mask = [mean_of(&y, m), mean_of(&u, m), mean_of(&v, m)];
        let (yy, yu, yv) = (mean_of(&y, &y), mean_of(&y, &u), mean_of(&y, &v));
        let (uu, uv, vv) = (mean_of(&u, &u), mean_of(&u, &v), mean_of(&v, &v));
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

    /// The last picture as R, G, B at w x h.
    pub fn small_rgb(&self, frame: &Frame, w: usize, h: usize) -> Option<Vec<u8>> {
        let Some((planes, (qw, qh))) = self.quarter.as_ref().filter(|(_, (qw, qh))| w <= *qw && h <= *qh) else { return small_rgb(frame, w, h, false) };
        Some(yuv_to_rgb(&planes.each_ref().map(|p| resize_area(p, *qw, *qh, 1, w, h)), w, h))
    }

    /// Puts what goes behind the person into an I420 picture's own planes, wherever the last one found isn't in front. The person's own pixels aren't touched.
    pub fn lay_behind(&self, frame: &mut Frame, behind: &[Behind; 3]) {
        let (w, h) = (frame.width as usize, frame.height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let data = frame.data_mut();
        let (luma, chroma) = data.split_at_mut(w * h);
        // What the edges are told by, while the planes themselves change
        let mut own = spare_bytes(cw * ch * 2);
        own.copy_from_slice(&chroma[..cw * ch * 2]);
        let (own_u, own_v) = own.split_at(cw * ch);
        for (plane, behind) in chroma[..cw * ch * 2].chunks_exact_mut(cw * ch).zip(&behind[1..]) {
            self.lay_plane(plane, &Places::new((cw, ch)), behind, |y, _, at, [oy, ou, ov]| {
                let (top, below) = (y * 2 * w, (y * 2 + 1).min(h - 1) * w);
                // An odd width's last pixel has no neighbour to its right
                let pairs = |row: usize| luma[row + at.start * 2..(row + at.end * 2).min(row + w)].chunks(2).map(|p| u16::from(p[0]) + u16::from(p[p.len() - 1]));
                oy.iter_mut().zip(pairs(top).zip(pairs(below))).for_each(|(o, (a, b))| *o = f32::from(a + b) / 4.0);
                floats(&own_u[y * cw..][at.clone()], ou);
                floats(&own_v[y * cw..][at], ov);
            });
        }
        self.lay_plane(luma, &Places::new((w, h)), &behind[0], |y, line, at, [oy, ou, ov]| {
            floats(&line[at.clone()], oy);
            doubled(&own_u[y / 2 * cw..][..cw], at.start, ou);
            doubled(&own_v[y / 2 * cw..][..cw], at.start, ov);
        });
        keep_bytes(own);
    }

    /// `lay_behind` for one plane; `colours` gives a stretch of a row's Y, U and V, told what the plane has in that row.
    fn lay_plane(&self, plane: &mut [u8], places: &Places, behind: &Behind, colours: impl Fn(usize, &[u8], Range<usize>, [&mut [f32]; 3]) + Sync) {
        let (w, _) = places.size;
        over_bands(plane, w, |first, part| {
            let mut rows = match behind {
                Behind::Small(small) => BehindRows::Small(small.rows()),
                Behind::Whole(plane) => BehindRows::Whole(plane, w, 0),
            };
            let (mut room, mut edge) = (vec![0; w], EdgeRow::new(w));
            for (y, line) in (first..).zip(part.chunks_exact_mut(w)) {
                rows.go_to(y);
                self.along_row(places, y, |piece| match piece {
                    Piece::Person(_) => {}
                    Piece::Room(at) => rows.write(at.start, &mut line[at]),
                    Piece::Edge(run, at) => {
                        rows.write(at.start, &mut room[at.clone()]);
                        colours(y, line, at.clone(), edge.colours(&at));
                        self.edge_shares(places, y, run, &mut edge);
                        mix(&mut line[at.clone()], &room[at.clone()], &edge.share[at]);
                    }
                });
            }
        });
    }

    /// Goes along a row of a plane from left to right.
    fn along_row(&self, places: &Places, y: usize, mut each: impl FnMut(Piece)) {
        for run in &self.runs[place(y, places.size.1, HEIGHT) as usize] {
            let pixels = places.starts[run.from]..places.starts[run.to];
            each(match run.all {
                _ if pixels.is_empty() => continue,
                Some(true) => Piece::Person(pixels),
                Some(false) => Piece::Room(pixels),
                None => Piece::Edge(*run, pixels),
            });
        }
    }

    /// How much person each pixel of a run along the edge is, by its colours in `edge`.
    fn edge_shares(&self, places: &Places, y: usize, run: Run, edge: &mut EdgeRow) {
        let at = place(y, places.size.1, HEIGHT);
        let row = at as usize;
        let rows = [row.saturating_sub(1), row.min(HEIGHT - 1)].map(|r| &self.lines[r * WIDTH..][..WIDTH]);
        shares(rows, at.fract(), run, places, edge);
    }

    /// How much of each pixel is person (0 to 255) in the last picture at any size, given its own colours there.
    pub fn share(&self, picture: Yuv) -> Vec<u8> {
        let ((ys, us, vs), (w, h), (cw, _)) = (picture.planes, picture.size, picture.chroma);
        let mut out = spare_bytes(w * h);
        let places = Places::new((w, h));
        over_bands(&mut out, w, |first, part| {
            let mut edge = EdgeRow::new(w);
            for (y, line) in (first..).zip(part.chunks_exact_mut(w)) {
                self.along_row(&places, y, |piece| match piece {
                    Piece::Person(at) => line[at].fill(255),
                    Piece::Room(at) => line[at].fill(0),
                    Piece::Edge(run, at) => {
                        let [oy, ou, ov] = edge.colours(&at);
                        floats(&ys[y * w..][at.clone()], oy);
                        for (from, to) in [(us, ou), (vs, ov)] {
                            if cw == w {
                                floats(&from[y * cw..][at.clone()], to);
                            } else {
                                doubled(&from[y / 2 * cw..][..cw], at.start, to);
                            }
                        }
                        self.edge_shares(&places, y, run, &mut edge);
                        line[at.clone()].copy_from_slice(&edge.share[at]);
                    }
                });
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

avx2_too! {
    /// The sum of the 9 x 9 pixels around each one; past the picture's edge its last pixels again, or nothing.
    fn nine(of: &[f32], repeat: bool) -> Plane {
        let mut across = vec![0.0; (HEIGHT + 8) * WIDTH];
        let mut wide = [0.0f32; WIDTH + 8];
        let mut three = [0.0f32; WIDTH + 6];
        for (line, own) in across[4 * WIDTH..].as_chunks_mut::<WIDTH>().0.iter_mut().zip(of.as_chunks::<WIDTH>().0) {
            wide[4..WIDTH + 4].copy_from_slice(own);
            if repeat {
                wide[..4].fill(own[0]);
                wide[WIDTH + 4..].fill(own[WIDTH - 1]);
            }
            for i in 0..WIDTH + 6 {
                three[i] = wide[i] + wide[i + 1] + wide[i + 2];
            }
            for i in 0..WIDTH {
                line[i] = three[i] + three[i + 3] + three[i + 6];
            }
        }
        if repeat {
            for row in 0..4 {
                across.copy_within(4 * WIDTH..5 * WIDTH, row * WIDTH);
                across.copy_within((HEIGHT + 3) * WIDTH..(HEIGHT + 4) * WIDTH, (HEIGHT + 4 + row) * WIDTH);
            }
        }
        // Threes of rows, then threes of those, in the same memory: a sum only needs rows below it
        for (apart, rows) in [(1, HEIGHT + 6), (3, HEIGHT)] {
            for row in 0..rows {
                let (own, below) = across[row * WIDTH..].split_at_mut(WIDTH);
                let (one, two) = (&below[(apart - 1) * WIDTH..][..WIDTH], &below[(2 * apart - 1) * WIDTH..][..WIDTH]);
                for ((o, a), b) in own.iter_mut().zip(one).zip(two) {
                    *o += a + b;
                }
            }
        }
        across.truncate(PIXELS);
        across
    }
}

avx2_too! {
    /// The mean of a times b over the 9 x 9 pixels around each one.
    fn mean_of(a: &[f32], b: &[f32]) -> Plane {
        let mut sums = nine(&a.iter().zip(b).map(|(a, b)| a * b).collect::<Plane>(), true);
        sums.iter_mut().for_each(|v| *v /= 81.0);
        sums
    }
}

fn mean(a: &[f32]) -> Plane {
    let mut sums = nine(a, true);
    sums.iter_mut().for_each(|v| *v /= 81.0);
    sums
}

#[cfg(test)]
#[path = "person_cut_tests.rs"]
mod tests;
