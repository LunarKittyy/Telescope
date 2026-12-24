use super::multipart::*;
use std::io::{self, Cursor, Read};

fn jpeg(tag: u8, len: usize) -> Vec<u8> {
    let mut data = vec![0xff, 0xd8];
    data.extend(std::iter::repeat_n(tag, len));
    data.extend([0xff, 0xd9]);
    data
}

fn parts(body: &[u8], boundary: Option<&str>) -> Vec<Vec<u8>> {
    let mut reader = Multipart::new(Cursor::new(body.to_vec()), boundary.map(|b| b.as_bytes().to_vec()));
    let mut out = Vec::new();
    while let Some(part) = reader.next_part().unwrap() {
        out.push(part);
    }
    out
}

fn body(boundary: &str, pictures: &[Vec<u8>], eol: &str, length: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for picture in pictures {
        out.extend(format!("--{boundary}{eol}Content-Type: image/jpeg{eol}").as_bytes());
        if length {
            out.extend(format!("Content-Length: {}{eol}", picture.len()).as_bytes());
        }
        out.extend(eol.as_bytes());
        out.extend(picture);
        out.extend(eol.as_bytes());
    }
    out.extend(format!("--{boundary}--{eol}").as_bytes());
    out
}

#[test]
fn the_boundary_comes_from_the_content_type() {
    assert_eq!(boundary_of("multipart/x-mixed-replace;boundary=frame"), Ok(Some(b"frame".to_vec())));
    assert_eq!(boundary_of("multipart/x-mixed-replace; boundary=\"frame\""), Ok(Some(b"frame".to_vec())));
    assert_eq!(boundary_of("Multipart/X-Mixed-Replace; Boundary=--myboundary"), Ok(Some(b"myboundary".to_vec())));
    assert_eq!(boundary_of("multipart/x-mixed-replace"), Ok(None));
    assert_eq!(boundary_of("image/jpeg"), Err(()));
    assert_eq!(boundary_of("text/html; boundary=x"), Err(()));
    assert_eq!(boundary_of(""), Err(()));
}

#[test]
fn normal_parts_with_lengths_come_out_whole() {
    let pictures = [jpeg(1, 300), jpeg(2, 5000), jpeg(3, 10)];
    assert_eq!(parts(&body("frame", &pictures, "\r\n", true), Some("frame")), pictures);
}

#[test]
fn parts_without_a_length_end_at_the_next_boundary() {
    let pictures = [jpeg(1, 300), jpeg(2, 40_000)];
    assert_eq!(parts(&body("frame", &pictures, "\r\n", false), Some("frame")), pictures);
}

#[test]
fn lf_only_line_ends_are_taken() {
    let pictures = [jpeg(1, 300), jpeg(2, 301)];
    assert_eq!(parts(&body("b", &pictures, "\n", true), Some("b")), pictures);
    assert_eq!(parts(&body("b", &pictures, "\n", false), Some("b")), pictures);
}

#[test]
fn a_boundary_with_or_without_quotes_or_dashes_matches_the_body() {
    let pictures = [jpeg(7, 64)];
    for given in ["frame", "--frame", "\"frame\""] {
        let boundary = boundary_of(&format!("multipart/x-mixed-replace; boundary={given}")).unwrap();
        let mut reader = Multipart::new(Cursor::new(body("frame", &pictures, "\r\n", true)), boundary);
        assert_eq!(reader.next_part().unwrap(), Some(pictures[0].clone()), "{given}");
    }
}

#[test]
fn a_missing_boundary_is_found_from_the_first_delimiter_line() {
    let pictures = [jpeg(1, 100), jpeg(2, 100)];
    assert_eq!(parts(&body("anything", &pictures, "\r\n", true), None), pictures);
}

#[test]
fn a_preamble_and_a_missing_line_break_before_the_picture_are_tolerated() {
    let mut data = b"junk before the first boundary\r\n".to_vec();
    data.extend(b"--b");
    data.extend(jpeg(1, 50));
    data.extend(b"\r\n--b\r\n\r\n");
    data.extend(jpeg(2, 50));
    data.extend(b"\r\n--b--\r\n");
    assert_eq!(parts(&data, Some("b")), [jpeg(1, 50), jpeg(2, 50)]);
}

/// Gives the body in reads of at most `n` bytes.
struct Trickle {
    data: Cursor<Vec<u8>>,
    n: usize,
}

impl Read for Trickle {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = out.len().min(self.n);
        self.data.read(&mut out[..n])
    }
}

#[test]
fn a_part_split_across_many_reads_comes_out_whole() {
    let pictures = [jpeg(1, 3000), jpeg(2, 1)];
    for length in [true, false] {
        for n in [1, 2, 7, 100] {
            let src = Trickle { data: Cursor::new(body("frame", &pictures, "\r\n", length)), n };
            let mut reader = Multipart::new(src, Some(b"frame".to_vec()));
            assert_eq!(reader.next_part().unwrap(), Some(pictures[0].clone()), "length {length}, reads of {n}");
            assert_eq!(reader.next_part().unwrap(), Some(pictures[1].clone()));
            assert_eq!(reader.next_part().unwrap(), None);
        }
    }
}

#[test]
fn a_part_that_announces_a_huge_length_is_refused_without_reading_it() {
    let data = format!("--b\r\nContent-Length: {}\r\n\r\n", MAX_PART + 1).into_bytes();
    let mut reader = Multipart::new(Cursor::new(data), Some(b"b".to_vec()));
    assert!(matches!(reader.next_part(), Err(PartError::Bad(_))));
}

#[test]
fn a_part_with_no_end_is_refused_once_it_passes_the_cap() {
    struct Endless;
    impl Read for Endless {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            out.fill(0x55);
            Ok(out.len())
        }
    }
    let head = Cursor::new(b"--b\r\n\r\n\xff\xd8".to_vec());
    let mut reader = Multipart::new(head.chain(Endless), Some(b"b".to_vec()));
    assert!(matches!(reader.next_part(), Err(PartError::Bad(_))));
}

#[test]
fn endless_junk_or_endless_headers_are_refused() {
    struct Endless(u8);
    impl Read for Endless {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            out.fill(self.0);
            Ok(out.len())
        }
    }
    // No boundary at all in more than a part's worth
    let mut reader = Multipart::new(Endless(b'x'), Some(b"b".to_vec()));
    assert!(matches!(reader.next_part(), Err(PartError::Bad(_))));
    // One header line that never ends
    let mut reader = Multipart::new(Cursor::new(b"--b\r\n".to_vec()).chain(Endless(b'h')), Some(b"b".to_vec()));
    assert!(matches!(reader.next_part(), Err(PartError::Bad(_))));
    // Short header lines forever
    let lines = b"X: y\r\n".repeat(10_000);
    let mut reader = Multipart::new(Cursor::new([b"--b\r\n".to_vec(), lines].concat()), Some(b"b".to_vec()));
    assert!(matches!(reader.next_part(), Err(PartError::Bad(_))));
}

#[test]
fn a_stream_that_stops_mid_picture_ends_without_a_part() {
    let mut data = body("b", &[jpeg(1, 500)], "\r\n", true);
    data.truncate(data.len() - 200);
    assert_eq!(parts(&data, Some("b")), Vec::<Vec<u8>>::new());
}
