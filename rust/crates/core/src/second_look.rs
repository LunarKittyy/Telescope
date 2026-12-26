//! A second look at who is in the picture, about once a second and beside the pictures: a model that remembers nothing says what it sees, and whole things that stood still and that it doesn't see are taken out of what the first one remembers. Without it a chair once taken for a person stays one, since the last answer and the unknown room behind it keep each other alive. It also has the last word on which way up a picture is (person_cut's WayUp).
//! How long each place stood still is kept here for the processor and in media's person.wgsl for the card.

use crate::avx2_too;
use crate::person_cut::{certainty, colours, moved_to, turned, Area, Claim, View, FINE};
use crate::person_net::{Net, Runner};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// How many cells the stillness is kept in: 240 x 135 in a wide picture.
const CELLS: f32 = 32_400.0;
/// How long one picture is in what follows, in seconds, and half of one, which is as exactly as pictures come.
const PICTURE: f32 = 1.0 / 30.0;
const HALF: f32 = PICTURE / 2.0;
/// The looks of the first second, and the first one of those that follow each second, in seconds after the first picture.
const EARLY: [f32; 3] = [4.0 * PICTURE, 10.0 * PICTURE, 20.0 * PICTURE];
const FROM_THEN: f32 = 29.0 * PICTURE;
/// A cell moved when it is this many levels from what it was, beyond what the light did everywhere.
const MOVES: f32 = 7.0;
/// The same after one picture.
const SETTLES: f32 = 0.1;
/// Something moves in a picture where more than this share of it did in the last two.
pub const STIRRED: f32 = 0.002;
const JUST_NOW: f32 = 1.5 * PICTURE;
/// Below the first the second model says room, from the second on person, and what is taken out goes as far as it says less than the last.
const ROOM: f32 = 0.2;
const PERSON: f32 = 0.5;
const UP_TO: f32 = 0.4;
/// How many looks in a row have to say room, but for the first second's.
const IN_A_ROW: u8 = 2;
/// How long a place has to have stood still, a whole thing for so much of it, and with nobody there almost everything.
const STOOD: f32 = 0.5;
const LONG: f32 = 5.0;
const MOST_OF_IT: f32 = 0.9;
const EMPTY: f32 = 2.0;
/// The smallest thing, as a share of the picture.
const THING: f32 = 0.008;
/// Something let go of may be a person after all when this much of it moved on its own in the last look's time. What is this near somebody, in half cells, moved because of them.
const ITS_OWN: f32 = 0.1;
const LATELY: f32 = 1.0;
const NEAR: usize = 14;
/// How much of the person that did move the second model has to see to be believed.
const BELIEVED: f32 = 0.7;
/// And how little of the picture it may call a person to say that nobody is there.
const NOBODY: f32 = 0.005;
/// How much more certain it has to be of someone one way up than another to say so.
const CLEARLY: f32 = 0.05;

/// How many cells across and down a picture this large has.
pub fn cells((w, h): (u32, u32)) -> (usize, usize) {
    let across = (CELLS * w as f32 / h.max(1) as f32).sqrt().clamp(8.0, CELLS / 8.0);
    (across.round() as usize, (CELLS / across).round() as usize)
}

/// Since when each cell of a stream's pictures has stood still.
#[derive(Default)]
pub struct Stood {
    size: (usize, usize),
    was: [Vec<f32>; 3],
    /// When each cell last moved, in seconds after the first picture.
    moved: Vec<f32>,
    seen: f32,
}

impl Stood {
    /// Told of each picture's Y, U and V in `size` cells, the first one with `anew`.
    pub fn see(&mut self, planes: &[Vec<u8>; 3], size: (usize, usize), now: f32, anew: bool) {
        let own = planes.each_ref().map(|p| around(p, size.0));
        if anew || self.size != size {
            *self = Stood { size, was: own, moved: vec![-PICTURE; size.0 * size.1], seen: now };
            return;
        }
        let mut off = own;
        off.iter_mut().zip(&self.was).for_each(|(o, was)| less(o, was));
        let light = off.each_ref().map(|o| middle(o));
        let moved = spread(&far(&off, light), size.0, 2);
        let settles = settles(now - self.seen);
        for (was, off) in self.was.iter_mut().zip(&off) {
            follow(was, off, &moved, settles);
        }
        self.moved.iter_mut().zip(&moved).filter(|(_, m)| **m > 0).for_each(|(at, _)| *at = now);
        self.seen = now;
    }

    /// The share of the picture that moved after `at`.
    pub fn moved_after(&self, at: f32) -> f32 {
        self.moved.iter().filter(|m| **m > at).count() as f32 / self.moved.len().max(1) as f32
    }

    /// Whether anything moves right now.
    pub fn stirred(&self) -> bool {
        self.moved_after(self.seen - JUST_NOW) >= STIRRED
    }

    pub fn moved(&self) -> (&[f32], (usize, usize)) {
        (&self.moved, self.size)
    }
}

/// How much of a new picture what a cell was takes on, this many seconds after the last one.
pub fn settles(after: f32) -> f32 {
    1.0 - (1.0 - SETTLES).powf((after / PICTURE).clamp(0.0, 8.0))
}

/// The mean of the five by five cells around each one, in levels.
fn around(plane: &[u8], w: usize) -> Vec<f32> {
    let h = plane.len() / w;
    let mut rows = vec![0u16; plane.len()];
    let mut wide = vec![0u8; w + 4];
    for (row, own) in rows.chunks_exact_mut(w).zip(plane.chunks_exact(w)) {
        wide[2..w + 2].copy_from_slice(own);
        (wide[0], wide[1], wide[w + 2], wide[w + 3]) = (own[0], own[0], own[w - 1], own[w - 1]);
        five_across(&wide, row);
    }
    let mut out = vec![0.0; plane.len()];
    for (y, line) in out.chunks_exact_mut(w).enumerate() {
        five_down([0, 1, 2, 3, 4].map(|k| &rows[(y + k).saturating_sub(2).min(h - 1) * w..][..w]), line);
    }
    out
}

avx2_too! {
    fn five_across(own: &[u8], to: &mut [u16]) {
        let n = to.len();
        let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|k| &own[k..k + n]);
        for i in 0..n {
            to[i] = u16::from(a[i]) + u16::from(b[i]) + u16::from(c[i]) + u16::from(d[i]) + u16::from(e[i]);
        }
    }
}

avx2_too! {
    fn five_down(rows: [&[u16]; 5], to: &mut [f32]) {
        let n = to.len();
        let [a, b, c, d, e] = rows.map(|r| &r[..n]);
        for i in 0..n {
            to[i] = f32::from(a[i] + b[i] + c[i] + d[i] + e[i]) / 25.0;
        }
    }
}

avx2_too! {
    fn less(from: &mut [f32], what: &[f32]) {
        from.iter_mut().zip(what).for_each(|(o, w)| *o -= w);
    }
}

avx2_too! {
    /// 1 where a cell is further off than the light explains, chroma counting twice.
    fn far(off: &[Vec<f32>; 3], light: [f32; 3]) -> Vec<u8> {
        let [y, u, v] = off;
        y.iter().zip(u.iter().zip(v)).map(|(y, (u, v))| {
            let (y, u, v) = ((y - light[0]).abs(), (u - light[1]).abs(), (v - light[2]).abs());
            u8::from(y > MOVES) | u8::from(2.0 * u > MOVES) | u8::from(2.0 * v > MOVES)
        }).collect()
    }
}

avx2_too! {
    /// What a cell was: what it is now where it moved, and a little nearer to it where not.
    fn follow(was: &mut [f32], off: &[f32], moved: &[u8], settles: f32) {
        for (was, (off, moved)) in was.iter_mut().zip(off.iter().zip(moved)) {
            *was += off * if *moved > 0 { 1.0 } else { settles };
        }
    }
}

/// The middle one of every 13th of these, which is enough to tell the light by.
fn middle(of: &[f32]) -> f32 {
    let mut some: Vec<f32> = of.iter().step_by(13).copied().collect();
    let at = some.len() / 2;
    *some.select_nth_unstable_by(at, f32::total_cmp).1
}

/// 1 wherever there's one within `reach` pixels across and down.
fn spread(of: &[u8], w: usize, reach: usize) -> Vec<u8> {
    let mut across = of.to_vec();
    for (line, own) in across.chunks_exact_mut(w).zip(of.chunks_exact(w)) {
        for by in 1..=reach.min(w - 1) {
            either(&mut line[by..], own);
            either(line, &own[by..]);
        }
    }
    let mut out = across.clone();
    for by in 1..=reach.min(of.len() / w - 1) {
        either(&mut out[by * w..], &across);
        either(&mut out, &across[by * w..]);
    }
    out
}

avx2_too! {
    fn either(to: &mut [u8], from: &[u8]) {
        to.iter_mut().zip(from).for_each(|(o, v)| *o |= *v);
    }
}

/// What a stream has at the moment of a look.
pub struct Look {
    /// The piece of the picture the first model looks at, which way up it has it, its colours and what the first model last said there (0 to 1).
    pub view: View,
    pub way: u8,
    pub colours: [Vec<u8>; 3],
    pub mine: Vec<f32>,
    /// When each cell last moved, and how many there are across and down.
    pub moved: Vec<f32>,
    pub cells: (usize, usize),
}

/// What a look says of a place, if anything: it is no person, or what was let go of there may be one again.
pub const GONE: u8 = 1;
pub const AGAIN: u8 = 2;

/// What came of a look.
#[derive(Debug, PartialEq)]
pub struct Said {
    /// When the look was, in seconds after the first picture. It holds for what hasn't moved since.
    pub at: f32,
    /// Nobody is in the picture at all.
    pub nobody: bool,
    /// GONE, AGAIN or 0 for each pixel of a picture twice as fine as the cells. None for nothing.
    pub gone: Option<Vec<u8>>,
}

/// What a look says of the way up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaySaid {
    /// The turn that was claimed; None when it was about the one there is.
    pub claimed: Option<u8>,
    /// Whether that way up is right, and how certain it is of who it sees that way.
    pub agrees: bool,
    pub certain: f32,
}

/// When a look is, whether it is one of the first second's, and the turn it is about if it's only for that.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    at: f32,
    early: bool,
    of: u64,
    claim: Option<Claim>,
}

/// What is known of each pixel from look to look.
#[derive(Default)]
struct Judge {
    /// For how many looks in a row it was room.
    rooms: Vec<u8>,
    /// When it was let go of, in seconds after the first picture, or never.
    let_go: Vec<Option<f32>>,
    /// 1 where somebody was near at the last look.
    near: Vec<u8>,
}

impl Judge {
    /// `says` is what the second model says of the view, 0 to 1.
    fn judge(&mut self, turn: Turn, look: &Look, says: &[f32]) -> Said {
        let (cw, ch) = look.cells;
        let (w, h) = (2 * cw, 2 * ch);
        let whole = View { grid: (w, h), at: Area::WHOLE };
        let (says, mine, there) = (moved_to(says, look.view, whole), moved_to(&look.mine, look.view, whole), within(look.view, (w, h)));
        self.rooms.resize(w * h, 0);
        for (rooms, (says, there)) in self.rooms.iter_mut().zip(says.iter().zip(&there)) {
            if *there {
                *rooms = if *says < ROOM { rooms.saturating_add(1) } else { 0 };
            }
        }
        // For how long each cell has stood still, and whether that's as long as there have been pictures for
        let stood: Vec<f32> = look.moved.iter().map(|m| turn.at - m + HALF).collect();
        let since_first = turn.at - PICTURE;
        let stirring = stood.iter().filter(|s| **s < EMPTY.min(since_first)).count() as f32;
        let seen = says.iter().filter(|s| **s > PERSON).count() as f32;
        let nobody = seen < NOBODY * (w * h) as f32 && stirring < STIRRED * (cw * ch) as f32;
        let calm: Vec<bool> = stood.iter().map(|s| *s >= LONG.min(since_first)).collect();
        let cell = |i: usize| i / w / 2 * cw + i % w / 2;
        let again = self.again(turn, look, &mine, (w, h));
        let need = if turn.early { 1 } else { IN_A_ROW };
        let room: Vec<u8> = (0..w * h).map(|i| u8::from(self.rooms[i] >= need && mine[i] > PERSON && stood[cell(i)] >= STOOD.min(turn.at))).collect();
        let whole_things = things(&room, (w, h), &calm, MOST_OF_IT);
        // It is only believed while it sees most of what plainly is a person, because that moves
        let lively = |i: &usize| there[*i] && mine[*i] > PERSON && !calm[cell(*i)];
        let (moving, known) = (0..w * h).filter(lively).fold((0.0, 0.0), |(all, known), i| (all + 1.0, known + f32::from(u8::from(says[i] > PERSON))));
        let gone = whole_things.filter(|_| known >= BELIEVED * moving).map(|things| {
            let mut gone = spread(&things, w, 3);
            gone.iter_mut().zip(&says).for_each(|(g, says)| *g &= u8::from(*says < UP_TO));
            self.let_go.iter_mut().zip(&gone).filter(|(_, g)| **g > 0).for_each(|(at, _)| *at = Some(turn.at));
            gone
        });
        let gone = match (gone, again) {
            (Some(gone), Some(again)) => Some(gone.iter().zip(again).map(|(g, a)| if *g > 0 { GONE } else { a }).collect()),
            (gone, again) => gone.or(again),
        };
        Said { at: turn.at, nobody, gone }
    }

    /// AGAIN for whole things that were let go of and moved since without anybody near. Furniture stands still and a raised hand the second model missed does not.
    fn again(&mut self, turn: Turn, look: &Look, mine: &[f32], (w, h): (usize, usize)) -> Option<Vec<u8>> {
        let (cw, ch) = look.cells;
        self.let_go.resize(w * h, None);
        self.near.resize(w * h, 0);
        let now = spread(&mine.iter().map(|m| u8::from(*m > PERSON)).collect::<Vec<_>>(), w, NEAR);
        let was = std::mem::replace(&mut self.near, now);
        let near: Vec<u8> = self.near.iter().zip(&was).map(|(now, was)| now | was).collect();
        let mut own = vec![false; cw * ch];
        for (i, at) in self.let_go.iter().enumerate() {
            let cell = i / w / 2 * cw + i % w / 2;
            own[cell] |= near[i] == 0 && at.is_some_and(|at| look.moved[cell] > at.max(turn.at - LATELY));
        }
        let let_go: Vec<u8> = self.let_go.iter().map(|at| u8::from(at.is_some())).collect();
        let mut again = spread(&things(&let_go, (w, h), &own, ITS_OWN)?, w, 3);
        for (i, a) in again.iter_mut().enumerate().filter(|(i, a)| **a > 0 && near[*i] == 0) {
            (*a, self.let_go[i], self.rooms[i]) = (AGAIN, None, 0);
        }
        again.iter_mut().zip(&near).for_each(|(a, near)| *a *= 1 - near);
        Some(again)
    }
}

/// Whether each pixel of the whole picture is well in this view.
fn within(view: View, (w, h): (usize, usize)) -> Vec<bool> {
    let along = |n: usize, at: f32, len: f32, cells: usize| -> Vec<bool> {
        let edge = 0.5 / cells as f32;
        (0..n).map(|i| (edge..=1.0 - edge).contains(&(((i as f32 + 0.5) / n as f32 - at) / len))).collect()
    };
    let (xs, ys) = (along(w, view.at.x, view.at.w, view.grid.0), along(h, view.at.y, view.at.h, view.grid.1));
    ys.iter().flat_map(|y| xs.iter().map(move |x| *x && *y)).collect()
}

/// Only whole things of `room`: large pieces of it, without what thin seams join them, with at least `most` of their cells among `these`. None when there are none.
fn things(room: &[u8], (w, h): (usize, usize), these: &[bool], most: f32) -> Option<Vec<u8>> {
    let (cw, ch) = (w / 2, h / 2);
    let not: Vec<u8> = room.iter().map(|v| 1 - v).collect();
    let thick = spread(&not, w, 2);
    let mut solid = vec![false; cw * ch];
    thick.iter().enumerate().filter(|(_, v)| **v == 0).for_each(|(i, _)| solid[i / w / 2 * cw + i % w / 2] = true);
    let mut keep = vec![0u8; w * h];
    let (mut any, mut piece) = (false, Vec::new());
    for first in 0..cw * ch {
        if !std::mem::take(&mut solid[first]) {
            continue;
        }
        piece.clear();
        piece.push(first);
        let mut next = 0;
        while let Some(&at) = piece.get(next) {
            next += 1;
            let (x, y) = (at % cw, at / cw);
            for (there, to) in [(x > 0, at.wrapping_sub(1)), (x + 1 < cw, at + 1), (y > 0, at.wrapping_sub(cw)), (y + 1 < ch, at + cw)] {
                if there && std::mem::take(&mut solid[to]) {
                    piece.push(to);
                }
            }
        }
        let of_these = piece.iter().filter(|at| these[**at]).count() as f32;
        if piece.len() as f32 >= THING * (cw * ch) as f32 && of_these >= most * piece.len() as f32 {
            any = true;
            for at in &piece {
                let corner = at / cw * 2 * w + at % cw * 2;
                [corner, corner + 1, corner + w, corner + w + 1].iter().for_each(|i| keep[*i] = 1);
            }
        }
    }
    any.then(|| {
        let mut out = spread(&keep, w, 4);
        out.iter_mut().zip(room).for_each(|(o, r)| *o &= r);
        out
    })
}

/// One stream's second looks: when they are due, and what came of them.
#[derive(Default)]
pub struct SecondLook {
    /// The first picture's time, and which of its looks is next.
    began: u64,
    next: usize,
    /// Whether one is on its way.
    out: bool,
    /// Shared with the look that is out, so one that comes to nothing leaves it as it was.
    judge: Arc<Mutex<Judge>>,
    /// In a Mutex only so that a finder can be read from several threads.
    answer: Option<Mutex<Receiver<Answer>>>,
    /// What came of the last one and wasn't asked for yet.
    said: Option<Said>,
    way: Option<WaySaid>,
}

type Answer = (Option<Said>, Option<WaySaid>);

impl SecondLook {
    /// How many seconds a picture is after the first. One that follows no other is the first.
    pub fn time(&mut self, time_ns: u64, follows: bool) -> f32 {
        if !follows {
            *self = SecondLook { began: time_ns, ..SecondLook::default() };
        }
        (time_ns.saturating_sub(self.began) as f64 / 1e9) as f32
    }

    /// Whose turn it is to be looked at with this picture. While the app is behind (FrameContext's effort) every second one is left out. A claim is looked at as soon as nothing else is.
    pub fn turn(&mut self, now: f32, effort: u8, claim: Option<Claim>) -> Option<Turn> {
        if claim.is_some() && !self.out {
            self.out = true;
            return Some(Turn { at: now, early: false, of: self.began, claim });
        }
        let due = |n: usize| EARLY.get(n).copied().unwrap_or_else(|| FROM_THEN + (n - EARLY.len()) as f32);
        if self.out || now + HALF < due(self.next) {
            return None;
        }
        // Late, it still is the look that was due last
        while now + HALF >= due(self.next + 1) {
            self.next += 1;
        }
        let early = self.next < EARLY.len();
        self.next += 1 + usize::from(effort > 0 && !early);
        self.out = true;
        Some(Turn { at: now, early, of: self.began, claim: None })
    }

    /// Looks beside the pictures, once a turn's Look is there to be had. One that finds no room or whose stream began anew is left out.
    pub fn look(&mut self, turn: Turn, look: impl FnOnce() -> Option<Look> + Send + 'static) {
        if turn.of != self.began || !self.out {
            return;
        }
        let (send, answer) = sync_channel(1);
        let judge = self.judge.clone();
        self.out = beside(Box::new(move |runner| {
            let Some(look) = look() else { return };
            let own = asked(runner, &look, look.way);
            let answer = if let Some(claim) = turn.claim {
                let turned = asked(runner, &look, claim.way);
                (None, Some(WaySaid { claimed: Some(claim.way), agrees: backed(&turned, &own, claim, look.view), certain: turned.certain }))
            } else {
                let way = WaySaid { claimed: None, agrees: look.way == 0 || own.somebody() && own.certain + CLEARLY >= asked(runner, &look, 0).certain, certain: own.certain };
                let says: Vec<f32> = own.sure.iter().map(|v| f32::from(*v) / 255.0).collect();
                (Some(judge.lock().unwrap_or_else(PoisonError::into_inner).judge(turn, &look, &says)), Some(way))
            };
            // Nobody waits for it any more when the stream has gone
            let _ = send.send(answer);
        }));
        self.answer = self.out.then(|| Mutex::new(answer));
        #[cfg(any(test, feature = "scalar-switch"))]
        if AT_ONCE.get() {
            self.wait();
        }
    }

    /// What came of the last look, once.
    pub fn said(&mut self) -> Option<Said> {
        self.hear();
        self.said.take()
    }

    /// What the last look said of the way up, once.
    pub fn way(&mut self) -> Option<WaySaid> {
        self.hear();
        self.way.take()
    }

    fn hear(&mut self) {
        let Some(answer) = self.answer.as_mut() else { return };
        match answer.get_mut().unwrap_or_else(PoisonError::into_inner).try_recv() {
            Ok(answer) => (self.said, self.way) = answer,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
        }
        (self.answer, self.out) = (None, false);
    }
}

/// For tests here and of the card's half.
#[cfg(any(test, feature = "scalar-switch"))]
impl SecondLook {
    /// As if this had come of a look.
    pub fn has_said(&mut self, said: Said) {
        self.said = Some(said);
    }

    pub fn has_said_of_the_way(&mut self, said: WaySaid) {
        self.way = Some(said);
    }

    /// Nothing is looked at from now on.
    pub fn rest(&mut self) {
        self.next = 1 << 30;
    }

    /// Waits for the look that is on its way, if any.
    fn wait(&mut self) {
        let Some(answer) = self.answer.take() else { return };
        if let Ok(answer) = answer.into_inner().unwrap_or_else(PoisonError::into_inner).recv() {
            (self.said, self.way) = answer;
        }
        self.out = false;
    }
}

#[cfg(any(test, feature = "scalar-switch"))]
thread_local! {
    static AT_ONCE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// From now on this thread waits for every look it asks for, so a test's pictures can come as fast as they like.
#[cfg(any(test, feature = "scalar-switch"))]
pub fn answer_at_once() {
    AT_ONCE.set(true);
}

/// What the second model says of a view turned one way: how sure it is of each of the view's own pixels, and how certain of the whole.
struct Asked {
    sure: Vec<u8>,
    certain: f32,
}

impl Asked {
    /// How many pixels are more person than not.
    fn person(&self) -> usize {
        self.sure.iter().filter(|v| **v >= 128).count()
    }

    fn somebody(&self) -> bool {
        self.person() as f32 >= NOBODY * self.sure.len() as f32
    }
}

fn asked(runner: &mut Runner, look: &Look, way: u8) -> Asked {
    let (w, h) = look.view.grid;
    let stood = if way % 2 == 1 { (h, w) } else { (w, h) };
    let sure = runner.run(&turned::<3, u8>(colours(&look.colours), (w, h), way), &[], stood);
    Asked { certain: certainty(&sure, stood.0), sure: turned::<1, u8>(sure, stood, (4 - way) % 4) }
}

/// Whether a turn is right: it stands somebody up who is where the claim has them. The model sees someone lying down as well, so only being clearly more certain of them without the turn speaks against it, and where it sees nobody without the turn it has to be all the more certain: an empty room can look like a person on its side.
fn backed(turned: &Asked, own: &Asked, claim: Claim, view: View) -> bool {
    let (w, at) = (view.grid.0, claim.person);
    let inside = turned.sure.iter().enumerate().filter(|(i, v)| {
        let (x, y) = (((i % w) as f32 + 0.5) / w as f32 * view.at.w + view.at.x, ((i / w) as f32 + 0.5) / view.grid.1 as f32 * view.at.h + view.at.y);
        **v >= 128 && (at.x..=at.x + at.w).contains(&x) && (at.y..=at.y + at.h).contains(&y)
    }).count();
    let enough = if own.somebody() { own.certain - CLEARLY } else { FINE };
    turned.somebody() && 2 * inside >= turned.person() && turned.certain >= enough
}

type Job = Box<dyn FnOnce(&mut Runner) + Send>;
/// How many looks may wait, which is one for every stream there can be, and how long the thread for them stays without any: it takes several MB, which are free again between looks.
const WAITING: usize = crate::output::MAX_STREAMS as usize;
const IDLE: Duration = Duration::from_millis(200);

/// Has the one thread for all streams' looks do this one. False when it has too many already.
fn beside(job: Job) -> bool {
    static WORKER: Mutex<Option<SyncSender<Job>>> = Mutex::new(None);
    let mut worker = WORKER.lock().unwrap_or_else(PoisonError::into_inner);
    let job = match worker.as_ref() {
        Some(jobs) => match jobs.try_send(job) {
            Ok(()) => return true,
            Err(TrySendError::Full(_)) => return false,
            Err(TrySendError::Disconnected(job)) => job,
        },
        None => job,
    };
    let (send, jobs) = sync_channel::<Job>(WAITING);
    let work = move || {
        crate::priority::behind_the_frames_unless_testing();
        let mut runner = Runner::of(Net::plain());
        loop {
            match jobs.recv_timeout(IDLE) {
                Ok(job) => job(&mut runner),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return,
            }
        }
    };
    let started = std::thread::Builder::new().name("second-look".into()).spawn(work).is_ok() && send.try_send(job).is_ok();
    *worker = started.then_some(send);
    started
}

#[cfg(test)]
#[path = "second_look_tests.rs"]
mod tests;
