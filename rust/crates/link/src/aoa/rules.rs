//! Whether a udev rule lets this user open a phone in accessory mode. Asked before switching one: a phone switched by a program
//! that can't open it afterwards stays that way until it's unplugged, out of adb's reach too.

use std::path::Path;
use telescope_core::output::USB_RULE_PATH;

const RULE_DIRS: [&str; 4] = ["/etc/udev/rules.d", "/run/udev/rules.d", "/usr/local/lib/udev/rules.d", "/usr/lib/udev/rules.d"];

/// Telescope's own rule, running as root, or somebody else's rule that does the same.
pub fn accessory_allowed() -> bool {
    // SAFETY: geteuid takes nothing and can't fail
    Path::new(USB_RULE_PATH).exists() || unsafe { libc::geteuid() } == 0 || RULE_DIRS.iter().any(|dir| dir_allows(Path::new(dir)))
}

fn dir_allows(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    entries.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        name.ends_with(".rules") && std::fs::read_to_string(entry.path()).is_ok_and(|text| text.lines().any(|line| line_allows(&name, line)))
    })
}

/// One rule line that by itself gives the person at this computer both accessory ids.
fn line_allows(file: &str, line: &str) -> bool {
    let line = line.trim();
    if line.starts_with('#') {
        return false;
    }
    let (mut vendor, mut products, mut grants) = (false, true, false);
    for part in line.split(',') {
        let Some((key, value)) = part.split_once('"') else { continue };
        let value = value.trim_end().trim_end_matches('"');
        let key = key.trim_end();
        let name = key.trim_end_matches(['=', '!', '+', ':', '-']).trim();
        let op = &key[key.trim_end_matches(['=', '!', '+', ':', '-']).len()..];
        match name {
            "ATTR{idVendor}" | "ATTRS{idVendor}" => vendor = op == "==" && matches(value, "18d1"),
            "ATTR{idProduct}" | "ATTRS{idProduct}" => products = op == "==" && matches(value, "2d00") && matches(value, "2d01"),
            // The seat's rules (73-seat-late) read the tag, so one added after them does nothing
            "TAG" => grants |= op != "==" && op != "!=" && value == "uaccess" && file < "73",
            "MODE" => grants |= op != "==" && op != "!=" && matches!(value, "0666" | "666"),
            _ => {}
        }
    }
    vendor && products && grants
}

/// udev's match patterns: alternatives split by |, each with *, ? and [].
fn matches(patterns: &str, text: &str) -> bool {
    fn one(pattern: &[u8], text: &[u8]) -> bool {
        match pattern.split_first() {
            None => text.is_empty(),
            Some((b'*', rest)) => (0..=text.len()).any(|i| one(rest, &text[i..])),
            Some((b'[', rest)) => {
                let Some(end) = rest.iter().position(|c| *c == b']') else { return false };
                let (mut set, negated) = match rest[..end].split_first() {
                    Some((b'!', set)) => (set, true),
                    _ => (&rest[..end], false),
                };
                let Some((first, others)) = text.split_first() else { return false };
                let mut found = false;
                while let Some((c, more)) = set.split_first() {
                    match more {
                        [b'-', high, after @ ..] => (found, set) = (found || (c..=high).contains(&first), after),
                        _ => (found, set) = (found || c == first, more),
                    }
                }
                found != negated && one(&rest[end + 1..], others)
            }
            Some((c, rest)) => text.split_first().is_some_and(|(first, others)| (*c == b'?' || c == first) && one(rest, others)),
        }
    }
    patterns.split('|').any(|p| one(p.as_bytes(), text.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_counts_only_when_it_really_opens_both_accessory_ids() {
        let ours = r#"SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", ATTR{idProduct}=="2d0[0145]", TAG+="uaccess""#;
        for (file, line, allows) in [
            ("70-telescope-aoa.rules", ours, true),
            // Too late for the seat's rules to act on the tag
            ("99-mine.rules", ours, false),
            ("99-mine.rules", r#"SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", MODE="0666""#, true),
            ("51-android.rules", r#"ATTRS{idVendor}=="18d1", ATTRS{idProduct}=="2d0*", MODE:="0666""#, true),
            ("51-android.rules", r#"ATTR{idVendor}=="18d1", ATTR{idProduct}=="4ee7|2d00", TAG+="uaccess""#, false),
            ("51-android.rules", r#"ATTR{idVendor}=="18d1", ENV{adb_user}="yes""#, false),
            ("51-android.rules", r#"ATTR{idVendor}=="04e8", MODE="0666""#, false),
            ("70-off.rules", r#"# ATTR{idVendor}=="18d1", TAG+="uaccess""#, false),
        ] {
            assert_eq!(line_allows(file, line), allows, "{file}: {line}");
        }
    }
}
