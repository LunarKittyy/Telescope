//! Putting text into a PowerShell script. Every path and name in one goes through text(), which hands it over as data.

use base64::Engine;

/// Text as base64 of UTF-16, what -EncodedCommand takes. Its characters mean nothing to PowerShell inside quotes.
pub fn encoded(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>())
}

/// An expression for text in a script, in brackets so it can be an argument too. Quoting isn't enough: PowerShell takes five
/// characters for a single quote and a folder name can hold them all.
pub fn text(text: &str) -> String {
    format!("([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{}')))", encoded(text))
}

/// PowerShell's arguments for running a script.
pub fn arguments(script: &str) -> Vec<String> {
    vec!["-NoProfile".into(), "-NonInteractive".into(), "-EncodedCommand".into(), encoded(script)]
}

/// What tests of other crates read a script with.
pub mod testing {
    use base64::Engine;

    /// Characters that end a string or start a command somewhere in PowerShell, the first five all single quotes to it.
    pub const ODD: [&str; 15] = ["'", "\u{2018}", "\u{2019}", "\u{201a}", "\u{201b}", "\"", "\u{201c}", "$", "$(calc)", "`", ";", "\n", "{", "#", "ż 🔭"];

    /// The text encoded() was given.
    pub fn decoded(text: &str) -> String {
        let bytes = base64::engine::general_purpose::STANDARD.decode(text).expect("base64");
        String::from_utf16(&bytes.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()).expect("UTF-16")
    }

    /// The text of the first text() expression after marker in a script.
    pub fn text_after(script: &str, marker: &str) -> String {
        let rest = script.split_once(marker).unwrap_or_else(|| panic!("no {marker:?} in {script}")).1;
        decoded(rest.strip_prefix("([Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('").expect("text as data").split('\'').next().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{decoded, text_after, ODD};
    use super::*;

    #[test]
    fn text_is_never_part_of_the_script() {
        assert_eq!(encoded("exit 0"), "ZQB4AGkAdAAgADAA");
        for odd in ODD {
            let path = format!(r"C:\Marker {odd}; calc {odd}\app");
            let expression = text(&path);
            assert!(expression.is_ascii() && !expression.contains("Marker") && !expression.contains("calc"), "{odd:?}: {expression}");
            assert_eq!(expression.matches('\'').count(), 2, "{odd:?}: {expression}");
            assert_eq!(text_after(&format!("$src = {expression}\nexit 0"), "$src = "), path);
            assert_eq!(decoded(arguments(&path).last().unwrap()), path);
        }
    }
}
