use super::*;

const PPS_NAL: &[u8] = &[0x68, 0xce, 0x06, 0xe2];
const IDR_NAL: &[u8] = &[0x65, 0x88, 0x84];
const SLICE_NAL: &[u8] = &[0x41, 0x9a, 0x02];

/// Writes the fields of a sequence parameter set, for sizes the real ones would need an encoder for.
#[derive(Default)]
struct BitWriter(Vec<bool>);

impl BitWriter {
    fn bits(&mut self, value: u32, count: u32) {
        self.0.extend((0..count).rev().map(|n| value >> n & 1 == 1));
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
        self.0.resize(self.0.len().next_multiple_of(8), false);
        let mut out = vec![0x67];
        for chunk in self.0.chunks(8) {
            let byte = chunk.iter().fold(0u8, |n, &b| n << 1 | u8::from(b));
            if out.ends_with(&[0, 0]) && byte <= 3 {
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
        w.bits(0, 2);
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

fn hd() -> Vec<u8> {
    sps(66, 1280, 720, 8)
}

fn avcc(length_size: u8, sets: &[(&[&[u8]], u8)]) -> Vec<u8> {
    let mut record = vec![1, 0x42, 0xc0, 0x1e, 0xfc | (length_size - 1)];
    for (nals, reserved) in sets {
        record.push(reserved | nals.len() as u8);
        for nal in *nals {
            record.extend_from_slice(&(nal.len() as u16).to_be_bytes());
            record.extend_from_slice(nal);
        }
    }
    record
}

fn record(length_size: u8, sps: &[u8], pps: &[u8]) -> Vec<u8> {
    avcc(length_size, &[(&[sps], 0xe0), (&[pps], 0)])
}

fn converter(length_size: u8, sps: &[u8]) -> Converter {
    Converter::new(Config::from_extradata(Standard::H264, &record(length_size, sps, PPS_NAL)).unwrap())
}

fn prefixed(size: usize, nals: &[&[u8]]) -> Vec<u8> {
    nals.iter().flat_map(|nal| [&(nal.len() as u32).to_be_bytes()[4 - size..], nal].concat()).collect()
}

fn annex(nals: &[&[u8]]) -> Vec<u8> {
    nals.iter().flat_map(|nal| [&START[..], nal].concat()).collect()
}

/// A picture as the converter gives it.
fn picture(nals: &[&[u8]]) -> Result<Option<Unit>, Refusal> {
    Ok(Some(Unit { data: [&annex(nals)[..], &ACCESS_UNIT_DELIMITER].concat(), picture: true }))
}

#[test]
fn start_codes_match_three_and_four_byte_forms() {
    assert_eq!(start_codes(b"\x00\x00\x01\x67\x00\x00\x00\x01\x68"), [(0, 3), (4, 8)]);
    assert_eq!(start_codes(b"\x00\x00\x00\x00\x01\x65"), [(1, 5)]);
    assert!(start_codes(b"\x00\x00\x02\x00\x00").is_empty());
}

#[test]
fn every_length_size_reads_and_a_keyframe_gets_the_parameter_sets() {
    for size in [1, 2, 4] {
        let mut converter = converter(size, &hd());
        let size = usize::from(size);
        assert_eq!(converter.unit(&prefixed(size, &[IDR_NAL])), picture(&[&hd(), PPS_NAL, IDR_NAL]));
        assert_eq!(converter.unit(&prefixed(size, &[SLICE_NAL, SLICE_NAL])), picture(&[SLICE_NAL, SLICE_NAL]));
    }
}

#[test]
fn a_unit_with_its_own_parameter_sets_and_delimiter_gets_neither_twice() {
    let whole: [&[u8]; 4] = [&[0x09, 0xf0], &hd(), PPS_NAL, IDR_NAL];
    assert_eq!(converter(4, &hd()).unit(&prefixed(4, &whole)), picture(&whole[1..]));
    let mut plain = Converter::new(Config::from_extradata(Standard::H264, &annex(&[&hd(), PPS_NAL])).unwrap());
    assert_eq!(plain.unit(&annex(&whole)), picture(&whole[1..]));
}

#[test]
fn parameter_sets_behind_the_picture_dont_count_as_its_own() {
    assert_eq!(check_access_unit(&annex(&[IDR_NAL, &hd(), PPS_NAL])), Ok(false));
    assert!(!Standard::H264.starts_decoding(&annex(&[IDR_NAL, &hd(), PPS_NAL])));
    let unit = converter(4, &hd()).unit(&prefixed(4, &[IDR_NAL, &hd(), PPS_NAL]));
    assert_eq!(unit, picture(&[&hd(), PPS_NAL, IDR_NAL, &hd(), PPS_NAL]));
}

#[test]
fn annex_b_with_either_start_code_passes_and_a_bare_keyframe_gets_the_sets() {
    let mut converter = Converter::new(Config::from_extradata(Standard::H264, &annex(&[&hd(), PPS_NAL])).unwrap());
    assert_eq!(converter.unit(&[&[0, 0, 1], IDR_NAL].concat()), picture(&[&hd(), PPS_NAL, IDR_NAL]));
    // With the zeros some senders pad with
    assert_eq!(converter.unit(&[&annex(&[SLICE_NAL])[..], &[0, 0, 0], &annex(&[SLICE_NAL])].concat()), picture(&[SLICE_NAL, SLICE_NAL]));
}

#[test]
fn what_decoders_skip_is_left_out_instead_of_ending_the_stream() {
    let prefix = [0x6e, 0x40, 0x80, 0x07];
    let mut converter = converter(4, &hd());
    assert_eq!(converter.unit(&prefixed(4, &[&prefix, IDR_NAL])), picture(&[&hd(), PPS_NAL, IDR_NAL]));
    assert_eq!(converter.unit(&prefixed(4, &[&prefix])), Ok(None));
    assert_eq!(converter.unit(&prefixed(4, &[&[0x09, 0xf0]])), Ok(None));
    assert_eq!(check_access_unit(&annex(&[&prefix, SLICE_NAL])), Err("unsupported H.264 NAL type 14".into()));
}

#[test]
fn nothing_comes_out_before_a_keyframe_with_parameter_sets() {
    let mut converter = Converter::new(Config::from_extradata(Standard::H264, &[]).unwrap());
    for early in [&[SLICE_NAL][..], &[IDR_NAL], &[&hd(), IDR_NAL], &[PPS_NAL, IDR_NAL], &[&hd(), PPS_NAL]] {
        assert_eq!(converter.unit(&annex(early)), Ok(None));
    }
    assert_eq!(converter.unit(&annex(&[&hd(), PPS_NAL, IDR_NAL])), picture(&[&hd(), PPS_NAL, IDR_NAL]));
    let sets = converter.unit(&annex(&[&hd(), PPS_NAL])).unwrap().expect("new parameter sets reach a running decoder");
    assert!(!sets.picture);
    converter.lose_sync();
    assert_eq!(converter.unit(&annex(&[SLICE_NAL])), Ok(None));
}

#[test]
fn a_new_configuration_replaces_the_old_and_waits_for_a_keyframe() {
    let mut converter = converter(4, &hd());
    assert!(converter.unit(&prefixed(4, &[IDR_NAL])).unwrap().is_some());
    // The sender starts again with 2-byte lengths and other parameter sets
    let full_hd = sps(100, 1920, 1088, 8);
    converter.set_config(Config::from_extradata(Standard::H264, &record(2, &full_hd, PPS_NAL)).unwrap());
    assert!(!converter.synced());
    assert_eq!(converter.unit(&prefixed(2, &[SLICE_NAL])), Ok(None), "waits for a keyframe");
    assert_eq!(converter.unit(&prefixed(2, &[IDR_NAL])), picture(&[&full_hd, PPS_NAL, IDR_NAL]));
    assert!(converter.unit(&prefixed(4, &[SLICE_NAL])).is_err(), "the old length size no longer fits");
}

#[test]
fn sequence_sets_are_read_for_size_and_depth() {
    let sized = |profile, width, height, depth| Standard::H264.check_sps(&sps(profile, width, height, depth));
    for (width, height) in [(320, 240), (1920, 1088), (2176, 3840), (4096, 2304)] {
        assert_eq!((sized(66, width, height, 8), sized(100, width, height, 8)), (Ok(()), Ok(())), "{width}x{height}");
    }
    for (width, height) in [(4112, 16), (16, 4112), (4096, 2320), (8192, 4320)] {
        assert_eq!(sized(100, width, height, 8), Err(Refusal::TooLarge { width: width.into(), height: height.into() }));
    }
    assert_eq!(sized(110, 1280, 720, 10), Err(Refusal::Unsupported("H.264 with 10 bits".into())));
    assert!(Standard::H264.check_sps(&hd()[..5]).is_err(), "cut short");
    assert!(Standard::H264.check_sps(&[0x67, 0x01, 0x02, 0x03, 0x04, 0x05]).is_err(), "an unknown profile");
}

#[test]
fn a_picture_that_grows_past_the_limit_later_in_the_stream_is_refused() {
    let mut converter = converter(4, &hd());
    assert!(converter.unit(&prefixed(4, &[IDR_NAL])).unwrap().is_some());
    let big = sps(66, 8192, 4320, 8);
    assert_eq!(converter.unit(&prefixed(4, &[&big, PPS_NAL, IDR_NAL])), Err(Refusal::TooLarge { width: 8192, height: 4320 }));
    assert!(converter.unit(&prefixed(4, &[&sps(110, 1280, 720, 10), PPS_NAL, IDR_NAL])).is_err());
    // One that stays within the limits is taken, even if it differs
    assert!(converter.unit(&prefixed(4, &[&sps(66, 1920, 1088, 8), PPS_NAL, IDR_NAL])).unwrap().is_some());
}

#[test]
fn broken_configurations_are_refused() {
    let good = record(4, &hd(), PPS_NAL);
    for end in 1..good.len() {
        assert!(Config::from_extradata(Standard::H264, &good[..end]).is_err(), "cut at {end}");
        assert!(Config::from_record(Standard::H264, &good[..end]).is_err(), "cut at {end}");
    }
    assert!(Config::from_record(Standard::H264, &[]).is_err() && Config::from_record(Standard::H264, &annex(&[&hd(), PPS_NAL])).is_err(), "only a record will do");
    let hidden = |nal: &[u8]| [nal, &[0, 0, 1], &hd()].concat();
    for (bad, why) in [
        (record(3, &hd(), PPS_NAL), "3-byte lengths"),
        (record(4, PPS_NAL, &hd()), "the sets swapped"),
        (avcc(4, &[(&[], 0xe0), (&[PPS_NAL], 0)]), "no sequence set"),
        (avcc(4, &[(&[&hd()], 0xe0), (&[], 0)]), "no picture set"),
        (record(4, &[], PPS_NAL), "an empty set"),
        (record(4, &hidden(&hd()), PPS_NAL), "a second unit hidden in the sequence set"),
        (record(4, &hd(), &hidden(PPS_NAL)), "a second unit hidden in the picture set"),
        (record(4, &hd(), &[PPS_NAL, &[0, 0, 1]].concat()), "a start code at the end of a set"),
        (record(4, &[&[0xe7], &hd()[1..]].concat(), PPS_NAL), "forbidden bit"),
        (record(4, &hd(), &[0xe8, 0xce]), "forbidden bit"),
        (record(4, &sps(66, 5120, 2880, 8), PPS_NAL), "too large"),
        (annex(&[&sps(66, 5120, 2880, 8), PPS_NAL]), "too large"),
        (annex(&[&[0x67, 0x42]]), "a sequence set cut short"),
        (vec![9, 9, 9, 9], "neither form"),
        ([&[0][..], &annex(&[&hd(), PPS_NAL])].concat(), "a byte before the start code"),
    ] {
        assert!(Config::from_extradata(Standard::H264, &bad).is_err(), "{why}");
    }
}

#[test]
fn broken_packets_are_refused_without_reading_past_them() {
    let mut prefixes = converter(4, &hd());
    for bad in [&[][..], &[0, 0, 0], &[0, 0, 0, 0, 1, 2], &[0, 0, 0, 9, 0x41], &[0xff; 8], &prefixed(4, &[&[0xc1, 0x9a]])] {
        assert!(prefixes.unit(bad).is_err(), "{bad:?}");
    }
    let hidden = [SLICE_NAL, &START, &sps(66, 8192, 4320, 8)].concat();
    assert!(prefixes.unit(&prefixed(4, &[&hidden])).is_err(), "what hides in a picture is checked too");
    let mut plain = Converter::default();
    for bad in [&[][..], &[1, 2, 3, 4], &[0, 0, 0, 0, 1, 0x41], &[0, 0, 2, 0x41], &[0, 0, 0, 1, 0xc1, 0x9a]] {
        assert!(plain.unit(bad).is_err() && check_access_unit(bad).is_err(), "{bad:?}");
    }
    for bad in [&annex(&[&hd(), PPS_NAL])[..], &annex(&[SLICE_NAL, &[], SLICE_NAL]), &annex(&[&[0x18, 1], SLICE_NAL]), &START] {
        assert!(check_access_unit(bad).is_err(), "{bad:?}");
    }
}

/// Damages good input in many ways. Nothing may panic, and what comes out must pass the same check again.
#[test]
fn damaged_input_never_panics_or_gets_past_the_check() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 16) as usize % below
    };
    let full = sps(100, 1920, 1088, 8);
    let whole: [&[u8]; 3] = [&full, PPS_NAL, IDR_NAL];
    let mut passed = 0;
    for round in 0..40_000 {
        let length_prefixed = round % 2 == 0;
        let mut extra = if length_prefixed { record(4, &full, PPS_NAL) } else { annex(&whole[..2]) };
        let mut packet = if length_prefixed { prefixed(4, &whole) } else { annex(&whole) };
        for data in [&mut extra, &mut packet] {
            for _ in 0..random(3) {
                let at = random(data.len());
                match random(4) {
                    0 => data[at] = [0, 1, 3, 0xff][random(4)],
                    1 => data[at] ^= 1 << random(8),
                    2 => data.insert(at, random(4) as u8),
                    _ => data.truncate(at + 1),
                }
            }
        }
        let Ok(config) = Config::from_extradata(Standard::H264, &extra) else { continue };
        if let Ok(Some(unit)) = Converter::new(config).unit(&packet) {
            assert_eq!(check_access_unit(&unit.data), Ok(true), "{extra:02x?} {packet:02x?}");
            passed += 1;
        }
    }
    assert!(passed > 1000, "only {passed} got through, so little was tested");
}
