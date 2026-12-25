//! The person model (MediaPipe's selfie segmenter for landscape pictures, Apache 2.0) as a list of layers and their weights, run here on the processor and by media on the graphics card.
//! It takes a picture of 256 x 144, or one of the other shapes with as many pixels, and what is known from the pictures before, and says how sure it is that each pixel is a person. tools/teach_person_net.py makes the weights.

pub mod cpu;

use std::sync::OnceLock;

pub const WIDTH: usize = 256;
pub const HEIGHT: usize = 144;
/// What else than its colours the model is told of each pixel: its last answer (-1 to 1, 0 for none), how far the picture is from the remembered room (0 to 2), whether that is known (0 or 1) and how much the picture changed (0 to 2).
pub type Aware = [f32; 4];
/// The numbers a pixel its first layer takes, and those of the nine it looks at together.
const GIVEN: usize = 7;
const TAPS: usize = 9 * GIVEN;
static HALVES: &[u8] = include_bytes!("../assets/person_net.f16");

/// The shapes the model can look in: all have as many pixels, or a few less, and can be halved four times.
pub const SHAPES: [(usize, usize); 5] = [(256, 144), (224, 160), (192, 192), (160, 224), (144, 256)];

/// The size a picture of this size is looked at in: as wide or as tall as it is itself.
pub fn grid(w: usize, h: usize) -> (usize, usize) {
    if h > w { (HEIGHT, WIDTH) } else { (WIDTH, HEIGHT) }
}

/// Where a layer's numbers start in the memory all layers share, counted in groups of four.
pub type At = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    None = 0,
    Relu = 1,
    HardSwish = 2,
}

/// What a layer does. Pictures of numbers are kept four channels together: all of the first four, then the next four.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The picture's colours and what else is known of it through 3 x 3 weights at every second pixel.
    First,
    /// Every pixel's channels mixed into new ones; `gain` weights the channels that go in, `add` is added to what comes out.
    Point { gain: Option<At>, add: Option<At>, act: Act },
    /// Each channel through its own size x size weights; with `add_self` what came in is added.
    Deep { size: usize, stride: usize, act: Act, add_self: bool },
    /// One gain a channel from the mean of the whole picture, plus that of `plus` (half the size); `mid` channels in between, 0 for none.
    Squeeze { plus: Option<At>, mid: usize },
    /// Point with `low` (half the size, already `outs` channels) scaled up and added to what goes in.
    Merge { gain: At, low: At },
    /// The answer at twice the size, each group of four one 2 x 2 block, before the sigmoid.
    Last,
}

#[derive(Clone, Copy, Debug)]
pub struct Layer {
    pub kind: Kind,
    pub from: At,
    pub to: At,
    /// The size and channels that come in.
    pub w: usize,
    pub h: usize,
    pub ins: usize,
    pub outs: usize,
    /// Where its weights start, in groups of four.
    pub weights: usize,
}

impl Layer {
    /// The same layer for a picture of another shape (one of SHAPES).
    pub fn shaped(self, w: usize, h: usize) -> Layer {
        // Layers are kept for the wide picture; a layer of n halvings has 1 / n of either side
        Layer { w: w * self.w / WIDTH, h: h * self.h / HEIGHT, ..self }
    }
}

pub struct Net {
    pub layers: Vec<Layer>,
    /// All weights as the layers read them: for a Point, for each four channels out and each four in, a 4 x 4 block by columns; its offsets follow.
    pub weights: Vec<[f32; 4]>,
    /// How many groups of four the layers share.
    pub room: usize,
    /// Where the answer is.
    pub answer: At,
}

/// Puts the layers one after the other, taking their weights off the file in its own order.
struct Builder {
    layers: Vec<Layer>,
    weights: Vec<[f32; 4]>,
    halves: std::slice::Iter<'static, [u8; 2]>,
    room: usize,
}

/// A layer's numbers: where they are, their size and channels.
#[derive(Clone, Copy)]
struct Plane {
    at: At,
    w: usize,
    h: usize,
    c: usize,
}

impl Builder {
    fn take(&mut self, n: usize) -> Vec<f32> {
        self.halves.by_ref().take(n).map(|b| from_half(u16::from_le_bytes(*b))).collect()
    }

    /// Weights in the file's order (out, in) as 4 x 4 blocks by columns.
    fn blocks(&mut self, ins: usize, outs: usize) {
        let given = self.take(ins * outs);
        for o in (0..outs).step_by(4) {
            for i in 0..ins {
                self.weights.push(std::array::from_fn(|k| given[(o + k) * ins + i]));
            }
        }
        self.offsets(outs);
    }

    fn offsets(&mut self, outs: usize) {
        let given = self.take(outs);
        self.weights.extend_from_slice(given.as_chunks::<4>().0);
    }

    fn add(&mut self, kind: Kind, from: Plane, (w, h, c): (usize, usize, usize)) -> Plane {
        let to = Plane { at: self.room, w, h, c };
        self.room += w * h * c / 4;
        self.layers.push(Layer { kind, from: from.at, to: to.at, w: from.w, h: from.h, ins: from.c, outs: c, weights: self.weights.len() });
        to
    }

    fn point(&mut self, x: Plane, outs: usize, gain: Option<Plane>, add: Option<Plane>, act: Act) -> Plane {
        let out = self.add(Kind::Point { gain: gain.map(|p| p.at), add: add.map(|p| p.at), act }, x, (x.w, x.h, outs));
        self.blocks(x.c, outs);
        out
    }

    fn deep(&mut self, x: Plane, size: usize, stride: usize, act: Act, add_self: bool) -> Plane {
        let out = self.add(Kind::Deep { size, stride, act, add_self }, x, (x.w / stride, x.h / stride, x.c));
        let given = self.take(size * size * x.c);
        for c in (0..x.c).step_by(4) {
            for k in 0..size * size {
                self.weights.push(std::array::from_fn(|i| given[k * x.c + c + i]));
            }
        }
        self.offsets(x.c);
        out
    }

    fn squeeze(&mut self, x: Plane, plus: Option<Plane>, mid: usize, outs: usize) -> Plane {
        let out = self.add(Kind::Squeeze { plus: plus.map(|p| p.at), mid }, x, (1, 1, outs));
        if mid > 0 {
            self.blocks(x.c, mid);
        }
        self.blocks(if mid > 0 { mid } else { x.c }, outs);
        out
    }

    /// Widen, look around, narrow again: with `keep` the step only adds to what came in.
    fn bottleneck(&mut self, x: Plane, wide: usize, outs: usize, (size, stride): (usize, usize), act: Act, mid: usize, keep: bool) -> Plane {
        let y = self.point(x, wide, None, None, act);
        let y = self.deep(y, size, stride, act, false);
        let gain = (mid > 0).then(|| self.squeeze(y, None, mid, wide));
        self.point(y, outs, gain, keep.then_some(x), Act::None)
    }

    /// Back to twice the size, with the detail the earlier layer `skip` had there.
    fn widen(&mut self, x: Plane, gain: Option<Plane>, skip: Plane) -> Plane {
        let c = skip.c;
        let low = self.point(x, c, gain, None, Act::None);
        let gain = self.squeeze(skip, Some(low), c, c);
        let y = self.add(Kind::Merge { gain: gain.at, low: low.at }, skip, (skip.w, skip.h, c));
        self.blocks(c, c);
        self.deep(y, 3, 1, Act::Relu, true)
    }
}

/// A 16-bit float; the weights hold no infinities.
fn from_half(h: u16) -> f32 {
    let (sign, exponent, rest) = (u32::from(h >> 15) << 31, u32::from(h >> 10) & 31, u32::from(h) & 1023);
    if exponent == 0 {
        return f32::from_bits(sign) + (rest as f32 / 16_777_216.0) * if sign == 0 { 1.0 } else { -1.0 };
    }
    f32::from_bits(sign | (exponent + 112) << 23 | rest << 13)
}

impl Net {
    pub fn shared() -> &'static Net {
        static NET: OnceLock<Net> = OnceLock::new();
        NET.get_or_init(Net::build)
    }

    fn build() -> Net {
        use Act::{HardSwish, Relu};
        let mut b = Builder { layers: Vec::new(), weights: Vec::new(), halves: HALVES.as_chunks::<2>().0.iter(), room: 0 };
        let picture = Plane { at: 0, w: WIDTH, h: HEIGHT, c: 3 };
        let half = b.add(Kind::First, picture, (WIDTH / 2, HEIGHT / 2, 16));
        // Out, down, across, in: four outs together for each weight
        let given = b.take(16 * TAPS);
        for o in (0..16).step_by(4) {
            for k in 0..TAPS {
                b.weights.push(std::array::from_fn(|i| given[(o + i) * TAPS + k]));
            }
        }
        b.offsets(16);
        let x = b.bottleneck(half, 16, 16, (3, 2), Relu, 8, false);
        let quarter = x;
        let x = b.bottleneck(x, 72, 24, (3, 2), Relu, 0, false);
        let eighth = b.bottleneck(x, 88, 24, (3, 1), Relu, 0, true);
        let mut x = b.bottleneck(eighth, 96, 32, (5, 2), HardSwish, 24, false);
        for (wide, mid) in [(128, 32), (128, 32), (96, 24), (96, 24)] {
            x = b.bottleneck(x, wide, 32, (5, 1), HardSwish, mid, true);
        }
        let wide = b.point(x, 128, None, None, Relu);
        let gain = b.squeeze(x, None, 0, 128);
        let x = b.widen(wide, Some(gain), eighth);
        let x = b.widen(x, None, quarter);
        let x = b.widen(x, None, half);
        let answer = b.add(Kind::Last, x, (WIDTH / 2, HEIGHT / 2, 4));
        let given = b.take(4 * x.c + 1);
        b.weights.extend_from_slice(given[..4 * x.c].as_chunks::<4>().0);
        b.weights.push([given[4 * x.c]; 4]);
        assert!(b.halves.next().is_none(), "the person model's weights don't fit its layers");
        Net { layers: b.layers, weights: b.weights, room: b.room, answer: answer.at }
    }
}

/// The answer as 0..255 for -8 to 8 before the sigmoid, in steps of 1/256.
static SURE: OnceLock<[u8; 4096]> = OnceLock::new();

/// Exact `v as f32 / 255.0` lookup table for `Kind::First`.
const INV255: [f32; 256] = {
    let mut table = [0.0; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = i as f32 / 255.0;
        i += 1;
    }
    table
};

/// Channels out that are worked out together on the processor, and pixels.
const PANEL: usize = 8;
const PIXELS: usize = 8;

/// The memory one stream's runs on the processor use, kept between them. Here a pixel's channels are next to each other, which suits a processor better than the card's groups of four.
pub struct Runner {
    net: &'static Net,
    /// The layers' weights in the order they are used here, and where each layer's start.
    weights: Vec<f32>,
    starts: Vec<usize>,
    data: Vec<f32>,
    /// One row of what goes into a Merge.
    row: Vec<f32>,
}

impl Default for Runner {
    fn default() -> Runner {
        let net = Net::shared();
        let (mut weights, mut starts) = (Vec::new(), Vec::new());
        for layer in &net.layers {
            starts.push(weights.len());
            let own = &net.weights[layer.weights..];
            match layer.kind {
                Kind::First => mixing(&mut weights, own, TAPS, layer.outs),
                Kind::Point { .. } | Kind::Merge { .. } => mixing(&mut weights, own, layer.ins, layer.outs),
                Kind::Deep { size, .. } => {
                    let taps = size * size;
                    for c in (0..layer.outs).step_by(PANEL) {
                        weights.extend((0..taps).flat_map(|k| (c..c + PANEL).map(move |c| own[c / 4 * taps + k][c % 4])));
                        weights.extend((c..c + PANEL).map(|c| own[layer.outs / 4 * taps + c / 4][c % 4]));
                    }
                }
                Kind::Squeeze { mid, .. } => {
                    let first = if mid > 0 { mid } else { layer.outs };
                    mixing(&mut weights, own, layer.ins, first);
                    if mid > 0 {
                        mixing(&mut weights, &own[mid / 4 * (layer.ins + 1)..], mid, layer.outs);
                    }
                }
                Kind::Last => weights.extend_from_slice(own[..=layer.ins].as_flattened()),
            }
        }
        Runner { net, weights, starts, data: vec![0.0; net.room * 4], row: Vec::new() }
    }
}

/// The card's 4 x 4 blocks for `ins` channels in and `outs` out as panels of PANEL channels out, each followed by its offsets.
fn mixing(to: &mut Vec<f32>, own: &[[f32; 4]], ins: usize, outs: usize) {
    for o in (0..outs).step_by(PANEL) {
        for i in 0..ins {
            to.extend((o..o + PANEL).map(|o| own[o / 4 * ins + i][o % 4]));
        }
        to.extend((o..o + PANEL).map(|o| own[outs / 4 * ins + o / 4][o % 4]));
    }
}

impl Runner {
    /// The last run's answer before the sigmoid, 2 x 2 pixels after each other, as the card has it.
    pub fn answer(&self) -> &[f32] {
        &self.data[self.net.answer * 4..][..WIDTH * HEIGHT]
    }

    /// How sure it is that each pixel of an R, G, B picture (its size one of SHAPES) is a person, 0..255. `aware` is what else is known of it, or empty.
    pub fn run(&mut self, rgb: &[u8], aware: &[Aware], (w, h): (usize, usize)) -> Vec<u8> {
        assert!(SHAPES.contains(&(w, h)) && rgb.len() == w * h * 3 && (aware.is_empty() || aware.len() == w * h));
        for (layer, &start) in self.net.layers.iter().zip(&self.starts) {
            step(&layer.shaped(w, h), &self.weights[start..], &mut self.data, &mut self.row, (rgb, aware));
        }
        let blocks = &self.data[self.net.answer * 4..][..w * h];
        let table = SURE.get_or_init(|| std::array::from_fn(|i| (sigmoid((i as f32 - 2048.0) / 256.0) * 255.0).round_ties_even() as u8));
        let mut out = vec![0; w * h];
        for (y, row) in out.chunks_exact_mut(w).enumerate() {
            let line = &blocks[y / 2 * w * 2..][..w * 2];
            for (pair, block) in row.as_chunks_mut::<2>().0.iter_mut().zip(line.as_chunks::<4>().0) {
                *pair = [0, 1].map(|x| table[(block[y % 2 * 2 + x] * 256.0 + 2048.5).clamp(0.0, 4095.0) as usize]);
            }
        }
        out
    }
}

fn step(layer: &Layer, weights: &[f32], data: &mut [f32], row: &mut Vec<f32>, picture: (&[u8], &[Aware])) {
    #[cfg(target_arch = "x86_64")]
    {
        #[target_feature(enable = "avx2,fma")]
        fn wide(layer: &Layer, weights: &[f32], data: &mut [f32], row: &mut Vec<f32>, picture: (&[u8], &[Aware])) {
            step_plain::<true>(layer, weights, data, row, picture)
        }
        if cpu::avx2_wanted() && std::arch::is_x86_feature_detected!("fma") {
            // SAFETY: the processor was just asked whether it has AVX2 and FMA
            return unsafe { wide(layer, weights, data, row, picture) };
        }
    }
    step_plain::<false>(layer, weights, data, row, picture)
}

#[inline(always)]
fn madd<const FMA: bool>(a: f32, b: f32, sum: f32) -> f32 {
    if FMA { a.mul_add(b, sum) } else { a * b + sum }
}

#[inline(always)]
fn act_on(values: &mut [f32], act: Act) {
    match act {
        Act::None => {}
        Act::Relu => values.iter_mut().for_each(|v| *v = v.max(0.0)),
        Act::HardSwish => values.iter_mut().for_each(|v| *v *= (*v + 3.0).clamp(0.0, 6.0) / 6.0),
    }
}

fn sigmoid(v: f32) -> f32 {
    1.0 / (1.0 + (-v).exp())
}

/// N pixels' channels through one panel of weights.
#[inline(always)]
fn panel<const FMA: bool, const N: usize>(input: &[f32], ins: usize, gain: Option<&[f32]>, panel: &[[f32; PANEL]], out: &mut [f32], outs: usize, o: usize, add: Option<&[f32]>) {
    let mut sums = [panel[ins]; N];
    let rows: [&[f32]; N] = std::array::from_fn(|n| &input[n * ins..][..ins]);
    match gain {
        None => {
            for (i, w) in panel[..ins].iter().enumerate() {
                for n in 0..N {
                    let v = rows[n][i];
                    for k in 0..PANEL {
                        sums[n][k] = madd::<FMA>(w[k], v, sums[n][k]);
                    }
                }
            }
        }
        Some(gain) => {
            for ((i, w), g) in panel[..ins].iter().enumerate().zip(&gain[..ins]) {
                for n in 0..N {
                    let v = rows[n][i] * g;
                    for k in 0..PANEL {
                        sums[n][k] = madd::<FMA>(w[k], v, sums[n][k]);
                    }
                }
            }
        }
    }
    for (n, mut sum) in sums.into_iter().enumerate() {
        if let Some(add) = add {
            sum.iter_mut().zip(&add[n * outs + o..][..PANEL]).for_each(|(s, a)| *s += a);
        }
        out[n * outs + o..][..PANEL].copy_from_slice(&sum);
    }
}

/// Every pixel of `input` (`ins` channels each) mixed into `outs` new channels.
#[inline(always)]
fn mix<const FMA: bool>(input: &[f32], ins: usize, gain: Option<&[f32]>, weights: &[f32], out: &mut [f32], outs: usize, add: Option<&[f32]>) {
    let panels = weights.as_chunks::<PANEL>().0;
    let pixels = input.len() / ins;
    // A few rows' worth at a time, so what goes in stays in the nearest cache while every panel reads it
    for first in (0..pixels).step_by(64) {
        let last = (first + 64).min(pixels);
        for o in (0..outs).step_by(PANEL) {
            let own = &panels[o / PANEL * (ins + 1)..][..ins + 1];
            let mut p = first;
            while p + PIXELS <= last {
                panel::<FMA, PIXELS>(&input[p * ins..], ins, gain, own, &mut out[p * outs..], outs, o, add.map(|a| &a[p * outs..]));
                p += PIXELS;
            }
            while p < last {
                panel::<FMA, 1>(&input[p * ins..], ins, gain, own, &mut out[p * outs..], outs, o, add.map(|a| &a[p * outs..]));
                p += 1;
            }
        }
    }
}

#[inline(always)]
fn step_plain<const FMA: bool>(layer: &Layer, weights: &[f32], data: &mut [f32], row: &mut Vec<f32>, picture: (&[u8], &[Aware])) {
    let &Layer { kind, from, to, w, h, ins, outs, .. } = layer;
    let (rgb, aware) = picture;
    // What a layer writes always comes after everything it reads
    let (before, after) = data.split_at_mut(to * 4);
    let (area, from) = (w * h, from * 4);
    match kind {
        Kind::First => {
            // The nine pixels each new one is made of, 0 past the edges
            row.clear();
            row.resize(w / 2 * TAPS, 0.0);
            let ow = w / 2;
            let has_aware = !aware.is_empty();
            for (y, out) in after[..area / 4 * outs].chunks_exact_mut(ow * outs).enumerate() {
                let y_in = y * 2 + 2 < h;
                let x_in = if y_in { ow.min((w - 1) / 2) } else { 0 };
                let chunks = row.as_chunks_mut::<TAPS>().0;
                for (x, taps) in chunks[..x_in].iter_mut().enumerate() {
                    let bx = x * 2;
                    for ky in 0..3 {
                        let row_at = (y * 2 + ky) * w + bx;
                        for kx in 0..3 {
                            let at = row_at + kx;
                            let rgb_at = at * 3;
                            let dst = (ky * 3 + kx) * GIVEN;
                            taps[dst] = INV255[rgb[rgb_at] as usize];
                            taps[dst + 1] = INV255[rgb[rgb_at + 1] as usize];
                            taps[dst + 2] = INV255[rgb[rgb_at + 2] as usize];
                            if has_aware {
                                taps[dst + 3..dst + 7].copy_from_slice(&aware[at]);
                            } else {
                                taps[dst + 3..dst + 7].fill(0.0);
                            }
                        }
                    }
                }
                for (x, taps) in chunks[x_in..].iter_mut().enumerate() {
                    let x = x + x_in;
                    for (k, given) in taps.as_chunks_mut::<GIVEN>().0.iter_mut().enumerate() {
                        let (across, down) = (x * 2 + k % 3, y * 2 + k / 3);
                        *given = [0.0; GIVEN];
                        if across < w && down < h {
                            let at = down * w + across;
                            let rgb_at = at * 3;
                            given[0] = INV255[rgb[rgb_at] as usize];
                            given[1] = INV255[rgb[rgb_at + 1] as usize];
                            given[2] = INV255[rgb[rgb_at + 2] as usize];
                            if has_aware {
                                given[3..].copy_from_slice(&aware[at]);
                            }
                        }
                    }
                }
                mix::<FMA>(row, TAPS, None, weights, out, outs, None);
                act_on(out, Act::HardSwish);
            }
        }
        Kind::Point { gain, add, act } => {
            let out = &mut after[..area * outs];
            mix::<FMA>(&before[from..][..area * ins], ins, gain.map(|g| &before[g * 4..][..ins]), weights, out, outs, add.map(|a| &before[a * 4..][..area * outs]));
            act_on(out, act);
        }
        Kind::Merge { gain, low } => {
            let (lw, lh) = (w / 2, h / 2);
            let (gain, low) = (&before[gain * 4..][..ins], &before[low * 4..][..lw * lh * ins]);
            row.clear();
            row.resize(w * ins, 0.0);
            for (y, out) in after[..area * outs].chunks_exact_mut(w * outs).enumerate() {
                // Halfway between pixels of the smaller picture: a quarter from the farther row and column
                let (near, far) = (y / 2, if y % 2 == 0 { (y / 2).saturating_sub(1) } else { (y / 2 + 1).min(lh - 1) });
                let skip = &before[from + y * w * ins..][..w * ins];
                for (x, (v, skip)) in row.chunks_exact_mut(ins).zip(skip.chunks_exact(ins)).enumerate() {
                    let (n, f) = (x / 2, if x % 2 == 0 { (x / 2).saturating_sub(1) } else { (x / 2 + 1).min(lw - 1) });
                    let at = |y: usize, x: usize| &low[(y * lw + x) * ins..][..ins];
                    let (a, b, c, d) = (at(near, n), at(near, f), at(far, n), at(far, f));
                    for k in 0..ins {
                        v[k] = skip[k] * gain[k] + 0.5625 * a[k] + 0.1875 * (b[k] + c[k]) + 0.0625 * d[k];
                    }
                }
                mix::<FMA>(row, ins, None, weights, out, outs, None);
                act_on(out, Act::Relu);
            }
        }
        Kind::Deep { size, stride, act, add_self } => {
            let (ow, pad, taps) = (w / stride, padding(size, stride), size * size);
            let (panels, source) = (weights.as_chunks::<PANEL>().0, before[from..][..area * ins].as_chunks::<PANEL>().0);
            let across = ins / PANEL;
            // The part of the weights that falls inside the picture, for each pixel's place
            let inside = |at: usize, n: usize| (pad.saturating_sub(at * stride), size.min(n + pad - at * stride));
            let x_first_in = pad.div_ceil(stride).min(ow);
            let x_last_in = (w + pad).saturating_sub(size) / stride;
            let x_end_in = if w + pad >= size { (x_last_in + 1).min(ow) } else { 0 }.max(x_first_in);
            let w_stride = w * across;
            for (y, line) in after[..area / stride / stride * outs].chunks_exact_mut(ow * outs).enumerate() {
                let (y0, y1) = inside(y, h);
                let out_panels = line.as_chunks_mut::<PANEL>().0;
                // Keep each channel group's weights pinned in registers / L1 across the full row
                for c in 0..across {
                    let own = &panels[c * (taps + 1)..][..taps + 1];
                    let bias = own[taps];
                    if y0 == 0 && y1 == size && size == 3 {
                        let [w0, w1, w2, w3, w4, w5, w6, w7, w8] = [own[0], own[1], own[2], own[3], own[4], own[5], own[6], own[7], own[8]];
                        let r0 = (y * stride - pad) * w_stride + c;
                        let r1 = r0 + w_stride;
                        let r2 = r1 + w_stride;
                        for x in 0..x_first_in {
                            let (x0, x1) = inside(x, w);
                            let mut sum = bias;
                            for ky in 0..3 {
                                let base = ((y * stride + ky - pad) * w + x * stride + x0 - pad) * across + c;
                                for kx in x0..x1 {
                                    let wv = own[ky * 3 + kx];
                                    let sv = source[base + (kx - x0) * across];
                                    for k in 0..PANEL {
                                        sum[k] = madd::<FMA>(wv[k], sv[k], sum[k]);
                                    }
                                }
                            }
                            out_panels[x * across + c] = sum;
                        }
                        for x in x_first_in..x_end_in {
                            let bx = (x * stride - pad) * across;
                            let mut sum = bias;
                            let acc = |sum: &mut [f32; PANEL], wv: [f32; PANEL], sv: [f32; PANEL]| {
                                for k in 0..PANEL {
                                    sum[k] = madd::<FMA>(wv[k], sv[k], sum[k]);
                                }
                            };
                            acc(&mut sum, w0, source[r0 + bx]);
                            acc(&mut sum, w1, source[r0 + bx + across]);
                            acc(&mut sum, w2, source[r0 + bx + 2 * across]);
                            acc(&mut sum, w3, source[r1 + bx]);
                            acc(&mut sum, w4, source[r1 + bx + across]);
                            acc(&mut sum, w5, source[r1 + bx + 2 * across]);
                            acc(&mut sum, w6, source[r2 + bx]);
                            acc(&mut sum, w7, source[r2 + bx + across]);
                            acc(&mut sum, w8, source[r2 + bx + 2 * across]);
                            out_panels[x * across + c] = sum;
                        }
                        for x in x_end_in..ow {
                            let (x0, x1) = inside(x, w);
                            let mut sum = bias;
                            for ky in 0..3 {
                                let base = ((y * stride + ky - pad) * w + x * stride + x0 - pad) * across + c;
                                for kx in x0..x1 {
                                    let wv = own[ky * 3 + kx];
                                    let sv = source[base + (kx - x0) * across];
                                    for k in 0..PANEL {
                                        sum[k] = madd::<FMA>(wv[k], sv[k], sum[k]);
                                    }
                                }
                            }
                            out_panels[x * across + c] = sum;
                        }
                    } else if y0 == 0 && y1 == size && size == 5 {
                        let r0 = (y * stride - pad) * w_stride + c;
                        for x in 0..x_first_in {
                            let (x0, x1) = inside(x, w);
                            let mut sum = bias;
                            for ky in 0..5 {
                                let base = ((y * stride + ky - pad) * w + x * stride + x0 - pad) * across + c;
                                for kx in x0..x1 {
                                    let wv = own[ky * 5 + kx];
                                    let sv = source[base + (kx - x0) * across];
                                    for k in 0..PANEL {
                                        sum[k] = madd::<FMA>(wv[k], sv[k], sum[k]);
                                    }
                                }
                            }
                            out_panels[x * across + c] = sum;
                        }
                        for x in x_first_in..x_end_in {
                            let bx = (x * stride - pad) * across;
                            let mut sum = bias;
                            for ky in 0..5 {
                                let row_off = r0 + ky * w_stride + bx;
                                let wo = ky * 5;
                                for kx in 0..5 {
                                    let wv = own[wo + kx];
                                    let sv = source[row_off + kx * across];
                                    for k in 0..PANEL {
                                        sum[k] = madd::<FMA>(wv[k], sv[k], sum[k]);
                                    }
                                }
                            }
                            out_panels[x * across + c] = sum;
                        }
                        for x in x_end_in..ow {
                            let (x0, x1) = inside(x, w);
                            let mut sum = bias;
                            for ky in 0..5 {
                                let base = ((y * stride + ky - pad) * w + x * stride + x0 - pad) * across + c;
                                for kx in x0..x1 {
                                    let wv = own[ky * 5 + kx];
                                    let sv = source[base + (kx - x0) * across];
                                    for k in 0..PANEL {
                                        sum[k] = madd::<FMA>(wv[k], sv[k], sum[k]);
                                    }
                                }
                            }
                            out_panels[x * across + c] = sum;
                        }
                    } else {
                        for x in 0..ow {
                            let (x0, x1) = inside(x, w);
                            let mut sum = bias;
                            for ky in y0..y1 {
                                let base = ((y * stride + ky - pad) * w + x * stride + x0 - pad) * across + c;
                                for kx in x0..x1 {
                                    let wv = own[ky * size + kx];
                                    let sv = source[base + (kx - x0) * across];
                                    for k in 0..PANEL {
                                        sum[k] = madd::<FMA>(wv[k], sv[k], sum[k]);
                                    }
                                }
                            }
                            out_panels[x * across + c] = sum;
                        }
                    }
                }
                act_on(line, act);
                if add_self {
                    line.iter_mut().zip(source[y * w * across..].as_flattened()).for_each(|(v, x)| *v += x);
                }
            }
        }
        Kind::Squeeze { plus, mid } => {
            let mut x = vec![0.0f32; ins];
            let mut mean = |at: usize, area: usize| {
                let mut sum = [0.0f32; 128];
                for pixel in before[at..][..area * ins].chunks_exact(ins) {
                    sum.iter_mut().zip(pixel).for_each(|(s, v)| *s += v);
                }
                x.iter_mut().zip(sum).for_each(|(x, s)| *x += s / area as f32);
            };
            mean(from, area);
            if let Some(plus) = plus {
                mean(plus * 4, area / 4);
            }
            let mut weights = weights;
            if mid > 0 {
                let mut y = vec![0.0; mid];
                mix::<FMA>(&x, ins, None, weights, &mut y, mid, None);
                act_on(&mut y, Act::Relu);
                (x, weights) = (y, &weights[mid * (ins + 1)..]);
            }
            let out = &mut after[..outs];
            mix::<FMA>(&x, x.len(), None, weights, out, outs, None);
            out.iter_mut().for_each(|v| *v = sigmoid(*v));
        }
        Kind::Last => {
            for (out, x) in after[..area * 4].as_chunks_mut::<4>().0.iter_mut().zip(before[from..][..area * ins].chunks_exact(ins)) {
                *out = std::array::from_fn(|corner| {
                    let own = &weights[corner * ins..][..ins];
                    let mut sum = [0.0f32; PANEL];
                    for (w, v) in own.as_chunks::<PANEL>().0.iter().zip(x.as_chunks::<PANEL>().0) {
                        for k in 0..PANEL {
                            sum[k] = madd::<FMA>(w[k], v[k], sum[k]);
                        }
                    }
                    sum.iter().sum::<f32>() + weights[ins * 4]
                });
            }
        }
    }
}

/// How many pixels before the first one a layer's weights reach, as TensorFlow pads.
pub fn padding(size: usize, stride: usize) -> usize {
    (size - stride) / 2
}

#[cfg(test)]
mod tests;
