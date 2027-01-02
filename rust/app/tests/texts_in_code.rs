//! Every text the Rust code shows through tr(), n_(), trn() and Slint's @tr is a text of the template (locale/telescope.pot), so it is
//! translated where a catalog has it, and the template holds nothing the code has lost. `python tools/i18n.py extract` in rust/ writes
//! the template from the code; this scans the code on its own to check it did.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use telescope_core::i18n::po;

/// The files that read or write the calls themselves, so their examples aren't texts.
const READERS: [&str; 4] = ["slint_source.rs", "texts.rs", "text.rs", "i18n.rs"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if !["target", "tests", "fixtures", "example-plugins"].contains(&name.as_str()) {
                sources(&path, out);
            }
        } else if (name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" && !READERS.contains(&name.as_str())) || name.ends_with(".slint") {
            out.push(path);
        }
    }
}

/// The string literal at the start of s (Rust or Slint escapes) and its length in bytes.
fn literal(s: &str) -> Option<(String, usize)> {
    let mut chars = s.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, i + 1)),
            '\\' => match chars.next()?.1 {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                // A line continuation takes the next line's indent with it
                '\n' => {
                    while s[chars.offset()..].starts_with([' ', '\t']) {
                        chars.next();
                    }
                }
                'u' => {
                    let rest = &s[chars.offset()..];
                    let end = rest.find('}')?;
                    out.push(char::from_u32(u32::from_str_radix(&rest[1..end], 16).ok()?)?);
                    for _ in 0..=end {
                        chars.next();
                    }
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

/// The text of a call like `tr("...")` or `@tr("ctx" => "...")` starting after its opening parenthesis: (context, English).
fn after_call(rest: &str, with_context_first: bool) -> Option<(String, String)> {
    let rest = rest.trim_start();
    let (first, len) = literal(rest)?;
    let tail = rest[len..].trim_start();
    if with_context_first {
        let (second, _) = literal(tail.strip_prefix(',').or_else(|| tail.strip_prefix("=>"))?.trim_start())?;
        return Some((first, second));
    }
    if let Some(after) = tail.strip_prefix("=>") {
        return Some((first, literal(after.trim_start())?.0));
    }
    Some((String::new(), first))
}

/// (place, context, English) of every shown text in a source file.
fn texts_in(path: &Path, text: &str) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    let is_slint = path.extension().is_some_and(|e| e == "slint");
    let calls: &[(&str, bool)] = if is_slint { &[("@tr(", false)] } else { &[("tr(", false), ("n_(", false), ("trn(", false), ("trn_open(", false), ("tr_ctx(", true), ("tr_with(", false), ("trn_with(", false)] };
    for (name, ctx_first) in calls {
        for (at, _) in text.match_indices(name) {
            let before = text[..at].chars().next_back();
            // Not the end of another name (`str(`, `fn_tr(`), nor a definition, nor an example in a comment
            let line = text[..at].rsplit('\n').next().unwrap_or("");
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') || text[..at].trim_end().ends_with("fn") || line.contains("//") {
                continue;
            }
            let Some((mut ctx, english)) = after_call(&text[at + name.len()..], *ctx_first) else { continue };
            if *name == "tr_with(" {
                // tr_with(msgid, ctx, fields): the context is the next argument
                let rest = text[at + name.len()..].trim_start();
                let after = rest[literal(rest).map_or(0, |l| l.1)..].trim_start().strip_prefix(',').unwrap_or("").trim_start();
                ctx = literal(after).map(|l| l.0).unwrap_or_default();
            }
            let line = text[..at].matches('\n').count() + 1;
            found.push((format!("{}:{line}", path.strip_prefix(root()).unwrap_or(path).display()), ctx, english));
        }
    }
    found
}

#[test]
fn every_text_in_the_code_is_in_the_template() {
    let template = std::fs::read_to_string(root().join("locale/telescope.pot")).unwrap();
    let (entries, _) = po::read_po(&template).unwrap();
    let known: BTreeSet<(String, String)> = entries.iter().map(|e| (e.ctx.clone(), e.msgid.clone())).chain(entries.iter().filter(|e| !e.plural.is_empty()).map(|e| (e.ctx.clone(), e.plural.clone()))).collect();
    let mut files = Vec::new();
    sources(&root().join("crates"), &mut files);
    sources(&root().join("app/src"), &mut files);
    let mut missing: Vec<String> = Vec::new();
    let mut seen = 0;
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for (place, ctx, english) in texts_in(&file, &text) {
            seen += 1;
            if !known.contains(&(ctx.clone(), english.clone())) {
                missing.push(format!("{place}: {ctx:?} {english:?}"));
            }
        }
    }
    assert!(seen > 500, "found only {seen} texts, so the scan is wrong");
    assert!(missing.is_empty(), "{} texts that aren't in telescope.pot, run `python tools/i18n.py extract` in rust/:\n{}", missing.len(), missing.join("\n"));
}

// A text built with format!() can't be found by an extractor, and so can't be translated
#[test]
fn no_text_is_built_from_pieces() {
    let mut files = Vec::new();
    sources(&root().join("crates"), &mut files);
    sources(&root().join("app/src"), &mut files);
    let mut bad = Vec::new();
    for file in files.iter().filter(|f| f.extension().is_some_and(|e| e == "rs")) {
        let text = std::fs::read_to_string(file).unwrap();
        for name in ["tr(", "n_(", "tr_ctx(", "tr_with(", "trn(", "trn_open(", "trn_with("] {
            for (at, _) in text.match_indices(name) {
                if text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    continue;
                }
                let rest = text[at + name.len()..].trim_start();
                if rest.starts_with("format!") || rest.starts_with("&format!") {
                    bad.push(format!("{}:{}", file.strip_prefix(root()).unwrap_or(file).display(), text[..at].matches('\n').count() + 1));
                }
            }
        }
    }
    assert!(bad.is_empty(), "texts built with format!() instead of {{fields}}:\n{}", bad.join("\n"));
}

/// The argument of a call opening just before `s`, up to its closing parenthesis: how long it is, strings stepped over.
fn call_end(s: &str) -> Option<usize> {
    let mut depth = 1;
    let mut at = 0;
    while at < s.len() {
        let rest = &s[at..];
        if rest.starts_with('"') {
            at += literal(rest)?.1;
            continue;
        }
        match rest.chars().next()? {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(at);
                }
            }
            _ => {}
        }
        at += rest.chars().next()?.len_utf8();
    }
    None
}

/// The {fields} a text fills in (i18n.FIELD): {{ and }} are braces, not fields.
fn fields(text: &str) -> BTreeSet<String> {
    let text = text.replace("{{", "").replace("}}", "");
    text.split('{').skip(1).filter_map(|t| t.split_once('}')).map(|(f, _)| f.split([':', '!']).next().unwrap_or("").to_string())
        .filter(|f| f.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && f.chars().all(|c| c.is_alphanumeric() || c == '_')).collect()
}

/// What the .field("name", ...) calls right after a tr(...) fill in; None when there are none, so whatever gets the text fills it in.
fn chained_fields(after: &str) -> Option<BTreeSet<String>> {
    let (mut rest, mut got) = (after, None::<BTreeSet<String>>);
    while let Some(tail) = rest.trim_start().strip_prefix(".field(") {
        got.get_or_insert_default().insert(literal(tail.trim_start())?.0);
        rest = &tail[call_end(tail)? + 1..];
    }
    got
}

// What find_texts checks: n_() and trn() take plain literals, the fields filled in are the
// text's own, and one text has one plural
#[test]
fn every_text_can_be_found() {
    let mut files = Vec::new();
    sources(&root().join("crates"), &mut files);
    sources(&root().join("app/src"), &mut files);
    let mut bad = Vec::new();
    let mut plurals: std::collections::BTreeMap<String, (String, String)> = Default::default();
    // The plugin host hands on what a plugin passes, which is no text of the app's
    for file in files.iter().filter(|f| f.extension().is_some_and(|e| e == "rs") && !f.components().any(|c| c.as_os_str() == "plugin-host")) {
        let text = std::fs::read_to_string(file).unwrap();
        let place = |at: usize| format!("{}:{}", file.strip_prefix(root()).unwrap_or(file).display(), text[..at].matches('\n').count() + 1);
        for name in ["tr(", "n_(", "trn("] {
            for (at, _) in text.match_indices(name) {
                let line = text[..at].rsplit('\n').next().unwrap_or("");
                if line.contains("//") || text[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_') || text[..at].trim_end().ends_with("fn") {
                    continue;
                }
                let inside = &text[at + name.len()..];
                let Some(end) = call_end(inside) else { continue };
                let first = inside.trim_start();
                let Some((msgid, len)) = literal(first) else {
                    if name != "tr(" {
                        bad.push(format!("{}: {name}) needs plain string literals", place(at)));
                    }
                    continue;
                };
                let mut wanted = fields(&msgid);
                let mut given = chained_fields(&inside[end + 1..]);
                if name == "trn(" {
                    let tail = first[len..].trim_start().strip_prefix(',').unwrap_or("").trim_start();
                    let Some((plural, _)) = literal(tail) else {
                        bad.push(format!("{}: trn) needs plain string literals", place(at)));
                        continue;
                    };
                    wanted.extend(fields(&plural));
                    wanted.remove("n");
                    if let Some(g) = given.as_mut() {
                        g.remove("n");
                    }
                    let here = plurals.entry(msgid.clone()).or_insert((plural.clone(), place(at)));
                    if here.0 != plural {
                        bad.push(format!("{}: {msgid:?} has another plural at {}", place(at), here.1));
                    }
                }
                if let Some(given) = given.filter(|g| *g != wanted) {
                    bad.push(format!("{}: {name}) fills in {given:?} but the text has {wanted:?}", place(at)));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} texts can't be found or filled in:\n{}", bad.len(), bad.join("\n"));
}

// What the template holds is in the code, and a plural is the template's plural
#[test]
fn the_template_has_nothing_the_code_lacks() {
    let template = std::fs::read_to_string(root().join("locale/telescope.pot")).unwrap();
    let (entries, _) = po::read_po(&template).unwrap();
    let mut files = Vec::new();
    sources(&root().join("crates"), &mut files);
    sources(&root().join("app/src"), &mut files);
    let mut found: BTreeSet<(String, String)> = BTreeSet::new();
    let mut wrong = Vec::new();
    // Handed to tr() through a helper of the plugin's (with_version, a table): the literal is what counts
    let mut literals: BTreeSet<String> = BTreeSet::new();
    // i18n.rs is left out of the scan above, and says these two itself
    for file in files.iter().chain([&root().join("crates/core/src/i18n.rs")]) {
        let text = std::fs::read_to_string(file).unwrap();
        let mut rest = text.as_str();
        while let Some(at) = rest.find('"') {
            rest = &rest[at..];
            match literal(rest) {
                Some((l, len)) => {
                    literals.insert(l);
                    rest = &rest[len..];
                }
                None => rest = &rest[1..],
            }
        }
        found.extend(texts_in(file, &text).into_iter().map(|(_, ctx, english)| (ctx, english)));
        for (at, _) in text.match_indices("trn(") {
            let rest = text[at + 4..].trim_start();
            let Some((singular, len)) = literal(rest) else { continue };
            let Some((plural, _)) = literal(rest[len..].trim_start().strip_prefix(',').unwrap_or("").trim_start()) else { continue };
            if entries.iter().any(|e| e.msgid == singular && e.plural != plural) {
                wrong.push(format!("{singular:?} with the plural {plural:?}"));
            }
            found.insert((String::new(), plural));
        }
    }
    let missing: Vec<String> = entries.iter().filter(|e| !found.contains(&(e.ctx.clone(), e.msgid.clone())) && !literals.contains(&e.msgid))
        .map(|e| if e.ctx.is_empty() { e.msgid.clone() } else { format!("{}|{}", e.ctx, e.msgid) }).collect();
    assert!(wrong.is_empty(), "plurals the template doesn't have:\n{}", wrong.join("\n"));
    assert!(missing.is_empty(), "{} texts in the template that the code doesn't have, run `python tools/i18n.py extract` in rust/:\n{}", missing.len(), missing.join("\n"));
}

/// Words with an s at the end that may open a sentence, because they aren't a verb there. Any other one fails the test below.
const OPENERS: &[&str] = &[
    "Address", "Always", "Apps", "Bookmarks", "Browsers", "Cameras", "Canvas", "Codes", "Devices", "Diagnostics", "Dots", "Effects", "Focus",
    "Frames", "Graphics", "Hands", "Images", "Is", "Its", "Lens", "Less", "Lines", "Phones", "Photos", "Pictures", "Plugins", "Presets", "Press", "Previous",
    "Pronouns", "Results", "Settings", "Shortcuts", "Stats", "Streams", "This", "Webcams", "Windows", "Yes", "Zebras",
];

/// Whole sentences that open with a word that could be a verb and isn't one, or a status.
const SENTENCES: &[&str] = &[
    "Changes discarded", "Fixes for the common problems", "Looks fine", "Needs attention", "Updates & About",
    "Switches are back as they were.",
];

// "Leaves out the furniture" makes the reader work out who does it: a tooltip says what to use the control for ("Leave out the furniture")
// or names what does it ("It leaves out the furniture")
#[test]
fn no_sentence_starts_with_a_verb_without_a_subject() {
    let template = std::fs::read_to_string(root().join("locale/telescope.pot")).unwrap();
    let (entries, _) = po::read_po(&template).unwrap();
    let phone = std::fs::read_to_string(root().join("../android/app/src/main/res/values/strings.xml")).unwrap();
    let phone = ["string", "item"].into_iter().flat_map(|tag| phone.split(&format!("<{tag} ")).skip(1).filter_map(|t| Some(t.split_once('>')?.1.split_once("</")?.0.replace("\\n", "\n"))).collect::<Vec<_>>());
    let texts: Vec<String> = entries.iter().flat_map(|e| [e.msgid.clone(), e.plural.clone()]).chain(phone).collect();
    assert!(texts.len() > 3000, "found only {} texts, so the scan is wrong", texts.len());
    let mut bad = BTreeSet::new();
    for text in &texts {
        for sentence in text.replace(". ", ".\n").replace("! ", "!\n").replace("? ", "?\n").replace(": ", ":\n").lines().map(str::trim) {
            let Some((first, _)) = sentence.split_once(' ') else { continue };
            let word = first.starts_with(|c: char| c.is_ascii_uppercase()) && first.ends_with('s') && first[1..].chars().all(|c| c.is_ascii_lowercase());
            if word && !OPENERS.contains(&first) && !SENTENCES.contains(&sentence) {
                bad.insert(sentence.to_string());
            }
        }
    }
    assert!(bad.is_empty(), "{} sentences start with a verb nobody is the subject of. Use the imperative or name who does it:\n{}", bad.len(), Vec::from_iter(bad).join("\n"));
}
