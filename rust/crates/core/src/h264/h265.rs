//! What H.265 does differently: its NAL unit types, its sequence parameter set and its configuration record.

use super::{take_set, Bits, SpsInfo};

/// Pictures sent after a CRA picture that need the ones before it.
pub(super) const RASL_N: u8 = 8;
pub(super) const RASL_R: u8 = 9;
/// A key picture such pictures may follow.
pub(super) const CRA: u8 = 21;
const VPS: u8 = 32;
pub(super) const SPS: u8 = 33;
const PPS: u8 = 34;

pub(super) const SETS: [u8; 3] = [VPS, SPS, PPS];
pub(super) const DELIMITER: [u8; 7] = [0, 0, 0, 1, 0x46, 0x01, 0x50];

/// Pictures, parameter sets, ends of sequences and SEI, all of the base layer: a decoder skips the other layers.
pub(super) fn keeps(nal: &[u8]) -> bool {
    let &[first, second, ..] = nal else { return false };
    let layer = (first & 1) << 5 | second >> 3;
    layer == 0 && matches!(first >> 1 & 0x3f, 0..=9 | 16..=21 | 32..=34 | 36 | 37 | 39 | 40)
}

/// What a sequence parameter set (after its header) says about the picture. None when it is cut short or odd.
pub(super) fn sps_info(escaped: &[u8]) -> Option<SpsInfo> {
    let mut bits = Bits::new(escaped);
    bits.read(4)?;
    let sub_layers = bits.read(3)?;
    bits.read(1)?;
    if sub_layers > 6 {
        return None;
    }
    skip_profile(&mut bits)?;
    bits.read(8)?;
    let mut present = Vec::new();
    for _ in 0..sub_layers {
        present.push((bits.read(1)? != 0, bits.read(1)? != 0));
    }
    if sub_layers > 0 {
        bits.read(2 * (8 - sub_layers))?;
    }
    for (profile, level) in present {
        if profile {
            skip_profile(&mut bits)?;
        }
        if level {
            bits.read(8)?;
        }
    }
    if bits.ue()? > 15 {
        return None;
    }
    let chroma = bits.ue()?;
    if chroma > 3 {
        return None;
    }
    if chroma == 3 {
        bits.read(1)?;
    }
    let (width, height) = (u64::from(bits.ue()?), u64::from(bits.ue()?));
    if bits.read(1)? != 0 {
        for _ in 0..4 {
            bits.ue()?;
        }
    }
    let (luma, other) = (bits.ue()?, bits.ue()?);
    if luma > 8 || other > 8 {
        return None;
    }
    Some(SpsInfo { width, height, depth: 8 + luma.max(other), chroma, reorder: reorder(&mut bits, sub_layers) })
}

/// How many pictures the whole stream may have out of order, read on from after the bit depths.
fn reorder(bits: &mut Bits, sub_layers: u32) -> Option<u32> {
    bits.ue()?;
    let each = bits.read(1)? != 0;
    let mut most = 0;
    for _ in 0..if each { sub_layers + 1 } else { 1 } {
        bits.ue()?;
        most = bits.ue()?;
        bits.ue()?;
    }
    Some(most)
}

/// The 88 bits of a profile, tier and its flags.
fn skip_profile(bits: &mut Bits) -> Option<()> {
    for count in [32, 32, 24] {
        bits.read(count)?;
    }
    Some(())
}

/// The length size and parameter sets of an `hvcC` record. One without sets is fine: they come with the pictures then.
pub(super) fn read_hvcc(record: &[u8]) -> Option<(usize, Vec<&[u8]>)> {
    // The length size is in the low 2 bits of the byte before the count of arrays
    let (head, mut rest) = record.split_first_chunk::<23>()?;
    let length_size = usize::from(head[21] & 3) + 1;
    if head[0] != 1 || length_size == 3 {
        return None;
    }
    let mut sets = Vec::new();
    for _ in 0..head[22] {
        let (array, after) = rest.split_first_chunk::<3>()?;
        rest = after;
        let kind = array[0] & 0x3f;
        for _ in 0..u16::from_be_bytes([array[1], array[2]]) {
            let nal = take_set(&mut rest, |header| header >> 1 == kind)?;
            if SETS.contains(&kind) {
                sets.push(nal);
            }
        }
    }
    // Whatever order the arrays are in, a decoder reads them in this one
    sets.sort_by_key(|nal| nal[0] >> 1);
    Some((length_size, sets))
}

#[cfg(test)]
mod tests;
