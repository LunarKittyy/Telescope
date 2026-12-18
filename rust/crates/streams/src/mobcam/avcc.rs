//! Turns what Mobcam sends, an avcC record and access units with length prefixes, into the Annex B the decoder reads.

use crate::h264;

const START_CODE: [u8; 4] = [0, 0, 0, 1];
/// An access unit delimiter. The decoder gives a picture once the next unit starts, and this starts it right away.
const DELIMITER: [u8; 6] = [0, 0, 0, 1, 0x09, 0xf0];

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Config {
    length_size: usize,
    /// The record's SPS and PPS, as Annex B.
    parameter_sets: Vec<u8>,
}

impl Config {
    /// An AVCDecoderConfigurationRecord (ISO 14496-15).
    pub(super) fn parse(record: &[u8]) -> Result<Self, String> {
        Self::read(record).ok_or("invalid H.264 configuration record")?
    }

    fn read(record: &[u8]) -> Option<Result<Self, String>> {
        let (head, mut rest) = record.split_first_chunk::<6>()?;
        let length_size = usize::from(head[4] & 3) + 1;
        if head[0] != 1 || length_size == 3 {
            return None;
        }
        let mut parameter_sets = Vec::new();
        let mut count = head[5] & 0x1f;
        for kind in [7, 8] {
            if kind == 8 {
                let (&pps, after) = rest.split_first()?;
                (count, rest) = (pps, after);
            }
            if count == 0 {
                return None;
            }
            for _ in 0..count {
                let nal = take_prefixed(&mut rest, 2)?;
                if nal[0] & 0x1f != kind {
                    return None;
                }
                if kind == 7 {
                    if let Err(error) = h264::check_sps(&nal[1..]) {
                        return Some(Err(error));
                    }
                }
                parameter_sets.extend_from_slice(&START_CODE);
                parameter_sets.extend_from_slice(nal);
            }
        }
        Some(Ok(Self { length_size, parameter_sets }))
    }

    /// One access unit as Annex B, ending in a delimiter, and whether decoding can start at it. A keyframe without
    /// parameter sets of its own gets the record's.
    pub(super) fn annex_b(&self, unit: &[u8], keyframe: bool) -> Result<(Vec<u8>, bool), String> {
        // The document doesn't say how NAL units are separated. The record implies length prefixes; start codes are
        // taken too, for a unit that doesn't read as prefixed.
        let mut data = match self.prefixed(unit) {
            Some(data) => data,
            None if unit.starts_with(&START_CODE) || unit.starts_with(&START_CODE[1..]) => unit.to_vec(),
            None => return Err("invalid H.264 access unit".into()),
        };
        let mut idr = h264::check_access_unit(&data)?;
        if keyframe && !idr {
            data = [&self.parameter_sets[..], &data].concat();
            idr = h264::self_contained_idr(&data);
        }
        data.extend_from_slice(&DELIMITER);
        Ok((data, idr))
    }

    fn prefixed(&self, mut unit: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(unit.len() + 64);
        while !unit.is_empty() {
            let nal = take_prefixed(&mut unit, self.length_size)?;
            // The sender's delimiters would come before the parameter sets a keyframe gets; one is added at the end
            if nal[0] & 0x1f != 9 {
                out.extend_from_slice(&START_CODE);
                out.extend_from_slice(nal);
            }
        }
        (!out.is_empty()).then_some(out)
    }
}

/// The next non-empty piece after a big-endian length of `size` bytes.
fn take_prefixed<'a>(data: &mut &'a [u8], size: usize) -> Option<&'a [u8]> {
    let (length, rest) = data.split_at_checked(size)?;
    let length = length.iter().fold(0, |sum, &byte| sum << 8 | usize::from(byte));
    let (piece, rest) = rest.split_at_checked(length)?;
    *data = rest;
    (!piece.is_empty()).then_some(piece)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Baseline 1280x720 SPS, a PPS, an IDR slice and a dependent slice.
    const SPS: &[u8] = &[0x67, 0x42, 0, 0x1f, 0xf4, 0x02, 0x80, 0x2d, 0xc8];
    const PPS: &[u8] = &[0x68, 0xce, 0x06, 0xe2];
    const IDR: &[u8] = &[0x65, 0x80];
    const DEPENDENT: &[u8] = &[0x41, 0x80];

    fn record(length_size: u8, sps: &[u8], pps: &[u8]) -> Vec<u8> {
        let mut record = vec![1, 0x42, 0, 0x1f, 0xfc | (length_size - 1), 0xe1];
        record.extend_from_slice(&u16::try_from(sps.len()).unwrap().to_be_bytes());
        record.extend_from_slice(sps);
        record.push(1);
        record.extend_from_slice(&u16::try_from(pps.len()).unwrap().to_be_bytes());
        record.extend_from_slice(pps);
        record
    }

    fn prefixed(length_size: usize, nals: &[&[u8]]) -> Vec<u8> {
        nals.iter().flat_map(|nal| [&nal.len().to_be_bytes()[size_of::<usize>() - length_size..], nal].concat()).collect()
    }

    fn joined(nals: &[&[u8]]) -> Vec<u8> {
        nals.iter().flat_map(|nal| [&START_CODE[..], nal].concat()).chain(DELIMITER).collect()
    }

    #[test]
    fn every_length_size_reads_and_a_keyframe_gets_the_parameter_sets() {
        for length_size in [1, 2, 4] {
            let config = Config::parse(&record(length_size, SPS, PPS)).unwrap();
            let size = usize::from(length_size);
            assert_eq!(config.annex_b(&prefixed(size, &[IDR]), true).unwrap(), (joined(&[SPS, PPS, IDR]), true));
            assert_eq!(config.annex_b(&prefixed(size, &[DEPENDENT]), false).unwrap(), (joined(&[DEPENDENT]), false));
        }
    }

    #[test]
    fn a_unit_with_its_own_parameter_sets_and_delimiter_gets_neither_twice() {
        let config = Config::parse(&record(4, SPS, PPS)).unwrap();
        let unit = prefixed(4, &[&[0x09, 0xf0], SPS, PPS, IDR]);
        assert_eq!(config.annex_b(&unit, true).unwrap(), (joined(&[SPS, PPS, IDR]), true));
    }

    #[test]
    fn a_unit_with_start_codes_is_taken_as_it_is() {
        let config = Config::parse(&record(4, SPS, PPS)).unwrap();
        let unit = [&[0, 0, 1][..], DEPENDENT].concat();
        assert_eq!(config.annex_b(&unit, false).unwrap().0, [&unit[..], &DELIMITER].concat());
    }

    #[test]
    fn broken_records_and_units_are_refused() {
        let good = record(4, SPS, PPS);
        for end in 0..good.len() {
            assert!(Config::parse(&good[..end]).is_err(), "cut at {end}");
        }
        assert!(Config::parse(&record(3, SPS, PPS)).is_err());
        assert!(Config::parse(&record(4, PPS, SPS)).is_err());
        let config = Config::parse(&good).unwrap();
        for unit in [&[][..], &[0, 0, 0, 9, 0x41], &[0, 0, 0, 0], &[0xff; 8]] {
            assert!(config.annex_b(unit, false).is_err(), "{unit:?}");
        }
    }
}
