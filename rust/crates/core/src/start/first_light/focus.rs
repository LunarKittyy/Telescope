//! The picture coming into focus in the eyepiece.

use super::super::soft::{enlarge, light, shrink, small, SMALLER};
use super::super::{ease, part, Carry, Moment, Picture};
use super::LOOK;

#[derive(Default)]
pub struct Focus {
    soft: Vec<[f32; 4]>,
    turned: Vec<[f32; 4]>,
    come: Vec<[u16; 4]>,
}

impl Carry for Focus {
    fn open(&mut self, m: &Moment, lay: &mut dyn FnMut(&mut Picture), picture: &mut Picture) {
        let open = m.open(LOOK.opens);
        let out = (1.0 - part(open, 0.0, 0.9)).powf(1.6);
        let sharp = ease(part(open, 0.55, 0.95));
        if sharp < 1.0 {
            self.soften(picture, out * 0.045 * picture.width as f32 / SMALLER as f32, sharp);
        }
        lay(picture);
    }
}

impl Focus {
    fn soften(&mut self, picture: &mut Picture, reach: f32, sharp: f32) {
        let (sw, sh) = small((picture.width, picture.height));
        self.soft.resize(sw * sh, [0.0; 4]);
        self.turned.resize(sw * sh, [0.0; 4]);
        shrink(picture, &mut self.soft, |_| 1.0);
        // Two rounds of running sums each way are close to what a lens does
        for _ in 0..2 {
            blur(&self.soft, &mut self.turned, sw, reach);
            blur(&self.turned, &mut self.soft, sh, reach);
        }
        self.come.clear();
        self.come.extend(self.soft.iter().map(|s| light([s[0], s[1], s[2]].map(|v| v * (1.0 - sharp)), sharp)));
        enlarge(&self.come, picture, None);
    }
}

/// Every row of `from` blurred and laid down as a column of `to`.
fn blur(from: &[[f32; 4]], to: &mut [[f32; 4]], row: usize, reach: f32) {
    let reach = reach.round() as usize;
    let rows = from.len() / row;
    let part = 1.0 / (2 * reach + 1) as f32;
    for y in 0..rows {
        let line = &from[y * row..][..row];
        let at = |x: isize| line[x.clamp(0, row as isize - 1) as usize];
        let mut sum = [0f32; 4];
        for x in -(reach as isize)..=reach as isize {
            (0..4).for_each(|c| sum[c] += at(x)[c]);
        }
        for x in 0..row {
            to[x * rows + y] = sum.map(|s| s * part);
            let (next, gone) = (at((x + reach + 1) as isize), at(x as isize - reach as isize));
            (0..4).for_each(|c| sum[c] += next[c] - gone[c]);
        }
    }
}
