//! The parts of a multipart/x-mixed-replace body (an MJPEG camera's stream), read leniently from whatever the camera sends.
//! The bytes come from outside: every size is capped and nothing here trusts a length it was told.

use std::io::{self, Read};

/// The largest picture taken, whether its length was announced or found by scanning for the next boundary.
pub const MAX_PART: usize = 16 * 1024 * 1024;
/// The most a part's headers (and the line after its boundary) may add up to.
pub const MAX_HEAD: usize = 8 * 1024;
const READ: usize = 16 * 1024;

/// Why the next part couldn't be read.
#[derive(Debug)]
pub enum PartError {
    Io(io::Error),
    /// The sender broke a rule (English, for the log).
    Bad(&'static str),
}

/// The boundary from a Content-Type, without the leading dashes, or `Err(())` when it isn't multipart/x-mixed-replace.
/// `Ok(None)` is a multipart type that names no boundary, which the reader finds from the first delimiter line.
#[allow(clippy::result_unit_err)]
pub fn boundary_of(content_type: &str) -> Result<Option<Vec<u8>>, ()> {
    let mut parts = content_type.split(';');
    if !parts.next().is_some_and(|kind| kind.trim().eq_ignore_ascii_case("multipart/x-mixed-replace")) {
        return Err(());
    }
    for param in parts {
        let Some((name, value)) = param.split_once('=') else { continue };
        if name.trim().eq_ignore_ascii_case("boundary") {
            let core = value.trim().trim_matches('"').trim_start_matches('-');
            return Ok((!core.is_empty()).then(|| core.as_bytes().to_vec()));
        }
    }
    Ok(None)
}

pub struct Multipart<R> {
    src: R,
    /// The boundary without its "--", once known.
    boundary: Option<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
    scratch: Vec<u8>,
}

impl<R: Read> Multipart<R> {
    pub fn new(src: R, boundary: Option<Vec<u8>>) -> Self {
        Self { src, boundary, buf: Vec::new(), pos: 0, scratch: vec![0; READ] }
    }

    pub fn source_mut(&mut self) -> &mut R {
        &mut self.src
    }

    fn unread(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    /// Reads more; false at the end of the body.
    fn fill(&mut self) -> Result<bool, PartError> {
        let got = loop {
            match self.src.read(&mut self.scratch) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(PartError::Io(e)),
            }
        };
        self.buf.extend_from_slice(&self.scratch[..got]);
        Ok(got > 0)
    }

    /// The end of the next line from `pos` (the index of its `\n`), reading until there is one.
    fn line_end(&mut self, limit: usize) -> Result<Option<usize>, PartError> {
        let mut from = 0;
        loop {
            if let Some(i) = self.unread()[from..].iter().position(|b| *b == b'\n') {
                return Ok(Some(from + i));
            }
            from = self.unread().len();
            if from > limit {
                return Err(PartError::Bad("a header line is too long"));
            }
            if !self.fill()? {
                return Ok(None);
            }
        }
    }

    /// Moves past the next `--boundary`, skipping whatever lies before it (a preamble, the tail of a part, a stray newline).
    /// False when the body ends first.
    fn skip_to_delimiter(&mut self) -> Result<bool, PartError> {
        let mut skipped = 0;
        loop {
            if self.boundary.is_none() {
                // A multipart type without a boundary: the first line that starts with "--" names it
                let Some(end) = self.line_end(MAX_HEAD)? else { return Ok(false) };
                let line = self.unread()[..end].trim_ascii();
                if line.len() > 2 && line.starts_with(b"--") {
                    self.boundary = Some(line[2..].to_vec());
                    self.pos += end + 1;
                    return Ok(true);
                }
                skipped += end + 1;
                self.pos += end + 1;
                if skipped > MAX_PART {
                    return Err(PartError::Bad("no boundary found"));
                }
                continue;
            }
            let delimiter = self.delimiter();
            if let Some(i) = find(self.unread(), &delimiter, 0) {
                self.pos += i + delimiter.len();
                return Ok(true);
            }
            // Nothing to keep but a start of the delimiter that might be cut off
            let keep = delimiter.len() - 1;
            let drop = self.unread().len().saturating_sub(keep);
            skipped += drop;
            self.pos += drop;
            if skipped > MAX_PART {
                return Err(PartError::Bad("no boundary found"));
            }
            self.compact();
            if !self.fill()? {
                return Ok(false);
            }
        }
    }

    fn delimiter(&self) -> Vec<u8> {
        [b"--".as_slice(), self.boundary.as_deref().unwrap_or_default()].concat()
    }

    fn compact(&mut self) {
        self.buf.drain(..self.pos);
        self.pos = 0;
    }

    /// The next part's bytes, or None at the end of the body (the closing boundary, or the sender stopping).
    pub fn next_part(&mut self) -> Result<Option<Vec<u8>>, PartError> {
        self.compact();
        if !self.skip_to_delimiter()? {
            return Ok(None);
        }
        while self.unread().len() < 2 {
            if !self.fill()? {
                return Ok(None);
            }
        }
        // "--" right after the boundary closes the body
        if self.unread().starts_with(b"--") {
            return Ok(None);
        }
        // Whatever is left on the boundary's line
        if !self.unread().starts_with(&[0xff, 0xd8]) {
            let Some(end) = self.line_end(MAX_HEAD)? else { return Ok(None) };
            if self.unread()[..end].trim_ascii().is_empty() {
                self.pos += end + 1;
            }
        }
        let mut length = None;
        let mut head = 0;
        loop {
            while self.unread().len() < 2 {
                if !self.fill()? {
                    return Ok(None);
                }
            }
            // A part with no headers, or headers without the blank line, goes straight into the picture
            if self.unread().starts_with(&[0xff, 0xd8]) {
                break;
            }
            let Some(end) = self.line_end(MAX_HEAD)? else { return Ok(None) };
            head += end + 1;
            if head > MAX_HEAD {
                return Err(PartError::Bad("the headers are too long"));
            }
            let line = self.unread()[..end].trim_ascii();
            if line.is_empty() {
                self.pos += end + 1;
                break;
            }
            if let Some(colon) = line.iter().position(|b| *b == b':') {
                if line[..colon].trim_ascii().eq_ignore_ascii_case(b"content-length") {
                    length = std::str::from_utf8(&line[colon + 1..]).ok().and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| *n > 0);
                }
            }
            self.pos += end + 1;
        }
        match length {
            Some(n) if n > MAX_PART => Err(PartError::Bad("a picture is larger than Telescope takes")),
            Some(n) => {
                while self.unread().len() < n {
                    if !self.fill()? {
                        return Ok(None);
                    }
                }
                let part = self.unread()[..n].to_vec();
                self.pos += n;
                Ok(Some(part))
            }
            None => self.part_up_to_delimiter(),
        }
    }

    /// With no Content-Length the picture ends where the next boundary starts, less the line break before it.
    fn part_up_to_delimiter(&mut self) -> Result<Option<Vec<u8>>, PartError> {
        let delimiter = self.delimiter();
        let mut from = 0;
        loop {
            if let Some(i) = find(self.unread(), &delimiter, from) {
                let mut part = &self.unread()[..i];
                part = part.strip_suffix(b"\n").unwrap_or(part);
                part = part.strip_suffix(b"\r").unwrap_or(part);
                let part = part.to_vec();
                // The delimiter stays for the next call
                self.pos += i;
                return Ok(Some(part));
            }
            if self.unread().len() > MAX_PART {
                return Err(PartError::Bad("a picture is larger than Telescope takes"));
            }
            from = self.unread().len().saturating_sub(delimiter.len() - 1);
            if !self.fill()? {
                return Ok(None);
            }
        }
    }
}

/// Where `needle` first starts in `hay` at or after `from`.
fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}
