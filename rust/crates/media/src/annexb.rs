//! H.264 as a network stream hands it over, turned into Annex B access units the decoder reads. Length-prefixed NAL units
//! (FLV and MP4, with their `avcC` configuration) get start codes and a keyframe without parameter sets gets them in front.
//! The bytes are untrusted: each length is checked against what is left.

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
}
