//! What an HLS playlist (.m3u8, RFC 8216 and its low-latency additions) says, as far as playing its live end needs. It comes from a
//! stranger, so its numbers are checked and what isn't understood is skipped.

use super::client::HttpError;
use std::collections::HashMap;
use std::sync::Arc;

/// The longest part taken at its word, in seconds.
const MAX_DURATION: f64 = 60.0;
/// The highest segment number taken, far from where counting on would overflow.
const MAX_NUMBER: u64 = 1 << 53;
/// The most parts and qualities kept of one playlist.
const MAX_ENTRIES: usize = 50_000;

#[derive(Debug, PartialEq)]
pub enum Playlist {
    /// The same stream in several qualities.
    Master(Vec<Variant>),
    Media(Media),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Variant {
    pub uri: String,
    pub bandwidth: u64,
    pub size: Option<(u32, u32)>,
    /// CODECS as written, "" when left out.
    pub codecs: String,
    /// The playlist its sound comes in, when that isn't in the parts with the picture.
    pub sound: Option<Arc<str>>,
}

/// Something to download: all of an address or a stretch of bytes from it (the first and how many).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bytes {
    pub uri: String,
    pub range: Option<(u64, u64)>,
}

/// A piece of a segment, listed before the segment is done (low latency).
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub bytes: Bytes,
    pub duration: f64,
    /// It starts with a keyframe.
    pub independent: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Segment {
    /// None while only its first parts are there.
    pub bytes: Option<Bytes>,
    pub duration: f64,
    pub parts: Vec<Part>,
    /// What goes in front of it (fMP4's header), one for many segments; None for MPEG-TS.
    pub map: Option<Arc<Bytes>>,
    /// How many times the timestamps started over before it.
    pub round: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    /// The longest a segment is, in seconds.
    pub target: f64,
    /// The longest a part is, with low latency.
    pub part_target: Option<f64>,
    /// The server answers a request for what isn't there yet once it is.
    pub blocks: bool,
    /// The number of the first segment.
    pub first: u64,
    pub segments: Vec<Segment>,
    pub ended: bool,
    pub encrypted: bool,
}

/// The names and values after a tag, quotes taken off.
fn attributes(text: &str) -> Vec<(&str, &str)> {
    let (mut out, mut rest) = (Vec::new(), text);
    while let Some((name, after)) = rest.split_once('=') {
        let (value, tail) = match after.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => after.split_at(after.find(',').unwrap_or(after.len())),
        };
        out.push((name.trim_matches([',', ' ']), value));
        rest = tail;
    }
    out
}

fn attribute<'a>(all: &[(&'a str, &'a str)], name: &str) -> Option<&'a str> {
    all.iter().find(|(n, _)| *n == name).map(|(_, value)| *value)
}

fn seconds(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|s| (0.0..=MAX_DURATION).contains(s))
}

/// A `length[@offset]`; `next` is where the last stretch of the same address ended.
fn byte_range(text: &str, next: u64) -> Option<(u64, u64)> {
    let (length, from) = match text.split_once('@') {
        Some((length, from)) => (length, from.trim().parse().ok()?),
        None => (text, next),
    };
    let length = length.trim().parse().ok().filter(|n| *n > 0)?;
    from.checked_add(length)?;
    Some((from, length))
}

impl Playlist {
    /// Whether the start of an answer is a playlist's.
    pub fn starts(data: &[u8]) -> bool {
        data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data).trim_ascii_start().starts_with(b"#EXTM3U")
    }

    pub fn read(text: &str) -> Result<Playlist, HttpError> {
        if text.contains("#EXT-X-STREAM-INF") {
            return Ok(Playlist::Master(read_master(text)));
        }
        read_media(text).map(Playlist::Media)
    }
}

fn read_master(text: &str) -> Vec<Variant> {
    // Each group's address and whether it's the default one. All the variants of a group share it
    let mut sounds: HashMap<&str, (Arc<str>, bool)> = HashMap::new();
    let mut found: Vec<(Variant, Option<&str>)> = Vec::new();
    let mut waiting: Option<(Variant, Option<&str>)> = None;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
            let all = attributes(rest);
            if let (Some("AUDIO"), Some(group), Some(uri)) = (attribute(&all, "TYPE"), attribute(&all, "GROUP-ID"), attribute(&all, "URI")) {
                let default = attribute(&all, "DEFAULT") == Some("YES");
                if sounds.get(group).is_none_or(|(_, before)| default && !before) {
                    sounds.insert(group, (uri.into(), default));
                }
            }
        } else if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let all = attributes(rest);
            let size = attribute(&all, "RESOLUTION").and_then(|r| r.split_once(['x', 'X'])).and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            let bandwidth = attribute(&all, "BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0);
            waiting = Some((Variant { bandwidth, size, codecs: attribute(&all, "CODECS").unwrap_or("").into(), ..Variant::default() }, attribute(&all, "AUDIO")));
        } else if !line.starts_with('#') {
            if let Some((variant, group)) = waiting.take().filter(|_| found.len() < MAX_ENTRIES) {
                found.push((Variant { uri: line.into(), ..variant }, group));
            }
        }
    }
    found.into_iter().map(|(variant, group)| {
        Variant { sound: group.and_then(|group| sounds.get(group)).map(|(uri, _)| uri.clone()), ..variant }
    }).collect()
}

fn read_media(text: &str) -> Result<Media, HttpError> {
    let mut media = Media::default();
    let mut open = Segment::default();
    let (mut map, mut round) = (None, 0u32);
    let mut range: Option<&str> = None;
    // Where the last stretch of bytes ended, for the next one that doesn't say
    let mut last_end = 0;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let Some(tag) = line.strip_prefix('#') else {
            let bytes = Bytes { uri: line.into(), range: range.take().and_then(|r| byte_range(r, last_end)) };
            last_end = bytes.range.map_or(0, |(from, length)| from + length);
            media.segments.push(Segment { bytes: Some(bytes), map: map.clone(), round, ..std::mem::take(&mut open) });
            if media.segments.len() > MAX_ENTRIES {
                return Err(HttpError::Unreachable("the playlist is too long".into()));
            }
            continue;
        };
        let (name, value) = tag.split_once(':').unwrap_or((tag, ""));
        match name {
            "EXTINF" => open.duration = seconds(value.split(',').next().unwrap_or("")).unwrap_or(0.0),
            "EXT-X-TARGETDURATION" => media.target = seconds(value).unwrap_or(0.0),
            "EXT-X-MEDIA-SEQUENCE" => media.first = value.trim().parse().ok().filter(|n| *n < MAX_NUMBER).unwrap_or(0),
            "EXT-X-DISCONTINUITY-SEQUENCE" => round = value.trim().parse().unwrap_or(0),
            "EXT-X-DISCONTINUITY" => round = round.wrapping_add(1),
            "EXT-X-ENDLIST" => media.ended = true,
            "EXT-X-PLAYLIST-TYPE" => media.ended |= value.trim() == "VOD",
            "EXT-X-BYTERANGE" => range = Some(value),
            "EXT-X-KEY" => media.encrypted |= attribute(&attributes(value), "METHOD").is_some_and(|m| m != "NONE"),
            "EXT-X-SERVER-CONTROL" => media.blocks = attribute(&attributes(value), "CAN-BLOCK-RELOAD") == Some("YES"),
            "EXT-X-PART-INF" => media.part_target = attribute(&attributes(value), "PART-TARGET").and_then(seconds).filter(|s| *s > 0.0),
            "EXT-X-MAP" => {
                let all = attributes(value);
                map = attribute(&all, "URI").map(|uri| Arc::new(Bytes { uri: uri.into(), range: attribute(&all, "BYTERANGE").and_then(|r| byte_range(r, 0)) }));
            }
            "EXT-X-PART" if open.parts.len() < MAX_ENTRIES => {
                let all = attributes(value);
                if let (Some(uri), Some(duration)) = (attribute(&all, "URI"), attribute(&all, "DURATION").and_then(seconds)) {
                    let before = open.parts.last().and_then(|p| p.bytes.range).map_or(0, |(from, length)| from + length);
                    let bytes = Bytes { uri: uri.into(), range: attribute(&all, "BYTERANGE").and_then(|r| byte_range(r, before)) };
                    open.parts.push(Part { bytes, duration, independent: attribute(&all, "INDEPENDENT") == Some("YES") });
                }
            }
            _ => {}
        }
    }
    if !open.parts.is_empty() {
        media.segments.push(Segment { map, round, ..open });
    }
    if media.part_target.is_none() {
        // Parts of a playlist that doesn't say how long they are can't be waited for
        media.segments.iter_mut().for_each(|s| s.parts.clear());
        media.segments.retain(|s| s.bytes.is_some());
    }
    if media.target <= 0.0 {
        media.target = media.segments.iter().map(|s| s.duration).fold(1.0, f64::max);
    }
    Ok(media)
}

/// Whether CODECS names H.264. Left out, it may be.
fn is_h264(codecs: &str) -> bool {
    codecs.is_empty() || codecs.split(',').any(|c| matches!(c.trim().get(..4), Some("avc1" | "avc3")))
}

/// Whether CODECS names H.265 with 8 bits, which is its profile 1.
fn is_h265(codecs: &str) -> bool {
    codecs.split(',').any(|c| {
        let mut parts = c.trim().split('.');
        matches!(parts.next(), Some("hvc1" | "hev1")) && parts.next().is_none_or(|profile| profile.trim_start_matches(['A', 'B', 'C']) == "1")
    })
}

/// The picture format in CODECS that can't be read, by the name people know.
fn other_codec(codecs: &str) -> Option<&'static str> {
    codecs.split(',').find_map(|c| match c.trim().get(..4)? {
        "hvc1" | "hev1" | "dvh1" | "dvhe" => Some("H.265 with 10 bits"),
        "vp09" => Some("VP9"),
        "av01" => Some("AV1"),
        _ => None,
    })
}

/// The quality for a picture of `wanted` size: the smallest that covers it, else the largest there is, and of one size the best.
/// `below` leaves out this bandwidth and what's above it, for a connection too slow for the last pick.
pub fn pick(variants: &[Variant], wanted: (u32, u32), below: Option<u64>) -> Result<&Variant, HttpError> {
    let area = |v: &Variant| v.size.map_or(0, |(w, h)| u64::from(w) * u64::from(h));
    // Long side against long side, for a camera held upright
    let covers = |v: &Variant| v.size.is_some_and(|(w, h)| w.max(h) >= wanted.0.max(wanted.1) && w.min(h) >= wanted.0.min(wanted.1));
    let allowed = || variants.iter().filter(|v| v.size.is_none_or(|(w, h)| telescope_core::h264::check_size(w.into(), h.into()).is_ok()));
    // Every computer decodes H.264 with the least work, so H.265 is only for a stream that has nothing else
    let plays = if allowed().any(|v| is_h264(&v.codecs)) { is_h264 } else { is_h265 };
    let playable = || allowed().filter(|v| plays(&v.codecs));
    // Sound alone is listed among them too, with no size where the others have one
    let sized = playable().any(|v| v.size.is_some());
    let fits = |v: &&Variant| (v.size.is_some() || !sized) && below.is_none_or(|b| v.bandwidth < b);
    let smallest = playable().filter(fits).filter(|v| covers(v)).min_by_key(|v| (area(v), std::cmp::Reverse(v.bandwidth)));
    smallest.or_else(|| playable().filter(fits).max_by_key(|v| (area(v), v.bandwidth))).ok_or_else(|| {
        let other = variants.iter().find_map(|v| other_codec(&v.codecs));
        other.map_or(HttpError::NotVideo(String::new()), |codec| HttpError::Codec(codec.into()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(text: &str) -> Media {
        match Playlist::read(text).unwrap() {
            Playlist::Media(media) => media,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_playlist_gives_its_segments_with_their_headers_and_breaks() {
        let m = media("#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-DISCONTINUITY-SEQUENCE:2\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"700@0\"\n#EXTINF:3.96,live, really\nall.mp4\r\n\n#EXT-X-BYTERANGE:50@100\n#EXTINF:4\nall.mp4\n#EXT-X-DISCONTINUITY\n#EXT-X-BYTERANGE:60\n#EXTINF:4,\nall.mp4\n");
        assert_eq!((m.first, m.target, m.ended, m.encrypted, m.segments.len()), (7, 4.0, false, false, 3));
        assert_eq!(m.segments[0].map.as_deref(), Some(&Bytes { uri: "init.mp4".into(), range: Some((0, 700)) }));
        assert_eq!(m.segments.iter().map(|s| s.round).collect::<Vec<_>>(), [2, 2, 3]);
        assert_eq!(m.segments.iter().map(|s| s.bytes.as_ref().unwrap().range).collect::<Vec<_>>(), [None, Some((100, 50)), Some((150, 60))]);
        assert!(media("#EXTM3U\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST").ended);
        assert!(media("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:4,\na.ts").encrypted);
        assert!(!media("#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\na.ts").encrypted);
    }

    #[test]
    fn the_parts_of_a_low_latency_playlist_come_with_the_segment_still_being_made() {
        let m = media("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=0.5\n#EXT-X-PART-INF:PART-TARGET=0.2\n#EXT-X-MEDIA-SEQUENCE:3\n#EXTINF:1,\ns3.mp4\n#EXT-X-PART:DURATION=0.2,URI=\"p1.mp4\",INDEPENDENT=YES\n#EXT-X-PART:DURATION=0.2,URI=\"p2.mp4\"\n#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"p3.mp4\"\n");
        assert!(m.blocks && m.part_target == Some(0.2));
        assert_eq!(m.segments.len(), 2);
        let open = &m.segments[1];
        assert!(open.bytes.is_none() && open.parts.len() == 2 && open.parts[0].independent && !open.parts[1].independent);
    }

    #[test]
    fn numbers_that_make_no_sense_do_no_harm() {
        let m = media("#EXTM3U\n#EXT-X-TARGETDURATION:-5\n#EXT-X-MEDIA-SEQUENCE:99999999999999999999999\n#EXT-X-BYTERANGE:18446744073709551615@18446744073709551615\n#EXTINF:1e300,\na.ts\n#EXTINF:nan,\nb.ts\n#EXT-X-PART:DURATION=0.2,URI=\"p\"\n");
        assert_eq!((m.first, m.target, m.segments.len()), (0, 1.0, 2));
        assert!(m.segments.iter().all(|s| s.duration == 0.0 && s.bytes.as_ref().unwrap().range.is_none()));
        assert_eq!(media("").segments.len(), 0);
    }

    #[test]
    fn a_playlist_takes_no_more_memory_than_it_is_long() {
        let resident = || std::fs::read_to_string("/proc/self/statm").ok().map(|text| text.split(' ').nth(1).unwrap().parse::<usize>().unwrap() * 4096);
        let before = resident();
        let long = "x".repeat(1_000_000);
        // Each of these is over a gigabyte with a copy of the long address for every entry
        let segments = media(&format!("#EXTM3U\n#EXT-X-MAP:URI=\"{long}\"\n{}", "a\n".repeat(1500)));
        let Ok(Playlist::Master(variants)) = Playlist::read(&format!("#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"{long}\"\n{}", "#EXT-X-STREAM-INF:AUDIO=\"a\"\na\n".repeat(1500))) else { panic!() };
        let grown = resident().zip(before).map(|(now, before)| now.saturating_sub(before));
        assert_eq!((segments.segments.len(), variants.len()), (1500, 1500));
        assert!(grown.is_none_or(|grown| grown < 200_000_000), "{grown:?}");
    }

    #[test]
    fn many_groups_of_sound_are_no_work() {
        let sounds: String = (0..60_000).map(|n| format!("#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"{n}\",URI=\"s\"\n")).collect();
        let text = format!("#EXTM3U\n{sounds}{}", "#EXT-X-STREAM-INF:AUDIO=\"59999\"\na\n".repeat(40_000));
        let began = std::time::Instant::now();
        let Ok(Playlist::Master(variants)) = Playlist::read(&text) else { panic!() };
        assert!(variants.iter().all(|v| v.sound.as_deref() == Some("s")));
        assert!(began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());
    }

    fn picked(text: &str, wanted: (u32, u32), below: Option<u64>) -> Result<String, HttpError> {
        let Ok(Playlist::Master(variants)) = Playlist::read(text) else { panic!("not a master playlist") };
        pick(&variants, wanted, below).map(|v| v.uri.clone())
    }

    #[test]
    fn the_quality_is_the_smallest_that_covers_the_picture() {
        let text = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.2\"\nsound\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\n360\n#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1280x720,CODECS=\"avc1.64001f,mp4a.40.2\"\n720\n\
                    #EXT-X-STREAM-INF:BANDWIDTH=4500000,RESOLUTION=1280x720\n720p60\n#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1920x1080\n1080\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080,CODECS=\"hvc1.1.6.L120\"\nh265\n#EXT-X-STREAM-INF:BANDWIDTH=60000000,RESOLUTION=7680x4320\n8k\n";
        for (wanted, below, want) in [((1280, 720), None, "720p60"), ((1920, 1080), None, "1080"), ((3840, 2160), None, "1080"), ((800, 600), None, "720p60"), ((640, 360), None, "360"), ((1920, 1080), Some(6_000_000), "720p60"), ((1920, 1080), Some(3_000_000), "360")] {
            assert_eq!(picked(text, wanted, below).unwrap(), want, "{wanted:?} {below:?}");
        }
        assert!(picked(text, (640, 360), Some(800_000)).is_err());
        let only = |codec: &str| picked(&format!("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,CODECS=\"{codec},mp4a.40.2\"\nx\n"), (1920, 1080), None);
        assert_eq!(only("hvc1.1.6.L120").unwrap(), "x");
        assert_eq!(only("hev1.A1.6.L120").unwrap(), "x");
        assert_eq!(only("hvc1.2.4.L120"), Err(HttpError::Codec("H.265 with 10 bits".into())));
        assert_eq!(only("av01.0.08M.08"), Err(HttpError::Codec("AV1".into())));
        // Without sizes the best is taken
        assert_eq!(picked("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\na\n#EXT-X-STREAM-INF:BANDWIDTH=2\nb\n", (1920, 1080), None).unwrap(), "b");
    }

    #[test]
    fn a_quality_brings_the_playlist_of_its_sound() {
        let text = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"other\",URI=\"other.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"main\",DEFAULT=YES,URI=\"main.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1,AUDIO=\"a\"\nv.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2,AUDIO=\"b\"\nw.m3u8\n";
        let Ok(Playlist::Master(variants)) = Playlist::read(text) else { panic!() };
        assert_eq!(variants.iter().map(|v| v.sound.as_deref()).collect::<Vec<_>>(), [Some("main.m3u8"), None]);
    }
}
