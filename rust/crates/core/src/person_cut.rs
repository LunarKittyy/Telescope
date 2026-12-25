//! The person cut out of a picture on the processor, step for step what media's person.wgsl does on the graphics card: person_net says where the person is at 256 x 144 (144 x 256 in a tall picture), and there the cutout is turned into straight lines of the picture's own Y, U and V, which draw its edge at any size.

use crate::frame::{Frame, PersonCut};
use crate::image::{keep_bytes, over_bands, resize_area, resize_linear_fixed, small_rgb, small_yuv, spare_bytes, yuv_to_rgb, Enlarged, EnlargedRows};
use crate::avx2_too;
use std::ops::Range;
use crate::person_net::{grid, Aware, Runner, HEIGHT, SHAPES, WIDTH};
use crate::person_room::{room_size, Room};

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
pub const ROUNDS: usize = 2;
/// How sure the lines have to be before any of a pixel of the small mask shows, and from where on all of it does.
const PUT_RIGHT: (f32, f32) = (0.15, 0.85);
/// How much of the mask the colours have to explain to put it right, and to draw the edge: with less the mask's own outline is drawn.
const EXPLAINS_MASK: (f32, f32) = (0.1, 0.4);
const EXPLAINS_EDGE: (f32, f32) = (0.5, 0.9);
/// What that took away comes back where there's still person this near on all four sides.
const SIDES: usize = 4;
/// The mask's own outline goes from nothing to all over this much of the mask, around a half.
const OUTLINE: f32 = 0.25;
/// From here the inside of a person begins, where bright strands or a pattern never let the room through, and here it's reached.
const INSIDE: (f32, f32) = (0.5, 0.8);
/// Chroma counts this much more than luma in what makes an edge.
const COLOUR: f32 = 2.0;

/// The model's word up to the first is room and from the second on a person: half sure is what lets a room shine through.
const DECIDED: (f32, f32) = (0.3, 0.7);
/// An answer this certain is of a picture the right way up.
const FINE: f32 = 0.8;
/// How much less certain it is of someone the picture's sides cut off and not its lower edge: a person lying on their side.
const SIDEWAYS: f32 = 0.2;
/// How much more certain another way up has to be. Going back to upright takes none.
const LEAD: f32 = 0.1;
/// How long the ways up are left alone after none of the others was better.
const REST_NS: u64 = 1_000_000_000;

/// A closer view has to have pixels at most this much of the whole picture's: the model knows people better with a room around them.
const CLOSER: f32 = 0.75;
/// And no smaller than this, where there's nothing more to see.
const CLOSEST: f32 = 0.5;
/// How much of the picture's sides a view leaves around the person, and how near they may come to its border before it moves.
const AROUND: f32 = 0.08;
const NEAR: f32 = 0.03;
/// How often the whole picture is looked at for someone outside the view.
const WHOLE_NS: u64 = 500_000_000;

/// Up to this much person in a pixel the wall's colour is taken out of it more and more: with next to nobody in it, that would only be the room's own pattern.
const HALF: f32 = 0.5;
/// How far past the person's own colour taking the wall out may go, in levels.
const PAST: f32 = 2.0;

type Plane = Vec<f32>;

/// A piece of the picture: from its left and top and how wide and high, as shares of the picture's sides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub const WHOLE: Area = Area { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    fn with(self, other: Area) -> Area {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Area { x, y, w: (self.x + self.w).max(other.x + other.w) - x, h: (self.y + self.h).max(other.y + other.h) - y }
    }

    /// With this much more on every side, as far as the picture goes.
    fn wider(self, by: f32) -> Area {
        let (x, y) = ((self.x - by).max(0.0), (self.y - by).max(0.0));
        Area { x, y, w: (self.x + self.w + by).min(1.0) - x, h: (self.y + self.h + by).min(1.0) - y }
    }
}

/// What the model gets of a picture: which piece, in one of person_net's shapes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub grid: (usize, usize),
    pub at: Area,
}

impl View {
    pub fn whole(size: (u32, u32)) -> View {
        View { grid: grid(size.0 as usize, size.1 as usize), at: Area::WHOLE }
    }

    /// The shape that shows this piece of the picture the largest, or the whole picture where that isn't much smaller.
    fn around(person: Area, size: (u32, u32)) -> View {
        let (w, h) = (size.0 as f32, size.1 as f32);
        let whole = View::whole(size);
        let need = person.wider(AROUND);
        let cell = w / whole.grid.0 as f32;
        // A small picture has no more to show from closer
        if cell < 4.0 {
            return whole;
        }
        // How many picture pixels one of the model's covers in each shape
        let best = SHAPES.iter().map(|&(gw, gh)| (((need.w * w / gw as f32).max(need.h * h / gh as f32)).max(cell * CLOSEST), (gw, gh)))
            .filter(|(each, (gw, gh))| each * *gw as f32 <= w && each * *gh as f32 <= h).min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((each, (gw, gh))) = best.filter(|(each, _)| *each <= cell * CLOSER) else { return whole };
        // On every eighth pixel, so a quarter of the picture and its chroma have it whole
        let along = |from: f32, len: f32, all: f32, take: f32| {
            let take = ((take / 8.0).ceil() * 8.0).min(all);
            let at = (((from + len / 2.0) * all - take / 2.0) / 8.0).round() * 8.0;
            (at.clamp(0.0, ((all - take) / 8.0).floor() * 8.0) / all, take / all)
        };
        let ((x, w), (y, h)) = (along(need.x, need.w, w, each * gw as f32), along(need.y, need.h, h, each * gh as f32));
        View { grid: (gw, gh), at: Area { x, y, w, h } }
    }
}

/// Which piece of a stream's pictures the model gets: it has 36 864 pixels, and they are better spent on the person than on the wall.
#[derive(Clone, Debug, Default)]
pub struct Closer {
    view: Option<View>,
    looked: Option<u64>,
}

impl Closer {
    pub fn view(&self, size: (u32, u32)) -> View {
        self.view.unwrap_or_else(|| View::whole(size))
    }

    /// Whether it's time to look at the whole picture as well, for someone who came in.
    pub fn whole_too(&mut self, now_ns: u64) -> bool {
        let due = self.view.is_some_and(|v| v.at != Area::WHOLE) && self.looked.is_none_or(|at| now_ns.abs_diff(at) >= WHOLE_NS);
        if due {
            self.looked = Some(now_ns);
        }
        due
    }

    /// Told where someone is, in the view or, with `also`, anywhere. The view stays as it is while they're well inside: a moving one makes the edge shimmer.
    pub fn seen(&mut self, person: Option<Area>, also: Option<Area>, size: (u32, u32), now_ns: u64) {
        let Some(person) = (match (person, also) {
            (Some(a), Some(b)) => Some(a.with(b)),
            (a, b) => a.or(b),
        }) else {
            self.view = None;
            return;
        };
        let (at, new) = (self.view(size).at, View::around(person, size));
        let inside = |from: f32, len: f32, first: f32, all: f32| (first <= 0.0 || from >= first + NEAR) && (first + all > 0.999 || from + len <= first + all - NEAR);
        let fits = inside(person.x, person.w, at.x, at.w) && inside(person.y, person.h, at.y, at.h);
        if !fits || new.at.w * new.at.h < 0.7 * at.w * at.h {
            if self.view.is_none_or(|v| v.at == Area::WHOLE) {
                self.looked = Some(now_ns);
            }
            self.view = Some(new);
        }
    }
}

/// Where someone plainly is in the model's answer to a view: every 2 x 2 pixels that are all more person than not.
pub fn person_in(sure: &[u8], view: View) -> Option<Area> {
    let (w, h) = view.grid;
    let (mut x0, mut x1, mut y0, mut y1) = (w, 0, h, 0);
    for (y, rows) in sure.chunks_exact(2 * w).enumerate() {
        let (top, below) = rows.split_at(w);
        for (x, (a, b)) in top.as_chunks::<2>().0.iter().zip(below.as_chunks::<2>().0).enumerate() {
            if a[0].min(a[1]).min(b[0]).min(b[1]) >= 128 {
                (x0, x1, y0, y1) = (x0.min(2 * x), x1.max(2 * x + 2), y0.min(2 * y), y1.max(2 * y + 2));
            }
        }
    }
    (x1 > x0).then(|| Area {
        x: view.at.x + x0 as f32 / w as f32 * view.at.w,
        y: view.at.y + y0 as f32 / h as f32 * view.at.h,
        w: (x1 - x0) as f32 / w as f32 * view.at.w,
        h: (y1 - y0) as f32 / h as f32 * view.at.h,
    })
}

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
    /// How much a picture's pixels are plainly a person, and how much they might be one.
    fn plainly(sure: &[u8]) -> (u32, u32) {
        sure.iter().fold((0, 0), |(plain, all), v| (plain + if *v >= 230 { u32::from(*v) } else { 0 }, all + u32::from(*v)))
    }
}

/// How certain a picture w wide is the right way up, 0 to 1: what is plainly a person of all that might be one, less for someone who comes in from the sides and not from below. Next to nothing in the picture counts as uncertain.
pub fn certainty(sure: &[u8], w: usize) -> f32 {
    let (plain, all) = plainly(sure);
    let (last, person) = (sure.len() - w, |v: &&u8| **v >= 128);
    let below = sure[last..].iter().filter(person).count();
    let sides = sure[..w].iter().chain(sure.iter().step_by(w)).chain(sure[w - 1..].iter().step_by(w)).filter(person).count();
    (plain as f32 / (all as f32 + 80.0 * 255.0) - if sides > 2 * below + 8 { SIDEWAYS } else { 0.0 }).max(0.0)
}

/// A picture with C values a pixel, turned by quarter turns anticlockwise.
fn turned<const C: usize, T: Copy + Default>(picture: Vec<T>, (w, h): (usize, usize), way: u8) -> Vec<T> {
    let from = picture.as_chunks::<C>().0;
    let mut out = vec![T::default(); picture.len()];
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
    closer: Closer,
    /// What the model got of the last picture.
    view: Option<View>,
    /// What is behind them, as far as it was seen.
    room: Room,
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
    /// The mask put right by the colours, for a blur that leaves the person out.
    person: Plane,
    /// Which pixels between four lines are all person, all room or in between, in runs along each row of them.
    runs: Vec<Vec<Run>>,
}

/// What can be in a gap between lines.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Holds {
    Room,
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
    /// The piece of the plane that was looked at, its pixels across and its rows.
    at: Area,
    across: Range<usize>,
    rows: Range<usize>,
    /// How many lines there are across and down.
    grid: (usize, usize),
    along: Vec<f32>,
    starts: Vec<usize>,
}

/// How many lines there are before the pixel i of n, when `lines` of them lie over `len` of the plane from `from` on. Below 0.5 or from lines + 0.5 on it's outside.
fn place(i: usize, n: usize, lines: usize, from: f32, len: f32) -> f32 {
    ((i as f32 + 0.5) / n as f32 - from) / len * lines as f32 + 0.5
}

/// The pixels of n that lie in the piece from `from` on.
pub(crate) fn pixels_in(n: usize, from: f32, len: f32) -> Range<usize> {
    let at = |share: f32| ((share * n as f32 + 0.499).floor() as usize).min(n);
    at(from)..at(from + len)
}

impl Places {
    fn new((w, h): (usize, usize), grid: (usize, usize), at: Area) -> Places {
        let across = pixels_in(w, at.x, at.w);
        let mut starts = vec![across.end; grid.0 + 2];
        let place = |x: usize| place(x, w, grid.0, at.x, at.w).clamp(0.5, grid.0 as f32 + 0.499);
        across.clone().rev().for_each(|x| starts[place(x) as usize] = x);
        // A picture narrower than the lines leaves gaps with no pixel in them
        (0..=grid.0).rev().for_each(|gap| starts[gap] = starts[gap].min(starts[gap + 1]));
        Places { size: (w, h), at, across, rows: pixels_in(h, at.y, at.h), grid, along: (0..w + LANES).map(|x| place(x).fract()).collect(), starts }
    }

    /// How many lines are above row y; None for a row outside the view.
    fn down(&self, y: usize) -> Option<f32> {
        let (h, lines) = (self.size.1, self.grid.1);
        self.rows.contains(&y).then(|| place(y, h, lines, self.at.y, self.at.h).clamp(0.5, lines as f32 + 0.499))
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

/// A row's pixels along the edge: their colours, what their edge is drawn from and how much of each is person. A little longer than the row, so the last pixels go together too.
struct EdgeRow {
    colours: [Plane; 3],
    edges: [Plane; 6],
    /// The wall's colour, the person's and how far the wall's is known, for the plane in hand.
    beside: [Plane; 3],
    share: Vec<u8>,
}

impl EdgeRow {
    fn new(w: usize) -> EdgeRow {
        EdgeRow { colours: std::array::from_fn(|_| vec![0.0; w + LANES]), edges: std::array::from_fn(|_| vec![0.0; w + LANES]), beside: std::array::from_fn(|_| vec![0.0; w + LANES]), share: vec![0; w + LANES] }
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
        let share = &mut edge.share[all];
        let n = share.len();
        let (a, b, c, d, y, u, v, trust, mask) = (&a[..n], &b[..n], &c[..n], &d[..n], &y[..n], &u[..n], &v[..n], &trust[..n], &mask[..n]);
        for i in 0..n {
            let by_colour = (d[i] + (a[i] * y[i] + b[i] * u[i] + c[i] * v[i]) / 255.0).clamp(0.0, 1.0);
            let outline = ((mask[i] - 0.5) / OUTLINE + 0.5).clamp(0.0, 1.0);
            let drawn = outline + (by_colour - outline) * trust[i];
            share[i] = byte(drawn.max(smooth(mask[i], INSIDE)) * 255.0);
        }
    }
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
        let before_this = std::mem::replace(&mut self.quarter, if quarter.0 >= gw && quarter.1 >= gh { small_yuv(frame, quarter.0, quarter.1).map(|planes| (planes, quarter)) } else { None });
        let size = (frame.width, frame.height);
        if self.at.is_some_and(|(_, of, _)| of != size) {
            (self.way_up, self.closer) = (WayUp::default(), Closer::default());
            self.room.forget();
        }
        let view = if self.quarter.is_some() { self.closer.view(size) } else { View::whole(size) };
        let small = match &self.quarter {
            Some(quarter) => Some(seen_in(quarter, view)),
            None => small_yuv(frame, gw, gh),
        };
        let Some(small) = small else { return false };
        std::mem::swap(&mut self.now, &mut self.last);
        self.now.0 = small;
        let before = self.at.replace((frame.time_ns, size, *cut));
        let same_view = self.view == Some(view);
        match (self.view.replace(view), before_this) {
            // Another view: what is kept of the last picture as this one would have had it
            (Some(old), Some(quarter)) if old != view && before.is_some_and(|(_, of, _)| of == size) => {
                self.last = (seen_in(&quarter, view), moved_to(&self.last.1, old, view));
                self.sure = moved_to(&self.sure.iter().map(|v| f32::from(*v)).collect::<Plane>(), old, view).into_iter().map(|v| (v + 0.5) as u8).collect();
            }
            _ => {}
        }
        let follows = before.is_some_and(|(at, of, _)| of == size && frame.time_ns.checked_sub(at).is_some_and(|age| age < FOLLOWS_NS));
        let changed = follows.then(|| self.changed());
        let moved = changed.as_ref().map(|c| self.moved(c));
        self.used += 1;
        if same_view && self.used < STILL_FRAMES && before.is_some_and(|(.., by)| by == *cut) && moved.as_ref().is_some_and(|m| m.iter().all(|m| *m < STILL)) {
            self.now.1.clone_from(&self.last.1);
            return true;
        }
        let calm = moved.as_ref().is_some_and(|m| (m.iter().filter(|m| **m >= MOVED).count() as f32) < CALM * m.len() as f32);
        if !follows || self.used > u32::from(effort.max(u8::from(calm))) {
            self.look(frame.time_ns, changed.as_deref(), size);
            self.used = 0;
        }
        self.now.1 = shares_of(&self.sure);
        self.person = decided(&self.now.1);
        self.fit(cut, effort > 0);
        self.sort_runs();
        true
    }

    /// Runs the model, the person stood up for it. A look at another way up that isn't better leaves the last answer, so the first picture gets none. It's told nothing, and once it is better what was learnt the wrong way up is forgotten.
    fn look(&mut self, now_ns: u64, changed: Option<&[f32]>, size: (u32, u32)) {
        let way = if changed.is_some() { self.way_up.next(now_ns) } else { self.way_up.way() };
        let (w, h) = self.grid();
        let stood = if way % 2 == 1 { (h, w) } else { (w, h) };
        let other = way != self.way_up.way();
        let aware = if other { Vec::new() } else { turned::<1, Aware>(self.aware(changed), (w, h), way) };
        let sure = self.runner.run(&turned::<3, u8>(colours(&self.now.0), (w, h), way), &aware, stood);
        if self.way_up.heard(way, certainty(&sure, stood.0), now_ns) {
            self.sure = turned::<1, u8>(sure, stood, (4 - way) % 4);
            if other {
                // The next picture is one that follows nothing
                self.at = self.at.map(|(_, size, cut)| (u64::MAX, size, cut));
                self.closer = Closer::default();
                self.room.forget();
                return;
            }
            let Some((view, quarter)) = self.view.zip(self.quarter.as_ref()) else { return };
            let whole = View::whole(size);
            let anywhere = self.closer.whole_too(now_ns).then(|| {
                let stood = if way % 2 == 1 { (whole.grid.1, whole.grid.0) } else { whole.grid };
                let sure = self.runner.run(&turned::<3, u8>(colours(&seen_in(quarter, whole)), whole.grid, way), &[], stood);
                person_in(&turned::<1, u8>(sure, stood, (4 - way) % 4), whole)
            });
            self.closer.seen(person_in(&self.sure, view), anywhere.flatten(), size, now_ns);
            let still = vec![0.0; w * h];
            let (planes, (qw, qh)) = quarter;
            let kept = room_size(size);
            let less = |by: &Vec<u8>| resize_area(by, *qw, *qh, 1, kept.0, kept.1);
            let own;
            let planes = if kept == (*qw, *qh) { planes } else { own = planes.each_ref().map(less); &own };
            self.room.learn(planes, kept, view, &shares_of(&self.sure), changed.unwrap_or(&still));
        }
    }

    /// What the model is told of each pixel besides its colours. `changed` is None when there's no last picture to go by.
    fn aware(&self, changed: Option<&[f32]>) -> Vec<Aware> {
        let mut out = vec![Aware::default(); self.now.0[0].len()];
        if let Some(changed) = changed {
            out.iter_mut().zip(changed.iter().zip(&self.last.1)).for_each(|(o, (changed, last))| (o[0], o[3]) = (last * 2.0 - 1.0, (changed * 20.0 / 255.0).min(2.0)));
        }
        if let Some(room) = self.view.and_then(|view| self.room.against(&self.now.0, view)) {
            out.iter_mut().zip(room).for_each(|(o, room)| (o[1], o[2]) = (room[0], room[1]));
        }
        out
    }

    /// The size the last picture was looked at in.
    fn grid(&self) -> (usize, usize) {
        self.view.map_or((WIDTH, HEIGHT), |v| v.grid)
    }

    fn piece(&self) -> Area {
        self.view.map_or(Area::WHOLE, |v| v.at)
    }

    /// By how many levels each pixel changed since the last picture.
    fn changed(&self) -> Plane {
        all_apart(self.now.0.each_ref().map(|p| &p[..]), self.last.0.each_ref().map(|p| &p[..]))
    }

    /// The same for each pixel and its neighbours on average.
    fn moved(&self, own: &[f32]) -> Plane {
        let (w, h) = self.grid();
        let mut out = vec![0.0; w * h];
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

    /// Puts the mask right by the picture's own edges, and leaves what the edge is drawn from at full size. With `less` that's one round.
    fn fit(&mut self, cut: &PersonCut, less: bool) {
        let w = self.grid().0;
        let guide = Guide::new(&self.now.0, w);
        let first = self.person.clone();
        for _ in 0..if less { ROUNDS.min(1) } else { ROUNDS } {
            let lines = guide.fitted(&self.person, w);
            guide.put_right(&mut self.person, &lines, w);
        }
        mended(&mut self.person, &first, w);
        let m = pulled_in(&self.person, w, cut.pull_in);
        let lines = guide.fitted(&m, w);
        let soft = (cut.soft > 0.0).then(|| mean(&mean(&m, w), w));
        let steep = 1.0 / (cut.ramp.1 - cut.ramp.0);
        let (inner, outer) = range_near(&m, w);
        self.colours_beside(&inner);
        self.edges.clear();
        self.edges.extend((0..m.len()).map(|i| {
            // Away from the mask's own edge a bright or dark thing in the room would pass for a bit of the person
            let edge = if outer[i] <= 0.05 || inner[i] >= 0.95 {
                let all = f32::from(u8::from(inner[i] >= 0.5));
                [0.0, 0.0, 0.0, all, 1.0, all]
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

    /// The wall's colour carried in under the edge and the person's carried out over it.
    fn colours_beside(&mut self, inner: &[f32]) {
        let w = self.grid().0;
        let (_, outer) = range_near(&self.person, w);
        let small = self.now.0.each_ref().map(|p| {
            let mut own = vec![0.0; p.len()];
            floats(p, &mut own);
            own
        });
        let outside: Plane = outer.iter().map(|m| (1.0 - m * 20.0).max(0.0)).collect();
        let (wall, known) = carried(&small, outside, w);
        let (mut person, found) = carried(&small, inner.iter().map(|m| (m * 20.0 - 19.0).max(0.0)).collect(), w);
        // Nobody sure anywhere near: the picture's own colour, which changes nothing
        person.iter_mut().zip(&small).for_each(|(p, own)| p.iter_mut().zip(own).zip(&found).filter(|(_, found)| **found < 0.05).for_each(|((p, own), _)| *p = *own));
        for (colours, (wall, person)) in self.colours.iter_mut().zip(wall.iter().zip(&person)) {
            colours.clear();
            colours.extend(wall.iter().zip(person).zip(&known).map(|((wall, person), known)| [*wall, *person, *known]));
        }
    }

    /// Sorts the gaps between the lines, so only the pixels along an edge are worked out one by one.
    fn sort_runs(&mut self) {
        // Which of these each point says of the pixels around it, whatever their colour
        const NOBODY: u8 = 1;
        const ALL_PERSON: u8 = 2;
        let says: Vec<u8> = self.edges.iter().map(|&[a, b, c, level, trust, mask]| {
            let (low, high) = [a, b, c].iter().fold((level, level), |(low, high), s| (low + s.min(0.0), high + s.max(0.0)));
            let outline = (mask - 0.5) / OUTLINE + 0.5;
            let (low, high) = if trust >= 1.0 { (low, high) } else { (low.min(outline), high.max(outline)) };
            let (nobody, person) = (high <= 0.0 && mask <= INSIDE.0, low >= 1.0 || mask >= INSIDE.1);
            u8::from(nobody) * NOBODY + u8::from(person) * ALL_PERSON
        }).collect();
        let (w, h) = self.grid();
        self.runs.resize_with(h + 1, Vec::new);
        for (row, runs) in self.runs.iter_mut().enumerate() {
            runs.clear();
            let [above, below] = [row.saturating_sub(1), row.min(h - 1)].map(|r| &says[r * w..][..w]);
            for gap in 0..=w {
                let (left, right) = (gap.saturating_sub(1), gap.min(w - 1));
                let all = above[left] & above[right] & below[left] & below[right];
                let holds = if all & NOBODY != 0 {
                    Holds::Room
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
            self.lay_plane(plane, which + 1, &Places::new((cw, ch), self.grid(), self.piece()), behind, |y, _, at, [oy, ou, ov]| {
                let (top, below) = (y * 2 * w, (y * 2 + 1).min(h - 1) * w);
                // An odd width's last pixel has no neighbour to its right
                let pairs = |row: usize| luma[row + at.start * 2..(row + at.end * 2).min(row + w)].chunks(2).map(|p| u16::from(p[0]) + u16::from(p[p.len() - 1]));
                oy.iter_mut().zip(pairs(top).zip(pairs(below))).for_each(|(o, (a, b))| *o = f32::from(a + b) / 4.0);
                floats(&own_u[y * cw..][at.clone()], ou);
                floats(&own_v[y * cw..][at], ov);
            });
        }
        self.lay_plane(luma, 0, &Places::new((w, h), self.grid(), self.piece()), &behind[0], |y, line, at, [oy, ou, ov]| {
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
                        rows.write(at.start, &mut room[at.clone()]);
                        let (rows, down) = self.rows_at(places, y);
                        drawn_up(rows.map(|r| &self.colours[which][r]), down, run, places, &mut edge.beside);
                        mix(&mut line[at.clone()], &room[at.clone()], &edge, at);
                    }
                });
            }
        });
    }

    /// Goes along a row of a plane from left to right.
    fn along_row(&self, places: &Places, y: usize, mut each: impl FnMut(Piece)) {
        // What the model didn't look at is room
        let Some(down) = places.down(y) else { return each(Piece::Room(0..places.size.0)) };
        if places.across.start > 0 {
            each(Piece::Room(0..places.across.start));
        }
        for run in &self.runs[down as usize] {
            let pixels = places.starts[run.from]..places.starts[run.to];
            each(match run.holds {
                _ if pixels.is_empty() => continue,
                Holds::Person => Piece::Person(pixels),
                Holds::Room => Piece::Room(pixels),
                Holds::Edge => Piece::Edge(*run, pixels),
            });
        }
        if places.across.end < places.size.0 {
            each(Piece::Room(places.across.end..places.size.0));
        }
    }

    /// The two rows of the small picture a plane's row is between, and how far it is past the first.
    fn rows_at(&self, places: &Places, y: usize) -> ([Range<usize>; 2], f32) {
        let ((w, h), at) = (places.grid, places.down(y).unwrap_or(0.5));
        let row = at as usize;
        ([row.saturating_sub(1), row.min(h - 1)].map(|r| r * w..(r + 1) * w), at.fract())
    }

    /// How much person each pixel of a run along the edge is, by its colours in `edge`.
    fn edge_shares(&self, places: &Places, y: usize, run: Run, edge: &mut EdgeRow) {
        let (rows, down) = self.rows_at(places, y);
        drawn_up(rows.map(|r| &self.edges[r]), down, run, places, &mut edge.edges);
        shares(places.starts[run.from]..places.starts[run.to], edge);
    }

    /// How much of each pixel is person (0 to 255) in the last picture at any size, given its own colours there.
    pub fn share(&self, picture: Yuv) -> Vec<u8> {
        let ((ys, us, vs), (w, h), (cw, _)) = (picture.planes, picture.size, picture.chroma);
        let mut out = spare_bytes(w * h);
        let places = Places::new((w, h), self.grid(), self.piece());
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
        let view = self.view.unwrap_or(View { grid: (WIDTH, HEIGHT), at: Area::WHOLE });
        let size = self.at.map_or((WIDTH as u32, HEIGHT as u32), |(_, size, _)| size);
        let whole = View::whole(size);
        (moved_to(&self.person, view, whole).iter().map(|m| ((m * 3.0).min(1.0) * 255.0 + 0.5) as u8).collect(), whole.grid)
    }
}

/// The piece of a small picture a view has, at the view's size.
fn seen_in((planes, (w, h)): &([Vec<u8>; 3], (usize, usize)), view: View) -> [Vec<u8>; 3] {
    let (gw, gh) = view.grid;
    let (across, down) = (pixels_in(*w, view.at.x, view.at.w), pixels_in(*h, view.at.y, view.at.h));
    planes.each_ref().map(|plane| {
        let own;
        let (piece, cw, ch) = if (across.len(), down.len()) == (*w, *h) {
            (plane, *w, *h)
        } else {
            own = plane.chunks_exact(*w).skip(down.start).take(down.len()).map(|row| &row[across.clone()]).collect::<Vec<_>>().concat();
            (&own, across.len(), down.len())
        };
        if cw < 2 * gw { resize_linear_fixed(piece, cw, ch, 1, gw, gh) } else { resize_area(piece, cw, ch, 1, gw, gh) }
    })
}

/// A mask one view has as another one would have it, nobody where the first didn't look.
fn moved_to(mask: &[f32], from: View, to: View) -> Plane {
    if from == to {
        return mask.to_vec();
    }
    // For each pixel of the new one the two it lies between, and how far it is from the first
    let along = |n: usize, (at, len): (f32, f32), (was_at, was_len): (f32, f32), was: usize| -> Vec<Option<(usize, usize, f32)>> {
        (0..n).map(|i| {
            let p = ((i as f32 + 0.5) / n as f32 * len + at - was_at) / was_len;
            (0.0..1.0).contains(&p).then(|| {
                let p = (p * was as f32 - 0.5).clamp(0.0, was as f32 - 1.0);
                (p as usize, (p as usize + 1).min(was - 1), p.fract())
            })
        }).collect()
    };
    let (a, b, (w, h), (gw, gh)) = (to.at, from.at, from.grid, to.grid);
    let (xs, ys) = (along(gw, (a.x, a.w), (b.x, b.w), w), along(gh, (a.y, a.h), (b.y, b.h), h));
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    ys.iter().flat_map(|y| xs.iter().map(move |x| y.zip(*x))).map(|at| at.map_or(0.0, |((y0, y1, t), (x0, x1, u))| {
        mix(mix(mask[y0 * w + x0], mask[y0 * w + x1], u), mix(mask[y1 * w + x0], mask[y1 * w + x1], u), t)
    })).collect()
}

avx2_too! {
    /// R, G and B as BT.601 limited reads them.
    fn colours(planes: &[Vec<u8>; 3]) -> Vec<u8> {
        let [y, u, v] = planes;
        let mut out = vec![0; y.len() * 3];
        for (o, ((y, u), v)) in out.as_chunks_mut::<3>().0.iter_mut().zip(y.iter().zip(u).zip(v)) {
            let (c, u, v) = (1.164383 * (f32::from(*y) - 16.0), f32::from(*u) - 128.0, f32::from(*v) - 128.0);
            *o = [c + 1.596027 * v, c - 0.391762 * u - 0.812968 * v, c + 2.017232 * u].map(|v| (v + 0.5) as u8);
        }
        out
    }
}

avx2_too! {
    /// By how much each pixel of two pictures differs (person_room's apart).
    fn all_apart(now: [&[u8]; 3], last: [&[u8]; 3]) -> Plane {
        let n = now[0].len();
        let ([a, b, c], [d, e, f]) = (now.map(|p| &p[..n]), last.map(|p| &p[..n]));
        let mut out = vec![0.0f32; n];
        for (i, o) in out.iter_mut().enumerate() {
            let (y, u, v) = (a[i].abs_diff(d[i]), b[i].abs_diff(e[i]), c[i].abs_diff(f[i]));
            *o = f32::from(u16::from(y).max(2 * u16::from(if u > v { u } else { v })));
        }
        out
    }
}

/// The model's word as 0 to 1.
fn shares_of(sure: &[u8]) -> Plane {
    sure.iter().map(|v| f32::from(*v) / 255.0).collect()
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

avx2_too! {
    /// The mean of the five by five pixels around each one, the picture's last ones again past its edge.
    /// Uses a 5-row sliding ring on the stack (fitting L1 cache, avoiding the full-plane `across` heap allocation).
    fn five(of: &[f32], w: usize) -> Plane {
        let h = of.len() / w;
        let mut out = vec![0.0f32; of.len()];
        let mut wide = [0.0f32; WIDTH + 4];
        let mut ring = [[0.0f32; WIDTH]; 5];
        for at in 0..h + 4 {
            let from = at.saturating_sub(2).min(h - 1);
            let row = &mut ring[at % 5][..w];
            let own = &of[from * w..][..w];
            wide[2..w + 2].copy_from_slice(own);
            wide[0] = own[0];
            wide[1] = own[0];
            wide[w + 2] = own[w - 1];
            wide[w + 3] = own[w - 1];
            let (a, b, c, d, e) = (&wide[..w], &wide[1..w + 1], &wide[2..w + 2], &wide[3..w + 3], &wide[4..w + 4]);
            for i in 0..w {
                row[i] = (a[i] + b[i] + c[i] + d[i] + e[i]) * (1.0 / 25.0);
            }
            if at >= 4 {
                let [r0, r1, r2, r3, r4] = ring.each_ref().map(|r| &r[..w]);
                let line = &mut out[(at - 4) * w..][..w];
                for i in 0..w {
                    line[i] = r0[i] + r1[i] + r2[i] + r3[i] + r4[i];
                }
            }
        }
        out
    }
}

avx2_too! {
    /// Gives back what the picture's edges took of the first mask where there's person left on all four sides within SIDES: a highlight in the wall's colour, not room.
    fn mended(mask: &mut [f32], first: &[f32], w: usize) {
        let more = |a: f32, b: f32| if a > b { a } else { b };
        let less = |a: f32, b: f32| if a < b { a } else { b };
        let h = mask.len() / w;
        let own = mask.to_vec();
        let mut sides = [(); 4].map(|()| vec![0.0f32; w]);
        for (y, line) in mask.chunks_exact_mut(w).enumerate() {
            sides.iter_mut().for_each(|s| s.fill(0.0));
            let row = &own[y * w..][..w];
            let [left, right, above, below] = &mut sides;
            for by in 1..=SIDES {
                left[by..].iter_mut().zip(row).for_each(|(o, v)| *o = more(*o, *v));
                right.iter_mut().zip(&row[by..]).for_each(|(o, v)| *o = more(*o, *v));
                if y >= by {
                    above.iter_mut().zip(&own[(y - by) * w..][..w]).for_each(|(o, v)| *o = more(*o, *v));
                }
                if y + by < h {
                    below.iter_mut().zip(&own[(y + by) * w..][..w]).for_each(|(o, v)| *o = more(*o, *v));
                }
            }
            for (((o, first), (a, b)), (c, d)) in line.iter_mut().zip(&first[y * w..]).zip(left.iter().zip(&*right)).zip(above.iter().zip(&*below)) {
                *o = more(*o, less(*first, less(less(*a, *b), less(*c, *d))));
            }
        }
    }
}

/// How much is left of the outline and the inside, which are sharp of their own, on the way to the plain soft mask.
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
        let (mut level, mut explained) = (vec![0.0; mask.len()], vec![0.0; mask.len()]);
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
        let n = means[0].len();
        let [a, b, c, d, e, f] = of.each_mut().map(|p| &mut p[..n]);
        let [y, u, v] = means.each_ref().map(|p| &p[..n]);
        for i in 0..n {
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
        let n = share.len();
        let [a, b, c, d, e, f] = guide.inverse.each_ref().map(|p| &p[..n]);
        let [y, u, v] = guide.means.each_ref().map(|p| &p[..n]);
        let [sy, su, sv] = with.each_mut().map(|p| &mut p[..n]);
        let (share, level, explained, varies) = (&share[..n], &mut level[..n], &mut explained[..n], &mut varies[..n]);
        for i in 0..n {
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
        let n = mask.len();
        let [y, u, v] = guide.own.each_ref().map(|p| &p[..n]);
        let [a, b, c, d] = lines.of.each_ref().map(|p| &p[..n]);
        let (explained, mask) = (&lines.explained[..n], &mut mask[..n]);
        for i in 0..n {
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
