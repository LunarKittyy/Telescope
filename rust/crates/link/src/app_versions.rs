use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Difference {
    PhoneOlder,
    DesktopOlder,
    Different,
}

pub(crate) fn compare(phone: &str, desktop: &str) -> Option<Difference> {
    let (phone, desktop) = (phone.trim(), desktop.trim());
    if phone.is_empty() || desktop.is_empty() || phone == desktop || dev_build(phone) || dev_build(desktop) {
        return None;
    }
    let order = match (nightly_build(phone), nightly_build(desktop)) {
        (Some(phone), Some(desktop)) => Some(phone.cmp(&desktop)),
        (None, None) => release(phone).zip(release(desktop)).map(|(phone, desktop)| phone.cmp(&desktop)),
        _ => None,
    };
    match order {
        Some(Ordering::Equal) => None,
        Some(Ordering::Less) => Some(Difference::PhoneOlder),
        Some(Ordering::Greater) => Some(Difference::DesktopOlder),
        None => Some(Difference::Different),
    }
}

fn release(version: &str) -> Option<[u64; 3]> {
    let parts = version.split('.').map(|part| {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) { return None; }
        part.parse().ok()
    }).collect::<Option<Vec<_>>>()?;
    parts.try_into().ok()
}

// Local builds ("5.1.4-dev.1" on the phone, "5.1.4 dev" here) are someone testing their own change
fn dev_build(version: &str) -> bool {
    version.ends_with(" dev") || version.contains("-dev.")
}

fn nightly_build(version: &str) -> Option<u64> {
    let (base, build) = version.split_once("-nightly.").or_else(|| version.split_once(" nightly "))?;
    release(base)?;
    if build.is_empty() || !build.bytes().all(|b| b.is_ascii_digit()) { return None; }
    build.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_releases_nightlies_and_unrecognised_versions() {
        use Difference::*;
        for (phone, desktop, expected) in [
            ("3.6.0", "3.6.0", None),
            ("3.9.0", "3.10.0", Some(PhoneOlder)),
            ("3.6.0", "3.6.1", Some(PhoneOlder)),
            ("4.0.0", "3.10.0", Some(DesktopOlder)),
            ("3.6.0-nightly.123", "3.6.0 nightly 123", None),
            ("3.5.0-nightly.123", "3.6.0 nightly 123", None),
            ("3.6.0-nightly.99", "3.6.0 nightly 123", Some(PhoneOlder)),
            ("3.6.0-nightly.124", "3.6.0 nightly 123", Some(DesktopOlder)),
            ("3.6.0-nightly.124", "3.6.0-nightly.123", Some(DesktopOlder)),
            ("3.6.0", "3.6.0 nightly 123", Some(Different)),
            ("3.6.0-nightly.123", "3.6.0", Some(Different)),
            ("", "3.6.0", None),
            ("  ", "3.6.0 nightly 123", None),
            ("3.6.0-dev.1", "3.6.0 dev", None),
            ("3.6.0-nightly.123", "3.6.0 dev", None),
            ("3.5.0-dev.1", "3.6.0", None),
            ("3.6.0-nightly.bad", "3.6.0 nightly 123", Some(Different)),
            ("unknown", "unknown", None),
            ("3.6.0", "", None),
        ] {
            assert_eq!(compare(phone, desktop), expected, "phone {phone:?}, desktop {desktop:?}");
        }
    }
}
