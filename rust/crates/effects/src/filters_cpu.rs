//! The Filters plugin's pixel maths on the processor, for a computer without a graphics card or one the balancer keeps busy with something else. The looks are
//! the shaders' (filter_*.wgsl) and take the same numbers. Everything works on the camera's own planes. A filter that only changes brightness reads and writes
//! the Y plane alone. One that changes colours works out what becomes of the darkest and the brightest pixel of each 2 x 2 block, which share one colour sample,
//! and moves the block's four pixels along the line between those. Sizes are in pixels of a 1080p frame, scaled to the picture they run on.

use crate::imgops::{blur_quick, Gray};
use telescope_core::lanes::Lanes;
use telescope_core::{avx2_too, lanes_too};
use telescope_core::blocks::{byte, each_block_row, in_block_rows, in_rows, look_at_blocks, luma_of, means, padded, whole, Blocks, Copied, Lines, BLUE_U, GREEN_U, GREEN_V, PARTS, RED_V};
pub use telescope_core::blocks::{on_planes, Planes};
use telescope_core::workers::each_part;

/// How far a sharpened pixel may go past the brightest or darkest of its 3 x 3 neighbours, so a strong edge doesn't get a halo.
pub const HALO: f32 = 0.03;
/// What clarity's range weight forgives: neighbours this much brighter or darker count less, so an edge isn't blurred across.
pub const CLARITY_RANGE: f32 = 0.1;
/// The grid dehaze looks for the darkest colour on is 5 x 5 taps, this many pixels of a 1080p frame apart.
pub const DEHAZE_TAP_1080: f32 = 5.0;
/// The air light dehaze assumes: nearly white, since the haze is a lamp, a window or a dirty lens.
pub const AIR: f32 = 0.92;
/// The most haze dehaze takes out (1.0 would call a flat grey picture all haze) and the least light it lets a pixel keep.
pub const DEHAZE_MOST: f32 = 0.6;
pub const DEHAZE_FLOOR: f32 = 0.25;
/// Skin smoothing's bilateral grid is 7 x 7 taps this many pixels of a 1080p frame apart, and forgives this much colour difference.
pub const SKIN_TAP_1080: f32 = 2.0;
pub const SKIN_RANGE: f32 = 0.09;
/// Where glow starts to pick up brightness, and where it picks up all of it.
pub const GLOW_FROM: f32 = 0.55;

pub struct Sharpen {
    /// How much of the detail is added back (0..2)
    pub amount: f32,
    /// The blur the detail is what's left over from, in pixels of a 1080p frame
    pub sigma: f32,
    /// Detail smaller than this (in brightness, 0..1) is left alone, and it comes in fully at twice this
    pub gate: f32,
}

pub struct Clarity {
    /// -1.5..1.5: more local contrast, or less
    pub amount: f32,
}

pub struct Dehaze {
    pub strength: f32,
}

pub struct DenoiseSpace {
    /// How different two colours can be and still be called the same thing, 0..1
    pub range: f32,
}

pub struct DenoiseTime {
    /// How different the picture can be from the last one, as noise, before it counts as something moving
    pub tolerance: f32,
    /// The most of the last picture that is kept (0..1)
    pub keep: f32,
}

pub struct Skin {
    pub strength: f32,
}

pub struct Finish {
    /// -1..1: darken the corners, or lighten them
    pub vignette: f32,
    /// 0..1: where the dark starts, from the middle out
    pub vignette_inner: f32,
    /// 0 follows the frame's shape, 1 is a circle
    pub vignette_round: f32,
    pub glow: f32,
    /// How far the glow spreads, in pixels of a 1080p frame
    pub glow_radius: f32,
    pub grain: f32,
    /// A grain's size in pixels of a 1080p frame
    pub grain_size: f32,
}

/// Pixels of a 1080p frame to pixels of this one.
pub fn scale_of(h: usize) -> f32 {
    h as f32 / 1080.0
}

#[inline(always)]
fn smoothstep(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The high half of a product, for whole numbers without a sign.
#[inline(always)]
fn high_half(a: u16, b: u16) -> u16 {
    ((a as u32 * b as u32) >> 16) as u16
}

/// smoothstep from a value to twice that, in 1/32768ths.
#[derive(Clone, Copy)]
struct Past<L> {
    from: L,
    over: L,
}

impl<L: Lanes> Past<L> {
    #[inline(always)]
    fn new(from: i16) -> Past<L> {
        Past { from: L::all(from), over: L::all(32767 / from) }
    }

    #[inline(always)]
    fn at(self, x: L) -> L {
        let t = x.less(self.from).most(L::all(0)).least(self.from).times_whole(self.over);
        t.times(t).times(L::all(24576).less(t.down::<1>())).least(L::all(8191)).up::<2>()
    }
}

/// Where the pixels of a line `by` times smaller sit under n pixels: the two next to each and how far towards the second.
fn between(n: usize, by: f32, small: usize) -> Vec<(u32, u32, f32)> {
    (0..n).map(|i| {
        let p = ((i as f32 + 0.5) / by - 0.5).clamp(0.0, small as f32 - 1.0);
        let at = p as usize;
        (at as u32, (at + 1).min(small - 1) as u32, p - at as f32)
    }).collect()
}

/// A row of a small picture, `ch` values a pixel, stretched along itself.
pub fn stretch(small: &[f32], ch: usize, at: &[(u32, u32, f32)], out: &mut [f32]) {
    for (o, &(a, b, t)) in out.chunks_exact_mut(ch).zip(at) {
        for c in 0..ch {
            let (from, to) = (small[a as usize * ch + c], small[b as usize * ch + c]);
            o[c] = from + (to - from) * t;
        }
    }
}

avx2_too! {
    pub fn blend_rows(a: &[f32], b: &[f32], t: f32, out: &mut [f32]) {
        for (o, (a, b)) in out.iter_mut().zip(a.iter().zip(b)) {
            *o = a + (b - a) * t;
        }
    }
}

// ── Brightness alone ──────────────────────────────────────────────

/// The mean brightness of each f x f block, in the plane's own levels; at the edges of the pixels there are.
fn shrink(y: &[u8], w: usize, h: usize, f: usize) -> (Vec<f32>, usize, usize) {
    let (sw, sh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = vec![0f32; sw * sh];
    in_rows(&mut out, sw, |first, rows| {
        let mut sums = vec![0u16; w];
        for (k, out) in rows.chunks_exact_mut(sw).enumerate() {
            let from = (first + k) * f;
            let lines = f.min(h - from);
            sums.fill(0);
            for line in y[from * w..][..lines * w].chunks_exact(w) {
                add_line(line, &mut sums);
            }
            for (o, block) in out.iter_mut().zip(sums.chunks(f)) {
                *o = block.iter().map(|v| *v as u32).sum::<u32>() as f32 / (block.len() * lines) as f32;
            }
        }
    });
    (out, sw, sh)
}

avx2_too! {
    fn add_line(line: &[u8], sums: &mut [u16]) {
        for (s, v) in sums.iter_mut().zip(line) {
            *s += *v as u16;
        }
    }
}

/// How the card blurs for sharpen on a picture h pixels high: how many times smaller it works (0 for on the picture itself), and along each axis where its two taps to a side sit and how much each counts. Every tap is between two pixels, so the four stand for seven.
pub fn sharpen_taps(sigma: f32, h: usize) -> (u32, [f32; 4]) {
    let sigma = (sigma * scale_of(h)).max(0.4);
    let shrink = if sigma <= 1.2 { 0 } else { [2, 4, 8].into_iter().find(|f| sigma <= 1.3 * *f as f32).unwrap_or(16) };
    // What making it smaller and scaling it back up already blur is left out of the Gaussian
    let f = shrink.max(1) as f32;
    let already = if shrink > 0 { (f * f - 1.0) / 12.0 + f * f / 6.0 } else { 0.0 };
    let spread = ((sigma * sigma - already) / (f * f)).max(0.05);
    let raw: [f32; 4] = std::array::from_fn(|i| (-((i * i) as f32) / (2.0 * spread)).exp());
    let total = raw[0] + 2.0 * (raw[1] + raw[2] + raw[3]);
    let [w0, w1, w2, w3] = raw.map(|w| w / total);
    let (near, far) = (w0 / 2.0 + w1, w2 + w3);
    (shrink, [w1 / near, near, if far > 0.0 { 2.0 + w3 / far } else { 2.0 }, far])
}

/// Half a Gaussian's weights from the middle out, adding up to one with both sides.
fn weights<const N: usize>(sigma: f32) -> [f32; N] {
    let raw: [f32; N] = std::array::from_fn(|i| (-((i * i) as f32) / (2.0 * sigma * sigma)).exp());
    let total = raw[0] + 2.0 * raw[1..].iter().sum::<f32>();
    raw.map(|w| w / total)
}

/// Rows five pixels tall down a picture's column blurred with weights in 1/65536ths, in 1/128ths of a level.
fn narrow_weights(sigma: f32) -> [u16; 5] {
    weights::<5>(sigma).map(|w| (w * 65536.0).round().min(65535.0) as u16)
}

avx2_too! {
    fn blur_down(rows: &[&[u8]; 9], k: &[u16; 5], out: &mut [u16]) {
        let n = out.len();
        let r: [&[u8]; 9] = std::array::from_fn(|i| &rows[i][..n]);
        for x in 0..n {
            let pair = |i: usize| (r[4 - i][x] as u16 + r[4 + i][x] as u16) << 7;
            out[x] = high_half((r[4][x] as u16) << 7, k[0]) + high_half(pair(1), k[1]) + high_half(pair(2), k[2]) + high_half(pair(3), k[3]) + high_half(pair(4), k[4]);
        }
    }
}

avx2_too! {
    /// line has four values more at each end. The result is in 1/32nds of a level.
    fn blur_across(line: &[u16], k: &[u16; 5], out: &mut [i16]) {
        let n = out.len();
        let at: [&[u16]; 9] = std::array::from_fn(|i| &line[i..][..n]);
        for x in 0..n {
            let pair = |i: usize| at[4 - i][x] + at[4 + i][x];
            let sum = high_half(at[4][x], k[0]) + high_half(pair(1), k[1]) + high_half(pair(2), k[2]) + high_half(pair(3), k[3]) + high_half(pair(4), k[4]);
            // Each of the ten multiplies on the way rounded down, half a step on average, and two more round this
            out[x] = ((sum + 7) >> 2) as i16;
        }
    }
}

avx2_too! {
    fn low_and_high(rows: [&[u8]; 3], low: &mut [u8], high: &mut [u8]) {
        let n = low.len();
        let (a, b, c, high) = (&rows[0][..n], &rows[1][..n], &rows[2][..n], &mut high[..n]);
        for x in 0..n {
            low[x] = a[x].min(b[x]).min(c[x]);
            high[x] = a[x].max(b[x]).max(c[x]);
        }
    }
}

/// Three neighbours along a row put together, for each of the values between the first and the last. A function, as a closure isn't always built into the row it is for.
#[inline(always)]
fn three_bytes<L: Lanes>(row: &[u8], join: fn(L, L) -> L) -> L {
    let n = row.len();
    join(join(L::load_bytes(&row[..n - 2]), L::load_bytes(&row[1..n - 1])), L::load_bytes(&row[2..]))
}

#[inline(always)]
fn sum_of_three<L: Lanes>(row: &[i16]) -> L {
    let n = row.len();
    L::load(&row[..n - 2]).plus(L::load(&row[1..n - 1])).plus(L::load(&row[2..]))
}

lanes_too! {
    /// low and high have one value more at each end, blur is in 1/32nds of a level.
    fn sharpen_row<L>(blur: &[i16], low: &[u8], high: &[u8], p: &Sharpen, y: &mut [u8]) {
        let n = y.len();
        let halo = L::all((HALO * 219.0 * LEVEL + 0.5) as i16);
        let gate = (p.gate * 219.0 * LEVEL + 0.5) as i16;
        // With no gate every bit of detail counts
        let open = L::all(if gate > 0 { 0 } else { 32767 });
        let gate = Past::<L>::new(gate.max(1));
        let half = L::all((p.amount * 0.5 * 32768.0).min(32767.0) as i16);
        let (black, white, round) = (L::all(16 << 5), L::all(235 << 5), L::all(16));
        for x in (0..n).step_by(L::N) {
            let here = L::load_bytes(&y[x..n]).up::<5>();
            let d = here.less(L::load(&blur[x..n]));
            let wanted = d.up::<1>().times(gate.at(d.size()).most(open)).times(half);
            let least = three_bytes(&low[x..n + 2], L::least).up::<5>().less(halo);
            let most = three_bytes(&high[x..n + 2], L::most).up::<5>().plus(halo);
            let to = here.plus(wanted).most(least).least(most).most(here.least(black)).least(here.most(white));
            to.plus(round).down::<5>().store_bytes(&mut y[x..n]);
        }
    }
}

/// What a level is in the 16-bit rows sharpen and clarity work with.
const LEVEL: f32 = 32.0;

avx2_too! {
    /// A row of a picture F times smaller stretched along itself, in 1/32nds of a level. `line` has one value more at each end.
    fn stretch_row(f: usize, line: &[f32], out: &mut [i16]) {
        match f {
            2 => stretch_by::<2>(line, out),
            4 => stretch_by::<4>(line, out),
            8 => stretch_by::<8>(line, out),
            _ => stretch_by::<16>(line, out),
        }
    }
}

#[inline(always)]
fn stretch_by<const F: usize>(line: &[f32], out: &mut [i16]) {
    let along: [f32; F] = std::array::from_fn(|i| (i as f32 + 0.5) / F as f32);
    // The first half block is before the first small pixel's middle
    let (first, rest) = out.split_at_mut((F / 2).min(out.len()));
    first.fill((line[0] * LEVEL + 0.5) as i16);
    for (pair, out) in line[1..].windows(2).zip(rest.chunks_mut(F)) {
        let step = pair[1] - pair[0];
        let run: [i16; F] = std::array::from_fn(|i| whole((pair[0] + step * along[i]) * LEVEL) as i16);
        if let Ok(out) = <&mut [i16; F]>::try_from(&mut *out) {
            *out = run;
        } else {
            out.copy_from_slice(&run[..out.len()]);
        }
    }
}

lanes_too! {
    fn between_rows<L>(a: &[i16], b: &[i16], t: i16, out: &mut [i16]) {
        let t = L::all(t);
        for ((out, a), b) in out.chunks_mut(L::N).zip(a.chunks(L::N)).zip(b.chunks(L::N)) {
            let a = L::load(a);
            a.plus(L::load(b).less(a).times(t)).store(out);
        }
    }
}

pub fn sharpen(p: &mut Planes, s: &Sharpen) {
    if s.amount <= 0.0 {
        return;
    }
    let (w, h) = (p.w, p.h);
    let sigma = (s.sigma * scale_of(h)).max(0.4);
    let (by, _) = sharpen_taps(s.sigma, h);
    let source = Copied::of(p.y);
    let from = |y: isize| &source.0[y.clamp(0, h as isize - 1) as usize * w..][..w];
    // A wide blur is made on a small picture, less what the shrinking and stretching blur already, and stretched along its rows
    let small = (by > 0).then(|| {
        let f = by as usize;
        let (small, sw, sh) = shrink(&source.0, w, h, f);
        let already = ((f * f) as f32 - 1.0) / 12.0 + (f * f) as f32 / 6.0;
        let spread = ((sigma * sigma - already) / (f * f) as f32).max(0.05).sqrt();
        let small = blur_quick(&small, sw, sh, 1, spread as f64);
        let mut wide = vec![0i16; w * sh];
        in_rows(&mut wide, w, |first, rows| {
            let mut line = Vec::new();
            for (n, row) in rows.chunks_exact_mut(w).enumerate() {
                padded(&small[(first + n) * sw..][..sw], 1, &mut line);
                stretch_row(f, &line, row);
            }
        });
        (wide, between(h, f as f32, sh))
    });
    let k = narrow_weights(sigma);
    in_rows(p.y, w, |first, rows| {
        let (mut down, mut line, mut blur) = (vec![0u16; w], Vec::new(), vec![0i16; w]);
        let (mut low, mut high) = (vec![0u8; w], vec![0u8; w]);
        let (mut low_line, mut high_line) = (Vec::new(), Vec::new());
        for (n, row) in rows.chunks_exact_mut(w).enumerate() {
            let y = (first + n) as isize;
            match &small {
                Some((wide, down)) => {
                    let (a, b, t) = down[y as usize];
                    between_rows(&wide[a as usize * w..][..w], &wide[b as usize * w..][..w], (t * 32767.0) as i16, &mut blur);
                }
                None => {
                    blur_down(&std::array::from_fn(|i| from(y + i as isize - 4)), &k, &mut down);
                    padded(&down, 4, &mut line);
                    blur_across(&line, &k, &mut blur);
                }
            }
            low_and_high([from(y - 1), from(y), from(y + 1)], &mut low, &mut high);
            padded(&low, 1, &mut low_line);
            padded(&high, 1, &mut high_line);
            sharpen_row(&blur, &low_line, &high_line, s, row);
        }
    });
}

/// The spacing, in whole pixels, of clarity's taps and the size of the picture it blurs.
pub fn clarity_step(h: usize) -> usize {
    ((24.0 * scale_of(h) / 4.0 + 0.5).floor() as usize).max(1)
}

/// How much a neighbour this far off in 1/32nds of a level counts in clarity's base, in 1/32768ths. Also the difference in 1/256ths, held where the weight has gone.
#[inline(always)]
fn alike<L: Lanes>(d: L) -> (L, L) {
    let e = d.held(-2800, 2800).up::<3>();
    // (1 - x / 8) to the 8th for e^-x, a little wider to sit on it where it counts. The square is in half levels.
    const K: i16 = (0.93 / (16.0 * (CLARITY_RANGE * 219.0) * (CLARITY_RANGE * 219.0)) * 32768.0 / 4.0 * 32768.0) as i16;
    let t = L::all(32767).less(e.times(e).up::<1>().times(L::all(K)));
    let t = t.most(L::all(0));
    let t = t.times(t);
    let t = t.times(t);
    (t.times(t), e)
}

lanes_too! {
    /// The edge-aware mean of every pixel of a row over the 9 x 9 around it, as how far off it is: sum in 1/256ths of a level, total in 1/32768ths. Rows have four values more at each end.
    fn alike_ones<L>(rows: &[&[i16]; 9], near: &[[i16; 9]; 9], sum: &mut [i16], total: &mut [i16]) {
        let n = sum.len();
        for x in (0..n).step_by(L::N) {
            let here = L::load(&rows[4][x + 4..n + 4]);
            let (mut s, mut t) = (L::all(0), L::all(0));
            for (row, near) in rows.iter().zip(near) {
                for (i, near) in near.iter().enumerate().filter(|(_, near)| **near != 0) {
                    let (w, e) = alike(L::load(&row[x + i..n + i]).less(here));
                    let w = w.times(L::all(*near));
                    s = s.plus(e.times(w));
                    t = t.plus(w);
                }
            }
            s.store(&mut sum[x..n]);
            t.store(&mut total[x..n]);
        }
    }
}

/// The small rows above or below a run of pixels, set out under them f times each and starting f early: brightness, then base.
struct Laid {
    row: u32,
    light: Vec<i16>,
    base: Vec<i16>,
}

/// What one small pixel adds for the pixels next to it: how far its base is from them, and its weight.
#[inline(always)]
fn one_around<L: Lanes>(here: L, light: &[i16], base: &[i16], near: L) -> (L, L) {
    let w = alike(L::load(light).less(here)).0.times(near);
    (L::load(base).less(here).held(-4095, 4095).up::<3>().times(w), w)
}

lanes_too! {
    /// The four small pixels around each pixel say how far off its base is, each counting for less the more its brightness differs: `sum` in 1/256ths of a level over `total`.
    fn four_around<L>(f: usize, above: [&[i16]; 2], below: [&[i16]; 2], across: &[i16], t: i16, y: &[u8], sum: &mut [i16], total: &mut [i16]) {
        let n = y.len();
        let (t, one) = (L::all(t), L::all(32767));
        for x in (0..n).step_by(L::N) {
            let here = L::load_bytes(&y[x..]).up::<5>();
            let right = L::load(&across[x..n]);
            let (right_low, left_low) = (right.times(t), one.less(right).times(t));
            let run = |off: usize| x + off..n + off;
            let a = one_around(here, &above[0][run(0)], &above[1][run(0)], one.less(right).less(left_low));
            let b = one_around(here, &above[0][run(f)], &above[1][run(f)], right.less(right_low));
            let c = one_around(here, &below[0][run(0)], &below[1][run(0)], left_low);
            let d = one_around(here, &below[0][run(f)], &below[1][run(f)], right_low);
            a.0.plus(b.0).plus(c.0).plus(d.0).store(&mut sum[x..n]);
            a.1.plus(b.1).plus(c.1).plus(d.1).store(&mut total[x..n]);
        }
    }
}

avx2_too! {
    /// Pulls a row towards or away from its base. Where all four around a pixel differ too much, a thin line the small picture lost, it is its own.
    fn off_base(sum: &[i16], total: &[i16], amount: f32, y: &mut [u8]) {
        let n = y.len();
        let (sum, total) = (&sum[..n], &total[..n]);
        for x in 0..n {
            let off = sum[x] as f32 * (32768.0 / 256.0) / (total[x] as f32 + 3.0);
            let here = y[x] as f32;
            let light = (here - 16.0) * (1.0 / 219.0);
            let tones = 0.3 + 2.8 * light * (1.0 - light);
            y[x] = byte((here - amount * off * tones).max(here.min(16.0)).min(here.max(235.0)));
        }
    }
}

pub fn clarity(p: &mut Planes, c: &Clarity) {
    if c.amount == 0.0 {
        return;
    }
    let (w, h) = (p.w, p.h);
    let f = clarity_step(h);
    let (small, sw, sh) = shrink(p.y, w, h, f);
    let small: Vec<i16> = small.iter().map(|v| (v * LEVEL + 0.5) as i16).collect();
    // Every other tap in a circle does as well as all 81
    let near = |i: usize, j: isize| {
        let i = i as isize - 4;
        let far = i * i + j * j;
        if (i + j) % 2 == 0 && far <= 18 { (-far as f32 / 8.0).exp() } else { 0.0 }
    };
    let all: f32 = (-4..=4).flat_map(|j| (0..9).map(move |i| near(i, j))).sum();
    let near: [[i16; 9]; 9] = std::array::from_fn(|j| std::array::from_fn(|i| (near(i, j as isize - 4) / all * 32700.0 + 0.5) as i16));
    // The small picture with four more at every side
    let (pw, mut wide) = (sw + 8, Vec::with_capacity((sw + 8) * sh));
    let mut line = Vec::new();
    for row in small.chunks_exact(sw) {
        padded(row, 4, &mut line);
        wide.extend_from_slice(&line);
    }
    let mut base = vec![0i16; sw * sh];
    in_rows(&mut base, sw, |first, rows| {
        let (mut sum, mut total) = (vec![0i16; sw], vec![0i16; sw]);
        for (n, out) in rows.chunks_exact_mut(sw).enumerate() {
            let y = first + n;
            alike_ones(&std::array::from_fn(|j| &wide[(y + j).saturating_sub(4).min(sh - 1) * pw..][..pw]), &near, &mut sum, &mut total);
            for ((out, centre), (sum, total)) in out.iter_mut().zip(&small[y * sw..]).zip(sum.iter().zip(&total)) {
                *out = centre + whole(*sum as f32 * (32768.0 * LEVEL / 256.0) / (*total).max(1) as f32) as i16;
            }
        }
    });
    let (across, down) = (between(w, f as f32, sw), between(h, f as f32, sh));
    let towards: Vec<i16> = across.iter().map(|a| (a.2 * 32767.0) as i16).collect();
    in_rows(p.y, w, |first, rows| {
        let lay_out = |from: &[i16], row: u32, out: &mut Vec<i16>| {
            out.clear();
            let from = &from[row as usize * sw..][..sw];
            // One block before the first and two after the last, so a pixel's left and right are a block apart everywhere
            for v in [from[0]].iter().chain(from).chain([from[sw - 1]; 2].iter()) {
                out.extend(std::iter::repeat_n(*v, f));
            }
            out.drain(..f - f / 2);
        };
        let (mut sum, mut total) = (vec![0i16; w], vec![0i16; w]);
        let mut laid = [0, 1].map(|_| Laid { row: u32::MAX, light: Vec::new(), base: Vec::new() });
        for (n, row) in rows.chunks_exact_mut(w).enumerate() {
            let (a, b, t) = down[first + n];
            if laid[1].row == a {
                laid.swap(0, 1);
            }
            for (have, want) in laid.iter_mut().zip([a, b]) {
                if have.row != want {
                    have.row = want;
                    lay_out(&small, want, &mut have.light);
                    lay_out(&base, want, &mut have.base);
                }
            }
            four_around(f, [&laid[0].light, &laid[0].base], [&laid[1].light, &laid[1].base], &towards, (t * 32767.0) as i16, row, &mut sum, &mut total);
            off_base(&sum, &total, c.amount, row);
        }
    });
}

/// pcg's hash of a whole number, which the shader does the same with.
pub fn pcg(v: u32) -> u32 {
    let s = v.wrapping_mul(747796405).wrapping_add(2891336453);
    let w = ((s >> ((s >> 28) + 4)) ^ s).wrapping_mul(277803737);
    (w >> 22) ^ w
}

/// A grain's brightness change at a cell on one frame, -1..1 and bunched towards 0 (two uniform numbers added).
pub fn grain_at(cx: u32, cy: u32, number: u32) -> f32 {
    let h = pcg(cx.wrapping_add(pcg(cy.wrapping_add(pcg(number)))));
    let a = h as f32 / 4294967296.0;
    let b = pcg(h ^ 0x9E3779B9) as f32 / 4294967296.0;
    a + b - 1.0
}

avx2_too! {
    fn grain_row(seed: u32, out: &mut [i16]) {
        for (i, o) in out.iter_mut().enumerate() {
            let h = pcg((i as u32).wrapping_add(seed));
            // Two uniform numbers added, as grain_at has them
            *o = ((h >> 17) as i32 + (pcg(h ^ 0x9E3779B9) >> 17) as i32 - 32767) as i16;
        }
    }
}

lanes_too! {
    /// noise is in 1/32768ths, most how many 1/64ths of a level a full one adds to a mid-tone.
    fn add_grain<L>(noise: &[i16], most: i16, y: &mut [u8]) {
        let (most, quarter, half) = (L::all(most), L::all(8192), L::all(32));
        for (y, noise) in y.chunks_mut(L::N).zip(noise.chunks(L::N)) {
            let here = L::load_bytes(y).held(16, 235);
            // 0..1 over the video range in 1/32768ths, then what a tone takes: a quarter at the ends and all of it in the middle
            let light = here.less(L::all(16)).times_whole(L::all(149));
            let bump = light.times(L::all(32767).less(light));
            let tone = quarter.plus(bump).plus(bump).plus(bump);
            here.up::<6>().plus(most.times(tone).times(L::load(noise))).plus(half).down::<6>().held(16, 235).store_bytes(y);
        }
    }
}

/// Each value `by` times.
fn repeat(cells: &[i16], by: usize, out: &mut [i16]) {
    #[inline(always)]
    fn fixed<const BY: usize>(cells: &[i16], out: &mut [i16]) {
        let (blocks, rest) = out.as_chunks_mut::<BY>();
        blocks.iter_mut().zip(cells).for_each(|(block, v)| *block = [*v; BY]);
        rest.fill(cells[blocks.len().min(cells.len() - 1)]);
    }
    match by {
        1 => out.copy_from_slice(&cells[..out.len()]),
        2 => fixed::<2>(cells, out),
        3 => fixed::<3>(cells, out),
        4 => fixed::<4>(cells, out),
        _ => out.chunks_mut(by).zip(cells).for_each(|(block, v)| block.fill(*v)),
    }
}

fn add_film_grain(p: &mut Planes, f: &Finish, number: u32) {
    let w = p.w;
    let cell = (f.grain_size * scale_of(p.h) + 0.5).floor().max(1.0) as usize;
    let seed = pcg(number);
    let most = (f.grain * 0.12 * 219.0 * 64.0) as i16;
    in_rows(p.y, w, |first, rows| {
        let (mut cells, mut noise, mut have) = (vec![0i16; w.div_ceil(cell)], vec![0i16; w], None);
        for (n, row) in rows.chunks_exact_mut(w).enumerate() {
            let cy = (first + n) / cell;
            if have.replace(cy) != Some(cy) {
                grain_row(pcg((cy as u32).wrapping_add(seed)), &mut cells);
                repeat(&cells, cell, &mut noise);
            }
            add_grain(&noise, most, row);
        }
    });
}

// ── Colours ───────────────────────────────────────────────────────

/// The spacing, in whole pixels, of dehaze's taps.
pub fn dehaze_step(h: usize) -> usize {
    ((DEHAZE_TAP_1080 * scale_of(h) + 0.5).floor() as usize).max(1)
}

/// The picture's gamma that dehaze undoes and redoes its maths through: the haze adds light, and light adds up in linear values.
pub const GAMMA: f32 = 2.2;

avx2_too! {
    fn darkest(r: &[f32], g: &[f32], b: &[f32], out: &mut [u8]) {
        let n = out.len();
        let (r, g, b) = (&r[..n], &g[..n], &b[..n]);
        for i in 0..n {
            out[i] = byte(r[i].min(g[i]).min(b[i]) * 255.0);
        }
    }
}

avx2_too! {
    fn least_of(rows: [&[u8]; 5], out: &mut [u8]) {
        let n = out.len();
        let [a, b, c, d, e] = rows.map(|r| &r[..n]);
        for x in 0..n {
            out[x] = a[x].min(b[x]).min(c[x]).min(d[x]).min(e[x]);
        }
    }
}

avx2_too! {
    /// Takes the haze out of a row of colours; `through` is one over how much of the light gets through at each.
    fn clear_row(through: &[f32], air: f32, c: &mut [f32]) {
        for (c, t) in c.iter_mut().zip(through) {
            // c to the 2.2 and back as polynomials (the way back of its fourth root), less than half a level off
            let linear = *c * (-0.004_933 + *c * (0.640_577_9 + *c * (0.586_693 - 0.225_138_2 * *c)));
            let q = ((linear - air) * t + air).clamp(0.0, 1.0).sqrt().sqrt();
            *c = (q * (0.033_442_2 + q * (1.241_126_6 + q * (-0.415_400_7 + 0.141_258_1 * q)))).min(1.0);
        }
    }
}

pub fn dehaze(p: &mut Planes, d: &Dehaze) {
    if d.strength <= 0.0 {
        return;
    }
    let (n, rows) = (p.w.div_ceil(2), p.h.div_ceil(2));
    // The darkest colour of every block, then of its patch
    let lowest: Vec<u8> = look_at_blocks(p, 1, |blocks, out| darkest(&blocks.r, &blocks.g, &blocks.b, out));
    let step = dehaze_step(p.h);
    let taps: [usize; 5] = std::array::from_fn(|k| (k * step).div_ceil(2));
    let reach = step;
    let mut across = vec![0u8; n * rows];
    in_rows(&mut across, n, |first, part| {
        let mut line = Vec::new();
        for (k, out) in part.chunks_exact_mut(n).enumerate() {
            padded(&lowest[(first + k) * n..][..n], reach, &mut line);
            least_of(taps.map(|t| &line[t..]), out);
        }
    });
    let haze = d.strength * DEHAZE_MOST;
    let light: Vec<f32> = (0..256).map(|m| (1.0 - haze * (m as f32 / 255.0 / AIR).powf(GAMMA)).max(DEHAZE_FLOOR).recip()).collect();
    let air = AIR.powf(GAMMA);
    each_block_row(p, |j, blocks| {
        let (mut dark, mut through) = (vec![0u8; n], vec![0f32; n]);
        least_of(taps.map(|t| &across[(j + t).saturating_sub(reach).min(rows - 1) * n..][..n]), &mut dark);
        through.iter_mut().zip(&dark).for_each(|(t, d)| *t = light[*d as usize]);
        for c in [&mut blocks.r, &mut blocks.g, &mut blocks.b] {
            let (low, high) = c.split_at_mut(n);
            clear_row(&through, air, low);
            clear_row(&through, air, high);
        }
    });
}

avx2_too! {
    /// How dark or light the corners are at every block of row j.
    fn vignette_row(j: usize, w: f32, h: f32, inner: f32, round: f32, out: &mut [f32]) {
        let aspect = w / h;
        let wide = 1.0 + (aspect - 1.0) * round;
        let corner = 1.0 / (2.0 + (aspect * aspect - 1.0) * round).sqrt();
        let y = (2 * j + 1) as f32 / h * 2.0 - 1.0;
        let scale = 1.0 / (1.0 - inner + 1e-4);
        for (i, o) in out.iter_mut().enumerate() {
            let x = ((2 * i as i32 + 1) as f32 / w * 2.0 - 1.0) * wide;
            let t = (((x * x + y * y).sqrt() * corner - inner) * scale).clamp(0.0, 1.0);
            *o = t * t * (3.0 - 2.0 * t);
        }
    }
}

avx2_too! {
    /// Lays a row's glow over it like light on light. That moves each colour along a line, so brightness takes the same line but for what the glow's own tint adds,
    /// which is the same for a whole block. `slope` and `lift` say what becomes of brightness, u and v are the block's colours less 128.
    fn glow_over(glow: &[f32], amount: f32, light: &[f32], slope: &mut [f32], lift: &mut [f32], u: &mut [f32], v: &mut [f32]) {
        let n = light.len();
        let (r, g, b) = (&glow[..n], &glow[n..2 * n], &glow[2 * n..3 * n]);
        let (slope, lift, u, v) = (&mut slope[..n], &mut lift[..n], &mut u[..n], &mut v[..n]);
        for i in 0..n {
            let (gr, gg, gb) = ((r[i] * amount).min(1.0), (g[i] * amount).min(1.0), (b[i] * amount).min(1.0));
            let all = luma_of(gr, gg, gb);
            let y = (light[i] - 16.0) * (1.0 / 219.0);
            let off = (RED_V * v[i], GREEN_U * u[i] + GREEN_V * v[i], BLUE_U * u[i]);
            let tint = luma_of((gr - all) * off.0, (gg - all) * off.1, (gb - all) * off.2);
            slope[i] = 1.0 - all;
            lift[i] = 219.0 * (all - tint);
            let by = ((1.0 - y - off.0) * gr, (1.0 - y - off.1) * gg, (1.0 - y - off.2) * gb);
            u[i] += -37.797 * by.0 - 74.203 * by.1 + 112.0 * by.2;
            v[i] += 112.0 * by.0 - 93.786 * by.1 - 18.214 * by.2;
        }
    }
}

avx2_too! {
    /// Darkens a row by its vignette, or lightens it, which goes the same way for brightness and colours.
    fn shade(by: &[f32], amount: f32, slope: &mut [f32], lift: &mut [f32], u: &mut [f32], v: &mut [f32]) {
        let n = by.len();
        let (slope, lift, u, v) = (&mut slope[..n], &mut lift[..n], &mut u[..n], &mut v[..n]);
        let (part, white) = if amount > 0.0 { (amount, 0.0) } else { (-amount * 0.6, 219.0) };
        for i in 0..n {
            let k = 1.0 - part * by[i];
            slope[i] *= k;
            lift[i] = lift[i] * k + (1.0 - k) * white;
            u[i] *= k;
            v[i] *= k;
        }
    }
}

avx2_too! {
    fn from_middle(c: &[u8], out: &mut [f32]) {
        out.iter_mut().zip(c).for_each(|(o, c)| *o = *c as f32 - 128.0);
    }
}

avx2_too! {
    fn to_middle(from: &[f32], c: &mut [u8]) {
        c.iter_mut().zip(from).for_each(|(c, f)| *c = byte(*f + 128.0));
    }
}

avx2_too! {
    /// From lines over 0..219 to lines over the levels as they are, black being 16.
    fn on_levels(slope: &[f32], lift: &mut [f32]) {
        lift.iter_mut().zip(slope).for_each(|(l, k)| *l += 16.0 * (1.0 - k));
    }
}

avx2_too! {
    fn add_row(from: &[f32], to: &mut [f32]) {
        to.iter_mut().zip(from).for_each(|(t, f)| *t += f);
    }
}

avx2_too! {
    /// The bright part of each block, half from its darkest and half from its brightest pixel, as three runs of n.
    fn bright_part(n: usize, r: &[f32], g: &[f32], b: &[f32], luma: &[f32], out: &mut [f32]) {
        let (r, g, b, luma, out) = (&r[..2 * n], &g[..2 * n], &b[..2 * n], &luma[..2 * n], &mut out[..3 * n]);
        for (c, from) in [r, g, b].into_iter().enumerate() {
            let out = &mut out[c * n..][..n];
            for i in 0..n {
                out[i] = 0.5 * (from[i] * smoothstep(GLOW_FROM, 1.0, luma[i]) + from[n + i] * smoothstep(GLOW_FROM, 1.0, luma[n + i]));
            }
        }
    }
}

avx2_too! {
    fn brightest(y: &[u8]) -> u8 {
        y.iter().fold(0, |a, b| a.max(*b))
    }
}

/// The spacing, in whole pixels, of glow's taps.
pub fn glow_step(radius: f32, h: usize) -> usize {
    ((radius * scale_of(h) / 4.0 + 0.5).floor() as usize).max(1)
}

/// The glow at a fraction of the size, as three planes one below the other in each row.
struct Glow {
    rows: Vec<f32>,
    n: usize,
    down: Vec<(u32, u32, f32)>,
}

impl Glow {
    fn of(p: &Planes, radius: f32) -> Glow {
        let (n, rows) = (p.w.div_ceil(2), p.h.div_ceil(2));
        // In blocks, and at least two of them: a finer one would only be blurred away again
        let gap = glow_step(radius, p.h) as f32;
        let f = (gap / 2.0).round().max(2.0) as usize;
        let (sw, sh) = (n.div_ceil(f), rows.div_ceil(f));
        let mut small = vec![0f32; sw * sh * 3];
        let whole = p;
        in_rows(&mut small, sw * 3, |first, part| {
            let (mut blocks, mut bright, mut sums) = (Blocks::new(n), vec![0f32; 3 * n], vec![0f32; 3 * n]);
            let mut edge = [vec![0u8; 2 * n], vec![0u8; 2 * n]];
            for (k, out) in part.chunks_exact_mut(sw * 3).enumerate() {
                let from = (first + k) * f;
                let lines = f.min(rows - from);
                sums.fill(0.0);
                for j in from..from + lines {
                    let ys = [2 * j, (2 * j + 1).min(whole.h - 1)].map(|y| &whole.y[y * whole.w..][..whole.w]);
                    // Colours can add a little to the brightness of a pixel that is out of range
                    if brightest(ys[0]).max(brightest(ys[1])) < (16.0 + 219.0 * (GLOW_FROM - 0.05)) as u8 {
                        continue;
                    }
                    for (e, y) in edge.iter_mut().zip(ys) {
                        e[..whole.w].copy_from_slice(y);
                        e[2 * n - 1] = y[whole.w - 1];
                    }
                    blocks.load(&edge[0], &edge[1], &whole.u[j * n..][..n], &whole.v[j * n..][..n]);
                    bright_part(n, &blocks.r, &blocks.g, &blocks.b, &blocks.luma, &mut bright);
                    add_row(&bright, &mut sums);
                }
                for c in 0..3 {
                    for (x, block) in sums[c * n..][..n].chunks(f).enumerate() {
                        out[x * 3 + c] = block.iter().sum::<f32>() / (block.len() * lines) as f32;
                    }
                }
            }
        });
        let small = blur_quick(&small, sw, sh, 3, (2.0 * gap / (2 * f) as f32) as f64);
        let across = between(n, f as f32, sw);
        let mut wide = vec![0f32; n * 3 * sh];
        in_rows(&mut wide, n * 3, |first, part| {
            let mut line = vec![0f32; n * 3];
            for (k, out) in part.chunks_exact_mut(n * 3).enumerate() {
                stretch(&small[(first + k) * sw * 3..][..sw * 3], 3, &across, &mut line);
                for (i, px) in line.as_chunks::<3>().0.iter().enumerate() {
                    (out[i], out[n + i], out[2 * n + i]) = (px[0], px[1], px[2]);
                }
            }
        });
        Glow { rows: wide, n, down: between(rows, f as f32, sh) }
    }

    fn row(&self, j: usize, out: &mut [f32]) {
        let (a, b, t) = self.down[j];
        let len = self.n * 3;
        blend_rows(&self.rows[a as usize * len..][..len], &self.rows[b as usize * len..][..len], t, out);
    }
}

pub fn finish(p: &mut Planes, f: &Finish, number: u32) {
    let (w, h, n) = (p.w as f32, p.h as f32, p.w.div_ceil(2));
    let glow = (f.glow > 0.0).then(|| Glow::of(p, f.glow_radius));
    if glow.is_some() || f.vignette != 0.0 {
        let rows = p.w;
        in_block_rows(p, |first, y, us, vs| {
            let row = || vec![0f32; n];
            let (mut by, mut light, mut slope, mut lift, mut u, mut v) = (vec![0f32; 3 * n], row(), row(), row(), row(), row());
            let mut lines = Lines::new(n);
            for (k, ((y, cu), cv)) in y.chunks_mut(2 * rows).zip(us.chunks_mut(n)).zip(vs.chunks_mut(n)).enumerate() {
                let j = first + k;
                let (y0, y1) = y.split_at_mut(rows);
                from_middle(cu, &mut u);
                from_middle(cv, &mut v);
                slope.fill(1.0);
                lift.fill(0.0);
                if let Some(glow) = &glow {
                    means(y0, if y1.is_empty() { y0 } else { y1 }, &mut light);
                    glow.row(j, &mut by);
                    glow_over(&by, f.glow, &light, &mut slope, &mut lift, &mut u, &mut v);
                }
                if f.vignette != 0.0 {
                    vignette_row(j, w, h, f.vignette_inner, f.vignette_round, &mut by[..n]);
                    shade(&by[..n], f.vignette, &mut slope, &mut lift, &mut u, &mut v);
                }
                on_levels(&slope, &mut lift);
                lines.set(&slope, &lift);
                lines.apply(y0);
                lines.apply(y1);
                to_middle(&u, cu);
                to_middle(&v, cv);
            }
        });
    }
    if f.grain > 0.0 {
        add_film_grain(p, f, number);
    }
}

/// How much a colour looks like skin, 0..1: the Cb and Cr that skin of every tone sits inside, with soft edges.
#[inline(always)]
pub fn skin_tone(r: f32, g: f32, b: f32) -> f32 {
    let cb = 128.0 + 255.0 * (-0.168736 * r - 0.331264 * g + 0.5 * b);
    let cr = 128.0 + 255.0 * (0.5 * r - 0.418688 * g - 0.081312 * b);
    smoothstep(69.0, 77.0, cb) * (1.0 - smoothstep(127.0, 135.0, cb)) * smoothstep(125.0, 133.0, cr) * (1.0 - smoothstep(173.0, 181.0, cr))
}

pub fn skin_step(h: usize) -> isize {
    ((SKIN_TAP_1080 * scale_of(h) + 0.5).floor() as isize).max(1)
}

/// What 1.0 is in skin's 16-bit colours.
const COLOUR: f32 = 16384.0;

lanes_too! {
    /// The edge-aware mean of every colour of a run over the taps, as how far off it is: `sum` in 1/65536ths as three runs of n, total in 1/32768ths. A tap is a row of three planes, how far along each and how much it counts.
    fn alike_colours<L>(centre: [&[i16]; 3], rows: &[[&[i16]; 3]], taps: &[(usize, usize, i16)], sum: &mut [i16], total: &mut [i16]) {
        const K: i16 = (4096.0 / (16.0 * SKIN_RANGE * SKIN_RANGE)) as i16;
        let n = total.len();
        let (sr, rest) = sum.split_at_mut(n);
        let (sg, sb) = rest.split_at_mut(n);
        for x in (0..n).step_by(L::N) {
            let (r, g, b) = (L::load(&centre[0][x..n]), L::load(&centre[1][x..n]), L::load(&centre[2][x..n]));
            let (mut tr, mut tg, mut tb, mut t) = (L::all(0), L::all(0), L::all(0), L::all(0));
            for &(row, along, near) in taps {
                let run = x + along..n + along;
                let dr = L::load(&rows[row][0][run.clone()]).less(r).held(-5900, 5900).up::<2>();
                let dg = L::load(&rows[row][1][run.clone()]).less(g).held(-5900, 5900).up::<2>();
                let db = L::load(&rows[row][2][run]).less(b).held(-5900, 5900).up::<2>();
                // (1 - x / 8) to the 8th for e^-x
                let far = dr.times(dr).plus(dg.times(dg)).plus(db.times(db)).least(L::all(16383)).up::<1>();
                let w = L::all(32767).less(far.times(L::all(K)));
                let w = w.times(w);
                let w = w.times(w);
                let w = w.times(w).times(L::all(near));
                (tr, tg, tb, t) = (tr.plus(dr.times(w)), tg.plus(dg.times(w)), tb.plus(db.times(w)), t.plus(w));
            }
            tr.store(&mut sr[x..n]);
            tg.store(&mut sg[x..n]);
            tb.store(&mut sb[x..n]);
            t.store(&mut total[x..n]);
        }
    }
}

avx2_too! {
    /// The colours of a row of blocks as three runs of n, from their mean brightness and their colour samples.
    fn colours_of(light: &[f32], u: &[u8], v: &[u8], out: &mut [i16]) {
        let n = light.len();
        let (r, rest) = out.split_at_mut(n);
        let (g, b) = rest.split_at_mut(n);
        let (u, v, b) = (&u[..n], &v[..n], &mut b[..n]);
        for i in 0..n {
            let (y, du, dv) = ((light[i] - 16.0) * (1.0 / 219.0), u[i] as f32 - 128.0, v[i] as f32 - 128.0);
            r[i] = whole((y + RED_V * dv) * COLOUR) as i16;
            g[i] = whole((y + GREEN_U * du + GREEN_V * dv) * COLOUR) as i16;
            b[i] = whole((y + BLUE_U * du) * COLOUR) as i16;
        }
    }
}

avx2_too! {
    /// Moves a run of colours towards their blur as far as they are skin and the mask is there, but for what differs more than a pore does.
    fn smooth_row(centre: [&[i16]; 3], sum: [&[i16]; 3], total: &[i16], mask: &[u8], strength: f32, r: &mut [f32], g: &mut [f32], b: &mut [f32]) {
        let n = r.len();
        let ([cr, cg, cb], [sr, sg, sb]) = (centre.map(|c| &c[..n]), sum.map(|c| &c[..n]));
        let (total, mask, g, b) = (&total[..n], &mask[..n], &mut g[..n], &mut b[..n]);
        for i in 0..n {
            let over = 0.5 / total[i] as f32;
            let mean = |c: i16, s: i16| c as f32 * (1.0 / COLOUR) + s as f32 * over;
            let to = (mean(cr[i], sr[i]), mean(cg[i], sg[i]), mean(cb[i], sb[i]));
            let m = mask[i] as f32 * (1.0 / 255.0);
            let m = if m < 0.02 { 0.0 } else { m };
            let keep = smoothstep(0.05, 0.14, (luma_of(r[i], g[i], b[i]) - luma_of(to.0, to.1, to.2)).abs());
            let by = strength * m * skin_tone(r[i], g[i], b[i]) * (1.0 - keep);
            r[i] += (to.0 - r[i]) * by;
            g[i] += (to.1 - g[i]) * by;
            b[i] += (to.2 - b[i]) * by;
        }
    }
}

/// `mask` is the person mask at the size of the colour planes.
pub fn skin(p: &mut Planes, mask: &Gray, s: &Skin) {
    let (n, rows) = (p.w.div_ceil(2), p.h.div_ceil(2));
    if s.strength <= 0.0 || (mask.w, mask.h) != (n, rows) {
        return;
    }
    // Only the box around the people is looked at, with room for the blur at its sides
    let wanted = |line: &[u8]| line.iter().any(|m| *m >= 5);
    let (Some(top), Some(bottom)) = (mask.data.chunks_exact(n).position(wanted), mask.data.chunks_exact(n).rposition(wanted)) else { return };
    let (mut left, mut right) = (n, 0);
    for line in mask.data[top * n..(bottom + 1) * n].chunks_exact(n) {
        if let Some(x) = line.iter().position(|m| *m >= 5) {
            (left, right) = (left.min(x), right.max(line.iter().rposition(|m| *m >= 5).unwrap_or(x)));
        }
    }
    let step = skin_step(p.h) as f32;
    let (reach, apart) = (((step * 1.5).ceil() as usize).clamp(2, 3), ((step / 2.0).round() as usize).max(1));
    let pad = reach * apart;
    let wide = right + 1 - left;
    // The box's blocks as three planes a row, the edges repeated
    let from = &*p;
    let tall = bottom + 1 - top + 2 * pad;
    let width = wide + 2 * pad;
    let mut colours = vec![0i16; tall * width * 3];
    in_rows(&mut colours, width * 3, |first, part| {
        let (mut light, mut line) = (vec![0f32; n], vec![0i16; 3 * n]);
        for (k, out) in part.chunks_exact_mut(width * 3).enumerate() {
            let j = (top + first + k).saturating_sub(pad).min(rows - 1);
            means(&from.y[2 * j * from.w..][..from.w], &from.y[(2 * j + 1).min(from.h - 1) * from.w..][..from.w], &mut light);
            colours_of(&light, &from.u[j * n..][..n], &from.v[j * n..][..n], &mut line);
            for (out, line) in out.chunks_exact_mut(width).zip(line.chunks_exact(n)) {
                for (i, out) in (left..).zip(out) {
                    *out = line[i.saturating_sub(pad).min(n - 1)];
                }
            }
        }
    });
    let sigma = step / apart as f32;
    let near = |i: usize, j: usize| (-((i as f32 - reach as f32).powi(2) + (j as f32 - reach as f32).powi(2)) / (2.0 * sigma * sigma)).exp();
    // Every second one, as a chequer board: the same spread for half the work
    let spots = || (0..=2 * reach).flat_map(|j| (0..=2 * reach).map(move |i| (i, j))).filter(|(i, j)| (i + j) % 2 == 0);
    let all: f32 = spots().map(|(i, j)| near(i, j)).sum();
    let taps: Vec<_> = spots().map(|(i, j)| (j, i * apart, (near(i, j) / all * 32700.0 + 0.5) as i16)).collect();
    each_block_row(p, |j, blocks| {
        if j < top || j > bottom || !wanted(&mask.data[j * n..][..n]) {
            return;
        }
        let row = |j: usize, i: usize| {
            let row = &colours[j * width * 3..][..width * 3];
            [&row[i..], &row[width + i..], &row[2 * width + i..]]
        };
        let centre = row(j - top + pad, pad);
        let (mut sum, mut total) = (vec![0i16; 3 * wide], vec![0i16; wide]);
        let around: Vec<_> = (0..=2 * reach).map(|dy| row(j - top + dy * apart, 0)).collect();
        alike_colours(centre.map(|c| &c[..wide]), &around, &taps, &mut sum, &mut total);
        let sums = [&sum[..wide], &sum[wide..2 * wide], &sum[2 * wide..]];
        for half in [0, n] {
            let run = half + left..half + left + wide;
            smooth_row(centre, sums, &total, &mask.data[j * n + left..], s.strength, &mut blocks.r[run.clone()], &mut blocks.g[run.clone()], &mut blocks.b[run]);
        }
    });
}

// ── Noise ─────────────────────────────────────────────────────────

/// The 12 neighbours denoise looks at around a pixel, with how much their distance counts: the ring at 1 and the four straight out at 2.
pub fn space_taps() -> [(isize, isize, f32); 12] {
    let offsets: [(isize, isize); 12] = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1), (2, 0), (-2, 0), (0, 2), (0, -2)];
    offsets.map(|(x, y)| (x, y, (-((x * x + y * y) as f32) / (2.0 * 1.5 * 1.5)).exp()))
}

/// Two neighbours a pixel is compared with, as a row and how far along it, and how much each step of difference counts.
type Two = ([(usize, usize); 2], [u8; 16]);

lanes_too! {
    /// The edge-aware mean of every pixel of a row, as how far off it is: sum in levels over total, 127 of which is one neighbour in full.
    fn near_ones<L>(centre: &[u8], rows: &[&[u8]], taps: &[Two], by: i32, sum: &mut [i16], total: &mut [i16]) {
        let n = centre.len();
        for x in (0..n).step_by(2 * L::N) {
            let here = L::bytes(&centre[x..n]);
            let (mut s, mut t) = ([L::all(0); 2], [L::all(0); 2]);
            for (two, table) in taps {
                let (a, b) = (L::bytes(&rows[two[0].0][x + two[0].1..n + two[0].1]), L::bytes(&rows[two[1].0][x + two[1].1..n + two[1].1]));
                L::add_two(here, [(L::look_up(a, here, by, table), a), (L::look_up(b, here, by, table), b)], &mut s, &mut t);
            }
            let ([s, s2], [t, t2]) = (L::in_order(s), L::in_order(t));
            let half = (x + L::N).min(n);
            s.store(&mut sum[x..n]);
            s2.store(&mut sum[half..n]);
            t.store(&mut total[x..n]);
            t2.store(&mut total[half..n]);
        }
    }
}

avx2_too! {
    fn settle(sum: &[i16], total: &[i16], out: &mut [u8]) {
        let n = out.len();
        let (sum, total) = (&sum[..n], &total[..n]);
        for x in 0..n {
            out[x] = byte(out[x] as f32 + sum[x] as f32 / (total[x] as f32 + NEAR_ONE));
        }
    }
}

/// What a full weight is.
const NEAR_ONE: f32 = 127.0;

fn denoise_plane(plane: &mut [u8], w: usize, h: usize, range: f32, taps: &[(isize, isize, f32)]) {
    let source = Copied::of(plane);
    // What a difference counts comes from sixteen steps of 1, 2, 4 ... levels each, taken in their middle; the last is for all that is further, which counts for nothing
    let by = (0..4).find(|by| range * 3.3 <= (15 << by) as f32).unwrap_or(4);
    let step = (1 << by) as f32;
    let table = |near: f32| -> [u8; 16] {
        std::array::from_fn(|i| {
            let d = i as f32 * step + (step - 1.0) * 0.5;
            if i == 15 { 0 } else { (NEAR_ONE * near * (-d * d / (2.0 * range * range)).exp() + 0.5) as u8 }
        })
    };
    // Neighbours across from each other are as far away
    let taps: Vec<Two> = taps.iter().map(|&(dx, dy, near)| ([1, -1].map(|s| ((2 + s * dy) as usize, (2 + s * dx) as usize)), table(near))).collect();
    in_rows(plane, w, |first, rows| {
        let (mut sum, mut total) = (vec![0i16; w], vec![0i16; w]);
        // The five rows around, with two more pixels at each end
        let line = |y: isize, out: &mut Vec<u8>| padded(&source.0[y.clamp(0, h as isize - 1) as usize * w..][..w], 2, out);
        let mut lines: [Vec<u8>; 5] = Default::default();
        lines.iter_mut().enumerate().for_each(|(i, l)| line(first as isize + i as isize - 2, l));
        for (n, row) in rows.chunks_exact_mut(w).enumerate() {
            if n > 0 {
                lines.rotate_left(1);
                line((first + n) as isize + 2, &mut lines[4]);
            }
            near_ones(row, &std::array::from_fn::<_, 5, _>(|i| &lines[i][..]), &taps, by, &mut sum, &mut total);
            settle(&sum, &total, row);
        }
    });
}

pub fn denoise_space(p: &mut Planes, d: &DenoiseSpace) {
    if d.range <= 0.0 {
        return;
    }
    let (w, h, cw, ch) = (p.w, p.h, p.w.div_ceil(2), p.h.div_ceil(2));
    let half = |taps: &[(isize, isize, f32)]| taps.iter().copied().filter(|t| (t.1, t.0) > (0, 0)).collect::<Vec<_>>();
    // The same change of brightness is in all three colours, so it counts three times
    denoise_plane(p.y, w, h, d.range * 219.0 / 3f32.sqrt(), &half(&space_taps()));
    // A colour sample is two pixels wide, so its neighbours are the taps two pixels out and further
    let ring: Vec<_> = (-1isize..=1).flat_map(|y| (-1isize..=1).map(move |x| (x, y, (-((x * x + y * y) as f32 * 4.0) / 4.5).exp()))).collect();
    let ring = half(&ring);
    for plane in [&mut *p.u, &mut *p.v] {
        denoise_plane(plane, cw, ch, d.range * 224.0 / 1.7, &ring);
    }
}

/// What denoising over time remembers of one stream: the last picture it made, in 1/128ths of a level so a slow change isn't rounded away.
#[derive(Default)]
pub struct Memory {
    y: Vec<i16>,
    u: Vec<i16>,
    v: Vec<i16>,
    w: usize,
    h: usize,
    source: String,
    time_ns: u64,
}

impl Memory {
    /// How long a last picture still goes with the next one (shader::HISTORY_MAX_AGE_NS), the same as on the card.
    pub const MAX_AGE_NS: u64 = telescope_core::shader::HISTORY_MAX_AGE_NS;

    /// Forgets everything.
    pub fn reset(&mut self) {
        *self = Memory::default();
    }

    /// Whether the last picture goes with one of this size, from this source, at this time.
    fn goes_with(&self, w: usize, h: usize, source: &str, time_ns: u64) -> bool {
        !self.y.is_empty() && (self.w, self.h) == (w, h) && self.source == source && time_ns >= self.time_ns && time_ns - self.time_ns < Self::MAX_AGE_NS
    }
}

lanes_too! {
    /// How far a row is from the last one, in 1/16ths of a level: `extra` is what its colours add.
    fn change_row<L>(now: &[u8], last: &[i16], extra: &[i16], out: &mut [i16]) {
        for (((now, last), extra), out) in now.chunks(L::N).zip(last.chunks(L::N)).zip(extra.chunks(L::N)).zip(out.chunks_mut(L::N)) {
            L::load_bytes(now).up::<7>().less(L::load(last)).size().down::<3>().plus(L::load(extra)).store(out);
        }
    }
}

lanes_too! {
    /// What a row's colour samples changed by, a third of the change in red, green and blue together, in 1/16ths of a brightness level.
    fn colour_change<L>(u: &[u8], v: &[u8], last_u: &[i16], last_v: &[i16], out: &mut [i16]) {
        const SHARE: f32 = 219.0 / 3.0 * 32768.0;
        let [red_v, green_u, green_v, blue_u] = [RED_V, GREEN_U, GREEN_V, BLUE_U].map(|c| L::all((c * SHARE) as i16));
        for (x, out) in out.chunks_mut(L::N).enumerate() {
            let x = x * L::N;
            let du = L::load_bytes(&u[x..]).up::<7>().less(L::load(&last_u[x..]));
            let dv = L::load_bytes(&v[x..]).up::<7>().less(L::load(&last_v[x..]));
            du.times(green_u).plus(dv.times(green_v)).size().plus(dv.times(red_v).size()).plus(du.times(blue_u).size()).down::<3>().store(out);
        }
    }
}

lanes_too! {
    /// How much of the last picture each pixel keeps, in 1/32768ths. The rows have one value more at each end.
    fn keep_row<L>(above: &[i16], here: &[i16], below: &[i16], p: &DenoiseTime, out: &mut [i16]) {
        let from = ((p.tolerance * 219.0 * 16.0 + 0.5) as i16).clamp(1, 2000);
        let (gate, alone) = (Past::<L>::new(from), Past::<L>::new(3 * from));
        let (one, ninth, most) = (L::all(32767), L::all(3641), L::all((p.keep * 32767.0) as i16));
        let n = out.len();
        for x in (0..n).step_by(L::N) {
            // The sum of nine holds at the limit, which is far past any tolerance
            let mean = sum_of_three::<L>(&above[x..n + 2]).plus(sum_of_three(&here[x..n + 2])).plus(sum_of_three(&below[x..n + 2])).times(ninth);
            // The mean lets a lone pixel that changed a lot pass for noise, so one that changed far more than noise does counts alone
            let single = one.less(alone.at(L::load(&here[x + 1..n + 1])));
            one.less(gate.at(mean)).times(single).times(most).store(&mut out[x..n]);
        }
    }
}

lanes_too! {
    fn mix_row<L>(keep: &[i16], now: &mut [u8], last: &mut [i16]) {
        for ((now, last), keep) in now.chunks_mut(L::N).zip(last.chunks_mut(L::N)).zip(keep.chunks(L::N)) {
            let here = L::load_bytes(now).up::<7>();
            let to = here.plus(L::load(last).less(here).times(L::load(keep)));
            to.store(last);
            to.plus(L::all(64)).down::<7>().store_bytes(now);
        }
    }
}

avx2_too! {
    /// The mean of each two pixels of two rows.
    fn halve(a: &[i16], b: &[i16], out: &mut [i16]) {
        let n = out.len();
        let (a, b) = (&a.as_chunks::<2>().0[..n], &b.as_chunks::<2>().0[..n]);
        for x in 0..n {
            out[x] = (a[x][0] >> 2) + (a[x][1] >> 2) + (b[x][0] >> 2) + (b[x][1] >> 2);
        }
    }
}

avx2_too! {
    fn doubled(from: &[i16], out: &mut [i16]) {
        out.as_chunks_mut::<2>().0.iter_mut().zip(from).for_each(|(o, v)| *o = [*v; 2]);
    }
}

/// How far each pixel is from the last picture, worked out a row at a time ahead of the rows that change.
struct Changes {
    w: usize,
    /// The row of colours that `extra` is for.
    have: usize,
    colour: Vec<i16>,
    extra: Vec<i16>,
}

impl Changes {
    fn new(w: usize) -> Changes {
        Changes { w, have: usize::MAX, colour: vec![0; w.div_ceil(2)], extra: vec![0; w + 1] }
    }

    /// Row j of the planes there are, with one value more at each end.
    fn row(&mut self, j: usize, now: [&[u8]; 3], last: [&[i16]; 3], out: &mut Vec<i16>) {
        let (w, cw) = (self.w, self.colour.len());
        if self.have != j / 2 {
            self.have = j / 2;
            let c = j / 2 * cw..(j / 2 + 1) * cw;
            colour_change(&now[1][c.clone()], &now[2][c.clone()], &last[1][c.clone()], &last[2][c], &mut self.colour);
            doubled(&self.colour, &mut self.extra);
            // An odd width leaves the last one to itself
            self.extra[w - 1] = self.colour[(w - 1) / 2];
        }
        out.resize(w + 2, 0);
        change_row(&now[0][j * w..][..w], &last[0][j * w..][..w], &self.extra, &mut out[1..=w]);
        (out[0], out[w + 1]) = (out[1], out[w]);
    }
}

pub fn denoise_time(p: &mut Planes, memory: &mut Memory, d: &DenoiseTime, source: &str, time_ns: u64) {
    let (w, h, cw) = (p.w, p.h, p.w.div_ceil(2));
    if !memory.goes_with(w, h, source, time_ns) {
        // Start again from this picture
        let wide = |plane: &[u8]| plane.iter().map(|v| (*v as i16) << 7).collect::<Vec<i16>>();
        *memory = Memory { y: wide(p.y), u: wide(p.u), v: wide(p.v), w, h, source: source.to_string(), time_ns };
        return;
    }
    let per = 2 * h.div_ceil(2).div_ceil(PARTS).max(1);
    // The rows just outside each part, before another part changes them
    let mut changes = Changes::new(w);
    let outside: Vec<[Vec<i16>; 2]> = (0..h.div_ceil(per)).map(|n| {
        [(n * per).saturating_sub(1), ((n + 1) * per).min(h - 1)].map(|j| {
            let mut row = Vec::new();
            changes.row(j, [p.y, p.u, p.v], [&memory.y, &memory.u, &memory.v], &mut row);
            row
        })
    }).collect();
    type Part<'a> = [(&'a mut [u8], &'a mut [i16]); 3];
    let luma = p.y.chunks_mut(per * w).zip(memory.y.chunks_mut(per * w));
    let colours = p.u.chunks_mut(per / 2 * cw).zip(memory.u.chunks_mut(per / 2 * cw)).zip(p.v.chunks_mut(per / 2 * cw).zip(memory.v.chunks_mut(per / 2 * cw)));
    let mut parts: Vec<Part> = luma.zip(colours).map(|(y, (u, v))| [y, u, v]).collect();
    each_part(&mut parts, |part, [(y, last_y), (u, last_u), (v, last_v)]| {
        let (rows, [above, below]) = (y.len() / w, &outside[part]);
        let mut changes = Changes::new(w);
        let mut lines = [above.clone(), Vec::new(), Vec::new()];
        let mut keep = [0, 1].map(|_| vec![0i16; 2 * cw]);
        let mut half = vec![0i16; cw];
        changes.row(0, [y, u, v], [last_y, last_u, last_v], &mut lines[1]);
        for k in 0..rows {
            if k + 1 < rows {
                changes.row(k + 1, [y, u, v], [last_y, last_u, last_v], &mut lines[2]);
            } else {
                lines[2].clone_from(below);
            }
            let kept = &mut keep[k % 2];
            keep_row(&lines[0], &lines[1], &lines[2], d, &mut kept[..w]);
            kept[2 * cw - 1] = kept[w - 1];
            mix_row(&kept[..w], &mut y[k * w..][..w], &mut last_y[k * w..][..w]);
            // The next row's change is worked out by now, so its colours can move
            if k % 2 == 1 || k + 1 == rows {
                halve(&keep[0], &keep[k % 2], &mut half);
                let c = k / 2 * cw..(k / 2 + 1) * cw;
                mix_row(&half, &mut u[c.clone()], &mut last_u[c.clone()]);
                mix_row(&half, &mut v[c.clone()], &mut last_v[c]);
            }
            lines.rotate_left(1);
        }
    });
    memory.time_ns = time_ns;
}
