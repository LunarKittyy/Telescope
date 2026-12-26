//! The frames the phone and this computer swap over the accessory's bulk pipes (the phone's AccessoryLink.kt speaks the same).

pub const MAGIC: u8 = 0xA5;
pub const HEADER: usize = 8;
/// One bulk transfer. The phone's reads always ask for this much, and no frame is longer.
pub const BATCH: usize = 16 * 1024;
pub const MAX_PAYLOAD: usize = BATCH - HEADER;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Payload: 8 bytes the phone sends back as they are in a Pong.
    Ping,
    Pong,
    /// Computer to phone: connect the stream to the phone's own loopback port in the payload (u16, little endian).
    Open,
    Data,
    /// Either way: the stream is over.
    Close,
    /// Computer to phone, first: forget every stream of an earlier link.
    Reset,
    /// Phone to computer: the person wants the cable for files, so the link ends and the phone is left alone until it's replugged.
    Release,
}

impl Kind {
    fn code(self) -> u8 {
        match self {
            Kind::Ping => 1,
            Kind::Pong => 2,
            Kind::Open => 9,
            Kind::Data => 10,
            Kind::Close => 11,
            Kind::Reset => 14,
            Kind::Release => 15,
        }
    }

    fn from_code(code: u8) -> Option<Kind> {
        Some(match code {
            1 => Kind::Ping,
            2 => Kind::Pong,
            9 => Kind::Open,
            10 => Kind::Data,
            11 => Kind::Close,
            14 => Kind::Reset,
            15 => Kind::Release,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub stream: u16,
    pub payload: Vec<u8>,
}

pub fn encode(kind: Kind, stream: u16, payload: &[u8]) -> Vec<u8> {
    debug_assert!(payload.len() <= MAX_PAYLOAD);
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.push(MAGIC);
    out.push(kind.code());
    out.extend_from_slice(&stream.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// Bytes in, frames out: a transfer may end in the middle of a frame.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

/// The pipe no longer carries frames (a wrong magic byte or a length past the limit).
#[derive(Debug, PartialEq, Eq)]
pub struct Desync;

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole frame, None while more bytes are needed. A frame of a kind this side doesn't know is skipped.
    pub fn pull(&mut self) -> Result<Option<Frame>, Desync> {
        loop {
            if self.buf.len() < HEADER {
                return Ok(None);
            }
            let len = u32::from_le_bytes([self.buf[4], self.buf[5], self.buf[6], self.buf[7]]) as usize;
            if self.buf[0] != MAGIC || len > MAX_PAYLOAD {
                return Err(Desync);
            }
            if self.buf.len() < HEADER + len {
                return Ok(None);
            }
            let kind = Kind::from_code(self.buf[1]);
            let stream = u16::from_le_bytes([self.buf[2], self.buf[3]]);
            let payload = self.buf[HEADER..HEADER + len].to_vec();
            self.buf.drain(..HEADER + len);
            if let Some(kind) = kind {
                return Ok(Some(Frame { kind, stream, payload }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_comes_back_as_it_went_in_even_when_it_arrives_in_pieces() {
        let bytes = encode(Kind::Data, 7, b"hello");
        let mut d = Decoder::default();
        for b in &bytes[..bytes.len() - 1] {
            d.push(&[*b]);
            assert_eq!(d.pull(), Ok(None));
        }
        d.push(&bytes[bytes.len() - 1..]);
        assert_eq!(d.pull(), Ok(Some(Frame { kind: Kind::Data, stream: 7, payload: b"hello".to_vec() })));
        assert_eq!(d.pull(), Ok(None));
    }

    #[test]
    fn two_frames_in_one_transfer_come_out_in_order() {
        let mut bytes = encode(Kind::Open, 1, &8080u16.to_le_bytes());
        bytes.extend(encode(Kind::Close, 1, &[]));
        let mut d = Decoder::default();
        d.push(&bytes);
        assert_eq!(d.pull().unwrap().unwrap().kind, Kind::Open);
        assert_eq!(d.pull().unwrap().unwrap().kind, Kind::Close);
        assert_eq!(d.pull(), Ok(None));
    }

    #[test]
    fn a_wrong_magic_or_an_oversize_length_is_a_desync() {
        let mut d = Decoder::default();
        d.push(&[0u8; HEADER]);
        assert_eq!(d.pull(), Err(Desync));
        let mut d = Decoder::default();
        let mut bytes = encode(Kind::Data, 1, &[]);
        bytes[4..8].copy_from_slice(&(MAX_PAYLOAD as u32 + 1).to_le_bytes());
        d.push(&bytes);
        assert_eq!(d.pull(), Err(Desync));
    }

    #[test]
    fn a_kind_from_a_newer_phone_is_skipped() {
        let mut bytes = encode(Kind::Ping, 0, &[]);
        bytes[1] = 99;
        bytes.extend(encode(Kind::Pong, 0, &[]));
        let mut d = Decoder::default();
        d.push(&bytes);
        assert_eq!(d.pull().unwrap().unwrap().kind, Kind::Pong);
    }

    // docs/accessory.json is also read by the phone's AccessoryFixtureTest.kt
    #[test]
    fn frames_and_names_are_the_shared_ones() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../../../../docs/accessory.json")).unwrap();
        let hex = |v: &serde_json::Value| -> Vec<u8> {
            let s = v.as_str().unwrap();
            (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
        };
        assert_eq!((fixture["batch"].as_u64(), fixture["header"].as_u64()), (Some(BATCH as u64), Some(HEADER as u64)));
        for f in fixture["frames"].as_array().unwrap() {
            let kind = Kind::from_code(f["kind"].as_u64().unwrap() as u8).unwrap();
            let (stream, payload, bytes) = (f["stream"].as_u64().unwrap() as u16, hex(&f["payload"]), hex(&f["bytes"]));
            assert_eq!(encode(kind, stream, &payload), bytes, "{}", f["name"]);
            let mut d = Decoder::default();
            d.push(&bytes);
            assert_eq!(d.pull(), Ok(Some(Frame { kind, stream, payload })), "{}", f["name"]);
        }
        let full = encode(Kind::Data, 1, &vec![7; MAX_PAYLOAD]);
        assert_eq!(full.len(), BATCH);
        for (dev, model) in [(false, &fixture["model"]), (true, &fixture["dev_model"])] {
            let names = crate::aoa::strings(dev, crate::aoa::Purpose::Pair);
            assert_eq!(fixture["manufacturer"], names.manufacturer);
            assert_eq!(*model, names.model);
            assert_eq!(fixture["version"], names.version);
            assert_eq!(fixture["pair_description"], names.description);
        }
    }
}
