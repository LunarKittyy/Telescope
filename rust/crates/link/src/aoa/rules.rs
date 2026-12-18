//! Whether a udev rule lets this user open a phone in accessory mode. Asked before switching one: a phone switched by a program
//! that can't open it afterwards stays that way until it's unplugged, out of adb's reach too.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::process::Command;

const RULE_DIRS: [&str; 4] = ["/etc/udev/rules.d", "/run/udev/rules.d", "/usr/local/lib/udev/rules.d", "/usr/lib/udev/rules.d"];

/// Who a rule line lets open the accessory.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Grant {
    Anyone,
    /// uaccess: whoever has the active session on the seat, so nobody logged in over the network.
    AtTheSeat,
}

/// Whether this process, as things are now, could open a phone in accessory mode.
pub fn accessory_allowed() -> bool {
    let uid = own_uid();
    uid == 0 || allowed(&RULE_DIRS.map(Path::new), uid, seat_user)
}

/// Changes when the rules or who sits at this computer do, so a refusal can be tried again.
pub fn stamp() -> u64 {
    stamp_of(&RULE_DIRS.map(Path::new), seat_user())
}

fn own_uid() -> u32 {
    // SAFETY: geteuid takes nothing and can't fail
    unsafe { libc::geteuid() }
}

/// The user of the seat's active session, asked of logind. None without one, where uaccess hands out nothing.
fn seat_user() -> Option<u32> {
    let ask = |args: &[&str]| {
        let out = Command::new("loginctl").args(args).arg("--value").output().ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|s| !s.is_empty())
    };
    let session = ask(&["show-seat", "seat0", "--property=ActiveSession"])?;
    ask(&["show-session", &session, "--property=User"])?.parse().ok()
}

fn allowed(dirs: &[&Path], uid: u32, seat: impl Fn() -> Option<u32>) -> bool {
    let grants: Vec<Grant> = dirs.iter().flat_map(|dir| dir_grants(dir)).collect();
    grants.contains(&Grant::Anyone) || grants.contains(&Grant::AtTheSeat) && seat() == Some(uid)
}

fn stamp_of(dirs: &[&Path], seat: Option<u32>) -> u64 {
    let mut hash = DefaultHasher::new();
    seat.hash(&mut hash);
    for dir in dirs {
        let mut files: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten()
            .filter_map(|e| e.metadata().ok().map(|m| (e.file_name(), m.modified().ok(), m.len())))
            .collect();
        files.sort();
        files.hash(&mut hash);
    }
    hash.finish()
}

fn dir_grants(dir: &Path) -> Vec<Grant> {
    let mut grants = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(text) = name.ends_with(".rules").then(|| std::fs::read_to_string(entry.path()).ok()).flatten() {
            grants.extend(text.lines().filter_map(|line| line_grant(&name, line)));
        }
    }
    grants
}

/// What one rule line gives by itself for both accessory ids. A line with a condition that may not hold for the phone (a serial,
/// a port, a variable) gives nothing.
fn line_grant(file: &str, line: &str) -> Option<Grant> {
    let line = line.trim();
    if line.starts_with('#') {
        return None;
    }
    let (mut vendor, mut grant) = (false, None);
    for part in line.split(',') {
        let Some((key, value)) = part.split_once('"') else { continue };
        let value = value.trim_end().trim_end_matches('"');
        let key = key.trim_end();
        let name = key.trim_end_matches(['=', '!', '+', ':', '-']).trim();
        let op = &key[key.trim_end_matches(['=', '!', '+', ':', '-']).len()..];
        let test = op == "==" || op == "!=";
        // Whether this condition holds for a phone that is `actual`
        let holds = |actual: &str| (op == "==") == matches(value, actual);
        let held = match name {
            "ATTR{idVendor}" | "ATTRS{idVendor}" if test => {
                vendor = true;
                op == "==" && matches(value, "18d1")
            }
            "ATTR{idProduct}" | "ATTRS{idProduct}" if test => op == "==" && matches(value, "2d00") && matches(value, "2d01"),
            "SUBSYSTEM" | "SUBSYSTEMS" if test => holds("usb"),
            "DEVTYPE" | "ENV{DEVTYPE}" if test => holds("usb_device"),
            "ACTION" if test => holds("add"),
            // The seat's rules (73-seat-late) read the tag, so one added after them does nothing
            "TAG" if !test => {
                if value == "uaccess" && file < "73" {
                    grant = grant.or(Some(Grant::AtTheSeat));
                }
                true
            }
            "MODE" if !test => {
                if matches!(value, "0666" | "666") {
                    grant = Some(Grant::Anyone);
                }
                true
            }
            _ => !test,
        };
        if !held {
            return None;
        }
    }
    grant.filter(|_| vendor)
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

    const OURS: &str = r#"SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", ATTR{idProduct}=="2d0[0145]", TAG+="uaccess""#;

    #[test]
    fn a_rule_counts_only_when_it_really_opens_both_accessory_ids() {
        use Grant::{Anyone, AtTheSeat};
        for (file, line, grant) in [
            ("70-telescope-aoa.rules", OURS, Some(AtTheSeat)),
            // Too late for the seat's rules to act on the tag
            ("99-mine.rules", OURS, None),
            ("99-mine.rules", r#"SUBSYSTEM=="usb", ATTR{idVendor}=="18d1", MODE="0666""#, Some(Anyone)),
            ("51-android.rules", r#"ACTION!="remove", ENV{DEVTYPE}=="usb_device", ATTRS{idVendor}=="18d1", ATTRS{idProduct}=="2d0*", MODE:="0666""#, Some(Anyone)),
            ("51-android.rules", r#"ATTR{idVendor}=="18d1", ATTR{idProduct}=="4ee7|2d00", TAG+="uaccess""#, None),
            ("51-android.rules", r#"ATTR{idVendor}=="18d1", ENV{adb_user}="yes""#, None),
            ("51-android.rules", r#"ATTR{idVendor}=="04e8", MODE="0666""#, None),
            ("70-off.rules", r#"# ATTR{idVendor}=="18d1", TAG+="uaccess""#, None),
            // Conditions that may not hold for this phone
            ("51-one.rules", r#"ATTR{idVendor}=="18d1", ATTR{serial}=="ABC", MODE="0666""#, None),
            ("51-one.rules", r#"ATTR{idVendor}=="18d1", ENV{ID_USB_INTERFACES}=="*:ff4201:*", MODE="0666""#, None),
            ("51-one.rules", r#"ATTR{idVendor}=="18d1", KERNEL=="1-2", TAG+="uaccess""#, None),
            ("51-one.rules", r#"ACTION=="remove", ATTR{idVendor}=="18d1", MODE="0666""#, None),
            ("51-one.rules", r#"SUBSYSTEM!="usb", ATTR{idVendor}=="18d1", MODE="0666""#, None),
        ] {
            assert_eq!(line_grant(file, line), grant, "{file}: {line}");
        }
    }

    #[test]
    fn a_uaccess_rule_counts_only_for_who_sits_at_the_computer() {
        let dir = std::env::temp_dir().join(format!("telescope-rules-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dirs = [dir.as_path()];
        std::fs::write(dir.join("70-telescope-aoa.rules"), OURS).unwrap();
        assert!(allowed(&dirs, 1000, || Some(1000)));
        assert!(!allowed(&dirs, 1000, || None), "a computer with nobody at it");
        assert!(!allowed(&dirs, 1000, || Some(1001)), "somebody else is at it");
        let before = stamp_of(&dirs, Some(1000));
        assert_ne!(before, stamp_of(&dirs, Some(1001)));
        std::fs::write(dir.join("71-open.rules"), r#"ATTR{idVendor}=="18d1", MODE="0666""#).unwrap();
        assert_ne!(before, stamp_of(&dirs, Some(1000)));
        assert!(allowed(&dirs, 1000, || None));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
