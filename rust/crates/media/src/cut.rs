//! Cuts H.264 that comes as a byte stream (a phone over TCP) where its headers and pictures begin, so the reader can drop a late backlog by whole
//! pictures. The bytes stay the same and in order, and no more than the few that may begin a start code wait for the next chunk.

use telescope_core::h264::start_codes;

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
        self.held = data.split_off(settled(&data, codes.last().copied()));
        let mut pieces = Vec::new();
        let (mut from, mut part) = (0, Part::Rest);
        for (start, header) in codes {
            let Some(next) = data.get(header).and_then(|&kind| begins(kind, data.get(header + 1).copied())) else { continue };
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

    /// What is still held back, once nothing more comes.
    pub fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }
}

/// How much of the data can go on: all but an end that is a start code without the two bytes that tell what it starts, or the zeros of one.
fn settled(data: &[u8], last: Option<(usize, usize)>) -> usize {
    match last {
        Some((start, header)) if data.len() < header + 2 => start,
        _ => data.len() - data.iter().rev().take(3).take_while(|&&byte| byte == 0).count(),
    }
}

/// What the unit with this header byte and the byte after it begins, None for more of the same picture.
fn begins(header: u8, next: Option<u8>) -> Option<Part> {
    // A slice whose number for its first block is 0 (one set bit) starts a picture
    let first = next.is_some_and(|byte| byte & 0x80 != 0);
    match header & 0x1f {
        7 | 8 => Some(Part::Setup),
        5 if first => Some(Part::Key),
        1 if first => Some(Part::Picture),
        _ => None,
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

    #[test]
    fn a_stream_is_cut_at_the_same_places_however_it_arrives() {
        let units: Vec<(Part, Vec<u8>)> = vec![
            (Part::Setup, SPS.to_vec()),
            (Part::Setup, PPS.to_vec()),
            (Part::Key, [slice(true, true, 1), slice(true, false, 2), END.to_vec()].concat()),
            (Part::Picture, [slice(false, true, 3), END.to_vec()].concat()),
            (Part::Picture, slice(false, true, 4)),
            (Part::Key, slice(true, true, 5)),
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
