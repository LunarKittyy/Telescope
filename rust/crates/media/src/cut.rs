//! Cuts H.264 or H.265 that comes as a byte stream (a phone over TCP, which may go from one to the other) where its headers and pictures begin, so the reader can drop a late backlog by whole
//! pictures. The bytes stay the same and in order, and no more than the few that may begin a start code wait for the next chunk.

use telescope_core::h264::{start_codes, Standard};

/// What a piece of the queue is to a decoder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// More of the piece before it.
    Rest,
    /// Parameter sets, which a phone over TCP sends once and which every later picture needs.
    Setup,
    /// The start of a picture that builds on the ones before it.
    Picture,
    /// The start of a picture decoding can begin at.
    Key,
}

#[derive(Default)]
pub struct Cutter {
    /// The end of the last chunk that may be the start of a start code.
    held: Vec<u8>,
    /// What the stream is in, as its last parameter sets said.
    standard: Standard,
}

impl Cutter {
    /// The chunk in pieces, with what was held back in front.
    pub fn cut(&mut self, chunk: Vec<u8>) -> Vec<(Part, Vec<u8>)> {
        let mut data = if self.held.is_empty() {
            chunk
        } else {
            let mut data = std::mem::take(&mut self.held);
            data.extend(chunk);
            data
        };
        let codes = start_codes(&data);
        // The chunk itself may change the format, and the last unit's header is as long as the new one's
        let header = |&(_, at): &(usize, usize)| Standard::begun_by(*data.get(at)?, *data.get(at + 1)?);
        let standard = codes.iter().rev().find_map(header).unwrap_or(self.standard);
        self.held = data.split_off(settled(&data, codes.last().copied(), standard));
        let mut pieces = Vec::new();
        let (mut from, mut part) = (0, Part::Rest);
        for (start, header) in codes {
            let Some(next) = data.get(header..).and_then(|unit| self.begins(unit)) else { continue };
            if start > from {
                pieces.push((part, from..start));
            }
            (from, part) = (start, next);
        }
        if from == 0 {
            return if data.is_empty() { Vec::new() } else { vec![(part, data)] };
        }
        pieces.push((part, from..data.len()));
        pieces.into_iter().filter(|(_, at)| !at.is_empty()).map(|(part, at)| (part, data[at].to_vec())).collect()
    }

    /// What the unit that starts with these bytes begins, None for more of the same picture.
    fn begins(&mut self, unit: &[u8]) -> Option<Part> {
        let &header = unit.first()?;
        if let Some(standard) = unit.get(1).and_then(|&next| Standard::begun_by(header, next)) {
            self.standard = standard;
        }
        let kind = self.standard.kind(header);
        if self.standard.sets().contains(&kind) {
            return Some(Part::Setup);
        }
        // A slice that is its picture's first starts the picture
        self.standard.begins_picture(unit).then(|| if self.standard.is_key(kind) { Part::Key } else { Part::Picture })
    }

    /// What is still held back, once nothing more comes.
    pub fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }
}

/// How much of the data can go on: all but an end that is a start code without the bytes that tell what it starts, or the zeros of one.
fn settled(data: &[u8], last: Option<(usize, usize)>, standard: Standard) -> usize {
    match last {
        Some((start, header)) if data.len() < header + standard.header_len() + 1 => start,
        _ => data.len() - data.iter().rev().take(3).take_while(|&&byte| byte == 0).count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0, 0, 0, 1, 0x67, 9, 9];
    const PPS: &[u8] = &[0, 0, 0, 1, 0x68, 8];
    const END: &[u8] = &[0, 0, 0, 1, 9, 0xf0];

    fn slice(key: bool, first: bool, id: u8) -> Vec<u8> {
        vec![0, 0, 1, if key { 0x65 } else { 0x41 }, if first { 0x88 } else { 0x40 }, id, 0, 0, 3, id]
    }

    /// An H.265 slice with its delimiter: a key one or not, the picture's first or not.
    fn slice_h265(key: bool, first: bool, id: u8) -> Vec<u8> {
        vec![0, 0, 1, if key { 0x26 } else { 0x02 }, 1, if first { 0xAF } else { 0x2F }, id, 0, 0, 3, id]
    }

    #[test]
    fn a_stream_is_cut_at_the_same_places_however_it_arrives() {
        let (vps, sps, pps) = (vec![0, 0, 0, 1, 0x40, 1, 12], vec![0, 0, 0, 1, 0x42, 1, 9], vec![0, 0, 0, 1, 0x44, 1, 8]);
        let units: Vec<(Part, Vec<u8>)> = vec![
            (Part::Setup, SPS.to_vec()),
            (Part::Setup, PPS.to_vec()),
            (Part::Key, [slice(true, true, 1), slice(true, false, 2), END.to_vec()].concat()),
            (Part::Picture, [slice(false, true, 3), END.to_vec()].concat()),
            (Part::Picture, slice(false, true, 4)),
            (Part::Key, [slice(true, true, 5), END.to_vec()].concat()),
            // Goes over to H.265 and back
            (Part::Setup, vps),
            (Part::Setup, sps),
            (Part::Setup, pps),
            (Part::Key, [slice_h265(true, true, 6), slice_h265(true, false, 7), Standard::H265.delimiter().to_vec()].concat()),
            (Part::Picture, [slice_h265(false, true, 8), Standard::H265.delimiter().to_vec()].concat()),
            (Part::Setup, SPS.to_vec()),
            (Part::Setup, PPS.to_vec()),
            (Part::Key, slice(true, true, 9)),
        ];
        let stream: Vec<u8> = units.iter().flat_map(|(_, bytes)| bytes.clone()).collect();
        for size in 1..=stream.len() {
            let mut cutter = Cutter::default();
            let mut got: Vec<(Part, Vec<u8>)> = Vec::new();
            for (part, bytes) in stream.chunks(size).flat_map(|chunk| cutter.cut(chunk.to_vec())).collect::<Vec<_>>() {
                match got.last_mut().filter(|_| part == Part::Rest) {
                    Some((_, before)) => before.extend(bytes),
                    None => got.push((part, bytes)),
                }
            }
            assert!(cutter.rest().is_empty());
            assert_eq!(got, units, "in chunks of {size}");
        }
    }

    #[test]
    fn only_what_may_begin_a_start_code_waits_and_the_end_gives_it_back() {
        let mut cutter = Cutter::default();
        assert_eq!(cutter.cut(vec![5, 6, 0, 0]), [(Part::Rest, vec![5, 6])]);
        assert_eq!(cutter.cut(vec![7, 0, 0, 0, 0, 0]), [(Part::Rest, vec![0, 0, 7, 0, 0])]);
        assert!(cutter.cut(vec![1, 0x65]).is_empty(), "the next byte says whether a picture starts");
        assert_eq!(cutter.rest(), [0, 0, 0, 1, 0x65]);
        assert!(cutter.cut(Vec::new()).is_empty());
    }
}
