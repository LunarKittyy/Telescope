//! H.264 and H.265 from outside, checked and turned into the Annex B access units the decoder reads. Phones, cameras and other apps send
//! it and none of them are trusted: each length is checked against what is left, and every sequence parameter set is read for the
//! picture's size and colour depth before anything is decoded.

use crate::media::{Codec, ACCESS_UNIT_DELIMITER};

mod h265;

const START: [u8; 4] = [0, 0, 0, 1];

const IDR: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;

/// Which of the two a stream is. They share the framing and differ in the NAL units' headers and what the units hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standard {
    #[default]
    H264,
    H265,
}

impl Standard {
    pub fn name(self) -> &'static str {
        match self {
            Standard::H264 => "H.264",
            Standard::H265 => "H.265",
        }
    }

    pub fn codec(self) -> Codec {
        match self {
            Standard::H264 => Codec::H264,
            Standard::H265 => Codec::H265,
        }
    }

    /// The standard a parameter set with these first two bytes belongs to, None for anything that both could have. H.265's video parameter set
    /// would be a type H.264 leaves undefined, and H.264's sequence parameter set a layer our H.265 never has.
    pub fn begun_by(header: u8, next: u8) -> Option<Standard> {
        match (header, next) {
            (0x40, 1) => Some(Standard::H265),
            (0x27 | 0x47 | 0x67, _) => Some(Standard::H264),
            _ => None,
        }
    }

    /// The standard the stream is in from this data on, when the data opens with parameter sets that say so.
    pub fn of(data: &[u8]) -> Option<Standard> {
        let head = &data[..data.len().min(HEAD)];
        start_codes(head).into_iter().find_map(|(_, at)| Standard::begun_by(*head.get(at)?, *head.get(at + 1)?))
    }

    /// Whether our phone's parameter sets are ones to decode: 8 bits, and no promise of pictures out of order, which a decoder would wait for.
    pub fn check_live(self, sets: &[u8]) -> Result<(), Refusal> {
        for nal in nal_units(sets) {
            if self == Standard::H265 && nal.first().is_some_and(|&header| self.kind(header) == h265::SPS) {
                self.check_sps(nal)?;
                if h265::sps_info(&nal[2..]).and_then(|sps| sps.reorder) != Some(0) {
                    return Err("the stream may hold pictures back".into());
                }
            }
        }
        Ok(())
    }

    /// The access unit delimiter, with its start code.
    pub fn delimiter(self) -> &'static [u8] {
        match self {
            Standard::H264 => &ACCESS_UNIT_DELIMITER,
            Standard::H265 => &h265::DELIMITER,
        }
    }

    /// The type of a NAL unit by the first byte of its header.
    pub fn kind(self, header: u8) -> u8 {
        match self {
            Standard::H264 => header & 0x1f,
            Standard::H265 => header >> 1 & 0x3f,
        }
    }

    /// The types of the parameter sets, in the order a decoder needs them.
    pub fn sets(self) -> &'static [u8] {
        match self {
            Standard::H264 => &[SPS, PPS],
            Standard::H265 => &h265::SETS,
        }
    }

    /// How long a NAL unit's header is.
    pub fn header_len(self) -> usize {
        match self {
            Standard::H264 => 1,
            Standard::H265 => 2,
        }
    }

    fn is_picture(self, kind: u8) -> bool {
        match self {
            Standard::H264 => matches!(kind, 1..=5),
            Standard::H265 => matches!(kind, 0..=9 | 16..=21),
        }
    }

    /// A picture that needs none before it.
    pub fn is_key(self, kind: u8) -> bool {
        match self {
            Standard::H264 => kind == IDR,
            Standard::H265 => matches!(kind, 16..=21),
        }
    }

    /// Whether a decoder has a use for the NAL unit. The sender's delimiters aren't among them (see `annex_b`).
    fn keeps(self, nal: &[u8]) -> bool {
        match self {
            Standard::H264 => nal.first().is_some_and(|header| matches!(header & 0x1f, 1..=8 | 10..=12)),
            Standard::H265 => h265::keeps(nal),
        }
    }

    fn check_sps(self, nal: &[u8]) -> Result<(), Refusal> {
        let escaped = nal.get(self.header_len()..).unwrap_or_default();
        let info = match self {
            Standard::H264 => sps_info(escaped),
            Standard::H265 => h265::sps_info(escaped),
        };
        let sps = info.ok_or_else(|| Refusal::Bad(format!("unreadable {} sequence parameter set", self.name())))?;
        self.check_colour(sps.depth, sps.chroma == 1)?;
        check_size(sps.width, sps.height)
    }

    /// Only 8 bits are taken, and H.265 only with 4:2:0 colour, which is what graphics cards decode.
    pub fn check_colour(self, depth: u32, chroma_420: bool) -> Result<(), Refusal> {
        if depth > 8 {
            return Err(Refusal::Unsupported(format!("{} with {depth} bits", self.name())));
        }
        if self == Standard::H265 && !chroma_420 {
            return Err(Refusal::Unsupported("H.265 without 4:2:0 colour".into()));
        }
        Ok(())
    }

    /// Whether a picture that needs none before it is in Annex B data.
    pub fn has_key(self, data: &[u8]) -> bool {
        has_kind(data, |header| self.is_key(self.kind(header)))
    }

    /// Whether an access unit in Annex B still has the slice its picture begins with.
    pub fn has_first_slice(self, data: &[u8]) -> bool {
        let slice = nal_units(data).into_iter().find(|nal| nal.first().is_some_and(|&header| self.is_picture(self.kind(header))));
        slice.is_some_and(|slice| self.begins_picture(slice))
    }

    /// Whether a NAL unit is the slice its picture begins with.
    pub fn begins_picture(self, nal: &[u8]) -> bool {
        // H.264 begins a slice with the number of its first macroblock, where 0 is a single 1 bit. H.265 has a bit for it
        nal.first().is_some_and(|&header| self.is_picture(self.kind(header))) && nal.get(self.header_len()).is_some_and(|byte| byte & 0x80 != 0)
    }

    /// Whether decoding can start at this access unit: such a picture with its parameter sets in front.
    pub fn starts_decoding(self, data: &[u8]) -> bool {
        let mut holds = Holds::default();
        nal_units(data).iter().filter_map(|nal| nal.first()).for_each(|&header| holds.see(self, self.kind(header)));
        holds.starts_decoding
    }
}

/// How far into data `Standard::of` looks: parameter sets come before the picture.
const HEAD: usize = 512;

/// The largest coded picture taken.
const MAX_SIDE: u64 = 4096;
const MAX_AREA: u64 = 4096 * 2304;

/// Why a stream's picture can't be taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The coded picture is outside the sizes allowed.
    TooLarge { width: u64, height: u64 },
    /// A kind of video Telescope doesn't take, by name ("H.265 with 10 bits").
    Unsupported(String),
    Bad(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Refusal::TooLarge { width, height } => write!(f, "the picture's size is outside what is allowed ({width}x{height})"),
            Refusal::Unsupported(why) | Refusal::Bad(why) => f.write_str(why),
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

/// Whether an IDR picture or a sequence parameter set is in H.264. A phone sends one just ahead of an IDR.
pub fn has_idr_or_sps(data: &[u8]) -> bool {
    has_kind(data, |header| matches!(header & 0x1f, IDR | SPS))
}

/// The same for H.265, by its video parameter set. No H.264 header looks like it.
pub fn has_h265_vps(data: &[u8]) -> bool {
    data.windows(5).any(|w| w == [0, 0, 1, 0x40, 1])
}

fn has_kind(data: &[u8], wanted: impl Fn(u8) -> bool) -> bool {
    data.windows(4).any(|w| w[..3] == [0, 0, 1] && wanted(w[3]))
}

/// What an access unit holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Holds {
    /// The parameter sets seen, a bit for each of `Standard::sets`.
    sets: u8,
    /// The first picture's type.
    picture: Option<u8>,
    /// The picture needs none before it and all parameter sets came first.
    starts_decoding: bool,
}

impl Holds {
    fn see(&mut self, standard: Standard, kind: u8) {
        if let Some(at) = standard.sets().iter().position(|&set| set == kind) {
            self.sets |= 1 << at;
        } else if standard.is_picture(kind) && self.picture.is_none() {
            self.picture = Some(kind);
            self.starts_decoding = standard.is_key(kind) && self.sets.count_ones() as usize == standard.sets().len();
        }
    }
}

fn check_start(standard: Standard, data: &[u8]) -> Result<(), Refusal> {
    if data.starts_with(&START) || data.starts_with(&START[1..]) { Ok(()) } else { Err(Refusal::Bad(format!("the video isn't Annex B {}", standard.name()))) }
}

/// Checks every NAL unit in Annex B data and tells what's there.
fn check(standard: Standard, data: &[u8]) -> Result<Holds, Refusal> {
    check_start(standard, data)?;
    let name = standard.name();
    let mut holds = Holds::default();
    for nal in nal_units(data) {
        let header = *nal.first().ok_or_else(|| Refusal::Bad(format!("empty {name} NAL unit")))?;
        if header & 0x80 != 0 {
            return Err(Refusal::Bad(format!("invalid {name} NAL header")));
        }
        let kind = standard.kind(header);
        // A delimiter is fine in a unit that is only checked
        if !standard.keeps(nal) && !(standard == Standard::H264 && kind == 9) {
            return Err(Refusal::Bad(format!("unsupported {name} NAL type {kind}")));
        }
        if matches!((standard, kind), (Standard::H264, SPS) | (Standard::H265, h265::SPS)) {
            standard.check_sps(nal)?;
        }
        holds.see(standard, kind);
    }
    Ok(holds)
}

/// Checks one H.264 access unit in Annex B and tells whether decoding can start at it.
pub fn check_access_unit(data: &[u8]) -> Result<bool, Refusal> {
    let holds = check(Standard::H264, data)?;
    if holds.picture.is_none() {
        return Err("H.264 access unit has no picture".into());
    }
    Ok(holds.starts_decoding)
}

struct SpsInfo {
    width: u64,
    height: u64,
    /// Bits per sample, the larger of luma and chroma.
    depth: u32,
    /// 1 for 4:2:0.
    chroma: u32,
    /// How many pictures may come before one they are shown after (H.265), None where it isn't read or is cut short.
    reorder: Option<u32>,
}

/// What an H.264 sequence parameter set (after its header byte) says about the picture. None when it is cut short or odd.
fn sps_info(escaped: &[u8]) -> Option<SpsInfo> {
    let mut bits = Bits::new(escaped);
    let profile = bits.read(8)?;
    bits.read(16)?;
    bits.ue()?;
    let (mut depth, mut chroma) = (8, 1);
    match profile {
        66 | 77 | 88 => {}
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135 | 144 => {
            chroma = bits.ue()?;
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
    Some(SpsInfo { width, height: height * (2 - frame_only), depth, chroma, reorder: None })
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
    standard: Standard,
    /// Bytes each NAL unit's length takes (1, 2 or 4) when the packets are length-prefixed; None when they are Annex B already.
    length_size: Option<usize>,
    /// The parameter sets in Annex B, for a keyframe that has none of its own.
    parameter_sets: Vec<u8>,
}

impl Config {
    /// An `avcC` or `hvcC` record (first byte 1), Annex B parameter sets or nothing: a codec's extradata.
    pub fn from_extradata(standard: Standard, extra: &[u8]) -> Result<Config, Refusal> {
        match extra.first() {
            None => Ok(Config { standard, ..Config::default() }),
            Some(1) => Config::from_record(standard, extra),
            Some(_) => {
                check_start(standard, extra)?;
                Config { standard, length_size: None, parameter_sets: annex_b(standard, nal_units(extra)) }.checked()
            }
        }
    }

    /// An AVCDecoderConfigurationRecord or HEVCDecoderConfigurationRecord (ISO 14496-15).
    pub fn from_record(standard: Standard, record: &[u8]) -> Result<Config, Refusal> {
        let read = match standard {
            Standard::H264 => read_avcc(record),
            Standard::H265 => h265::read_hvcc(record),
        };
        let (length_size, sets) = read.ok_or_else(|| Refusal::Bad(format!("invalid {} configuration record", standard.name())))?;
        Config { standard, length_size: Some(length_size), parameter_sets: annex_b(standard, sets) }.checked()
    }

    fn checked(self) -> Result<Config, Refusal> {
        if !self.parameter_sets.is_empty() {
            check(self.standard, &self.parameter_sets)?;
        }
        Ok(self)
    }

    pub fn standard(&self) -> Standard {
        self.standard
    }

    /// The packet's NAL units as Annex B.
    fn units(&self, packet: &[u8]) -> Result<Vec<u8>, Refusal> {
        let Some(size) = self.length_size else {
            check_start(self.standard, packet)?;
            return Ok(annex_b(self.standard, nal_units(packet)));
        };
        let (mut units, mut rest) = (Vec::new(), packet);
        while !rest.is_empty() {
            units.push(take_prefixed(&mut rest, size).ok_or_else(|| Refusal::Bad(format!("{} NAL length doesn't fit the packet", self.standard.name())))?);
        }
        Ok(annex_b(self.standard, units))
    }
}

/// The length size and parameter sets of an `avcC` record.
fn read_avcc(record: &[u8]) -> Option<(usize, Vec<&[u8]>)> {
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
            sets.push(take_set(&mut rest, |header| header & 0x9f == kind)?);
        }
    }
    Some((length_size, sets))
}

/// The next parameter set of a record, with the header its place in the record calls for.
fn take_set<'a>(rest: &mut &'a [u8], header: impl Fn(u8) -> bool) -> Option<&'a [u8]> {
    let nal = take_prefixed(rest, 2)?;
    // A start code inside one would give the decoder a second unit under the name of the first
    (header(nal[0]) && !nal.windows(3).any(|w| w == [0, 0, 1])).then_some(nal)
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
fn annex_b(standard: Standard, units: Vec<&[u8]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.iter().map(|nal| START.len() + nal.len()).sum::<usize>() + standard.delimiter().len());
    for nal in units {
        if standard.keeps(nal) {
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
    /// Decoding started at the last key picture and nothing shown after it came yet, so ones that need what was before it can't be read (H.265).
    fresh: bool,
    /// The sender has pictures that are sent after a key picture and need the ones before it (H.265's open GOP).
    open_gop: bool,
}

impl Converter {
    pub fn new(config: Config) -> Converter {
        Converter { config, ..Converter::default() }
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

    /// Whether what came before this access unit can be dropped.
    pub fn can_start_at(&self, unit: &[u8]) -> bool {
        self.config.standard.has_key(unit) && !(self.open_gop && has_kind(unit, |header| self.config.standard.kind(header) == h265::CRA))
    }

    /// The packet as an access unit to decode, or None when it is dropped.
    pub fn unit(&mut self, packet: &[u8]) -> Result<Option<Unit>, Refusal> {
        let standard = self.config.standard;
        if packet.is_empty() {
            return Err(Refusal::Bad(format!("empty {} packet", standard.name())));
        }
        let mut data = self.config.units(packet)?;
        if data.is_empty() {
            return Ok(None);
        }
        let mut holds = check(standard, &data)?;
        if holds.picture.is_some_and(|kind| standard.is_key(kind)) && !holds.starts_decoding && !self.config.parameter_sets.is_empty() {
            data.splice(0..0, self.config.parameter_sets.iter().copied());
            // What the decoder gets is checked as a whole
            holds = check(standard, &data)?;
        }
        let starts = holds.starts_decoding && !self.synced;
        self.synced |= starts;
        if !self.synced {
            return Ok(None);
        }
        if standard == Standard::H265 {
            self.fresh |= starts;
            match holds.picture {
                Some(h265::RASL_N | h265::RASL_R) => {
                    self.open_gop = true;
                    if self.fresh {
                        return Ok(None);
                    }
                }
                Some(kind) if !starts && (kind <= 5 || standard.is_key(kind)) => self.fresh = false,
                _ => {}
            }
        }
        data.extend_from_slice(standard.delimiter());
        Ok(Some(Unit { data, picture: holds.picture.is_some() }))
    }
}

#[cfg(test)]
mod tests;
