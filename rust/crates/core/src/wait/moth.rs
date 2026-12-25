//! The moth: cream fur, feather feelers, a white ruff and brown bands on its wings, as in the site's pictures. Its head is 2 wide.

use super::draw::{fill, mix, pen, Light, Pose};
use super::rgb;
use crate::start::{Colour, Shape};

const FUR: Colour = rgb(0xead3b6);
const FUR_LOW: Colour = rgb(0xd2b08d);
const BELLY: Colour = rgb(0xe3c6a6);
const PAW: Colour = rgb(0xcfa274);
const PAW_LOW: Colour = rgb(0xb5865a);
const FEELER: Colour = rgb(0xc69f74);
const FEELER_LOW: Colour = rgb(0x9f7449);
const WING: Colour = rgb(0xc8935c);
const WING_LOW: Colour = rgb(0x9a6638);
const PANEL: Colour = rgb(0xecd7bb);
const RUFF: Colour = rgb(0xfaf6ee);
const RUFF_LOW: Colour = rgb(0xdcd0c4);
const EYE: Colour = rgb(0x34201b);
const WHITE: Colour = rgb(0xffffff);

#[derive(Clone, Copy, Debug)]
pub enum Eyes {
    /// Looking this way, -1 to 1, with its lids this far down.
    Open((f32, f32), f32),
    Shut,
}

/// The moth from the front.
#[derive(Clone, Copy, Debug)]
pub struct Moth {
    /// Its neck, and how large half its head is.
    pub at: Pose,
    pub light: Light,
    pub eyes: Eyes,
    /// What shines in its eyes.
    pub glint: Colour,
    /// Its head leans this far, in degrees.
    pub lean: f32,
    /// How far each feeler hangs from where it stands up, in degrees.
    pub feelers: (f32, f32),
    /// The wings, in degrees down from straight out.
    pub wings: (f32, f32),
    /// 0 out, 1 in.
    pub breath: f32,
    /// Where the front paws are.
    pub paws: ((f32, f32), (f32, f32)),
    pub legs: bool,
}

impl Moth {
    pub fn new(at: Pose) -> Moth {
        Moth {
            at, light: Light([1.0; 3]), eyes: Eyes::Open((0.0, 0.0), 0.0), glint: WHITE, lean: 0.0, feelers: (0.0, 0.0), wings: (32.0, 32.0), breath: 0.0,
            paws: ((-1.02, 1.72), (1.02, 1.72)), legs: true,
        }
    }

    pub fn wings(&self) -> Vec<Shape> {
        let mut out = Vec::new();
        for (side, down) in [(-1.0, self.wings.0), (1.0, self.wings.1)] {
            let at = if side < 0.0 { self.at.flipped() } else { self.at };
            lower_wing(&mut out, at.part(0.55, 1.35, 0.92, down + 26.0), self.light);
            upper_wing(&mut out, at.part(0.5, 0.75, 1.0, down), self.light);
        }
        out
    }

    pub fn body(&self) -> Vec<Shape> {
        let (at, l) = (self.at, self.light);
        let mut out = Vec::new();
        if self.legs {
            for side in [-1.0, 1.0] {
                out.push(fill(at.limb((side * 0.5, 2.35), 0.36, (side * 0.72, 3.0), 0.34), l.on(PAW_LOW)));
                out.push(fill(at.fur(&[(side * 0.72 - 0.42, 3.12), (side * 0.72, 2.74), (side * 0.72 + 0.42, 3.12), (side * 0.72, 3.46)], 0.045, 30, (0.0, 0.5)), l.on(PAW)));
            }
        }
        let wide = 0.96 + 0.025 * self.breath;
        let egg = |k: f32| [(0.0, 0.3), (-0.7 * k, 0.6), (-wide * k, 1.5), (-0.78 * k, 2.4), (0.0, 0.3 + 2.5 * mix(0.95, 1.0, k)), (0.78 * k, 2.4), (wide * k, 1.5), (0.7 * k, 0.6)];
        out.push(fill(at.fur(&egg(1.0), 0.055, 84, (0.0, 0.8)), l.on(FUR_LOW)));
        out.push(fill(at.part(-0.04, -0.03, 1.0, 0.0).round(&egg(0.9)), l.on(BELLY)));
        for y in [1.32, 1.8, 2.26] {
            let half = 0.86 - 0.16 * (y - 1.3f32).powi(2);
            out.push(pen(at.line(&[(-half, y - 0.05), (0.0, y + 0.13), (half, y - 0.05)]), l.on(FUR_LOW).alpha(0.9), 0.045 * at.k));
        }
        out
    }

    pub fn arms(&self) -> Vec<Shape> {
        let mut out = Vec::new();
        for (side, paw) in [(-1.0, self.paws.0), (1.0, self.paws.1)] {
            let shoulder = (side * 0.72, 0.85);
            out.push(fill(self.at.limb(shoulder, 0.27, paw, 0.32), self.light.on(PAW_LOW)));
            out.push(fill(self.at.part(-0.03, -0.045, 1.0, 0.0).limb(shoulder, 0.22, paw, 0.265), self.light.on(PAW)));
        }
        out
    }

    pub fn head(&self) -> Vec<Shape> {
        let l = self.light;
        let neck = self.at.part(0.0, 0.02 * self.breath, 1.0, 0.0);
        let mut out = Vec::new();
        let ruff = |k: f32| [(-1.02 * k, 0.12), (-0.98 * k, 0.55 * k), (-0.45 * k, 0.86 * k), (0.0, 1.06 * k), (0.45 * k, 0.86 * k), (0.98 * k, 0.55 * k), (1.02 * k, 0.12), (0.5, -0.12), (-0.5, -0.12)];
        out.push(fill(neck.fur(&ruff(1.0), 0.17, 40, (0.0, 0.9)), l.on(RUFF_LOW)));
        out.push(fill(neck.part(0.0, -0.05, 1.0, 0.0).fur(&ruff(0.86), 0.17, 32, (0.0, 0.9)), l.on(RUFF)));
        let at = neck.part(0.0, 0.1, 1.0, self.lean).part(0.0, -0.88, 1.0, 0.0);
        feeler(&mut out, at.flipped().part(0.5, -0.74, 1.0, self.feelers.0), l);
        feeler(&mut out, at.part(0.5, -0.74, 1.0, self.feelers.1), l);
        let skull = |k: f32| [(0.0, -0.95 * k), (0.72 * k, -0.68 * k), (1.05 * k, 0.0), (0.78 * k, 0.63 * k), (0.0, 0.88 * k), (-0.78 * k, 0.63 * k), (-1.05 * k, 0.0), (-0.72 * k, -0.68 * k)];
        out.push(fill(at.fur(&skull(1.0), 0.045, 96, (0.0, 0.5)), l.on(FUR_LOW)));
        out.push(fill(at.part(-0.03, -0.06, 1.0, 0.0).round(&skull(0.93)), l.on(FUR)));
        let (look, lid) = match self.eyes {
            Eyes::Open(look, lid) => (look, lid),
            Eyes::Shut => ((0.0, 0.0), 1.0),
        };
        let (dx, dy) = (0.1 * look.0, 0.13 * look.1);
        for side in [-1.0, 1.0] {
            let c = (side * 0.49 + dx, 0.06 + dy);
            if lid > 0.85 {
                out.push(pen(at.line(&[(c.0 - 0.24, c.1 + 0.05), (c.0 - 0.15, c.1 + 0.15), (c.0, c.1 + 0.19), (c.0 + 0.15, c.1 + 0.15), (c.0 + 0.24, c.1 + 0.05)]), l.on(EYE), 0.07 * at.k));
                continue;
            }
            out.push(fill(at.oval(c, 0.265, 0.375 * (1.0 - lid)), l.on(EYE)));
            let g = (c.0 - 0.04 + 0.08 * look.0, c.1 - 0.16 * (1.0 - lid) + 0.03 * look.1);
            out.push(fill(at.oval(g, 0.1, 0.125 * (1.0 - lid)), self.glint));
            out.push(fill(at.oval((c.0 + 0.09, c.1 + 0.18 * (1.0 - lid)), 0.045, 0.05 * (1.0 - lid)), self.glint.alpha(0.55)));
        }
        let mouth = (dx * 1.3, 0.46 + dy * 0.8);
        out.push(pen(at.line(&[(mouth.0 - 0.18, mouth.1 - 0.02), (mouth.0 - 0.13, mouth.1 + 0.04), (mouth.0 - 0.06, mouth.1 + 0.045), (mouth.0, mouth.1 - 0.005), (mouth.0 + 0.06, mouth.1 + 0.045), (mouth.0 + 0.13, mouth.1 + 0.04), (mouth.0 + 0.18, mouth.1 - 0.02)]),
            l.on(FEELER_LOW), 0.05 * at.k));
        out
    }

    /// All of it.
    pub fn all(&self) -> Vec<Shape> {
        let mut out = self.wings();
        out.extend(self.body());
        out.extend(self.arms());
        out.extend(self.head());
        out
    }
}

/// One feeler from its root, standing up and out.
fn feeler(out: &mut Vec<Shape>, at: Pose, l: Light) {
    let at = at.part(0.0, 0.0, 1.0, 38.0);
    let leaf = |k: f32| [(0.0, 0.14), (-0.27 * k, -0.28), (-0.38 * k, -0.78), (-0.27 * k, -0.75 - 0.42 * k), (0.0, -0.75 - 0.68 * k), (0.27 * k, -0.75 - 0.42 * k), (0.38 * k, -0.78), (0.27 * k, -0.28)];
    out.push(fill(at.fur(&leaf(1.0), 0.12, 38, (0.0, -1.1)), l.on(FEELER)));
    out.push(fill(at.part(0.0, -0.1, 0.92, 0.0).fur(&leaf(0.48), 0.07, 24, (0.0, -1.0)), l.on(FEELER_LOW)));
}

/// A wing on its own, for one that is folded.
pub fn wing(at: Pose, l: Light) -> Vec<Shape> {
    let mut out = Vec::new();
    upper_wing(&mut out, at, l);
    out
}

/// An upper wing from its root, reaching out along x.
fn upper_wing(out: &mut Vec<Shape>, at: Pose, l: Light) {
    let edge = [(0.0, -0.16), (0.8, -0.56), (1.65, -0.7), (2.3, -0.42), (2.42, 0.12), (2.05, 0.6), (1.3, 0.74), (0.55, 0.5), (0.0, 0.2)];
    let inside = |k: f32, x: f32, y: f32| at.part(x * (1.0 - k), y * (1.0 - k), k, 0.0);
    out.push(fill(at.fur(&edge, 0.04, 96, (0.6, 0.3)), l.on(WING)));
    out.push(fill(inside(0.86, 1.15, 0.02).round(&edge), l.on(WING_LOW)));
    out.push(fill(inside(0.72, 1.12, 0.02).round(&edge), l.on(PANEL)));
    // The brown towards the body
    out.push(fill(inside(0.72, 1.12, 0.02).round(&[(0.0, -0.16), (0.55, -0.45), (0.95, -0.5), (0.78, -0.12), (1.0, 0.2), (0.8, 0.52), (0.5, 0.46), (0.0, 0.2)]), l.on(WING)));
    for (y, x) in [(-0.34, 2.02), (0.02, 2.14), (0.34, 1.86)] {
        out.push(pen(at.line(&[(0.92, y * 0.35), (1.5, y * 0.75), (x - 0.12, y)]), l.on(WING_LOW).alpha(0.75), 0.04 * at.k));
    }
    out.push(fill(at.oval((1.42, -0.02), 0.27, 0.25), l.on(WING)));
    out.push(fill(at.oval((1.42, -0.02), 0.15, 0.14), l.on(EYE).alpha(0.85)));
}

fn lower_wing(out: &mut Vec<Shape>, at: Pose, l: Light) {
    let edge = [(0.0, -0.2), (0.7, -0.5), (1.35, -0.45), (1.68, 0.0), (1.4, 0.5), (0.75, 0.62), (0.0, 0.25)];
    let inside = |k: f32| at.part(0.9 * (1.0 - k), 0.03 * (1.0 - k), k, 0.0);
    out.push(fill(at.fur(&edge, 0.04, 76, (0.6, 0.3)), l.on(WING)));
    out.push(fill(inside(0.82).round(&edge), l.on(WING_LOW)));
    out.push(fill(inside(0.66).round(&edge), l.on(PANEL)));
    out.push(fill(at.oval((0.95, 0.02), 0.2, 0.19), l.on(WING)));
    out.push(fill(at.oval((0.95, 0.02), 0.1, 0.1), l.on(EYE).alpha(0.85)));
}

/// The moth from behind, sitting, its wings folded over its back: what the ones that look at something are.
#[derive(Clone, Copy, Debug)]
pub struct Watcher {
    /// Where it sits, and how large half its head is.
    pub at: Pose,
    pub light: Light,
    pub lean: f32,
    pub feelers: (f32, f32),
}

impl Watcher {
    pub fn new(at: Pose, light: Light) -> Watcher {
        Watcher { at, light, lean: 0.0, feelers: (0.0, 0.0) }
    }

    pub fn back(&self) -> Vec<Shape> {
        let (at, l) = (self.at.part(0.0, -2.4, 1.0, 0.0), self.light);
        let mut out = vec![fill(at.fur(&[(0.0, 0.4), (0.8, 0.8), (1.0, 1.8), (0.55, 2.42), (-0.55, 2.42), (-1.0, 1.8), (-0.8, 0.8)], 0.06, 60, (0.0, 0.7)), l.on(FUR_LOW))];
        for (side, over) in [(-1.0, 0.0), (1.0, 1.0)] {
            let at = if side < 0.0 { at.flipped() } else { at };
            let edge = [(-0.08 - 0.06 * over, 0.3), (0.7, 0.32), (1.28, 0.95), (1.68, 1.95), (1.5, 2.42), (0.9, 2.46), (0.3, 2.12), (-0.02 - 0.12 * over, 1.25)];
            let inside = |k: f32| at.part(0.75 * (1.0 - k), 1.5 * (1.0 - k), k, 0.0);
            out.push(fill(at.fur(&edge, 0.04, 90, (0.2, 0.6)), l.on(WING)));
            out.push(fill(inside(0.85).round(&edge), l.on(WING_LOW)));
            out.push(fill(inside(0.7).round(&edge), l.on(PANEL)));
            out.push(fill(inside(0.7).round(&[(-0.1, 0.3), (0.7, 0.32), (1.18, 0.9), (0.7, 1.14), (0.1, 1.05)]), l.on(WING)));
            for (a, b) in [((0.36, 1.05), (0.56, 1.98)), ((0.78, 1.05), (1.16, 2.02))] {
                out.push(pen(at.line(&[a, ((a.0 + b.0) / 2.0 + 0.03, (a.1 + b.1) / 2.0), b]), l.on(WING_LOW).alpha(0.7), 0.04 * at.k));
            }
            out.push(fill(at.oval((0.8, 1.55), 0.27, 0.27), l.on(WING)));
            out.push(fill(at.oval((0.8, 1.55), 0.14, 0.14), l.on(EYE).alpha(0.85)));
        }
        out
    }

    pub fn head(&self) -> Vec<Shape> {
        let (at, l) = (self.at.part(0.0, -2.4, 1.0, 0.0), self.light);
        let head = at.part(0.0, 0.14, 1.0, self.lean).part(0.0, -0.9, 1.06, 0.0);
        let mut out = Vec::new();
        feeler(&mut out, head.flipped().part(0.46, -0.7, 1.0, self.feelers.0), l);
        feeler(&mut out, head.part(0.46, -0.7, 1.0, self.feelers.1), l);
        let skull = |k: f32| [(0.0, -0.95 * k), (0.72 * k, -0.68 * k), (1.03 * k, 0.0), (0.78 * k, 0.63 * k), (0.0, 0.88 * k), (-0.78 * k, 0.63 * k), (-1.03 * k, 0.0), (-0.72 * k, -0.68 * k)];
        out.push(fill(head.fur(&skull(1.0), 0.045, 96, (0.0, 0.5)), l.on(FUR_LOW)));
        out.push(fill(head.part(0.0, -0.07, 1.0, 0.0).round(&skull(0.9)), l.on(FUR)));
        // The tuft between its feelers
        for (x, long, lean) in [(-0.16, 0.2, -0.05), (0.0, 0.27, 0.0), (0.16, 0.2, 0.05)] {
            out.push(pen(head.line(&[(x, -0.72), (x + lean, -0.72 + long)]), l.on(FUR_LOW), 0.05 * head.k));
        }
        let ruff = |k: f32| [(-1.05 * k, 0.02), (-0.85 * k, 0.42 * k), (0.0, 0.62 * k), (0.85 * k, 0.42 * k), (1.05 * k, 0.02), (0.55, -0.22), (-0.55, -0.22)];
        out.push(fill(at.part(0.0, 0.08, 1.0, 0.0).fur(&ruff(1.0), 0.15, 36, (0.0, 0.8)), l.on(RUFF_LOW)));
        out.push(fill(at.part(0.0, 0.02, 1.0, 0.0).fur(&ruff(0.88), 0.14, 30, (0.0, 0.8)), l.on(RUFF)));
        out
    }

    pub fn all(&self) -> Vec<Shape> {
        let mut out = self.back();
        out.extend(self.head());
        out
    }
}
