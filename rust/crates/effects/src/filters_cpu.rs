//! The Filters plugin's pixel maths on the processor, for a computer without a graphics card or one the balancer keeps busy with something else. The looks are
//! the shaders' (filter_*.wgsl) and take the same numbers. Everything works on the camera's own planes. A filter that only changes brightness reads and writes
//! the Y plane alone. One that changes colours works out what becomes of the darkest and the brightest pixel of each 2 x 2 block, which share one colour sample,
//! and moves the block's four pixels along the line between those. Sizes are in pixels of a 1080p frame, scaled to the picture they run on.

use crate::imgops::{add_scaled_f32, blur_quick, Gray};
use telescope_core::avx2_too;
use telescope_core::blocks::{byte, each_block_row, in_rows, look_at_blocks, luma_of, padded, Copied, BLUE_U, GREEN_U, GREEN_V, RED_V};
use telescope_core::image::add_row;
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

/// e^-x, near enough: (1 - x / 8) to the 8th.
#[inline(always)]
fn alike(x: f32) -> f32 {
    let t = (1.0 - x * 0.125).max(0.0);
    let t = t * t;
    let t = t * t;
    t * t
}

/// A neighbour an edge-aware mean looks at: in which of the rows, how far along it and how much it counts.
type Tap = (usize, usize, f32);

avx2_too! {
    /// How far the mean of the taps around each value of a row is from it: `sum` over `total`. A tap counts less the more it differs, by e^(-far * difference squared), and the value itself in full.
    fn alike_around(here: &[f32], rows: &[Vec<f32>], taps: &[Tap], far: f32, sum: &mut [f32], total: &mut [f32]) {
        let n = here.len();
        let (sum, total) = (&mut sum[..n], &mut total[..n]);
        sum.fill(0.0);
        total.fill(1.0);
        for &(row, along, near) in taps {
            let there = &rows[row][along..][..n];
            for x in 0..n {
                let d = there[x] - here[x];
                let w = near * alike(d * d * far);
                sum[x] += d * w;
                total[x] += w;
            }
        }
    }
}

/// Where the pixels of a line `by` times smaller sit under n pixels: the two next to each and how far towards the second.
fn between(n: usize, by: usize, small: usize) -> Vec<(usize, usize, f32)> {
    (0..n).map(|i| {
        let p = ((i as f32 + 0.5) / by as f32 - 0.5).clamp(0.0, small as f32 - 1.0);
        let at = p as usize;
        (at, (at + 1).min(small - 1), p - at as f32)
    }).collect()
}

/// The mean of each f x f block of a picture with `ch` values a pixel; at the edges of the pixels there are.
fn shrink(px: &[u8], ch: usize, w: usize, h: usize, f: usize) -> (Vec<f32>, usize, usize) {
    let (sw, sh, line) = (w.div_ceil(f), h.div_ceil(f), w * ch);
    let mut out = vec![0f32; sw * sh * ch];
    in_rows(&mut out, sw * ch, |first, rows| {
        let mut sums = vec![0u16; line];
        for (y, out) in (first..).zip(rows.chunks_exact_mut(sw * ch)) {
            let lines = &px[y * f * line..((y + 1) * f * line).min(px.len())];
            sums.fill(0);
            lines.chunks_exact(line).for_each(|line| add_row(line, &mut sums));
            if f == 2 && ch == 1 && w.is_multiple_of(2) {
                pairs(&sums, (0.5 * line as f32) / lines.len() as f32, out);
                continue;
            }
            for (o, block) in out.chunks_exact_mut(ch).zip(sums.chunks(f * ch)) {
                for (c, o) in o.iter_mut().enumerate() {
                    let sum: u32 = block.iter().skip(c).step_by(ch).map(|v| *v as u32).sum();
                    *o = sum as f32 / (block.len() / ch * (lines.len() / line)) as f32;
                }
            }
        }
    });
    (out, sw, sh)
}

avx2_too! {
    fn pairs(sums: &[u16], by: f32, out: &mut [f32]) {
        out.iter_mut().zip(sums.as_chunks::<2>().0).for_each(|(o, [a, b])| *o = (a + b) as f32 * by);
    }
}

/// A picture `by` times smaller scaled back up to w x h: its rows are stretched, and two of them blended when a row is wanted.
pub(crate) struct Wide {
    rows: Vec<f32>,
    line: usize,
    down: Vec<(usize, usize, f32)>,
}

impl Wide {
    pub(crate) fn of(small: &[f32], ch: usize, (sw, sh): (usize, usize), (w, h): (usize, usize), by: usize) -> Wide {
        let across = between(w, by, sw);
        let mut rows = vec![0f32; w * ch * sh];
        in_rows(&mut rows, w * ch, |first, part| {
            for (row, small) in part.chunks_exact_mut(w * ch).zip(small.chunks_exact(sw * ch).skip(first)) {
                for (o, &(a, b, t)) in row.chunks_exact_mut(ch).zip(&across) {
                    for c in 0..ch {
                        o[c] = small[a * ch + c] + (small[b * ch + c] - small[a * ch + c]) * t;
                    }
                }
            }
        });
        Wide { rows, line: w * ch, down: between(h, by, sh) }
    }

    pub(crate) fn row(&self, y: usize, out: &mut [f32]) {
        let (a, b, t) = self.down[y];
        blend_rows(&self.rows[a * self.line..][..self.line], &self.rows[b * self.line..][..self.line], t, out);
    }
}

avx2_too! {
    fn blend_rows(a: &[f32], b: &[f32], t: f32, out: &mut [f32]) {
        for (o, (a, b)) in out.iter_mut().zip(a.iter().zip(b)) {
            *o = a + (b - a) * t;
        }
    }
}

// ── Brightness alone ──────────────────────────────────────────────

/// What is left to blur, as the Gaussian's sigma squared in small pixels, when shrinking f times and scaling back up have done their part.
fn left_to_blur(sigma: f32, f: f32) -> f32 {
    ((sigma * sigma - (f * f - 1.0) / 12.0) / (f * f) - 1.0 / 6.0).max(0.05)
}

/// How the card blurs for sharpen on a picture h pixels high: how many times smaller it works (0 for on the picture itself), and along each axis where its two taps to a side sit and how much each counts. Every tap is between two pixels, so the four stand for seven.
pub fn sharpen_taps(sigma: f32, h: usize) -> (u32, [f32; 4]) {
    let sigma = (sigma * scale_of(h)).max(0.4);
    let shrink = if sigma <= 1.2 { 0 } else { [2, 4, 8].into_iter().find(|f| sigma <= 1.3 * *f as f32).unwrap_or(16) };
    let spread = if shrink > 0 { left_to_blur(sigma, shrink as f32) } else { sigma * sigma };
    let raw: [f32; 4] = std::array::from_fn(|i| (-((i * i) as f32) / (2.0 * spread)).exp());
    let total = raw[0] + 2.0 * (raw[1] + raw[2] + raw[3]);
    let [w0, w1, w2, w3] = raw.map(|w| w / total);
    let (near, far) = (w0 / 2.0 + w1, w2 + w3);
    (shrink, [w1 / near, near, if far > 0.0 { 2.0 + w3 / far } else { 2.0 }, far])
}

avx2_too! {
    fn add_scaled_bytes(line: &[u8], k: f32, out: &mut [f32]) {
        out.iter_mut().zip(line).for_each(|(o, v)| *o += k * *v as f32);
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

avx2_too! {
    /// low and high are the darkest and the brightest of the three rows around, with one value more at each end.
    fn sharpen_row(blur: &[f32], low: &[u8], high: &[u8], p: &Sharpen, y: &mut [u8]) {
        let n = y.len();
        let (blur, low, high) = (&blur[..n], [0, 1, 2].map(|i| &low[i..][..n]), [0, 1, 2].map(|i| &high[i..][..n]));
        let (halo, gate) = (HALO * 219.0, p.gate * 219.0);
        for x in 0..n {
            let here = y[x] as f32;
            let d = here - blur[x];
            let to = here + d * p.amount * smoothstep(gate, 2.0 * gate + 1e-3, d.abs());
            let least = low[0][x].min(low[1][x]).min(low[2][x]) as f32 - halo;
            let most = high[0][x].max(high[1][x]).max(high[2][x]) as f32 + halo;
            y[x] = byte(to.max(least).min(most).max(here.min(16.0)).min(here.max(235.0)));
        }
    }
}

pub fn sharpen(p: &mut Planes, s: &Sharpen) {
    if s.amount <= 0.0 {
        return;
    }
    let (w, h) = (p.w, p.h);
    let sigma = (s.sigma * scale_of(h)).max(0.4);
    // A wide blur is made on a small picture
    let f = sharpen_taps(s.sigma, h).0 as usize;
    let wide = (f > 0).then(|| {
        let (small, sw, sh) = shrink(p.y, 1, w, h, f);
        Wide::of(&blur_quick(&small, sw, sh, 1, left_to_blur(sigma, f as f32).sqrt() as f64), 1, (sw, sh), (w, h), f)
    });
    let k: [f32; 9] = std::array::from_fn(|i| (-(i as f32 - 4.0).powi(2) / (2.0 * sigma * sigma)).exp());
    let k = k.map(|v| v / k.iter().sum::<f32>());
    let source = Copied::of(p.y);
    let from = |y: usize| &source.0[y.saturating_sub(4).min(h - 1) * w..][..w];
    in_rows(p.y, w, |first, rows| {
        let (mut down, mut line, mut blur) = (vec![0f32; w], Vec::new(), vec![0f32; w]);
        let (mut low, mut high, mut low_line, mut high_line) = (vec![0u8; w], vec![0u8; w], Vec::new(), Vec::new());
        for (y, row) in (first..).zip(rows.chunks_exact_mut(w)) {
            if let Some(wide) = &wide {
                wide.row(y, &mut blur);
            } else {
                down.fill(0.0);
                k.iter().enumerate().for_each(|(i, k)| add_scaled_bytes(from(y + i), *k, &mut down));
                padded(&down, 4, &mut line);
                blur.fill(0.0);
                k.iter().enumerate().for_each(|(i, k)| add_scaled_f32(&line[i..], *k, &mut blur));
            }
            low_and_high([from(y + 3), from(y + 4), from(y + 5)], &mut low, &mut high);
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

/// How fast a neighbour stops counting in clarity's base as its brightness differs, a little wider than CLARITY_RANGE to sit on e^-x where it counts.
const CLARITY_FAR: f32 = 0.93 / (2.0 * (CLARITY_RANGE * 219.0) * (CLARITY_RANGE * 219.0));

avx2_too! {
    /// Pulls a row towards or away from its base, which the four small pixels around each pixel say, each counting for less the more its brightness differs.
    /// `above` and `below` are rows of the small picture and of its base set out under the pixels, starting f early. `right` and `down` are how far a pixel is between them.
    fn off_base(f: usize, above: [&[f32]; 2], below: [&[f32]; 2], right: &[f32], down: f32, amount: f32, y: &mut [u8]) {
        let n = y.len();
        let around = [(above, 0), (above, f), (below, 0), (below, f)].map(|(from, at)| from.map(|row| &row[at..][..n]));
        let right = &right[..n];
        for x in 0..n {
            let here = y[x] as f32;
            let near = [(1.0 - right[x]) * (1.0 - down), right[x] * (1.0 - down), (1.0 - right[x]) * down, right[x] * down];
            // Where all four differ too much, a thin line the small picture lost, a pixel is its own base
            let (mut sum, mut total) = (0.0, 1e-4);
            for i in 0..4 {
                let d = around[i][0][x] - here;
                let w = near[i] * alike(d * d * CLARITY_FAR);
                sum += w * (around[i][1][x] - here);
                total += w;
            }
            let light = (here - 16.0) * (1.0 / 219.0);
            let tones = 0.3 + 2.8 * light * (1.0 - light);
            y[x] = byte((here - amount * sum / total * tones).max(here.min(16.0)).min(here.max(235.0)));
        }
    }
}

pub fn clarity(p: &mut Planes, c: &Clarity) {
    if c.amount == 0.0 {
        return;
    }
    let (w, h) = (p.w, p.h);
    let f = clarity_step(h);
    let (small, sw, sh) = shrink(p.y, 1, w, h, f);
    // Every other tap in a circle does as well as all 81
    let taps: Vec<Tap> = (0..81usize).map(|i| (i / 9, i % 9)).filter_map(|(j, i)| {
        let far = i.abs_diff(4).pow(2) + j.abs_diff(4).pow(2);
        ((i + j) % 2 == 0 && far > 0 && far <= 18).then(|| (j, i, (-(far as f32) / 8.0).exp()))
    }).collect();
    let mut base = vec![0f32; sw * sh];
    in_rows(&mut base, sw, |first, rows| {
        let (mut sum, mut total, mut around) = (vec![0f32; sw], vec![0f32; sw], vec![Vec::new(); 9]);
        for (y, out) in (first..).zip(rows.chunks_exact_mut(sw)) {
            around.iter_mut().enumerate().for_each(|(j, row)| padded(&small[(y + j).saturating_sub(4).min(sh - 1) * sw..][..sw], 4, row));
            let here = &small[y * sw..][..sw];
            alike_around(here, &around, &taps, CLARITY_FAR, &mut sum, &mut total);
            out.iter_mut().zip(here).zip(sum.iter().zip(&total)).for_each(|((o, here), (sum, total))| *o = here + sum / total);
        }
    });
    let set_out = |from: &[f32]| {
        let mut out = vec![0f32; (w + 2 * f) * sh];
        in_rows(&mut out, w + 2 * f, |first, rows| {
            for (row, from) in rows.chunks_exact_mut(w + 2 * f).zip(from.chunks_exact(sw).skip(first)) {
                row.iter_mut().enumerate().for_each(|(x, o)| *o = from[((x + f - f / 2) / f).saturating_sub(1).min(sw - 1)]);
            }
        });
        out
    };
    let (small, base) = (set_out(&small), set_out(&base));
    let right: Vec<f32> = between(w, f, sw).iter().map(|a| a.2).collect();
    let down = between(h, f, sh);
    in_rows(p.y, w, |first, rows| {
        for (row, &(a, b, t)) in rows.chunks_exact_mut(w).zip(&down[first..]) {
            let at = |y: usize| [&small[y * (w + 2 * f)..][..w + 2 * f], &base[y * (w + 2 * f)..][..w + 2 * f]];
            off_base(f, at(a), at(b), &right, t, c.amount, row);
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
    fn grain_row(cy: u32, number: u32, out: &mut [f32]) {
        (0u32..).zip(out).for_each(|(cx, o)| *o = grain_at(cx, cy, number));
    }
}

avx2_too! {
    /// `most` is how many levels a full grain adds to a mid-tone.
    fn add_grain(grain: &[f32], most: f32, y: &mut [u8]) {
        for (y, grain) in y.iter_mut().zip(grain) {
            let here = *y as f32;
            let light = ((here - 16.0) * (1.0 / 219.0)).clamp(0.0, 1.0);
            *y = byte((here + most * (0.25 + 3.0 * light * (1.0 - light)) * grain).clamp(16.0, 235.0));
        }
    }
}

fn add_film_grain(p: &mut Planes, f: &Finish, number: u32) {
    let w = p.w;
    let cell = (f.grain_size * scale_of(p.h) + 0.5).floor().max(1.0) as usize;
    in_rows(p.y, w, |first, rows| {
        let (mut cells, mut grain) = (vec![0f32; w.div_ceil(cell)], vec![0f32; w]);
        for (y, row) in (first..).zip(rows.chunks_exact_mut(w)) {
            if y == first || y.is_multiple_of(cell) {
                grain_row((y / cell) as u32, number, &mut cells);
                grain.chunks_mut(cell).zip(&cells).for_each(|(run, v)| run.fill(*v));
            }
            add_grain(&grain, f.grain * 0.12 * 219.0, row);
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
    let lowest = look_at_blocks(p, 1, |blocks, out| darkest(&blocks.r, &blocks.g, &blocks.b, out));
    let step = dehaze_step(p.h);
    let taps: [usize; 5] = std::array::from_fn(|k| (k * step).div_ceil(2));
    let reach = step;
    let mut across = vec![0u8; n * rows];
    in_rows(&mut across, n, |first, part| {
        let mut line = Vec::new();
        for (out, lowest) in part.chunks_exact_mut(n).zip(lowest.chunks_exact(n).skip(first)) {
            padded(lowest, reach, &mut line);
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
    /// Lays one colour of a row's glow over it like light on light.
    fn screen(glow: &[f32], colour: usize, amount: f32, c: &mut [f32]) {
        for (c, glow) in c.iter_mut().zip(glow.as_chunks::<3>().0) {
            *c = 1.0 - (1.0 - *c) * (1.0 - (glow[colour] * amount).min(1.0));
        }
    }
}

avx2_too! {
    /// Darkens a row by its vignette, or lightens it.
    fn shade(by: &[f32], amount: f32, c: &mut [f32]) {
        let (part, to) = if amount > 0.0 { (amount, 0.0) } else { (-amount * 0.6, 1.0) };
        c.iter_mut().zip(by).for_each(|(c, by)| *c += (to - *c) * part * by);
    }
}

avx2_too! {
    /// The bright part of each block, half from its darkest and half from its brightest pixel.
    fn bright_part(n: usize, colours: [&[f32]; 3], luma: &[f32], out: &mut [u8]) {
        let (low, high) = (colours.map(|c| &c[..n]), colours.map(|c| &c[n..][..n]));
        let (luma, out) = ([&luma[..n], &luma[n..][..n]], &mut out.as_chunks_mut::<3>().0[..n]);
        for i in 0..n {
            let (dark, light) = (smoothstep(GLOW_FROM, 1.0, luma[0][i]), smoothstep(GLOW_FROM, 1.0, luma[1][i]));
            for c in 0..3 {
                out[i][c] = byte(127.5 * (low[c][i] * dark + high[c][i] * light));
            }
        }
    }
}

/// The spacing, in whole pixels, of glow's taps.
pub fn glow_step(radius: f32, h: usize) -> usize {
    ((radius * scale_of(h) / 4.0 + 0.5).floor() as usize).max(1)
}

/// The glow of every block, 0..1.
fn glow_of(p: &Planes, radius: f32) -> Wide {
    let (n, rows) = (p.w.div_ceil(2), p.h.div_ceil(2));
    // In blocks, and at least two of them: a finer one would only be blurred away again
    let gap = glow_step(radius, p.h) as f32;
    let f = (gap / 2.0).round().max(2.0) as usize;
    let bright = look_at_blocks(p, 3, |blocks, out| bright_part(n, [&blocks.r, &blocks.g, &blocks.b], &blocks.luma, out));
    let (mut small, sw, sh) = shrink(&bright, 3, n, rows, f);
    small.iter_mut().for_each(|v| *v *= 1.0 / 255.0);
    Wide::of(&blur_quick(&small, sw, sh, 3, (gap / f as f32) as f64), 3, (sw, sh), (n, rows), f)
}

pub fn finish(p: &mut Planes, f: &Finish, number: u32) {
    let (w, h) = (p.w as f32, p.h as f32);
    let glow = (f.glow > 0.0).then(|| glow_of(p, f.glow_radius));
    if glow.is_some() || f.vignette != 0.0 {
        each_block_row(p, |j, blocks| {
            let n = blocks.n;
            let mut by = vec![0f32; 3 * n];
            let mut halves = [&mut blocks.r, &mut blocks.g, &mut blocks.b].map(|c| c.split_at_mut(n));
            if let Some(glow) = &glow {
                glow.row(j, &mut by);
                for (c, (low, high)) in halves.iter_mut().enumerate() {
                    screen(&by, c, f.glow, low);
                    screen(&by, c, f.glow, high);
                }
            }
            if f.vignette != 0.0 {
                vignette_row(j, w, h, f.vignette_inner, f.vignette_round, &mut by[..n]);
                for (low, high) in &mut halves {
                    shade(&by, f.vignette, low);
                    shade(&by, f.vignette, high);
                }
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

avx2_too! {
    /// alike_around for rows of colours, which count by how far they are from each other in all three.
    fn alike_colours(here: [&[f32]; 3], rows: &[[&[f32]; 3]], taps: &[Tap], sum: &mut [Vec<f32>; 3], total: &mut [f32]) {
        const FAR: f32 = 1.0 / (2.0 * SKIN_RANGE * SKIN_RANGE);
        let n = total.len();
        let ([r, g, b], [sr, sg, sb]) = (here.map(|c| &c[..n]), sum.each_mut().map(|c| &mut c[..n]));
        for &(row, along, near) in taps {
            let [tr, tg, tb] = rows[row].map(|c| &c[along..][..n]);
            for x in 0..n {
                let (dr, dg, db) = (tr[x] - r[x], tg[x] - g[x], tb[x] - b[x]);
                let w = near * alike((dr * dr + dg * dg + db * db) * FAR);
                sr[x] += dr * w;
                sg[x] += dg * w;
                sb[x] += db * w;
                total[x] += w;
            }
        }
    }
}

avx2_too! {
    /// The colours of a row of blocks as three runs of n, from their mean brightness and their colour samples.
    fn colours_of(light: &[f32], u: &[u8], v: &[u8], out: &mut [f32]) {
        let n = light.len();
        let (r, rest) = out.split_at_mut(n);
        let (g, b) = rest.split_at_mut(n);
        let (u, v, b) = (&u[..n], &v[..n], &mut b[..n]);
        for i in 0..n {
            let (y, du, dv) = ((light[i] - 16.0) * (1.0 / 219.0), u[i] as f32 - 128.0, v[i] as f32 - 128.0);
            r[i] = y + RED_V * dv;
            g[i] = y + GREEN_U * du + GREEN_V * dv;
            b[i] = y + BLUE_U * du;
        }
    }
}

avx2_too! {
    /// Moves a run of colours towards their blur as far as they are skin and the mask is there, but for what differs more than a pore does.
    fn smooth_row(here: [&[f32]; 3], sum: &[Vec<f32>; 3], total: &[f32], mask: &[u8], strength: f32, colours: [&mut [f32]; 3]) {
        let n = total.len();
        let (here, sum, [r, g, b], mask) = (here.map(|c| &c[..n]), sum.each_ref().map(|c| &c[..n]), colours.map(|c| &mut c[..n]), &mask[..n]);
        for i in 0..n {
            let over = 1.0 / total[i];
            let to = (here[0][i] + sum[0][i] * over, here[1][i] + sum[1][i] * over, here[2][i] + sum[2][i] * over);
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
    let step = skin_step(p.h) as f32;
    let (reach, apart) = (((step * 1.5).ceil() as usize).clamp(2, 3), ((step / 2.0).round() as usize).max(1));
    let pad = reach * apart;
    // Every second one, as a chequer board: the same spread for half the work
    let spread = 2.0 * (step / apart as f32).powi(2);
    let near = |i: usize, j: usize| (-((i.abs_diff(reach).pow(2) + j.abs_diff(reach).pow(2)) as f32) / spread).exp();
    let taps: Vec<Tap> = (0..=2 * reach).flat_map(|j| (0..=2 * reach).map(move |i| (i, j))).filter(|(i, j)| (i + j) % 2 == 0 && (*i, *j) != (reach, reach)).map(|(i, j)| (j, i * apart, near(i, j))).collect();
    // The blocks as three planes a row, the edges repeated
    let light = shrink(p.y, 1, p.w, p.h, 2).0;
    let (from, width) = (&*p, n + 2 * pad);
    let mut colours = vec![0f32; rows * width * 3];
    in_rows(&mut colours, width * 3, |first, part| {
        let (mut line, mut wide) = (vec![0f32; 3 * n], Vec::new());
        for (j, out) in (first..).zip(part.chunks_exact_mut(width * 3)) {
            colours_of(&light[j * n..][..n], &from.u[j * n..], &from.v[j * n..], &mut line);
            for (out, line) in out.chunks_exact_mut(width).zip(line.chunks_exact(n)) {
                padded(line, pad, &mut wide);
                out.copy_from_slice(&wide);
            }
        }
    });
    each_block_row(p, |j, blocks| {
        let mask = &mask.data[j * n..][..n];
        if mask.iter().all(|m| *m < 5) {
            return;
        }
        let row = |j: usize, from: usize| [0, 1, 2].map(|c| &colours[(j * 3 + c) * width..][from..width]);
        let around: Vec<_> = (0..=2 * reach).map(|dy| row((j + dy * apart).saturating_sub(pad).min(rows - 1), 0)).collect();
        let (here, mut sum, mut total) = (row(j, pad), [0; 3].map(|_| vec![0f32; n]), vec![1f32; n]);
        alike_colours(here, &around, &taps, &mut sum, &mut total);
        for half in [0, n] {
            smooth_row(here, &sum, &total, mask, s.strength, [&mut blocks.r[half..], &mut blocks.g[half..], &mut blocks.b[half..]]);
        }
    });
}

// ── Noise ─────────────────────────────────────────────────────────

avx2_too! {
    fn settle(sum: &[f32], total: &[f32], out: &mut [u8]) {
        for (o, (sum, total)) in out.iter_mut().zip(sum.iter().zip(total)) {
            *o = byte(*o as f32 + sum / total);
        }
    }
}

/// The taps are across, down and how much they count.
fn denoise_plane(plane: &mut [u8], w: usize, h: usize, range: f32, taps: impl Iterator<Item = (isize, isize, f32)>) {
    let source = Copied::of(plane);
    let taps: Vec<Tap> = taps.map(|(x, y, near)| ((y + 2) as usize, (x + 2) as usize, near)).collect();
    in_rows(plane, w, |first, rows| {
        let (mut sum, mut total, mut line, mut around) = (vec![0f32; w], vec![0f32; w], Vec::new(), vec![Vec::new(); 5]);
        for (y, row) in (first..).zip(rows.chunks_exact_mut(w)) {
            for (j, out) in around.iter_mut().enumerate() {
                padded(&source.0[(y + j).saturating_sub(2).min(h - 1) * w..][..w], 2, &mut line);
                out.clear();
                out.extend(line.iter().map(|v| *v as f32));
            }
            alike_around(&around[2][2..w + 2], &around, &taps, 1.0 / (2.0 * range * range), &mut sum, &mut total);
            settle(&sum, &total, row);
        }
    });
}

pub fn denoise_space(p: &mut Planes, d: &DenoiseSpace) {
    if d.range <= 0.0 {
        return;
    }
    let (w, h, cw, ch) = (p.w, p.h, p.w.div_ceil(2), p.h.div_ceil(2));
    // A pixel's neighbours are the ring at 1 and the four straight out at 2. A colour sample is two pixels wide, so its own ring is that at 2.
    let ring = || (-1isize..=1).flat_map(|y| (-1isize..=1).map(move |x| (x, y))).filter(|at| *at != (0, 0));
    let near = |x: isize, y: isize| (-((x * x + y * y) as f32) / (2.0 * 1.5 * 1.5)).exp();
    // The same change of brightness is in all three colours, so it counts three times
    denoise_plane(p.y, w, h, d.range * 219.0 / 3f32.sqrt(), ring().chain([(2, 0), (-2, 0), (0, 2), (0, -2)]).map(|(x, y)| (x, y, near(x, y))));
    for plane in [&mut *p.u, &mut *p.v] {
        denoise_plane(plane, cw, ch, d.range * 224.0 / 1.7, ring().map(|(x, y)| (x, y, near(2 * x, 2 * y))));
    }
}

/// What denoising over time remembers of one stream: the last picture it made, with fractions so a slow change isn't rounded away.
#[derive(Default)]
pub struct Memory {
    y: Vec<f32>,
    u: Vec<f32>,
    v: Vec<f32>,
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

/// What the tolerance is in the bytes that say how far a pixel changed, which hold at six times it.
const CHANGE: f32 = 42.0;

avx2_too! {
    /// What a row's colour samples changed by, a third of the change in red, green and blue together, in brightness levels, for each of their two pixels.
    fn colour_change(u: &[u8], v: &[u8], last_u: &[f32], last_v: &[f32], out: &mut [f32]) {
        let out = out.as_chunks_mut::<2>().0;
        let n = out.len();
        let (u, v, last_u, last_v) = (&u[..n], &v[..n], &last_u[..n], &last_v[..n]);
        for x in 0..n {
            let (du, dv) = (u[x] as f32 - last_u[x], v[x] as f32 - last_v[x]);
            out[x] = [((RED_V * dv).abs() + (GREEN_U * du + GREEN_V * dv).abs() + (BLUE_U * du).abs()) * (219.0 / 3.0); 2];
        }
    }
}

avx2_too! {
    /// How far a row is from the last one: `extra` is what its colours add, `scale` what a level is in the result.
    fn change_row(now: &[u8], last: &[f32], extra: &[f32], scale: f32, out: &mut [u8]) {
        for ((o, extra), (now, last)) in out.iter_mut().zip(extra).zip(now.iter().zip(last)) {
            *o = byte(((*now as f32 - last).abs() + extra) * scale);
        }
    }
}

avx2_too! {
    /// How much of the last picture each pixel of a row keeps, of 255. The changes have one value more at each end.
    fn keep_row(change: &[Vec<u8>], most: f32, out: &mut [u8]) {
        let n = out.len();
        let c: [&[u8]; 9] = std::array::from_fn(|i| &change[i / 3][i % 3..][..n]);
        for x in 0..n {
            let sum: u16 = (0..9).map(|i| c[i][x] as u16).sum();
            // The mean lets a lone pixel that changed a lot pass for noise, so one that changed far more than noise does counts alone
            let gate = smoothstep(CHANGE, 2.0 * CHANGE, sum as f32 * (1.0 / 9.0));
            let alone = smoothstep(3.0 * CHANGE, 6.0 * CHANGE, c[4][x] as f32);
            out[x] = byte(most * 255.0 * (1.0 - gate) * (1.0 - alone));
        }
    }
}

avx2_too! {
    fn mix_run(keep: &[u8], now: &mut [u8], last: &mut [f32]) {
        for ((now, last), keep) in now.iter_mut().zip(last).zip(keep) {
            let here = *now as f32;
            *last = here + (*last - here) * (*keep as f32 * (1.0 / 255.0));
            *now = byte(*last);
        }
    }
}

pub fn denoise_time(p: &mut Planes, memory: &mut Memory, d: &DenoiseTime, source: &str, time_ns: u64) {
    let (w, h, cw) = (p.w, p.h, p.w.div_ceil(2));
    if !memory.goes_with(w, h, source, time_ns) {
        // Start again from this picture
        let kept = |plane: &[u8]| plane.iter().map(|v| *v as f32).collect::<Vec<f32>>();
        *memory = Memory { y: kept(p.y), u: kept(p.u), v: kept(p.v), w, h, source: source.to_string(), time_ns };
        return;
    }
    let mut change = vec![0u8; w * h];
    in_rows(&mut change, w, |first, rows| {
        let mut extra = vec![0f32; 2 * cw];
        for (y, out) in (first..).zip(rows.chunks_exact_mut(w)) {
            let c = y / 2 * cw;
            colour_change(&p.u[c..], &p.v[c..], &memory.u[c..], &memory.v[c..], &mut extra);
            change_row(&p.y[y * w..][..w], &memory.y[y * w..][..w], &extra, CHANGE / (d.tolerance * 219.0), out);
        }
    });
    let mut keep = vec![0u8; w * h];
    in_rows(&mut keep, w, |first, rows| {
        let mut around = vec![Vec::new(); 3];
        for (y, out) in (first..).zip(rows.chunks_exact_mut(w)) {
            around.iter_mut().enumerate().for_each(|(j, row)| padded(&change[(y + j).saturating_sub(1).min(h - 1) * w..][..w], 1, row));
            keep_row(&around, d.keep, out);
        }
    });
    let keep_colours: Vec<u8> = shrink(&keep, 1, w, h, 2).0.iter().map(|v| byte(*v)).collect();
    for (now, last, keep) in [(&mut *p.y, &mut memory.y, &keep), (&mut *p.u, &mut memory.u, &keep_colours), (&mut *p.v, &mut memory.v, &keep_colours)] {
        const RUN: usize = 1 << 16;
        let mut runs: Vec<_> = now.chunks_mut(RUN).zip(last.chunks_mut(RUN)).zip(keep.chunks(RUN)).collect();
        each_part(&mut runs, |_, ((now, last), keep)| mix_run(keep, now, last));
    }
    memory.time_ns = time_ns;
}
