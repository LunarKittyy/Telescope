//! Names people or phones give things (a phone, a preset), as safe display text (session_client.clean_name).

use crate::json::float_repr;
use serde_json::Value;

/// The most characters clean_name keeps.
pub const MAX_NAME_CHARS: usize = 64;

/// Python's str.isspace(): Unicode whitespace plus the separators \x1c to \x1f.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Invisible format characters (a right-to-left override, a zero-width space) that can disguise the text around them.
pub fn is_format_char(c: char) -> bool {
    matches!(c as u32, 0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x8E2 | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E
        | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

/// Format and private-use characters, which Python's isprintable() leaves out (a right-to-left override, say).
fn is_format_or_private(c: char) -> bool {
    is_format_char(c) || matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFF)
}

/// Whether a file stem is a name Windows won't make a file of (con, aux, nul, prn, com1-9, lpt1-9), in any case.
pub fn is_device_name(stem: &str) -> bool {
    let up = stem.to_ascii_uppercase();
    matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|p| up.strip_prefix(p).is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9'])))
}

/// A name as safe display text: no control characters, no < or > (a label would draw it as HTML), runs of white space
/// as one space, capped at MAX_NAME_CHARS.
pub fn clean_name(raw: &str) -> String {
    let text: String = raw
        .chars()
        .filter(|&c| (is_space(c) || !(c.is_control() || is_format_or_private(c))) && c != '<' && c != '>')
        .map(|c| if is_space(c) { ' ' } else { c })
        .collect();
    text.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ").chars().take(MAX_NAME_CHARS).collect()
}

/// Titles programs and cameras send when nobody gave them one, in lower case.
const PLACEHOLDERS: [&str; 38] = [
    "unnamed", "no name", "noname", "untitled", "unknown", "default", "none", "null", "(null)", "n/a", "test", "title", "name", "device", "stream", "live",
    "live stream", "video", "camera", "ipcam", "ip camera", "ipcamera", "webcam", "session", "media", "media presentation", "media server", "rtsp", "rtsp session",
    "rtsp stream", "rtmp stream", "srt stream", "h264", "h.264", "h264 video", "sdp", "onvif", "localhost",
];
/// Parts of the titles streaming libraries fill in themselves, in lower case.
const FILLED_IN: [&str; 11] = ["streamed by", "streamed with", "live555", "lavf", "libav", "ffmpeg", "gstreamer", "rtsp server", "rtsp-server", "service01", "://"];

/// A name a device or program gave itself, as safe display text. None for a placeholder, a bare number or a whole address.
pub fn given_name(raw: &str) -> Option<String> {
    let name = clean_name(raw);
    let plain = name.to_lowercase();
    let says_something = name.chars().filter(|c| c.is_alphabetic()).count() >= 2;
    let filled_in = PLACEHOLDERS.contains(&plain.as_str()) || FILLED_IN.iter().any(|part| plain.contains(part));
    (says_something && !filled_in && plain.parse::<std::net::IpAddr>().is_err()).then_some(name)
}

/// Endings a home network puts after a device's own name.
const HOME_ENDINGS: [&str; 9] = [".local", ".lan", ".home", ".home.arpa", ".internal", ".localdomain", ".fritz.box", ".box", ".ts.net"];

/// The name in a host name ("shed-pi" of "shed-pi.local"). None for an IP address, this computer's loopback or a made up id.
pub fn host_name(host: &str) -> Option<String> {
    let host = clean_name(host.trim_end_matches('.'));
    let plain = host.to_ascii_lowercase();
    let at_home = HOME_ENDINGS.iter().any(|end| plain.ends_with(end));
    let name = if at_home { host.split('.').next().unwrap_or_default() } else { &host };
    // Devices that hide who they are answer to a UUID, and Android to "android-" with an id
    let id = name.strip_prefix("android-").unwrap_or(name);
    let made_up = id.len() >= 12 && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') && id.contains(|c: char| c.is_ascii_digit());
    let says_something = name.contains(|c: char| c.is_alphabetic()) && plain != "localhost" && name.parse::<std::net::IpAddr>().is_err();
    (says_something && !made_up).then(|| name.to_string())
}

/// What to put after `name` when that's taken: the first of `hints` that makes a free name, else a number. "" when it's free as it is.
pub fn tag_for(name: &str, hints: &[String], taken: impl Fn(&str) -> bool) -> String {
    let numbers = (2..).map(|n: u32| n.to_string());
    std::iter::once(String::new()).chain(hints.iter().filter(|h| !h.is_empty()).cloned()).chain(numbers)
        .find(|tag| !taken(&with_tag(name, tag))).unwrap_or_default()
}

/// "name (tag)", or the name alone without a tag.
pub fn with_tag(name: &str, tag: &str) -> String {
    if tag.is_empty() { name.to_string() } else { format!("{name} ({tag})") }
}

/// What a line edit with setMaxLength keeps when new, its text after an edit, is over the cap: only what the edit put in
/// is cut, from its end. old is its text before.
pub fn fit_to_cap(old: &str, new: &str, cap: usize) -> String {
    let (old, new): (Vec<char>, Vec<char>) = (old.chars().collect(), new.chars().collect());
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - start;
    let end = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    let put_in = &new[start..new.len() - end];
    let keeps = cap.saturating_sub(start + end).min(put_in.len());
    new[..start].iter().chain(&put_in[..keeps]).chain(&new[new.len() - end..]).collect()
}

/// str(value) as Python writes it for what a settings file can hold, for the fields it reads with str().
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string(),
            (None, Some(u)) => u.to_string(),
            _ => float_repr(n.as_f64().unwrap_or(0.0)),
        },
        // A list or a dict prints with Python's own quoting, which no name in a real settings file has
        other => other.to_string(),
    }
}

/// A whole number typed into a box, for a value that's about to be held to its limits: None for anything else. More digits
/// than an i64 holds come back as the largest or smallest one, so a huge number still ends at the limit.
pub fn whole_number(text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let negative = text.starts_with('-');
    Some(text.trim_start_matches('+').parse::<i64>().unwrap_or(if negative { i64::MIN } else { i64::MAX }))
}

/// Makes an empty file in `folder` under the first of `name(1)`, `name(2)` and so on that is free, so nothing saving at the same time can take it too.
pub fn reserve_file(folder: &std::path::Path, name: impl Fn(u32) -> String) -> std::io::Result<std::path::PathBuf> {
    let mut denied = 0;
    for n in 1..1000 {
        let path = folder.join(name(n));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // Windows also says this about a name whose file is being replaced right then; a folder that can't be written says it for every name
            Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied && denied < 20 => denied += 1,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free name"))
}

/// `stem.ext`, or `stem` alone for an empty extension.
pub fn with_ext(stem: &str, ext: &str) -> String {
    if ext.is_empty() { stem.to_string() } else { format!("{stem}.{ext}") }
}

/// The first of `stem`, `stem (2)`, `stem (3)` and so on that none of the files `stem.ext` (or their `.part`) is there under yet, so the
/// files of one photo (a RAW and its JPEG) can all take the same one.
pub fn free_stem(folder: &std::path::Path, stem: &str, exts: &[&str]) -> String {
    let taken = |s: &str| exts.iter().any(|ext| {
        let name = with_ext(s, ext);
        folder.join(&name).exists() || folder.join(format!("{name}.part")).exists()
    });
    let mut using = stem.to_string();
    let mut n = 2;
    while taken(&using) && n < 1000 {
        using = format!("{stem} ({n})");
        n += 1;
    }
    using
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_files_of_one_photo_get_a_stem_none_of_them_has_taken() {
        use super::{free_stem, reserve_file};
        let dir = crate::testing::scratch_dir("names-stem");
        assert_eq!(free_stem(&dir, "IMG_1", &["jpg", "dng"]), "IMG_1");
        std::fs::write(dir.join("IMG_1.jpg"), b"x").unwrap();
        assert_eq!(free_stem(&dir, "IMG_1", &["jpg", "dng"]), "IMG_1 (2)");
        assert_eq!(free_stem(&dir, "IMG_1", &["dng"]), "IMG_1", "a file of another kind doesn't count");
        std::fs::write(dir.join("IMG_1 (2).dng.part"), b"x").unwrap();
        assert_eq!(free_stem(&dir, "IMG_1", &["jpg", "dng"]), "IMG_1 (3)");
        assert_eq!(free_stem(&dir, "notes", &[""]), "notes");
        std::fs::write(dir.join("notes"), b"x").unwrap();
        assert_eq!(free_stem(&dir, "notes", &[""]), "notes (2)");
        let (a, b) = (reserve_file(&dir, |n| format!("a_{n}.png")).unwrap(), reserve_file(&dir, |n| format!("a_{n}.png")).unwrap());
        assert_eq!((a.file_name().unwrap(), b.file_name().unwrap()), ("a_1.png".as_ref(), "a_2.png".as_ref()));
    }

    #[test]
    fn a_typed_whole_number() {
        use super::whole_number;
        assert_eq!(whole_number(" 12 "), Some(12));
        assert_eq!(whole_number("+6"), Some(6));
        assert_eq!(whole_number("-30"), Some(-30));
        assert_eq!(whole_number("99999999999999999999999"), Some(i64::MAX));
        assert_eq!(whole_number("-99999999999999999999999"), Some(i64::MIN));
        for bad in ["", " ", "-", "+", "abc", "1.5", "1e3", "NaN", "12 px"] {
            assert_eq!(whole_number(bad), None, "{bad}");
        }
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn names_are_cleaned_into_plain_display_text() {
        assert_eq!(clean_name("Sam's Pixel"), "Sam's Pixel");
        assert_eq!(clean_name("  <b>Pixel\n8</b> "), "bPixel 8/b");
        assert_eq!(clean_name("<b>Your bank</b>\n\x07phone"), "bYour bank/b phone");
        assert_eq!(clean_name(&"x".repeat(500)).chars().count(), MAX_NAME_CHARS);
        assert_eq!(clean_name("  \t "), "");
        assert_eq!(clean_name("a\u{202e}b\u{1c}c"), "ab c");
        assert_eq!(clean_name("Des\x00k\n<b>"), "Desk b");
    }

    #[test]
    fn a_given_name_is_one_somebody_chose() {
        for (raw, name) in [("Porch", "Porch"), (" Front  door\n", "Front door"), ("<b>Bar\u{202e}n</b>", "bBarn/b"), ("Kamera w ogrodzie", "Kamera w ogrodzie"), ("玄関", "玄関"), ("Live from the shed", "Live from the shed")] {
            assert_eq!(given_name(raw).as_deref(), Some(name), "{raw}");
        }
        for junk in ["", " ", "-", "0", "1234", "K", "Unnamed", "No Name", "Media Presentation", "RTSP Session", "Session streamed by \"preview\"", "Session streamed with GStreamer",
                     "Service01", "Lavf61.7.100", "rtsp://admin:secret@192.0.2.20/x", "192.0.2.20", "\u{202e}\u{7}"] {
            assert_eq!(given_name(junk), None, "{junk}");
        }
        assert_eq!(given_name(&"ab".repeat(500)).unwrap().chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn a_host_name_gives_the_devices_own_part() {
        for (host, name) in [("shed-pi.local", "shed-pi"), ("Studio-Mac.local.", "Studio-Mac"), ("porch.lan", "porch"), ("cam.fritz.box", "cam"), ("desk.tail123.ts.net", "desk"),
                             ("cams.example.com", "cams.example.com"), ("nas", "nas")] {
            assert_eq!(host_name(host).as_deref(), Some(name), "{host}");
        }
        for nothing in ["", "192.0.2.20", "fe80::1", "localhost", "3f2b8c1e-52aa-4d0c-9d3f-0a1b2c3d4e5f.local", "android-1f2e3d4c5b6a.lan", "\u{202e}.local"] {
            assert_eq!(host_name(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn two_of_one_name_are_told_apart_by_a_hint_before_a_number() {
        let named = |hints: &[&str], there: &[&str]| {
            let hints: Vec<String> = hints.iter().map(|h| h.to_string()).collect();
            with_tag("Cam", &tag_for("Cam", &hints, |n| there.contains(&n)))
        };
        assert_eq!(named(&["garage"], &["Other"]), "Cam");
        assert_eq!(named(&["", "garage", "8555"], &["Cam"]), "Cam (garage)");
        assert_eq!(named(&["garage", "8555"], &["Cam", "Cam (garage)"]), "Cam (8555)");
        assert_eq!(named(&["garage"], &["Cam", "Cam (garage)", "Cam (2)"]), "Cam (3)");
    }

    #[test]
    fn a_paste_over_the_cap_is_cut_where_it_went_in() {
        assert_eq!(fit_to_cap("ab", "abcdefgh", 5), "abcde");
        assert_eq!(fit_to_cap("ab", "a12345678b", 5), "a123b", "the text after the cursor stays");
        assert_eq!(fit_to_cap("abcd", "a12345678d", 5), "a123d", "a selection goes first");
        assert_eq!(fit_to_cap("abcde", "abxxcde", 5), "abcde", "no room: nothing goes in");
        assert_eq!(fit_to_cap("aaa", "aaaaaaaa", 5), "aaaaa");
        assert_eq!(fit_to_cap("éé", "éééééééé", 5), "ééééé", "characters, not bytes");
    }

    #[test]
    fn what_a_settings_file_holds_prints_as_python_prints_it() {
        assert_eq!(py_str(&json!("a")), "a");
        assert_eq!(py_str(&json!(null)), "None");
        assert_eq!(py_str(&json!(true)), "True");
        assert_eq!(py_str(&json!(5)), "5");
        assert_eq!(py_str(&json!(1.5)), "1.5");
        assert_eq!(py_str(&json!(1e20)), "1e+20");
    }
}
