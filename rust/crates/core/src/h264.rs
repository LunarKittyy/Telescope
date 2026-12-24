//! H.264 from outside, checked and turned into the Annex B access units the decoder reads. Phones, cameras and other apps send
//! it and none of them are trusted: each length is checked against what is left, and every sequence parameter set is read for the
//! picture's size and colour depth before anything is decoded.

use crate::media::ACCESS_UNIT_DELIMITER;

const START: [u8; 4] = [0, 0, 0, 1];

const IDR: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;

/// The largest coded picture taken.
const MAX_SIDE: u64 = 4096;
const MAX_AREA: u64 = 4096 * 2304;

/// Why a stream's picture can't be taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The coded picture is outside the sizes allowed.
    TooLarge { width: u64, height: u64 },
    Bad(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Refusal::TooLarge { width, height } => write!(f, "the picture's size is outside what is allowed ({width}x{height})"),
            Refusal::Bad(why) => f.write_str(why),
        }
    }
}

impl From<&str> for Refusal {
    fn from(why: &str) -> Refusal {
        Refusal::Bad(why.into())
    }
}

impl From<Refusal> for String {
    fn from(why: Refusal) -> String {
        why.to_string()
    }
}

pub fn check_size(width: u64, height: u64) -> Result<(), Refusal> {
    let side = 1..=MAX_SIDE;
    if side.contains(&width) && side.contains(&height) && width * height <= MAX_AREA { Ok(()) } else { Err(Refusal::TooLarge { width, height }) }
}

/// Where each Annex B start code is: (start, end) of the 00 00 01 or 00 00 00 01, left to right without overlap.
pub fn start_codes(data: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 2 < data.len() {
        if data[p] == 0 && data[p + 1] == 0 {
            if data[p + 2] == 1 {
                out.push((p, p + 3));
                p += 3;
                continue;
            }
            if data[p + 2] == 0 && p + 3 < data.len() && data[p + 3] == 1 {
                out.push((p, p + 4));
                p += 4;
                continue;
            }
        }
        p += 1;
    }
    out
}

/// The NAL units in Annex B data, header byte first and without the zeros that may follow one.
fn nal_units(data: &[u8]) -> Vec<&[u8]> {
    let starts = start_codes(data);
    let ends = starts.iter().skip(1).map(|&(start, _)| start).chain([data.len()]);
    starts.iter().zip(ends).map(|(&(_, start), end)| {
        let nal = &data[start..end];
        &nal[..nal.iter().rposition(|&byte| byte != 0).map_or(0, |last| last + 1)]
    }).collect()
}

/// Whether an IDR picture is in Annex B data.
pub fn has_idr(data: &[u8]) -> bool {
    has_kind(data, |kind| kind == IDR)
}

/// Whether an IDR picture or a sequence parameter set is in it. A phone sends one just ahead of an IDR.
pub fn has_idr_or_sps(data: &[u8]) -> bool {
    has_kind(data, |kind| matches!(kind, IDR | SPS))
}

fn has_kind(data: &[u8], wanted: impl Fn(u8) -> bool) -> bool {
    data.windows(4).any(|w| w[..3] == [0, 0, 1] && wanted(w[3] & 0x1f))
}

/// Whether decoding can start at this access unit: an IDR picture with its parameter sets in front.
pub fn starts_decoding(data: &[u8]) -> bool {
    let mut holds = Holds::default();
    nal_units(data).iter().filter_map(|nal| nal.first()).for_each(|header| holds.see(header & 0x1f));
    holds.starts_decoding
}

/// What an access unit holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Holds {
    sps: bool,
    pps: bool,
    picture: bool,
    idr: bool,
    /// The picture is an IDR one and both parameter sets came before it.
    starts_decoding: bool,
}

impl Holds {
    fn see(&mut self, kind: u8) {
        match kind {
            SPS => self.sps = true,
            PPS => self.pps = true,
            1..=5 if !self.picture => {
                self.picture = true;
                self.idr = kind == IDR;
                self.starts_decoding = self.idr && self.sps && self.pps;
            }
            _ => {}
        }
    }
}

fn check_start(data: &[u8]) -> Result<(), Refusal> {
    if data.starts_with(&START) || data.starts_with(&START[1..]) { Ok(()) } else { Err("the video isn't Annex B H.264".into()) }
}

/// Checks every NAL unit in Annex B data and tells what's there.
fn check(data: &[u8]) -> Result<Holds, Refusal> {
    check_start(data)?;
    let mut holds = Holds::default();
    for nal in nal_units(data) {
        let header = *nal.first().ok_or("empty H.264 NAL unit")?;
        if header & 0x80 != 0 {
            return Err("invalid H.264 NAL header".into());
        }
        match header & 0x1f {
            SPS => check_sps(&nal[1..])?,
            1..=12 => {}
            kind => return Err(Refusal::Bad(format!("unsupported H.264 NAL type {kind}"))),
        }
        holds.see(header & 0x1f);
    }
    Ok(holds)
}

/// Whether an access unit in Annex B still has the slice its picture begins with.
pub fn has_first_slice(data: &[u8]) -> bool {
    // A slice begins with the number of its first macroblock, and 0 is written as a single 1 bit
    nal_units(data).into_iter().find(|nal| matches!(nal.first().map(|h| h & 0x1f), Some(1 | 5))).is_some_and(|slice| slice.get(1).is_some_and(|b| b & 0x80 != 0))
}

/// Checks one access unit in Annex B and tells whether decoding can start at it.
pub fn check_access_unit(data: &[u8]) -> Result<bool, Refusal> {
    let holds = check(data)?;
    if !holds.picture {
        return Err("H.264 access unit has no picture".into());
    }
    Ok(holds.starts_decoding)
}

/// A sequence parameter set (after its header byte) must be readable, 8-bit and of an allowed size.
fn check_sps(escaped: &[u8]) -> Result<(), Refusal> {
    let sps = sps_info(escaped).ok_or("unreadable H.264 sequence parameter set")?;
    if sps.depth > 8 {
        return Err(Refusal::Bad(format!("H.264 with {} bits", sps.depth)));
    }
    check_size(sps.width, sps.height)
}

struct SpsInfo {
    width: u64,
    height: u64,
    /// Bits per sample, the larger of luma and chroma.
    depth: u32,
}

/// What the sequence parameter set says about the picture. None when it is cut short or odd.
fn sps_info(escaped: &[u8]) -> Option<SpsInfo> {
    let mut bits = Bits::new(escaped);
    let profile = bits.read(8)?;
    bits.read(16)?;
    bits.ue()?;
    let mut depth = 8;
    match profile {
        66 | 77 | 88 => {}
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135 | 144 => {
            let chroma = bits.ue()?;
            if chroma > 3 {
                return None;
            }
            if chroma == 3 {
                bits.read(1)?;
            }
            let (luma, other) = (bits.ue()?, bits.ue()?);
            if luma > 6 || other > 6 {
                return None;
            }
            depth = 8 + luma.max(other);
            bits.read(1)?;
            if bits.read(1)? != 0 {
                for index in 0..if chroma == 3 { 12 } else { 8 } {
                    if bits.read(1)? != 0 {
                        bits.scaling_list(if index < 6 { 16 } else { 64 })?;
                    }
                }
            }
        }
        _ => return None,
    }
    bits.ue()?;
    match bits.ue()? {
        0 => {
            bits.ue()?;
        }
        1 => {
            bits.read(1)?;
            bits.ue()?;
            bits.ue()?;
            let cycle = bits.ue()?;
            if cycle > 255 {
                return None;
            }
            for _ in 0..cycle {
                bits.ue()?;
            }
        }
        2 => {}
        _ => return None,
    }
    bits.ue()?;
    bits.read(1)?;
    let width = (u64::from(bits.ue()?) + 1) * 16;
    let height = (u64::from(bits.ue()?) + 1) * 16;
    let frame_only = u64::from(bits.read(1)?);
    Some(SpsInfo { width, height: height * (2 - frame_only), depth })
}

/// Reads bits out of NAL unit bytes, dropping the emulation prevention bytes.
struct Bits<'a> {
    rest: &'a [u8],
    byte: u8,
    left: u8,
    zeros: u8,
}

impl<'a> Bits<'a> {
    fn new(rest: &'a [u8]) -> Self {
        Self { rest, byte: 0, left: 0, zeros: 0 }
    }

    fn read(&mut self, count: u32) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            if self.left == 0 {
                let (byte, rest) = self.rest.split_first()?;
                self.rest = rest;
                self.byte = *byte;
                if self.zeros == 2 && self.byte == 3 {
                    let (byte, rest) = self.rest.split_first()?;
                    if *byte > 3 {
                        return None;
                    }
                    self.rest = rest;
                    self.byte = *byte;
                    self.zeros = 0;
                }
                self.zeros = if self.byte == 0 { self.zeros.saturating_add(1) } else { 0 };
                self.left = 8;
            }
            self.left -= 1;
            value = (value << 1) | u32::from((self.byte >> self.left) & 1);
        }
        Some(value)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.read(1)? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.read(zeros)?)
    }

    fn scaling_list(&mut self, len: usize) -> Option<()> {
        let mut scale = 8;
        for _ in 0..len {
            if scale == 0 {
                break;
            }
            let code = i64::from(self.ue()?);
            let delta = if code % 2 == 0 { -code / 2 } else { (code + 1) / 2 };
            scale = (scale + delta).rem_euclid(256);
        }
        Some(())
    }
}

/// How a stream's packets are laid out, and its checked parameter sets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    /// Bytes each NAL unit's length takes (1, 2 or 4) when the packets are length-prefixed; None when they are Annex B already.
    length_size: Option<usize>,
    /// The sequence and picture parameter sets in Annex B, for a keyframe that has none of its own.
    parameter_sets: Vec<u8>,
}

impl Config {
    /// An `avcC` record (first byte 1), Annex B parameter sets or nothing: a codec's extradata.
    pub fn from_extradata(extra: &[u8]) -> Result<Config, Refusal> {
        match extra.first() {
            None => Ok(Config::default()),
            Some(1) => Config::from_avcc(extra),
            Some(_) => {
                check_start(extra)?;
                let parameter_sets = annex_b(nal_units(extra));
                if !parameter_sets.is_empty() {
                    check(&parameter_sets)?;
                }
                Ok(Config { length_size: None, parameter_sets })
            }
        }
    }

    /// An AVCDecoderConfigurationRecord (ISO 14496-15).
    pub fn from_avcc(record: &[u8]) -> Result<Config, Refusal> {
        let config = read_avcc(record).ok_or("invalid H.264 configuration record")?;
        check(&config.parameter_sets)?;
        Ok(config)
    }

    /// The packet's NAL units as Annex B.
    fn units(&self, packet: &[u8]) -> Result<Vec<u8>, Refusal> {
        let Some(size) = self.length_size else {
            check_start(packet)?;
            return Ok(annex_b(nal_units(packet)));
        };
        let (mut units, mut rest) = (Vec::new(), packet);
        while !rest.is_empty() {
            units.push(take_prefixed(&mut rest, size).ok_or("H.264 NAL length doesn't fit the packet")?);
        }
        Ok(annex_b(units))
    }
}

fn read_avcc(record: &[u8]) -> Option<Config> {
    // Version, profile, compatibility and level, then the length size in the low 2 bits and the SPS count in the low 5
    let (head, mut rest) = record.split_first_chunk::<6>()?;
    let length_size = usize::from(head[4] & 3) + 1;
    if head[0] != 1 || length_size == 3 {
        return None;
    }
    let mut sets = Vec::new();
    let mut count = head[5] & 0x1f;
    for kind in [SPS, PPS] {
        if kind == PPS {
            let (&pps, after) = rest.split_first()?;
            (count, rest) = (pps, after);
        }
        if count == 0 {
            return None;
        }
        for _ in 0..count {
            let nal = take_prefixed(&mut rest, 2)?;
            // A start code inside one would give the decoder a second unit under the name of the first
            if nal[0] & 0x9f != kind || nal.windows(3).any(|w| w == [0, 0, 1]) {
                return None;
            }
            sets.push(nal);
        }
    }
    Some(Config { length_size: Some(length_size), parameter_sets: annex_b(sets) })
}

/// The next non-empty piece after a big-endian length of `size` bytes.
fn take_prefixed<'a>(data: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
    let (length, rest) = data.split_at_checked(size)?;
    let length = length.iter().fold(0, |sum, &byte| sum << 8 | usize::from(byte));
    let (piece, rest) = rest.split_at_checked(length)?;
    *data = rest;
    (!piece.is_empty()).then_some(piece)
}

/// NAL units with start codes. What a decoder skips (types it has no use for) is left out, and so are the sender's delimiters: one
/// would come before the parameter sets a keyframe gets, and `Converter` ends each unit with its own.
fn annex_b(units: Vec<&[u8]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.iter().map(|nal| START.len() + nal.len()).sum::<usize>() + ACCESS_UNIT_DELIMITER.len());
    for nal in units {
        if nal.first().is_some_and(|header| matches!(header & 0x1f, 1..=8 | 10..=12)) {
            out.extend_from_slice(&START);
            out.extend_from_slice(nal);
        }
    }
    out
}

/// An access unit for the decoder, with a delimiter after it so the picture shows without waiting for the next one.
#[derive(Debug, PartialEq, Eq)]
pub struct Unit {
    pub data: Vec<u8>,
    /// False when only parameter sets or the like came.
    pub picture: bool,
}

/// Turns a stream's packets into access units the decoder can read: checks them, puts the parameter sets in front of a keyframe that
/// has none and drops everything until a keyframe decoding can start at.
#[derive(Default)]
pub struct Converter {
    config: Config,
    synced: bool,
}

impl Converter {
    pub fn new(config: Config) -> Converter {
        Converter { config, synced: false }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The sender changed its parameter sets: what follows is read by these, from the next keyframe.
    pub fn set_config(&mut self, config: Config) {
        *self = Converter::new(config);
    }

    /// A damaged or missing picture breaks the ones after it.
    pub fn lose_sync(&mut self) {
        self.synced = false;
    }

    pub fn synced(&self) -> bool {
        self.synced
    }

    /// The packet as an access unit to decode, or None when it is dropped.
    pub fn unit(&mut self, packet: &[u8]) -> Result<Option<Unit>, Refusal> {
        if packet.is_empty() {
            return Err("empty H.264 packet".into());
        }
        let mut data = self.config.units(packet)?;
        if data.is_empty() {
            return Ok(None);
        }
        let mut holds = check(&data)?;
        if holds.idr && !holds.starts_decoding && !self.config.parameter_sets.is_empty() {
            data.splice(0..0, self.config.parameter_sets.iter().copied());
            // What the decoder gets is checked as a whole
            holds = check(&data)?;
        }
        self.synced |= holds.starts_decoding;
        if !self.synced {
            return Ok(None);
        }
        data.extend_from_slice(&ACCESS_UNIT_DELIMITER);
        Ok(Some(Unit { data, picture: holds.picture }))
    }
}

#[cfg(test)]
mod tests;
