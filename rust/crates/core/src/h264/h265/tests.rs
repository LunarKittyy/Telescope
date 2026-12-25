use super::super::{check_size, Config, Converter, Refusal, Standard, Unit};

// Parameter sets as x265 writes them: 1920x1080, then 10-bit, 4:2:2, 8192x4320 and one with three temporal layers at 640x360
const VPS: &str = "40010c01ffff016000000300900000030000030078959409";
const SPS: &str = "420101016000000300900000030000030078a003c0801107cb965654a4c2f0168080000003008000000f04";
const PPS: &str = "4401c073c189";
const TEN_BITS: &str = "42010102200000030090000003000003005da00280802d136595952930bc05a020000003002000000303c1";
const WIDE_COLOUR: &str = "4201010408000003009d0800000300005db00280802d16595952930bc05a020000030002000003003c10";
const HUGE: &str = "4201010160000003009000000300000300b4a00040020010e16595952930bc05a020000003002000000303c1";
const LAYERS: &str = "42010401600000030090000003000003003f0000a005020171f2e59594aca5654a4c2f016808000003000800000300f040";
/// The hvcC box of the first one.
const RECORD: &str = "01016000000090000000000078f000fcfdf8f800000f03a00001001840010c01ffff016000000300900000030000030078959409a10001002b420101016000000300900000030000030078a003c0801107cb965654a4c2f0168080000003008000000f04a2000100064401c073c189";

const IDR: &[u8] = &[20 << 1, 1, 0xac];
const CRA: &[u8] = &[21 << 1, 1, 0xac];
const RASL: &[u8] = &[8 << 1, 1, 0xd0];
const TRAIL: &[u8] = &[1 << 1, 1, 0xd0];

fn bytes(hex: &str) -> Vec<u8> {
    hex.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()).collect()
}

fn annex(nals: &[&[u8]]) -> Vec<u8> {
    nals.iter().flat_map(|nal| [&[0, 0, 0, 1], *nal].concat()).collect()
}

fn prefixed(nals: &[&[u8]]) -> Vec<u8> {
    nals.iter().flat_map(|nal| [&(nal.len() as u32).to_be_bytes(), *nal].concat()).collect()
}

fn config(record: &[u8]) -> Result<Config, Refusal> {
    Config::from_extradata(Standard::H265, record)
}

/// A stream whose parameter sets came in its configuration.
fn converter() -> Converter {
    Converter::new(config(&bytes(RECORD)).unwrap())
}

fn picture(nals: &[&[u8]]) -> Result<Option<Unit>, Refusal> {
    Ok(Some(Unit { data: [&annex(nals)[..], Standard::H265.delimiter()].concat(), picture: true }))
}

#[test]
fn sequence_sets_are_read_for_size_depth_and_colour() {
    for (sps, size) in [(SPS, (1920, 1080)), (LAYERS, (640, 360))] {
        let info = super::sps_info(&bytes(sps)[2..]).unwrap();
        // The coded size, rounded up to whole blocks
        assert!((size.0..size.0 + 16).contains(&info.width) && (size.1..size.1 + 16).contains(&info.height), "{}x{}", info.width, info.height);
        assert_eq!((info.depth, info.chroma), (8, 1));
        assert_eq!(check_size(info.width, info.height), Ok(()));
    }
    let refused = |sps| config(&annex(&[&bytes(VPS), &bytes(sps), &bytes(PPS)])).unwrap_err();
    assert_eq!(refused(TEN_BITS), Refusal::Unsupported("H.265 with 10 bits".into()));
    assert_eq!(refused(WIDE_COLOUR), Refusal::Unsupported("H.265 without 4:2:0 colour".into()));
    assert_eq!(refused(HUGE), Refusal::TooLarge { width: 8192, height: 4320 });
}

#[test]
fn cut_short_input_is_refused_and_never_panics() {
    let (sps, record) = (bytes(SPS), bytes(RECORD));
    for end in 0..20 {
        assert!(super::sps_info(&sps[2..2 + end]).is_none(), "{end} bytes of a sequence parameter set");
    }
    for end in 1..record.len() {
        assert!(config(&record[..end]).is_err(), "{end} bytes of a record");
    }
    for at in 0..record.len() {
        for flip in [1, 0x40, 0x80, 0xff] {
            let mut odd = record.clone();
            odd[at] ^= flip;
            let _ = config(&odd).map(|config| Converter::new(config).unit(&prefixed(&[IDR])));
        }
    }
}

#[test]
fn a_records_parameter_sets_go_in_front_of_a_key_picture() {
    let sets = [bytes(VPS), bytes(SPS), bytes(PPS)];
    let mut converter = converter();
    assert_eq!(converter.unit(&prefixed(&[TRAIL])), Ok(None), "waits for a key picture");
    assert_eq!(converter.unit(&prefixed(&[IDR])), picture(&[&sets[0], &sets[1], &sets[2], IDR]));
    assert_eq!(converter.unit(&prefixed(&[TRAIL])), picture(&[TRAIL]));
    // One that brings its own gets none, and the sender's delimiter goes
    let whole: [&[u8]; 5] = [&[0x46, 1, 0x50], &sets[0], &sets[1], &sets[2], IDR];
    assert_eq!(converter.unit(&prefixed(&whole)), picture(&whole[1..]));
}

#[test]
fn units_of_other_layers_are_left_out() {
    // A second view's sequence parameter set and picture (layer 1)
    let mut converter = converter();
    converter.unit(&prefixed(&[IDR])).unwrap();
    assert_eq!(converter.unit(&prefixed(&[TRAIL, &[SPS_HEADER, 9, 0xff], &[1 << 1, 9, 0xd0]])), picture(&[TRAIL]));
}

const SPS_HEADER: u8 = 33 << 1;

#[test]
fn pictures_that_need_ones_from_before_the_start_are_dropped() {
    let mut converter = converter();
    assert!(converter.unit(&prefixed(&[CRA])).unwrap().is_some());
    assert_eq!(converter.unit(&prefixed(&[RASL])), Ok(None));
    assert_eq!(converter.unit(&prefixed(&[TRAIL])), picture(&[TRAIL]));
    // The next key picture's are fine, since nothing before it is missing
    assert!(converter.unit(&prefixed(&[CRA])).unwrap().is_some());
    assert_eq!(converter.unit(&prefixed(&[RASL])), picture(&[RASL]));
    converter.lose_sync();
    assert!(converter.unit(&prefixed(&[CRA])).unwrap().is_some());
    assert_eq!(converter.unit(&prefixed(&[RASL])), Ok(None), "after a loss too");
    // A sender with only such pictures between its key pictures loses the first group and no more
    assert!(converter.unit(&prefixed(&[CRA])).unwrap().is_some());
    assert_eq!(converter.unit(&prefixed(&[RASL])), picture(&[RASL]));
}

#[test]
fn a_backlog_is_only_dropped_up_to_a_picture_nothing_after_it_reaches_behind() {
    let mut converter = converter();
    assert!(converter.can_start_at(&annex(&[IDR])) && converter.can_start_at(&annex(&[CRA])) && !converter.can_start_at(&annex(&[TRAIL])));
    converter.unit(&prefixed(&[CRA])).unwrap();
    converter.unit(&prefixed(&[RASL])).unwrap();
    assert!(converter.can_start_at(&annex(&[IDR])) && !converter.can_start_at(&annex(&[CRA])));
}
