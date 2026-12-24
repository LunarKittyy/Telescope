//! The person cut out of a picture on the processor, step for step what media's person.wgsl does on the graphics card: person_net says where the person is at 256 x 144 (144 x 256 in a tall picture), and there the cutout is turned into straight lines of the picture's own Y, U and V, which draw its edge at any size.

use crate::frame::{Frame, PersonCut};
use crate::image::{keep_bytes, over_bands, resize_area, resize_linear_fixed, small_rgb, small_yuv, spare_bytes, yuv_to_rgb, Enlarged, EnlargedRows};
use crate::avx2_too;
use std::ops::Range;
use crate::person_net::{grid, Runner, HEIGHT, WIDTH};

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
const LEVEL: f32 = 3e-5;
/// How often the lines put the mask itself right before the ones that draw the edge.
const ROUNDS: usize = 2;
/// How sure the lines have to be before any of a pixel of the small mask shows, and from where on all of it does.
const PUT_RIGHT: (f32, f32) = (0.15, 0.85);
/// How much of the mask the colours have to explain to put it right, and to draw the edge: with less the mask's own outline is drawn.
const EXPLAINS_MASK: (f32, f32) = (0.1, 0.4);
const EXPLAINS_EDGE: (f32, f32) = (0.5, 0.9);
/// The mask's own outline goes from nothing to all over this much of the mask, around a half.
const OUTLINE: f32 = 0.25;
/// From here the inside of a person begins, where bright strands or a pattern never let the room through, and here it's reached.
const INSIDE: (f32, f32) = (0.6, 0.95);
/// Chroma counts this much more than luma in what makes an edge.
const COLOUR: f32 = 2.0;
const WEIGHS: [f32; 3] = [1.0, COLOUR, COLOUR];

/// The model's word up to the first is room and from the second on a person: half sure is what lets a room shine through.
const DECIDED: (f32, f32) = (0.3, 0.7);
/// An answer this certain is of a picture the right way up.
const FINE: f32 = 0.9;
/// How much more certain another way up has to be. Going back to upright takes none.
const LEAD: f32 = 0.1;
/// How long the ways up are left alone after none of the others was better.
const REST_NS: u64 = 1_000_000_000;

/// Up to this much person in a pixel the wall's colour is taken out of it more and more: with next to nobody in it, that would only be the room's own pattern.
const HALF: f32 = 0.5;
/// How far past the person's own colour taking the wall out may go, in levels.
const PAST: f32 = 2.0;

/// Loose hairs are looked for this many pixels of the small mask away from the person,
const HAIR_REACH: usize = 5;
/// where the wall varies by less than the first (levels, none are looked for from the second on), so its own pattern doesn't pass for hair,
const EVEN: (f32, f32) = (2.5, 3.5);
/// (one pixel counts for at most this much of that, or a hair would make its own wall uneven while a fine pattern all over would pass)
const UNEVEN_MOST: f32 = 5.0;
/// and is this far from the person's colour.
const STANDS_OUT: (f32, f32) = (25.0, 50.0);
/// How much nearer to the person's colour than its surroundings a pixel is where a hair begins to show, and where all of it does.
const HAIR: (f32, f32) = (0.2, 0.6);

type Plane = Vec<f32>;

/// Which way up the model gets a stream's pictures. It only knows people who are upright, and someone lying down or a turned phone's picture gives it a patchy answer, so while it isn't certain it gets a picture another way up now and then, in place of a normal run.
#[derive(Clone, Debug, Default)]
pub struct WayUp {
    /// Quarter turns anticlockwise that stand the person up.
    way: u8,
    certain: f32,
    /// How many others were tried since the last rest, and whether it's time for the next one.
    tried: u8,
    ready: bool,
    rested: Option<u64>,
}

impl WayUp {
    /// The way up to go by.
    pub fn way(&self) -> u8 {
        self.way
    }

    /// The way up the next run takes: way(), or another one to see if it is better.
    pub fn next(&self, now_ns: u64) -> u8 {
        let resting = self.rested.is_some_and(|at| now_ns.abs_diff(at) < REST_NS);
        if self.ready && !resting && self.certain < FINE { (self.way + [1, 3, 2][usize::from(self.tried)]) % 4 } else { self.way }
    }

    /// Told how certain a run was. Whether its answer is the one to use.
    pub fn heard(&mut self, way: u8, certain: f32, now_ns: u64) -> bool {
        if way == self.way {
            (self.certain, self.ready) = (certain, true);
            return true;
        }
        self.ready = false;
        let better = certain >= self.certain + if way == 0 { 0.0 } else { LEAD };
        if better {
            *self = WayUp { way, certain, ..WayUp::default() };
        } else {
            self.tried = (self.tried + 1) % 3;
            if self.tried == 0 {
                self.rested = Some(now_ns);
            }
        }
        better
    }
}

avx2_too! {
    /// How certain the model is of its own answer, 0 to 1: what is plainly a person of all that might be one. Next to nothing in the picture counts as uncertain.
    pub fn certainty(sure: &[u8]) -> f32 {
        let (mut plain, mut all) = (0u32, 0u32);
        for v in sure {
            all += u32::from(*v);
            plain += if *v >= 230 { u32::from(*v) } else { 0 };
        }
        plain as f32 / (all as f32 + 80.0 * 255.0)
    }
}

/// A picture with C values a pixel, turned by quarter turns anticlockwise.
fn turned<const C: usize>(picture: Vec<u8>, (w, h): (usize, usize), way: u8) -> Vec<u8> {
    let from = picture.as_chunks::<C>().0;
    let mut out = vec![0; picture.len()];
    let to = out.as_chunks_mut::<C>().0;
    match way {
        0 => return picture,
        2 => to.iter_mut().zip(from.iter().rev()).for_each(|(o, p)| *o = *p),
        _ => for (i, line) in to.chunks_exact_mut(h).enumerate() {
            // A row of the new picture is a column of the old one, the right one first or the left one from below
            let x = if way == 1 { w - 1 - i } else { i };
            let column = from[x..].iter().step_by(w);
            if way == 1 { line.iter_mut().zip(column).for_each(|(o, p)| *o = *p) } else { line.iter_mut().rev().zip(column).for_each(|(o, p)| *o = *p) }
        },
    }
    out
}

/// Finds and cuts out the person in one stream's pictures, one after the other.
#[derive(Default)]
pub struct PersonFinder {
    runner: Runner,
    way_up: WayUp,
    /// The size the pictures are looked at in (person_net::grid).
    grid: (usize, usize),
    /// Y, U and V at the model's size and the mask, of this picture and the one before.
    now: ([Vec<u8>; 3], Plane),
    last: ([Vec<u8>; 3], Plane),
    at: Option<(u64, (u32, u32), PersonCut)>,
    /// What the model last said, and for how many pictures that has been used.
    sure: Vec<u8>,
    used: u32,
    /// The last picture at a quarter of its size, for a blur to start from.
    quarter: Option<([Vec<u8>; 3], (usize, usize))>,
    /// What the edge is drawn from: how much of a pixel is person as a line of Y, U and V (0 to 1 each) and an offset, how far that line is to be trusted, and the mask.
    edges: Vec<[f32; 6]>,
    /// The colours next to the edge, for each of Y, U and V: the wall's, the person's (levels) and how far the wall's is known.
    colours: [Vec<[f32; 3]>; 3],
    /// What loose hairs are drawn from: how much nearer to the person's colour than what is around it a pixel is, as a line of its Y, U and V (levels) and an offset, and how far to go by that.
    hairs: Vec<[f32; 5]>,
    /// The mask put right by the colours, for a blur that leaves the person out.
    person: Plane,
    /// Which pixels between four lines are all person, all room or in between, in runs along each row of them.
    runs: Vec<Vec<Run>>,
}

/// What can be in a gap between lines.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Holds {
    Room,
    /// The room and maybe a loose hair.
    Hair,
    Edge,
    Person,
}

/// Neighbouring gaps between lines, from `from` up to `to`, that hold the same.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Run {
    from: usize,
    to: usize,
    holds: Holds,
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
    /// How many lines there are across and down.
    grid: (usize, usize),
    along: Vec<f32>,
    starts: Vec<usize>,
}

fn place(i: usize, n: usize, lines: usize) -> f32 {
    (i as f32 + 0.5) * lines as f32 / n as f32 + 0.5
}

impl Places {
    fn new((w, h): (usize, usize), grid: (usize, usize)) -> Places {
        let mut starts = vec![w; grid.0 + 2];
        (0..w).rev().for_each(|x| starts[place(x, w, grid.0) as usize] = x);
        // A picture narrower than the lines leaves gaps with no pixel in them
        (0..=grid.0).rev().for_each(|gap| starts[gap] = starts[gap].min(starts[gap + 1]));
        Places { size: (w, h), grid, along: (0..w + LANES).map(|x| place(x, w, grid.0).fract()).collect(), starts }
    }
}

/// A stretch of a row.
enum Piece {
    Person(Range<usize>),
    Room(Range<usize>),
    /// Along the person's edge or where hairs may be, as gaps between lines and as pixels.
    Edge(Run, Range<usize>),
}

/// How many pixels along the edge are worked out together.
const LANES: usize = 8;

/// A row's pixels along the edge: their colours, what their edge is drawn from and how much of each is person. A little longer than the row, so the last pixels go together too.
struct EdgeRow {
    colours: [Plane; 3],
    edges: [Plane; 6],
    hairs: [Plane; 5],
    /// The wall's colour, the person's and how far the wall's is known, for the plane in hand.
    beside: [Plane; 3],
    share: Vec<u8>,
}

impl EdgeRow {
    fn new(w: usize) -> EdgeRow {
        EdgeRow { colours: std::array::from_fn(|_| vec![0.0; w + LANES]), edges: std::array::from_fn(|_| vec![0.0; w + LANES]), hairs: std::array::from_fn(|_| vec![0.0; w + LANES]), beside: std::array::from_fn(|_| vec![0.0; w + LANES]), share: vec![0; w + LANES] }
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
    /// What is between two rows of the small picture's values, for every pixel of a run of gaps.
    fn drawn_up<const N: usize>(rows: [&[[f32; N]]; 2], down: f32, run: Run, places: &Places, to: &mut [Plane; N]) {
        let between = |i: usize| -> [f32; N] { std::array::from_fn(|k| rows[0][i][k] + (rows[1][i][k] - rows[0][i][k]) * down) };
        let mut after = between(run.from.saturating_sub(1));
        for gap in run.from..run.to {
            let before = after;
            after = between(gap.min(places.grid.0 - 1));
            for at in (places.starts[gap]..places.starts[gap + 1]).step_by(LANES) {
                // Copied, so the compiler sees that nothing overlaps and does all of them together
                let along: [f32; LANES] = *places.along[at..].first_chunk().unwrap();
                for ((line, before), after) in to.iter_mut().zip(before).zip(after) {
                    let by = after - before;
                    *line[at..].first_chunk_mut().unwrap() = std::array::from_fn::<f32, LANES, _>(|i| before + by * along[i]);
                }
            }
        }
    }
}

avx2_too! {
    /// How much person each pixel is: by its colour where the line can be trusted, by the mask's outline where it can't, and all of it well inside.
    fn shares(all: Range<usize>, edge: &mut EdgeRow) {
        let [a, b, c, d, trust, mask] = edge.edges.each_ref().map(|l| &l[all.clone()]);
        let [y, u, v] = edge.colours.each_ref().map(|l| &l[all.clone()]);
        let [ha, hb, hc, hd, near] = edge.hairs.each_ref().map(|l| &l[all.clone()]);
        let share = &mut edge.share[all];
        let n = share.len();
        let (ha, hb, hc, hd, near) = (&ha[..n], &hb[..n], &hc[..n], &hd[..n], &near[..n]);
        let (a, b, c, d, y, u, v, trust, mask) = (&a[..n], &b[..n], &c[..n], &d[..n], &y[..n], &u[..n], &v[..n], &trust[..n], &mask[..n]);
        for i in 0..n {
            let by_colour = (d[i] + (a[i] * y[i] + b[i] * u[i] + c[i] * v[i]) / 255.0).clamp(0.0, 1.0);
            let outline = ((mask[i] - 0.5) / OUTLINE + 0.5).clamp(0.0, 1.0);
            let drawn = outline + (by_colour - outline) * trust[i];
            let hair = hair([ha[i], hb[i], hc[i], hd[i]], [y[i], u[i], v[i]], near[i]);
            share[i] = byte(drawn.max(smooth(mask[i], INSIDE)).max(hair) * 255.0);
        }
    }
}

avx2_too! {
    /// `shares` where only a loose hair can be.
    fn hair_shares(all: Range<usize>, edge: &mut EdgeRow) {
        let [a, b, c, d, near] = edge.hairs.each_ref().map(|l| &l[all.clone()]);
        let [y, u, v] = edge.colours.each_ref().map(|l| &l[all.clone()]);
        let share = &mut edge.share[all];
        let n = share.len();
        let (a, b, c, d, y, u, v, near) = (&a[..n], &b[..n], &c[..n], &d[..n], &y[..n], &u[..n], &v[..n], &near[..n]);
        for i in 0..n {
            share[i] = byte(hair([a[i], b[i], c[i], d[i]], [y[i], u[i], v[i]], near[i]) * 255.0);
        }
    }
}

/// How much of a loose hair is in a pixel of this colour.
#[inline(always)]
fn hair([a, b, c, d]: [f32; 4], [y, u, v]: [f32; 3], near: f32) -> f32 {
    (d + a * y + b * u + c * v).clamp(0.0, 1.0) * near
}

/// A value from 0 to 255 rounded: a float this big has no room for a fraction, and unlike a cast this is done for eight at a time.
#[inline(always)]
fn byte(v: f32) -> u8 {
    (v + 8_388_608.0).to_bits() as u8
}

/// From 0 to 1 between the two, softly.
#[inline(always)]
fn smooth(v: f32, (from, to): (f32, f32)) -> f32 {
    let v = ((v - from) / (to - from)).clamp(0.0, 1.0);
    v * v * (3.0 - 2.0 * v)
}

avx2_too! {
    /// The line's own pixels over the room's by how much person each is, with the wall that was behind the person taken out of the ones that are half and half.
    fn mix(line: &mut [u8], room: &[u8], edge: &EdgeRow, at: Range<usize>) {
        let [wall, person, known] = edge.beside.each_ref().map(|p| &p[at.clone()]);
        let share = &edge.share[at];
        let n = line.len();
        let (room, share, wall, person, known) = (&room[..n], &share[..n], &wall[..n], &person[..n], &known[..n]);
        for i in 0..n {
            let (own, part) = (f32::from(line[i]), f32::from(share[i]) / 255.0);
            let kept = own * part + f32::from(room[i]) * (1.0 - part);
            line[i] = byte((kept + off_the_wall(own, part, wall[i], person[i], known[i])).clamp(0.0, 255.0));
        }
    }
}

/// What taking the wall out of a pixel changes: a half pixel of hair in front of a white wall is half white, and that white doesn't belong in front of anything else. It goes towards the person's own colour near by and hardly past it, so a wrong idea of the wall can't tint anybody.
#[inline(always)]
fn off_the_wall(own: f32, part: f32, wall: f32, person: f32, known: f32) -> f32 {
    let by = (own - wall) * (1.0 - part) * smooth(part, (0.0, HALF)) * known;
    let to = person - own;
    let (low, high) = (to.min(0.0) - PAST, to.max(0.0) + PAST);
    // Not clamp, whose check that low is below high keeps this from being done for eight at a time
    by.max(low).min(high)
}

impl PersonFinder {
    /// Finds the person in this picture. False when it's one that can't be read. `effort` is FrameContext's: with it raised the model looks at fewer pictures, while the cutout still follows the edges of every one with less work.
    pub fn find(&mut self, frame: &Frame, cut: &PersonCut, effort: u8) -> bool {
        let quarter = (frame.width as usize / 4, frame.height as usize / 4);
        let (gw, gh) = grid(frame.width as usize, frame.height as usize);
        // One read of a big picture is enough for the model and the blur both
        self.quarter = if quarter.0 >= gw && quarter.1 >= gh { small_yuv(frame, quarter.0, quarter.1).map(|planes| (planes, quarter)) } else { None };
        let small = match &self.quarter {
            Some((planes, (w, h))) => Some(planes.each_ref().map(|p| if *w < 2 * gw { resize_linear_fixed(p, *w, *h, 1, gw, gh) } else { resize_area(p, *w, *h, 1, gw, gh) })),
            None => small_yuv(frame, gw, gh),
        };
        let Some(small) = small else { return false };
        self.grid = (gw, gh);
        std::mem::swap(&mut self.now, &mut self.last);
        self.now.0 = small;
        let size = (frame.width, frame.height);
        let before = self.at.replace((frame.time_ns, size, *cut));
        if before.is_some_and(|(_, of, _)| of != size) {
            self.way_up = WayUp::default();
        }
        let follows = before.is_some_and(|(at, of, _)| of == size && frame.time_ns.checked_sub(at).is_some_and(|age| age < FOLLOWS_NS));
        let moved = follows.then(|| self.moved());
        self.used += 1;
        if self.used < STILL_FRAMES && before.is_some_and(|(.., by)| by == *cut) && moved.as_ref().is_some_and(|m| m.iter().all(|m| *m < STILL)) {
            self.now.1.clone_from(&self.last.1);
            return true;
        }
        let calm = moved.as_ref().is_some_and(|m| (m.iter().filter(|m| **m >= MOVED).count() as f32) < CALM * PIXELS as f32);
        if !follows || self.used > u32::from(effort.max(u8::from(calm))) {
            self.look(frame.time_ns, follows);
            self.used = 0;
        }
        self.now.1 = firm(&self.sure, self.grid.0);
        if let Some(moved) = moved {
            self.carry_over(&moved);
        }
        self.person = decided(&self.now.1);
        self.fit(cut, effort > 0);
        self.sort_runs();
        true
    }

    /// Runs the model, the person stood up for it. A look at another way up that isn't better leaves the last answer, so the first picture gets none.
    fn look(&mut self, now_ns: u64, follows: bool) {
        let way = if follows { self.way_up.next(now_ns) } else { self.way_up.way() };
        let (w, h) = self.grid;
        let stood = if way % 2 == 1 { (h, w) } else { (w, h) };
        let sure = self.runner.run(&turned::<3>(colours(&self.now.0), (w, h), way), stood);
        if self.way_up.heard(way, certainty(&sure), now_ns) {
            self.sure = turned::<1>(sure, stood, (4 - way) % 4);
        }
    }

    /// By how many levels each pixel and its neighbours changed since the last picture, on average.
    fn moved(&self) -> Plane {
        let ([y, u, v], [ly, lu, lv]) = (&self.now.0, &self.last.0);
        let luma = y.iter().zip(ly).map(|(a, b)| a.abs_diff(*b));
        let colour = u.iter().zip(lu).zip(v.iter().zip(lv)).map(|((a, b), (c, d))| a.abs_diff(*b).max(c.abs_diff(*d)));
        let own: Plane = luma.zip(colour).map(|(y, c)| f32::from(y).max(2.0 * f32::from(c))).collect();
        let mut out = vec![0.0; PIXELS];
        let (w, h) = self.grid;
        let mut three = vec![0.0; w + 2];
        for (row, line) in out.chunks_exact_mut(w).enumerate() {
            let [above, at, below] = [row.saturating_sub(1), row, (row + 1).min(h - 1)].map(|r| &own[r * w..][..w]);
            for ((o, a), (b, c)) in three[1..=w].iter_mut().zip(above).zip(at.iter().zip(below)) {
                *o = a + b + c;
            }
            (three[0], three[w + 1]) = (three[1], three[w]);
            for ((o, a), (b, c)) in line.iter_mut().zip(&three).zip(three[1..].iter().zip(&three[2..])) {
                *o = (a + b + c) / 9.0;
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

    /// Puts the mask right by the picture's own edges, and leaves what the edge is drawn from at full size. With `less` that's one round and no loose hairs.
    fn fit(&mut self, cut: &PersonCut, less: bool) {
        let w = self.grid.0;
        let guide = Guide::new(&self.now.0, w);
        for _ in 0..if less { 1 } else { ROUNDS } {
            let lines = guide.fitted(&self.person, w);
            guide.put_right(&mut self.person, &lines, w);
        }
        let m = pulled_in(&self.person, w, cut.pull_in);
        let lines = guide.fitted(&m, w);
        let soft = (cut.soft > 0.0).then(|| mean(&mean(&m, w), w));
        let steep = 1.0 / (cut.ramp.1 - cut.ramp.0);
        let (inner, outer) = range_near(&m, w);
        self.colours_beside(&inner, if less { 0.0 } else { sharpness(cut.soft) });
        self.edges.clear();
        self.edges.extend((0..PIXELS).map(|i| {
            // Away from the mask's own edge a bright or dark thing in the room would pass for a bit of the person
            let edge = if outer[i] <= 0.05 || inner[i] >= 0.95 {
                [0.0, 0.0, 0.0, inner[i].round(), 1.0, inner[i].round()]
            } else {
                let [y, u, v, _] = lines.of.each_ref().map(|l| l[i] * steep);
                // What the line misses of the mask at this size, it misses at any
                let level = m[i] - (0..3).map(|k| lines.of[k][i] * guide.own[k][i]).sum::<f32>();
                [y, u * COLOUR, v * COLOUR, (level - cut.ramp.0) * steep, smooth(lines.explained[i], EXPLAINS_EDGE), m[i]]
            };
            match &soft {
                None => edge,
                Some(soft) => softened(edge, soft[i], cut.soft),
            }
        }));
    }

    /// The wall's colour carried in under the edge and the person's carried out over it, and loose hairs, which show by `sharp`.
    fn colours_beside(&mut self, inner: &[f32], sharp: f32) {
        let w = self.grid.0;
        let (_, outer) = range_near(&self.person, w);
        let small = self.now.0.each_ref().map(|p| {
            let mut own = vec![0.0; PIXELS];
            floats(p, &mut own);
            own
        });
        let outside: Plane = outer.iter().map(|m| (1.0 - m * 20.0).max(0.0)).collect();
        let (wall, known) = carried(&small, outside.clone(), w);
        let (mut person, found) = carried(&small, inner.iter().map(|m| (m * 20.0 - 19.0).max(0.0)).collect(), w);
        // Nobody sure anywhere near: the picture's own colour, which changes nothing
        person.iter_mut().zip(&small).for_each(|(p, own)| p.iter_mut().zip(own).zip(&found).filter(|(_, found)| **found < 0.05).for_each(|((p, own), _)| *p = *own));
        for (colours, (wall, person)) in self.colours.iter_mut().zip(wall.iter().zip(&person)) {
            colours.clear();
            colours.extend(wall.iter().zip(person).zip(&known).map(|((wall, person), known)| [*wall, *person, *known]));
        }
        self.hairs.clear();
        if sharp <= 0.0 {
            return self.hairs.resize(PIXELS, [0.0; 5]);
        }
        // How the wall varies around
        let ([varies], _) = carried(&[unevenness(&small, &wall)], outside, w);
        let far = least(&self.person.iter().map(|m| f32::from(u8::from(*m <= 0.5))).collect::<Plane>(), w, HAIR_REACH);
        self.hairs.extend((0..PIXELS).map(|i| {
            if far[i] > 0.0 || varies[i] >= EVEN.1 * EVEN.1 {
                return [0.0; 5];
            }
            let to: [f32; 3] = std::array::from_fn(|k| (person[k][i] - wall[k][i]) * WEIGHS[k]);
            let apart = to.iter().map(|d| d * d).sum::<f32>();
            let near = (1.0 - smooth(varies[i].sqrt(), EVEN)) * smooth(apart.sqrt(), STANDS_OUT) * known[i] * found[i] * sharp;
            if near <= 0.0 {
                return [0.0; 5];
            }
            let line: [f32; 3] = std::array::from_fn(|k| to[k] * WEIGHS[k] / apart / (HAIR.1 - HAIR.0));
            let level = (0..3).map(|k| line[k] * mean_near(&small[k], i, w)).sum::<f32>() + HAIR.0 / (HAIR.1 - HAIR.0);
            [line[0], line[1], line[2], -level, near]
        }));
    }

    /// Sorts the gaps between the lines, so only the pixels along an edge are worked out one by one.
    fn sort_runs(&mut self) {
        // Which of these each point says of the pixels around it, whatever their colour
        const NOBODY: u8 = 1;
        const ALL_PERSON: u8 = 2;
        const NO_HAIR: u8 = 4;
        let says: Vec<u8> = self.edges.iter().zip(&self.hairs).map(|(&[a, b, c, level, trust, mask], hair)| {
            let (low, high) = [a, b, c].iter().fold((level, level), |(low, high), s| (low + s.min(0.0), high + s.max(0.0)));
            let outline = (mask - 0.5) / OUTLINE + 0.5;
            let (low, high) = if trust >= 1.0 { (low, high) } else { (low.min(outline), high.max(outline)) };
            let (nobody, person) = (high <= 0.0 && mask <= INSIDE.0, low >= 1.0 || mask >= INSIDE.1);
            u8::from(nobody) * NOBODY + u8::from(person) * ALL_PERSON + u8::from(hair[4] <= 0.0) * NO_HAIR
        }).collect();
        let (w, h) = self.grid;
        self.runs.resize_with(h + 1, Vec::new);
        for (row, runs) in self.runs.iter_mut().enumerate() {
            runs.clear();
            let [above, below] = [row.saturating_sub(1), row.min(h - 1)].map(|r| &says[r * w..][..w]);
            for gap in 0..=w {
                let (left, right) = (gap.saturating_sub(1), gap.min(w - 1));
                let all = above[left] & above[right] & below[left] & below[right];
                let holds = if all & NOBODY != 0 {
                    if all & NO_HAIR != 0 { Holds::Room } else { Holds::Hair }
                } else if all & ALL_PERSON != 0 {
                    Holds::Person
                } else {
                    Holds::Edge
                };
                match runs.last_mut().filter(|r| r.holds == holds) {
                    Some(run) => run.to = gap + 1,
                    None => runs.push(Run { from: gap, to: gap + 1, holds }),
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
        for (which, (plane, behind)) in chroma[..cw * ch * 2].chunks_exact_mut(cw * ch).zip(&behind[1..]).enumerate() {
            self.lay_plane(plane, which + 1, &Places::new((cw, ch), self.grid), behind, |y, _, at, [oy, ou, ov]| {
                let (top, below) = (y * 2 * w, (y * 2 + 1).min(h - 1) * w);
                // An odd width's last pixel has no neighbour to its right
                let pairs = |row: usize| luma[row + at.start * 2..(row + at.end * 2).min(row + w)].chunks(2).map(|p| u16::from(p[0]) + u16::from(p[p.len() - 1]));
                oy.iter_mut().zip(pairs(top).zip(pairs(below))).for_each(|(o, (a, b))| *o = f32::from(a + b) / 4.0);
                floats(&own_u[y * cw..][at.clone()], ou);
                floats(&own_v[y * cw..][at], ov);
            });
        }
        self.lay_plane(luma, 0, &Places::new((w, h), self.grid), &behind[0], |y, line, at, [oy, ou, ov]| {
            floats(&line[at.clone()], oy);
            doubled(&own_u[y / 2 * cw..][..cw], at.start, ou);
            doubled(&own_v[y / 2 * cw..][..cw], at.start, ov);
        });
        keep_bytes(own);
    }

    /// `lay_behind` for one plane, the `which`th; `colours` gives a stretch of a row's Y, U and V, told what the plane has in that row.
    fn lay_plane(&self, plane: &mut [u8], which: usize, places: &Places, behind: &Behind, colours: impl Fn(usize, &[u8], Range<usize>, [&mut [f32]; 3]) + Sync) {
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
                        colours(y, line, at.clone(), edge.colours(&at));
                        self.edge_shares(places, y, run, &mut edge);
                        if run.holds == Holds::Hair && edge.share[at.clone()].iter().all(|s| *s == 0) {
                            return rows.write(at.start, &mut line[at]);
                        }
                        rows.write(at.start, &mut room[at.clone()]);
                        let rows = self.rows_at(places, y);
                        drawn_up(rows.map(|r| &self.colours[which][r]), place(y, places.size.1, places.grid.1).fract(), run, places, &mut edge.beside);
                        mix(&mut line[at.clone()], &room[at.clone()], &edge, at);
                    }
                });
            }
        });
    }

    /// Goes along a row of a plane from left to right.
    fn along_row(&self, places: &Places, y: usize, mut each: impl FnMut(Piece)) {
        for run in &self.runs[place(y, places.size.1, places.grid.1) as usize] {
            let pixels = places.starts[run.from]..places.starts[run.to];
            each(match run.holds {
                _ if pixels.is_empty() => continue,
                Holds::Person => Piece::Person(pixels),
                Holds::Room => Piece::Room(pixels),
                Holds::Hair | Holds::Edge => Piece::Edge(*run, pixels),
            });
        }
    }

    /// The two rows of the small picture a plane's row is between.
    fn rows_at(&self, places: &Places, y: usize) -> [Range<usize>; 2] {
        let (w, h) = places.grid;
        let row = place(y, places.size.1, h) as usize;
        [row.saturating_sub(1), row.min(h - 1)].map(|r| r * w..(r + 1) * w)
    }

    /// How much person each pixel of a run along the edge is, by its colours in `edge`.
    fn edge_shares(&self, places: &Places, y: usize, run: Run, edge: &mut EdgeRow) {
        let (rows, down) = (self.rows_at(places, y), place(y, places.size.1, places.grid.1).fract());
        let (pixels, hairs) = (places.starts[run.from]..places.starts[run.to], rows.clone().map(|r| &self.hairs[r]));
        if hairs.iter().any(|row| row[run.from.saturating_sub(1)..run.to.min(places.grid.0)].iter().any(|h| h[4] > 0.0)) {
            drawn_up(hairs, down, run, places, &mut edge.hairs);
        } else {
            edge.hairs[4][pixels.clone()].fill(0.0);
        }
        if run.holds == Holds::Hair {
            return hair_shares(pixels, edge);
        }
        drawn_up(rows.map(|r| &self.edges[r]), down, run, places, &mut edge.edges);
        shares(pixels, edge);
    }

    /// How much of each pixel is person (0 to 255) in the last picture at any size, given its own colours there.
    pub fn share(&self, picture: Yuv) -> Vec<u8> {
        let ((ys, us, vs), (w, h), (cw, _)) = (picture.planes, picture.size, picture.chroma);
        let mut out = spare_bytes(w * h);
        let places = Places::new((w, h), self.grid);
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

    /// How far to leave each pixel of the small picture out of a blur of the room, 0 to 255, and its size: a third of a person in it is already too much.
    pub fn person(&self) -> (Vec<u8>, (usize, usize)) {
        (self.person.iter().map(|m| ((m * 3.0).min(1.0) * 255.0 + 0.5) as u8).collect(), self.grid)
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
fn firm(sure: &[u8], w: usize) -> Plane {
    let marked = |least: u8| sure.iter().map(|&v| f32::from(u8::from(v >= least))).collect::<Plane>();
    // Twice nine across reaches eight pixels each way
    let near = nine(&nine(&marked(200), None, w, 1.0, false), None, w, 1.0, false);
    let some = nine(&marked(40), None, w, 1.0, false);
    sure.iter().zip(near.iter().zip(&some)).map(|(&v, (&near, &some))| match v {
        0..20 => 0.0,
        40.. if near > 0.0 && some / 81.0 >= 0.85 => 1.0,
        _ => f32::from(v) / 255.0,
    }).collect()
}

/// The small picture's colours where `known` is over 0 carried to where it isn't, from the five by five around and where that has nothing from five by five blocks of four by four, and how far that got.
fn carried<const N: usize>(of: &[Plane; N], known: Plane, w: usize) -> ([Plane; N], Plane) {
    let h = known.len() / w;
    let known_far = scaled_up(&five(&fourth(&known, w), w / 4), w, h);
    let near = five(&known, w);
    let mut all = vec![0.0; known.len()];
    let carried = of.each_ref().map(|p| {
        let own: Plane = p.iter().zip(&known).map(|(v, k)| v * k).collect();
        let mut out = five(&own, w);
        joined(&mut out, &near, &scaled_up(&five(&fourth(&own, w), w / 4), w, h), &known_far, &mut all);
        out
    });
    (carried, all)
}

avx2_too! {
    /// A picture of the four by four blocks at the small picture's size again.
    fn scaled_up(blocks: &[f32], w: usize, h: usize) -> Plane {
        // How far the four pixels between the middles of two blocks are along
        const ALONG: [f32; 4] = [0.125, 0.375, 0.625, 0.875];
        let (bw, bh) = (w / 4, h / 4);
        // A row of blocks with its ends again, and its pixels from two before the picture to two after it
        let (mut row, mut line) = (vec![0.0f32; bw + 2], vec![0.0f32; w + 4]);
        let mut out = vec![0.0f32; w * h];
        for (y, out) in out.chunks_exact_mut(w).enumerate() {
            let (at, down) = ((y + 2) / 4, ALONG[(y + 2) % 4]);
            let [above, below] = [at.saturating_sub(1), at.min(bh - 1)].map(|r| &blocks[r * bw..][..bw]);
            for ((o, a), b) in row[1..=bw].iter_mut().zip(above).zip(below) {
                *o = a + (b - a) * down;
            }
            (row[0], row[bw + 1]) = (row[1], row[bw]);
            for (four, (a, b)) in line.as_chunks_mut::<4>().0.iter_mut().zip(row.iter().zip(&row[1..])) {
                for (o, along) in four.iter_mut().zip(ALONG) {
                    *o = a + (b - a) * along;
                }
            }
            out.copy_from_slice(&line[2..w + 2]);
        }
        out
    }
}

avx2_too! {
    /// `carried` for one of the planes: the sums near by, the ones from farther away where there's little of those, and in `all` how much that is.
    fn joined(near: &mut [f32], known: &[f32], far: &[f32], known_far: &[f32], all: &mut [f32]) {
        let n = near.len();
        let (known, far, known_far, all) = (&known[..n], &far[..n], &known_far[..n], &mut all[..n]);
        for i in 0..n {
            let here = (known[i] * 8.0).min(1.0);
            let there = (1.0 - here) * (known_far[i] * 8.0).min(1.0);
            all[i] = here + there;
            near[i] = (near[i] * here / known[i].max(1e-5) + far[i] * there / known_far[i].max(1e-5)) / all[i].max(1e-3);
        }
    }
}

avx2_too! {
    /// The mean of every block of four by four pixels.
    fn fourth(of: &[f32], w: usize) -> Plane {
        let mut out = vec![0.0f32; of.len() / 16];
        let mut sums = vec![0.0f32; w];
        for (line, four) in out.chunks_exact_mut(w / 4).zip(of.chunks_exact(4 * w)) {
            let [a, b, c, d] = [0, 1, 2, 3].map(|r| &four[r * w..][..w]);
            for i in 0..w {
                sums[i] = a[i] + b[i] + c[i] + d[i];
            }
            for (o, s) in line.iter_mut().zip(sums.as_chunks::<4>().0) {
                *o = (s[0] + s[1] + s[2] + s[3]) / 16.0;
            }
        }
        out
    }
}

/// The mean of the three by three pixels around pixel `i`.
fn mean_near(of: &[f32], i: usize, w: usize) -> f32 {
    let (x, y, last) = (i % w, i / w, of.len() / w - 1);
    let row = |y: usize| of[y * w + x.saturating_sub(1)] + of[y * w + x] + of[y * w + (x + 1).min(w - 1)];
    (row(y.saturating_sub(1)) + row(y) + row((y + 1).min(last))) / 9.0
}

avx2_too! {
    /// How far each pixel is from the wall's colour around it, squared.
    fn unevenness(small: &[Plane; 3], wall: &[Plane; 3]) -> Plane {
        let mut out = vec![0.0f32; small[0].len()];
        for k in 0..3 {
            for ((o, a), b) in out.iter_mut().zip(&small[k]).zip(&wall[k]) {
                let off = (a - b) * WEIGHS[k];
                *o += off * off;
            }
        }
        out.iter_mut().for_each(|o| *o = if *o < UNEVEN_MOST * UNEVEN_MOST { *o } else { UNEVEN_MOST * UNEVEN_MOST });
        out
    }
}

avx2_too! {
    /// The mean of the five by five pixels around each one, the picture's last ones again past its edge.
    fn five(of: &[f32], w: usize) -> Plane {
        let h = of.len() / w;
        let mut wide = vec![0.0f32; w + 4];
        let mut across = vec![0.0f32; of.len()];
        for (line, own) in across.chunks_exact_mut(w).zip(of.chunks_exact(w)) {
            wide[2..w + 2].copy_from_slice(own);
            wide[..2].fill(own[0]);
            wide[w + 2..].fill(own[w - 1]);
            let (a, b, c, d, e) = (&wide[..w], &wide[1..][..w], &wide[2..][..w], &wide[3..][..w], &wide[4..][..w]);
            for i in 0..w {
                line[i] = (a[i] + b[i] + c[i] + d[i] + e[i]) / 25.0;
            }
        }
        let mut out = vec![0.0f32; of.len()];
        for (y, line) in out.chunks_exact_mut(w).enumerate() {
            let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|k| &across[(y + k).saturating_sub(2).min(h - 1) * w..][..w]);
            for i in 0..w {
                line[i] = a[i] + b[i] + c[i] + d[i] + e[i];
            }
        }
        out
    }
}

/// How much is left of the outline, the inside and the hairs, which are sharp of their own, on the way to the plain soft mask.
fn sharpness(soft: f32) -> f32 {
    (1.0 - 4.0 * soft).max(0.0)
}

/// What an edge is drawn from, on its way to the plain soft mask by `by`.
fn softened([y, u, v, level, trust, mask]: [f32; 6], soft: f32, by: f32) -> [f32; 6] {
    let [y, u, v, level] = [y, u, v, level].map(|l| l * (1.0 - by));
    let sharp = sharpness(by);
    let kept = if soft >= INSIDE.1 { 1.0 } else { soft.min(INSIDE.0) };
    [y, u, v, level + soft * by, 1.0 - (1.0 - trust) * sharp, kept + (mask - kept) * sharp]
}

/// The small picture ready for the guided filter: around every pixel a mask becomes one line of the picture's Y, U and V.
struct Guide {
    own: [Plane; 3],
    means: [Plane; 3],
    /// The inverse of how the three vary together: its six different numbers, row by row.
    inverse: [Plane; 6],
}

/// A mask as lines of the picture's Y, U and V and an offset, and how much of the mask they explain, 0 to 1.
struct Lines {
    of: [Plane; 4],
    explained: Plane,
}

impl Guide {
    fn new(small: &[Vec<u8>; 3], w: usize) -> Guide {
        let own = [(0, 1.0), (1, COLOUR), (2, COLOUR)].map(|(i, by)| small[i].iter().map(|p| f32::from(*p) * by / 255.0).collect::<Plane>());
        let means = own.each_ref().map(|p| mean(p, w));
        let mut inverse = [(0, 0), (0, 1), (0, 2), (1, 1), (1, 2), (2, 2)].map(|(a, b)| mean_of(&own[a], &own[b], w));
        inverted(&mut inverse, &means);
        Guide { own, means, inverse }
    }

    fn fitted(&self, mask: &[f32], w: usize) -> Lines {
        let share = mean(mask, w);
        let mut with = self.own.each_ref().map(|p| mean_of(p, mask, w));
        let mut varies = mean_of(mask, mask, w);
        let (mut level, mut explained) = (vec![0.0; PIXELS], vec![0.0; PIXELS]);
        sloped(self, &share, &mut with, &mut level, &mut explained, &mut varies);
        let [y, u, v] = with;
        let (mut explained, varies) = (mean(&explained, w), mean(&varies, w));
        explained.iter_mut().zip(&varies).for_each(|(e, v)| *e /= v.max(1e-4));
        Lines { of: [y, u, v, level].map(|l| mean(&l, w)), explained }
    }

    /// The mask by the lines' word where they explain it, but only along its own edge.
    fn put_right(&self, mask: &mut Plane, lines: &Lines, w: usize) {
        let (inner, outer) = range_near(mask, w);
        by_lines(self, lines, mask);
        for ((m, inner), outer) in mask.iter_mut().zip(&inner).zip(&outer) {
            *m = if *outer <= 0.05 { 0.0 } else if *inner >= 0.95 { 1.0 } else { *m };
        }
    }
}

avx2_too! {
    /// From the means of the products to the inverse of how the three vary together, by its cofactors.
    fn inverted(of: &mut [Plane; 6], means: &[Plane; 3]) {
        let [a, b, c, d, e, f] = of.each_mut().map(|p| &mut p[..PIXELS]);
        let [y, u, v] = means.each_ref().map(|p| &p[..PIXELS]);
        for i in 0..PIXELS {
            let (yy, yu, yv) = ((a[i] - y[i] * y[i]).max(0.0) + LEVEL, b[i] - y[i] * u[i], c[i] - y[i] * v[i]);
            let (uu, uv, vv) = ((d[i] - u[i] * u[i]).max(0.0) + LEVEL, e[i] - u[i] * v[i], (f[i] - v[i] * v[i]).max(0.0) + LEVEL);
            let (i0, i1, i2) = (uu * vv - uv * uv, yv * uv - yu * vv, yu * uv - yv * uu);
            let by = 1.0 / (yy * i0 + yu * i1 + yv * i2).max(1e-14);
            (a[i], b[i], c[i]) = (i0 * by, i1 * by, i2 * by);
            (d[i], e[i], f[i]) = ((yy * vv - yv * yv) * by, (yu * yv - yy * uv) * by, (yy * uu - yu * yu) * by);
        }
    }
}

avx2_too! {
    /// The lines from the means: `with` goes in as those of the mask times each colour and comes out as the slopes, `varies` as that of the mask's square and comes out as how much it varies.
    fn sloped(guide: &Guide, share: &[f32], with: &mut [Plane; 3], level: &mut [f32], explained: &mut [f32], varies: &mut [f32]) {
        let [a, b, c, d, e, f] = guide.inverse.each_ref().map(|p| &p[..PIXELS]);
        let [y, u, v] = guide.means.each_ref().map(|p| &p[..PIXELS]);
        let [sy, su, sv] = with.each_mut().map(|p| &mut p[..PIXELS]);
        let (share, level, explained, varies) = (&share[..PIXELS], &mut level[..PIXELS], &mut explained[..PIXELS], &mut varies[..PIXELS]);
        for i in 0..PIXELS {
            let (wy, wu, wv) = (sy[i] - y[i] * share[i], su[i] - u[i] * share[i], sv[i] - v[i] * share[i]);
            (sy[i], su[i], sv[i]) = (a[i] * wy + b[i] * wu + c[i] * wv, b[i] * wy + d[i] * wu + e[i] * wv, c[i] * wy + e[i] * wu + f[i] * wv);
            level[i] = share[i] - sy[i] * y[i] - su[i] * u[i] - sv[i] * v[i];
            explained[i] = sy[i] * wy + su[i] * wu + sv[i] * wv;
            varies[i] -= share[i] * share[i];
        }
    }
}

avx2_too! {
    fn by_lines(guide: &Guide, lines: &Lines, mask: &mut [f32]) {
        let [y, u, v] = guide.own.each_ref().map(|p| &p[..PIXELS]);
        let [a, b, c, d] = lines.of.each_ref().map(|p| &p[..PIXELS]);
        let (explained, mask) = (&lines.explained[..PIXELS], &mut mask[..PIXELS]);
        for i in 0..PIXELS {
            let said = ((a[i] * y[i] + b[i] * u[i] + c[i] * v[i] + d[i] - PUT_RIGHT.0) / (PUT_RIGHT.1 - PUT_RIGHT.0)).clamp(0.0, 1.0);
            mask[i] += (said - mask[i]) * smooth(explained[i], EXPLAINS_MASK);
        }
    }
}

avx2_too! {
    /// The mask with what is only half sure made one or the other, softly.
    fn decided(mask: &[f32]) -> Plane {
        mask.iter().map(|m| smooth(*m, DECIDED)).collect()
    }
}

avx2_too! {
    /// The least and the most of each pixel and the eight around it.
    fn range_near(mask: &[f32], w: usize) -> (Plane, Plane) {
        let (mut least, mut most) = (vec![0.0f32; mask.len()], vec![0.0f32; mask.len()]);
        let (mut low, mut high) = (vec![0.0f32; w + 2], vec![0.0f32; w + 2]);
        let less = |a: f32, b: f32| if a < b { a } else { b };
        let more = |a: f32, b: f32| if a > b { a } else { b };
        let last = mask.len() / w - 1;
        for (row, (least, most)) in least.chunks_exact_mut(w).zip(most.chunks_exact_mut(w)).enumerate() {
            let [above, at, below] = [row.saturating_sub(1), row, (row + 1).min(last)].map(|r| &mask[r * w..][..w]);
            for (((l, h), a), (b, c)) in low[1..=w].iter_mut().zip(&mut high[1..=w]).zip(above).zip(at.iter().zip(below)) {
                (*l, *h) = (less(less(*a, *b), *c), more(more(*a, *b), *c));
            }
            (low[0], low[w + 1], high[0], high[w + 1]) = (low[1], low[w], high[1], high[w]);
            for ((o, a), (b, c)) in least.iter_mut().zip(&low).zip(low[1..].iter().zip(&low[2..])) {
                *o = less(less(*a, *b), *c);
            }
            for ((o, a), (b, c)) in most.iter_mut().zip(&high).zip(high[1..].iter().zip(&high[2..])) {
                *o = more(more(*a, *b), *c);
            }
        }
        (least, most)
    }
}

/// The mask with its border `by` pixels further in.
fn pulled_in(mask: &[f32], w: usize, by: f32) -> Plane {
    if by <= 0.0 {
        return mask.to_vec();
    }
    let whole = by.floor() as usize;
    let inner = least(mask, w, whole);
    if by.fract() == 0.0 {
        return inner;
    }
    let past = 1.0 - by.fract();
    inner.iter().zip(least(mask, w, whole + 1)).map(|(a, b)| a.min(b + (1.0 - b) * past)).collect()
}

avx2_too! {
    /// The least of the pixels within `reach` each way.
    fn least(mask: &[f32], w: usize, reach: usize) -> Plane {
        let mut across = mask.to_vec();
        for (line, own) in across.chunks_exact_mut(w).zip(mask.chunks_exact(w)) {
            for by in 1..=reach {
                line[by..].iter_mut().zip(own).for_each(|(o, v)| *o = if *v < *o { *v } else { *o });
                line.iter_mut().zip(&own[by..]).for_each(|(o, v)| *o = if *v < *o { *v } else { *o });
            }
        }
        let mut out = across.clone();
        for by in 1..=reach {
            out[by * w..].iter_mut().zip(&across).for_each(|(o, v)| *o = if *v < *o { *v } else { *o });
            out.iter_mut().zip(&across[by * w..]).for_each(|(o, v)| *o = if *v < *o { *v } else { *o });
        }
        out
    }
}

avx2_too! {
    /// The sum of the 9 x 9 pixels around each one, of a plane or of it times another, and that times `by`. Past the picture's edge there are its last pixels again, or nothing.
    fn nine(of: &[f32], times: Option<&[f32]>, w: usize, by: f32, repeat: bool) -> Plane {
        let h = of.len() / w;
        let mut out = vec![0.0f32; of.len()];
        let (mut wide, mut three) = ([0.0f32; WIDTH + 8], [0.0f32; WIDTH + 6]);
        // Only the last rows added up across and the last threes of them are kept, so all of it fits the processor's nearest memory
        let (mut rows, mut threes) = ([[0.0f32; WIDTH]; 3], [[0.0f32; WIDTH]; 7]);
        for at in 0..h + 8 {
            let from = at.saturating_sub(4).min(h - 1);
            let row = &mut rows[at % 3][..w];
            if repeat || from + 4 == at {
                let (wide, three, own) = (&mut wide[..w + 8], &mut three[..w + 6], &of[from * w..][..w]);
                match times {
                    Some(times) => wide[4..w + 4].iter_mut().zip(own).zip(&times[from * w..][..w]).for_each(|((o, a), b)| *o = a * b),
                    None => wide[4..w + 4].copy_from_slice(own),
                }
                if repeat {
                    let (first, last) = (wide[4], wide[w + 3]);
                    wide[..4].fill(first);
                    wide[w + 4..].fill(last);
                }
                for ((o, a), (b, c)) in three.iter_mut().zip(&*wide).zip(wide[1..].iter().zip(&wide[2..])) {
                    *o = a + b + c;
                }
                for ((o, a), (b, c)) in row.iter_mut().zip(&*three).zip(three[3..].iter().zip(&three[6..])) {
                    *o = a + b + c;
                }
            } else {
                row.fill(0.0);
            }
            if at >= 2 {
                let ([a, b, c], sums) = (rows.each_ref().map(|r| &r[..w]), &mut threes[(at - 2) % 7][..w]);
                for i in 0..w {
                    sums[i] = a[i] + b[i] + c[i];
                }
            }
            if at >= 8 {
                let ([a, b, c], sums) = ([8, 5, 2].map(|back| &threes[(at - back) % 7][..w]), &mut out[(at - 8) * w..][..w]);
                for i in 0..w {
                    sums[i] = (a[i] + b[i] + c[i]) * by;
                }
            }
        }
        out
    }
}

/// The mean of a times b over the 9 x 9 pixels around each one.
fn mean_of(a: &[f32], b: &[f32], w: usize) -> Plane {
    nine(a, Some(b), w, 1.0 / 81.0, true)
}

fn mean(a: &[f32], w: usize) -> Plane {
    nine(a, None, w, 1.0 / 81.0, true)
}

#[cfg(test)]
#[path = "person_cut_tests.rs"]
mod tests;
