//! H.264 as a network stream hands it over, turned into Annex B access units the decoder reads. Length-prefixed NAL units
//! (FLV and MP4, with their `avcC` configuration) get start codes and a keyframe without parameter sets gets them in front.
//! The bytes are untrusted: each length is checked against what is left and every sequence parameter set seen, in the configuration
//! or in the stream, is read for the picture's size and colour depth before anything is decoded.

const START: [u8; 4] = [0, 0, 0, 1];

const IDR: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;

/// How the stream's packets are laid out, from its extradata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Bytes each NAL unit's length takes (1, 2 or 4) when the packets are length-prefixed; None when they are Annex B already.
    pub length_size: Option<usize>,
    /// The sequence and picture parameter sets in Annex B, for a keyframe that has none of its own.
    pub parameter_sets: Vec<u8>,
}

impl Config {
    /// Reads the codec's extradata: an `avcC` record (first byte 1), Annex B parameter sets or nothing.
    pub fn from_extradata(extra: &[u8]) -> Result<Config, String> {
        match extra.first() {
            None => Ok(Config { length_size: None, parameter_sets: Vec::new() }),
            Some(1) => avcc(extra),
            Some(_) => {
                if !starts_with_start_code(extra) {
                    return Err("unreadable H.264 configuration".into());
                }
                Ok(Config { length_size: None, parameter_sets: extra.to_vec() })
            }
        }
    }

    /// One packet as Annex B, with the parameter sets in front of an IDR picture that has none. Fails on a length that doesn't fit the packet
    /// and on data that isn't Annex B at all.
    pub fn annex_b(&self, packet: &[u8]) -> Result<Vec<u8>, String> {
        let mut out = match self.length_size {
            Some(size) => length_prefixed(packet, size)?,
            None => {
                if !starts_with_start_code(packet) {
                    return Err("H.264 packet doesn't start with a start code".into());
                }
                packet.to_vec()
            }
        };
        if !self.parameter_sets.is_empty() && has_idr(&out) && !has_parameter_sets(&out) {
            out.splice(0..0, self.parameter_sets.iter().copied());
        }
        Ok(out)
    }
}

fn avcc(extra: &[u8]) -> Result<Config, String> {
    let short = || "H.264 configuration is cut short".to_string();
    // Version, profile, compatibility and level, then the length size in the low 2 bits and the SPS count in the low 5
    if extra.len() < 7 {
        return Err(short());
    }
    let length_size = usize::from(extra[4] & 3) + 1;
    if length_size == 3 {
        return Err("unsupported H.264 NAL length size".into());
    }
    let mut at = 5;
    let mut sets = Vec::new();
    for round in 0..2 {
        let count = usize::from(*extra.get(at).ok_or_else(short)?);
        let count = if round == 0 { count & 0x1f } else { count };
        at += 1;
        for _ in 0..count {
            let head = extra.get(at..at + 2).ok_or_else(short)?;
            let len = usize::from(u16::from_be_bytes([head[0], head[1]]));
            at += 2;
            let unit = extra.get(at..at + len).ok_or_else(short)?;
            if len == 0 {
                return Err("empty H.264 parameter set".into());
            }
            sets.extend_from_slice(&START);
            sets.extend_from_slice(unit);
            at += len;
        }
    }
    Ok(Config { length_size: Some(length_size), parameter_sets: sets })
}

fn length_prefixed(packet: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(packet.len() + 16);
    let mut rest = packet;
    while !rest.is_empty() {
        let (head, tail) = rest.split_at_checked(size).ok_or("H.264 NAL length is cut short")?;
        let len = head.iter().fold(0usize, |n, &b| (n << 8) | usize::from(b));
        if len == 0 || len > tail.len() {
            return Err("H.264 NAL length doesn't fit the packet".into());
        }
        out.extend_from_slice(&START);
        out.extend_from_slice(&tail[..len]);
        rest = &tail[len..];
    }
    if out.is_empty() {
        return Err("empty H.264 packet".into());
    }
    Ok(out)
}

fn starts_with_start_code(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 1]) || data.starts_with(&START)
}

/// The type of every NAL unit in Annex B data.
pub fn nal_types(data: &[u8]) -> impl Iterator<Item = u8> + '_ {
    data.windows(4).filter(|w| w[..3] == [0, 0, 1]).map(|w| w[3] & 0x1f)
}

/// An IDR picture is in it.
pub fn has_idr(data: &[u8]) -> bool {
    nal_types(data).any(|t| t == IDR)
}

/// Both a sequence and a picture parameter set are in it.
pub fn has_parameter_sets(data: &[u8]) -> bool {
    let (mut sps, mut pps) = (false, false);
    for kind in nal_types(data) {
        sps |= kind == SPS;
        pps |= kind == PPS;
    }
    sps && pps
}

/// A keyframe a decoder can start from: an IDR picture with its parameter sets in the same unit.
pub fn starts_decoding(data: &[u8]) -> bool {
    has_idr(data) && has_parameter_sets(data)
}

/// Why a stream's picture can't be taken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The coded picture is outside the sizes allowed.
    TooLarge { width: u64, height: u64 },
    Bad(String),
}

impl Refusal {
    pub fn text(&self) -> String {
        match self {
            Refusal::TooLarge { width, height } => format!("the picture's size is outside what is allowed ({width}x{height})"),
            Refusal::Bad(why) => why.clone(),
        }
    }
}

/// The picture sizes taken: the same limits as LensLink's.
pub const MAX_SIDE: u64 = 4096;
pub const MAX_AREA: u64 = 4096 * 2304;

/// Every sequence parameter set in Annex B data must be readable, 8-bit and of an allowed size.
pub fn check_sequences(data: &[u8]) -> Result<(), Refusal> {
    for nal in nal_units(data).filter(|nal| nal.first().is_some_and(|b| b & 0x1f == SPS)) {
        let sps = sps_info(&nal[1..]).ok_or_else(|| Refusal::Bad("unreadable H.264 sequence parameter set".into()))?;
        if sps.depth > 8 {
            return Err(Refusal::Bad(format!("H.264 with {} bits", sps.depth)));
        }
        let (width, height) = (sps.width, sps.height);
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || width * height > MAX_AREA {
            return Err(Refusal::TooLarge { width, height });
        }
    }
    Ok(())
}

/// The bytes of each NAL unit in Annex B data, header byte first.
fn nal_units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let starts: Vec<usize> = data.windows(3).enumerate().filter(|(_, w)| w == &[0, 0, 1]).map(|(i, _)| i).collect();
    (0..starts.len()).map(move |n| &data[starts[n] + 3..starts.get(n + 1).copied().unwrap_or(data.len())])
}

struct SpsInfo {
    width: u64,
    height: u64,
    /// Bits per sample, the larger of luma and chroma.
    depth: u32,
}

/// What the sequence parameter set (after its header byte) says about the picture. None when it is cut short or odd.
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

/// Turns a stream's packets into decodable Annex B access units: holds the configuration, refuses sizes and depths that aren't
/// allowed and drops everything until a keyframe a decoder can start from. A new configuration (the sender changed its
/// parameter sets mid-stream) replaces the old one and waits for the next such keyframe.
pub struct Converter {
    config: Config,
    synced: bool,
}

impl Converter {
    pub fn new(config: Config) -> Result<Converter, Refusal> {
        check_sequences(&config.parameter_sets)?;
        Ok(Converter { config, synced: false })
    }

    pub fn set_config(&mut self, config: Config) -> Result<(), Refusal> {
        check_sequences(&config.parameter_sets)?;
        self.config = config;
        self.synced = false;
        Ok(())
    }

    /// A damaged or missing picture breaks the ones after it.
    pub fn lose_sync(&mut self) {
        self.synced = false;
    }

    pub fn synced(&self) -> bool {
        self.synced
    }

    /// The packet as an access unit to decode, or None when it is dropped while waiting for a keyframe.
    pub fn unit(&mut self, packet: &[u8]) -> Result<Option<Vec<u8>>, Refusal> {
        let unit = self.config.annex_b(packet).map_err(Refusal::Bad)?;
        check_sequences(&unit)?;
        if !self.synced {
            if !starts_decoding(&unit) {
                return Ok(None);
            }
            self.synced = true;
        }
        Ok(Some(unit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS_NAL: [u8; 4] = [0x67, 0x42, 0xc0, 0x1e];
    const PPS_NAL: [u8; 2] = [0x68, 0xce];
    const IDR_NAL: [u8; 3] = [0x65, 0x88, 0x84];
    const SLICE_NAL: [u8; 3] = [0x41, 0x9a, 0x02];

    fn avcc_record(length_size_minus_one: u8) -> Vec<u8> {
        let mut r = vec![1, 0x42, 0xc0, 0x1e, 0xfc | length_size_minus_one, 0xe1, 0, SPS_NAL.len() as u8];
        r.extend_from_slice(&SPS_NAL);
        r.extend_from_slice(&[1, 0, PPS_NAL.len() as u8]);
        r.extend_from_slice(&PPS_NAL);
        r
    }

    fn prefixed(size: usize, units: &[&[u8]]) -> Vec<u8> {
        units.iter().flat_map(|u| {
            let mut v = (u.len() as u32).to_be_bytes()[4 - size..].to_vec();
            v.extend_from_slice(u);
            v
        }).collect()
    }

    fn annex(units: &[&[u8]]) -> Vec<u8> {
        units.iter().flat_map(|u| [&START[..], u].concat()).collect()
    }

    #[test]
    fn an_avcc_record_gives_its_parameter_sets_and_the_length_size() {
        let config = Config::from_extradata(&avcc_record(3)).unwrap();
        assert_eq!(config.length_size, Some(4));
        assert_eq!(config.parameter_sets, annex(&[&SPS_NAL, &PPS_NAL]));
        assert_eq!(Config::from_extradata(&avcc_record(1)).unwrap().length_size, Some(2));
    }

    #[test]
    fn a_cut_short_or_odd_avcc_record_is_refused() {
        let full = avcc_record(3);
        for cut in 1..full.len() {
            assert!(Config::from_extradata(&full[..cut]).is_err(), "cut at {cut}");
        }
        assert!(Config::from_extradata(&avcc_record(2)).is_err(), "3-byte lengths");
        let mut lying = avcc_record(3);
        lying[7] = 200;
        assert!(Config::from_extradata(&lying).is_err());
        let empty = vec![1, 0x42, 0xc0, 0x1e, 0xff, 0xe1, 0, 0, 0];
        assert!(Config::from_extradata(&empty).is_err());
    }

    #[test]
    fn extradata_that_is_annex_b_is_kept_and_anything_else_refused() {
        let sets = annex(&[&SPS_NAL, &PPS_NAL]);
        let config = Config::from_extradata(&sets).unwrap();
        assert_eq!(config, Config { length_size: None, parameter_sets: sets });
        assert_eq!(Config::from_extradata(&[]).unwrap().parameter_sets, Vec::<u8>::new());
        assert!(Config::from_extradata(&[9, 9, 9, 9]).is_err());
    }

    #[test]
    fn length_prefixed_packets_get_start_codes_and_a_keyframe_gets_its_parameter_sets() {
        let config = Config::from_extradata(&avcc_record(3)).unwrap();
        let key = config.annex_b(&prefixed(4, &[&IDR_NAL])).unwrap();
        assert_eq!(key, annex(&[&SPS_NAL, &PPS_NAL, &IDR_NAL]));
        assert!(starts_decoding(&key));
        let plain = config.annex_b(&prefixed(4, &[&SLICE_NAL])).unwrap();
        assert_eq!(plain, annex(&[&SLICE_NAL]));
        assert!(!starts_decoding(&plain));
        let own = config.annex_b(&prefixed(4, &[&SPS_NAL, &PPS_NAL, &IDR_NAL])).unwrap();
        assert_eq!(own, annex(&[&SPS_NAL, &PPS_NAL, &IDR_NAL]));
    }

    #[test]
    fn two_byte_lengths_work_too() {
        let config = Config::from_extradata(&avcc_record(1)).unwrap();
        assert_eq!(config.annex_b(&prefixed(2, &[&SLICE_NAL, &SLICE_NAL])).unwrap(), annex(&[&SLICE_NAL, &SLICE_NAL]));
    }

    #[test]
    fn a_length_that_does_not_fit_is_refused_without_reading_past_the_packet() {
        let config = Config::from_extradata(&avcc_record(3)).unwrap();
        let mut bad = prefixed(4, &[&IDR_NAL]);
        bad[3] += 1;
        assert!(config.annex_b(&bad).is_err());
        assert!(config.annex_b(&[0, 0, 0]).is_err(), "a length cut short");
        assert!(config.annex_b(&[0, 0, 0, 0, 1, 2]).is_err(), "a zero length");
        assert!(config.annex_b(&[0xff, 0xff, 0xff, 0xff, 1, 2]).is_err(), "a huge length");
        assert!(config.annex_b(&[]).is_err());
    }

    #[test]
    fn annex_b_packets_pass_through_and_a_bare_keyframe_gets_the_sets() {
        let config = Config::from_extradata(&annex(&[&SPS_NAL, &PPS_NAL])).unwrap();
        let slice = annex(&[&SLICE_NAL]);
        assert_eq!(config.annex_b(&slice).unwrap(), slice);
        assert_eq!(config.annex_b(&annex(&[&IDR_NAL])).unwrap(), annex(&[&SPS_NAL, &PPS_NAL, &IDR_NAL]));
        assert!(config.annex_b(&[1, 2, 3, 4]).is_err());
        assert!(config.annex_b(&[]).is_err());
        let three = [&[0, 0, 1][..], &SLICE_NAL].concat();
        assert_eq!(config.annex_b(&three).unwrap(), three);
    }

    #[test]
    fn a_stream_with_no_parameter_sets_anywhere_never_starts_decoding() {
        let config = Config::from_extradata(&[]).unwrap();
        assert!(!starts_decoding(&config.annex_b(&annex(&[&IDR_NAL])).unwrap()));
    }

    /// Writes the fields of a sequence parameter set, for sizes the real ones would need an encoder for.
    #[derive(Default)]
    struct BitWriter(Vec<bool>);

    impl BitWriter {
        fn bits(&mut self, value: u32, count: u32) {
            for n in (0..count).rev() {
                self.0.push(value >> n & 1 == 1);
            }
        }

        fn ue(&mut self, value: u32) {
            let code = value + 1;
            let length = 32 - code.leading_zeros();
            self.bits(0, length - 1);
            self.bits(code, length);
        }

        /// The NAL unit: header byte, the bits padded with a stop bit, emulation prevention added.
        fn nal(mut self) -> Vec<u8> {
            self.0.push(true);
            while !self.0.len().is_multiple_of(8) {
                self.0.push(false);
            }
            let mut out = vec![0x67];
            for chunk in self.0.chunks(8) {
                let byte = chunk.iter().fold(0u8, |n, &b| n << 1 | u8::from(b));
                if out.len() >= 2 && out[out.len() - 2..] == [0, 0] && byte <= 3 {
                    out.push(3);
                }
                out.push(byte);
            }
            out
        }
    }

    /// A sequence parameter set for a picture of `width` by `height` (multiples of 16) with this profile and bit depth.
    fn sps(profile: u32, width: u32, height: u32, depth: u32) -> Vec<u8> {
        let mut w = BitWriter::default();
        w.bits(profile, 8);
        w.bits(0, 8);
        w.bits(40, 8);
        w.ue(0);
        if profile >= 100 {
            w.ue(1);
            w.ue(depth - 8);
            w.ue(depth - 8);
            w.bits(0, 1);
            w.bits(0, 1);
        }
        w.ue(0);
        w.ue(2);
        w.ue(1);
        w.bits(0, 1);
        w.ue(width / 16 - 1);
        w.ue(height / 16 - 1);
        w.bits(1, 1);
        w.nal()
    }

    fn avcc_for(sps: &[u8], length_size_minus_one: u8) -> Vec<u8> {
        let mut r = vec![1, sps[1], sps[2], sps[3], 0xfc | length_size_minus_one, 0xe1, 0, sps.len() as u8];
        r.extend_from_slice(sps);
        r.extend_from_slice(&[1, 0, PPS_NAL.len() as u8]);
        r.extend_from_slice(&PPS_NAL);
        r
    }

    #[test]
    fn sequence_sets_are_read_for_size_and_depth() {
        for (width, height) in [(320, 240), (1280, 720), (1920, 1080), (3840, 2160), (4096, 2304)] {
            assert_eq!(check_sequences(&annex(&[&sps(66, width, height, 8)])), Ok(()), "{width}x{height}");
            assert_eq!(check_sequences(&annex(&[&sps(100, width, height, 8)])), Ok(()), "high {width}x{height}");
        }
        assert_eq!(check_sequences(&annex(&[&sps(66, 4112, 240, 8)])), Err(Refusal::TooLarge { width: 4112, height: 240 }));
        assert_eq!(check_sequences(&annex(&[&sps(100, 4096, 2320, 8)])), Err(Refusal::TooLarge { width: 4096, height: 2320 }));
        assert_eq!(check_sequences(&annex(&[&sps(100, 8192, 4320, 8)])), Err(Refusal::TooLarge { width: 8192, height: 4320 }));
        assert_eq!(check_sequences(&annex(&[&sps(110, 1280, 720, 10)])), Err(Refusal::Bad("H.264 with 10 bits".into())));
        assert!(check_sequences(&annex(&[&[0x67, 0x42]])).is_err(), "cut short");
        assert!(check_sequences(&annex(&[&[0x67, 0x01, 0x02, 0x03, 0x04, 0x05]])).is_err(), "an unknown profile");
        assert_eq!(check_sequences(&annex(&[&PPS_NAL, &IDR_NAL])), Ok(()), "no sequence set to check");
    }

    #[test]
    fn a_configuration_with_an_oversize_set_is_refused_up_front() {
        let big = Config::from_extradata(&avcc_for(&sps(66, 5120, 2880, 8), 3)).unwrap();
        assert!(matches!(Converter::new(big), Err(Refusal::TooLarge { width: 5120, height: 2880 })));
        let fine = Config::from_extradata(&avcc_for(&sps(66, 1280, 720, 8), 3)).unwrap();
        assert!(Converter::new(fine).is_ok());
    }

    #[test]
    fn a_picture_that_grows_past_the_limit_later_in_the_stream_is_refused() {
        let small = sps(66, 1280, 720, 8);
        let mut converter = Converter::new(Config::from_extradata(&avcc_for(&small, 3)).unwrap()).unwrap();
        assert!(converter.unit(&prefixed(4, &[&IDR_NAL])).unwrap().is_some());
        assert!(converter.synced());
        let big = sps(66, 8192, 4320, 8);
        assert_eq!(converter.unit(&prefixed(4, &[&big, &PPS_NAL, &IDR_NAL])), Err(Refusal::TooLarge { width: 8192, height: 4320 }));
        let ten_bit = sps(110, 1280, 720, 10);
        assert!(converter.unit(&prefixed(4, &[&ten_bit, &PPS_NAL, &IDR_NAL])).is_err());
        // One that stays within the limits is taken, even if it differs
        let other = sps(66, 1920, 1080, 8);
        assert!(converter.unit(&prefixed(4, &[&other, &PPS_NAL, &IDR_NAL])).unwrap().is_some());
    }

    #[test]
    fn a_new_configuration_replaces_the_old_and_waits_for_a_keyframe() {
        let first = Config::from_extradata(&avcc_for(&sps(66, 1280, 720, 8), 3)).unwrap();
        let mut converter = Converter::new(first).unwrap();
        assert!(converter.unit(&prefixed(4, &[&IDR_NAL])).unwrap().is_some());
        assert!(converter.unit(&prefixed(4, &[&SLICE_NAL])).unwrap().is_some());

        // The sender starts again with 2-byte lengths and other parameter sets
        let new_sps = sps(100, 1920, 1080, 8);
        converter.set_config(Config::from_extradata(&avcc_for(&new_sps, 1)).unwrap()).unwrap();
        assert!(!converter.synced());
        assert_eq!(converter.unit(&prefixed(2, &[&SLICE_NAL])), Ok(None), "waits for a keyframe");
        let key = converter.unit(&prefixed(2, &[&IDR_NAL])).unwrap().expect("the keyframe starts decoding");
        assert_eq!(key, annex(&[&new_sps, &PPS_NAL, &IDR_NAL]));
        assert!(converter.unit(&prefixed(4, &[&SLICE_NAL])).is_err(), "the old length size no longer fits");
    }

    #[test]
    fn a_new_configuration_that_is_not_allowed_is_refused_and_the_old_one_kept() {
        let first = Config::from_extradata(&avcc_for(&sps(66, 1280, 720, 8), 3)).unwrap();
        let mut converter = Converter::new(first).unwrap();
        assert!(converter.unit(&prefixed(4, &[&IDR_NAL])).unwrap().is_some());
        let too_big = Config::from_extradata(&avcc_for(&sps(66, 8192, 4320, 8), 3)).unwrap();
        assert!(converter.set_config(too_big).is_err());
        assert!(converter.synced(), "nothing changed");
    }

    #[test]
    fn losing_sync_drops_pictures_until_the_next_keyframe() {
        let mut converter = Converter::new(Config::from_extradata(&avcc_for(&sps(66, 640, 480, 8), 3)).unwrap()).unwrap();
        assert!(converter.unit(&prefixed(4, &[&IDR_NAL])).unwrap().is_some());
        converter.lose_sync();
        assert_eq!(converter.unit(&prefixed(4, &[&SLICE_NAL])), Ok(None));
        assert!(converter.unit(&prefixed(4, &[&IDR_NAL])).unwrap().is_some());
    }
}
