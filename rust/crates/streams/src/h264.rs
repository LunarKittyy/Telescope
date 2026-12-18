//! Checks on the Annex B H.264 that sources hand the decoder.

/// An access unit delimiter. The decoder gives a picture once the next unit starts, and this after a picture starts it right away.
pub(crate) const DELIMITER: [u8; 6] = [0, 0, 0, 1, 0x09, 0xf0];

pub(crate) fn check_access_unit(data: &[u8]) -> Result<bool, String> {
    let mut picture = Picture::default();
    for nal in annex_b(data)? {
        let header = *nal.first().ok_or("empty H.264 NAL unit")?;
        if header & 0x80 != 0 {
            return Err("invalid H.264 NAL header".into());
        }
        let kind = header & 0x1f;
        match kind {
            7 => check_sps(&nal[1..])?,
            1..=12 => {}
            _ => return Err(format!("unsupported H.264 NAL type {kind}")),
        }
        picture.see(kind);
    }
    if !picture.has_slice {
        return Err("H.264 access unit has no picture".into());
    }
    Ok(picture.self_contained_idr)
}

pub(crate) fn self_contained_idr(data: &[u8]) -> bool {
    let Ok(units) = annex_b(data) else { return false };
    let mut picture = Picture::default();
    for nal in units {
        if let Some(header) = nal.first() {
            picture.see(header & 0x1f);
        }
    }
    picture.self_contained_idr
}

#[derive(Default)]
struct Picture {
    has_sps: bool,
    has_pps: bool,
    has_slice: bool,
    self_contained_idr: bool,
}

impl Picture {
    fn see(&mut self, kind: u8) {
        match kind {
            7 => self.has_sps = true,
            8 => self.has_pps = true,
            1..=5 => {
                if !self.has_slice {
                    self.self_contained_idr = kind == 5 && self.has_sps && self.has_pps;
                }
                self.has_slice = true;
            }
            _ => {}
        }
    }
}

fn annex_b(data: &[u8]) -> Result<impl Iterator<Item = &[u8]>, String> {
    let mut starts = data.windows(3).enumerate()
        .filter_map(|(i, bytes)| (bytes == [0, 0, 1]).then_some(i));
    let first = starts.next().ok_or("expected an Annex B access unit")?;
    if data[..first].iter().any(|&byte| byte != 0) {
        return Err("invalid bytes before H.264 start code".into());
    }
    let mut next = Some(first);
    Ok(std::iter::from_fn(move || {
        let start = next?;
        next = starts.next();
        let end = next.unwrap_or(data.len());
        // Overlapping start codes cannot occur for the three-byte prefix.
        Some(&data[start + 3..end])
    }))
}

pub(crate) fn check_sps(escaped: &[u8]) -> Result<(), String> {
    let (width, height) = coded_size(escaped).ok_or("invalid or unsupported H.264 SPS")?;
    if !valid_dimensions(width, height) {
        return Err(format!("H.264 SPS coded dimensions exceed the limit ({width}x{height})"));
    }
    Ok(())
}

pub(crate) fn valid_dimensions(width: u64, height: u64) -> bool {
    (1..=4096).contains(&width) && (1..=4096).contains(&height) && width * height <= 4096 * 2304
}

fn coded_size(escaped: &[u8]) -> Option<(u64, u64)> {
    let mut bits = Bits::new(escaped);
    let profile = bits.read(8)?;
    bits.read(16)?;
    bits.ue()?;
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
            if bits.ue()? != 0 || bits.ue()? != 0 {
                return None;
            }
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
        0 => { bits.ue()?; }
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
    Some((width, height * (2 - frame_only)))
}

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
        Some((1 << zeros) - 1 + self.read(zeros)?)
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
