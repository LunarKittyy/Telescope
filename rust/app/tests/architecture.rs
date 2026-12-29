//! Crates only meet through core: no crate but the binary depends on another Phase 1 crate.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::collections::HashMap;
use std::path::PathBuf;

/// Which telescope crates each crate may use (ui-kit is a leaf every card needs); anything else has to go through a trait in core.
const ALLOWED: &[(&str, &[&str])] = &[
    ("core", &["telescope-person-net", "telescope-start"]),
    ("person-net", &[]),
    ("start", &[]),
    ("ui-kit", &[]),
    ("link", &["telescope-core", "telescope-ui-kit"]),
    ("media", &["telescope-core", "telescope-ui-kit"]),
    ("outputs", &["telescope-core", "telescope-ui-kit"]),
    ("audio", &["telescope-core", "telescope-ui-kit"]),
    ("system", &["telescope-core", "telescope-ui-kit"]),
    ("plugin-host", &["telescope-core", "telescope-ui-kit"]),
    ("effects", &["telescope-core", "telescope-ui-kit"]),
    ("setup", &["telescope-core", "telescope-ui-kit"]),
    ("streams", &["telescope-core"]),
    ("vision", &["telescope-core"]),
    ("shell", &["telescope-core", "telescope-ui-kit"]),
];

/// What a crate's own tests may use on top: real video and real shaders need media's decoder and frame pipeline, sound is timed by what comes out of audio's worker and the folders of tests come from core.
const TESTS_ALSO: &[(&str, &[&str])] = &[("link", &["telescope-media"]), ("effects", &["telescope-media"]), ("streams", &["telescope-media", "telescope-audio"]), ("ui-kit", &["telescope-core"])];

/// The telescope crates a manifest names, each with whether only its tests use it.
fn telescope_deps(manifest: &str) -> Vec<(String, bool)> {
    let (mut in_deps, mut dev) = (false, false);
    let mut deps = Vec::new();
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_deps = line.ends_with("dependencies]");
            dev = line == "[dev-dependencies]";
        } else if in_deps && line.starts_with("telescope-") {
            deps.push((line.split(['.', ' ', '=']).next().unwrap().to_string(), dev));
        }
    }
    deps
}

#[test]
fn crates_only_meet_through_core() {
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates");
    let mut found: Vec<String> = std::fs::read_dir(&crates).unwrap().flatten()
        .filter(|e| e.path().join("Cargo.toml").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    found.sort();
    for name in &found {
        let allowed = ALLOWED.iter().find(|(n, _)| n == name).map(|(_, a)| *a)
            .unwrap_or_else(|| panic!("crates/{name} isn't in ALLOWED: say which crates it may use"));
        let manifest = std::fs::read_to_string(crates.join(name).join("Cargo.toml")).unwrap();
        let tests_also = TESTS_ALSO.iter().find(|(n, _)| n == name).map_or(&[][..], |(_, a)| *a);
        for (dep, dev) in telescope_deps(&manifest) {
            assert!(allowed.contains(&dep.as_str()) || (dev && tests_also.contains(&dep.as_str())), "crates/{name} depends on {dep}; go through a trait in core instead");
        }
    }
}

/// A feature only one crate asks for is missing when another is built alone, and our copy of the interpreter doesn't build without all of its own.
#[test]
fn every_crate_takes_the_interpreter_as_the_workspace_has_it() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let crates = std::fs::read_dir(root.join("crates")).unwrap().flatten().map(|e| e.path());
    for manifest in crates.chain([root.join("app")]).map(|dir| dir.join("Cargo.toml")).filter(|m| m.exists()) {
        let text = std::fs::read_to_string(&manifest).unwrap();
        for line in text.lines().filter(|l| l.starts_with("slint-interpreter")) {
            assert_eq!(line, "slint-interpreter.workspace = true", "{}: add the feature to rust/Cargo.toml instead", manifest.display());
        }
    }
}

#[test]
fn every_crate_is_in_the_architecture_table() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let doc = std::fs::read_to_string(root.join("ARCHITECTURE.md")).unwrap();
    let mut missing: Vec<String> = std::fs::read_dir(root.join("crates")).unwrap().flatten()
        .filter(|e| e.path().join("Cargo.toml").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| !doc.contains(&format!("| `{name}` |")))
        .collect();
    missing.sort();
    assert!(missing.is_empty(), "ARCHITECTURE.md's table of crates has no row for {missing:?}");
}

/// A build script that doesn't say what it depends on runs again whenever a file in its folder has another date, as after a fresh checkout, and
/// everything above it is built again.
#[test]
fn every_build_script_says_what_it_depends_on() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let folders = ["crates", "vendor"].iter().flat_map(|of| std::fs::read_dir(root.join(of)).unwrap().flatten().map(|e| e.path()));
    let scripts: Vec<_> = folders.chain([root.join("app")]).map(|folder| folder.join("build.rs")).filter(|script| script.exists()).collect();
    assert!(scripts.len() >= 4, "{scripts:?}");
    let silent: Vec<_> = scripts.iter().filter(|script| !std::fs::read_to_string(script).unwrap().contains("rerun-if-")).collect();
    assert!(silent.is_empty(), "add println!(\"cargo::rerun-if-changed=build.rs\") to {silent:?}");
}

/// A crate whose tests/all.rs builds its test files into one program: a file it doesn't list would never run.
#[test]
fn every_test_file_is_in_its_crates_one_test_program() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let crates = std::fs::read_dir(root.join("crates")).unwrap().flatten().map(|e| e.path()).chain([root.join("app")]);
    let mut left_out = Vec::new();
    for tests in crates.map(|c| c.join("tests")).filter(|t| t.join("all.rs").exists()) {
        let all = std::fs::read_to_string(tests.join("all.rs")).unwrap();
        let manifest = std::fs::read_to_string(tests.join("../Cargo.toml")).unwrap();
        for file in std::fs::read_dir(&tests).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "rs")) {
            let name = file.file_stem().unwrap().to_string_lossy();
            if name != "all" && !all.lines().any(|l| l == format!("mod {name};")) && !manifest.contains(&format!("[[test]]\nname = \"{name}\"")) {
                left_out.push(file.clone());
            }
        }
    }
    assert!(left_out.is_empty(), "add a `mod` line to tests/all.rs for {left_out:?}, or they never run");
}

/// CI names most test programs one by one (.github/workflows/rust.yml), and one that isn't there would only run here.
#[test]
fn every_test_program_runs_on_ci() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let workflow = std::fs::read_to_string(root.join("../.github/workflows/rust.yml")).unwrap();
    let on_ci: Vec<&str> = workflow.lines().filter_map(|l| l.trim().strip_prefix("programs: ")).flat_map(str::split_whitespace).collect();
    let listed = |name: &str| on_ci.windows(2).any(|w| w == ["--test", name]);
    let mut programs = Vec::new();
    for package in std::fs::read_dir(root.join("crates")).unwrap().flatten().map(|e| e.path()).chain([root.join("app")]) {
        let manifest = std::fs::read_to_string(package.join("Cargo.toml")).unwrap();
        programs.extend(manifest.split("[[test]]").skip(1).filter_map(|t| t.split_once("name = \"")?.1.split_once('"')).map(|(name, _)| name.to_string()));
        if !manifest.contains("autotests = false") {
            let files = std::fs::read_dir(package.join("tests")).into_iter().flatten().flatten().map(|e| e.path());
            programs.extend(files.filter(|p| p.extension().is_some_and(|x| x == "rs") || p.join("main.rs").exists()).map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()));
        }
    }
    assert!(programs.len() > 10 && on_ci.contains(&"--lib") && on_ci.contains(&"--bins"), "{programs:?} {on_ci:?}");
    programs.retain(|name| !listed(name));
    assert!(programs.is_empty(), "add --test {programs:?} to `programs` in .github/workflows/rust.yml, or CI never runs it");
}

// ── Who may use whom inside a crate ───────────────────────────────────────────────────

fn rust_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            if !["target", "tests", "fixtures", "example-plugins", "bin"].contains(&name.as_str()) {
                rust_files(&path, out);
            }
        } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
            out.push(path);
        }
    }
}

/// Every non-test source file of every crate but core, as (crate, path, text).
fn sources() -> Vec<(String, PathBuf, String)> {
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates");
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&crates).unwrap().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let mut files = Vec::new();
        rust_files(&entry.path().join("src"), &mut files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            out.push((name.clone(), file, text));
        }
    }
    out
}

/// The text of a file before its test module.
fn code(text: &str) -> &str {
    text.find("\n#[cfg(test)]").map_or(text, |at| &text[..at])
}

/// The files that are a plugin: they implement it. A card's test double or the shell's own list of scenes isn't one.
fn plugin_files(all: &[(String, PathBuf, String)]) -> Vec<&(String, PathBuf, String)> {
    all.iter().filter(|(krate, path, text)| krate != "core" && code(text).contains("impl Plugin for ") && !path.ends_with("shell/src/scenes.rs") && !path.ends_with("shell/src/shell.rs")).collect()
}

/// Files with a plain socket of their own from before `telescope_core::socket`, each with its own time limits. The list only gets shorter.
const PLAIN_SOCKETS: &[&str] = &[
    "core/src/forwards.rs", "effects/src/stereo_headset.rs", "link/src/adb.rs", "link/src/aoa/mux.rs",
    "link/src/browser/server.rs", "link/src/browser/ws.rs", "link/src/https.rs", "link/src/pairing.rs",
    "link/src/phones.rs", "link/src/web.rs", "media/src/rtmp.rs", "streams/src/scrcpy/feed.rs", "system/src/single_instance.rs",
];

/// Whether a file opens or times a plain socket, and whether it runs a command with no time limit.
fn endless_waits(text: &str) -> (bool, bool) {
    (text.contains("TcpStream::connect") || text.contains(".set_read_timeout("), text.contains(".output()"))
}

#[test]
fn new_code_cant_wait_forever() {
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates");
    let mut plain = Vec::new();
    for (_, file, text) in sources() {
        let name = file.strip_prefix(&crates).unwrap().to_string_lossy().replace('\\', "/");
        if name.contains("/fake") {
            continue; // stand-ins for tests
        }
        let (socket, command) = endless_waits(code(&text));
        assert!(!command, "{name}: .output() waits as long as the program runs. Use telescope_core::adb::run, which has a limit");
        if socket {
            plain.push(name);
        }
    }
    let new: Vec<_> = plain.iter().filter(|name| !PLAIN_SOCKETS.contains(&name.as_str())).collect();
    assert!(new.is_empty(), "{new:?}: use telescope_core::socket::DeadlineSocket, which gives up at a deadline and hears Stop");
    let gone: Vec<_> = PLAIN_SOCKETS.iter().filter(|name| !plain.iter().any(|p| p == *name)).collect();
    assert!(gone.is_empty(), "{gone:?} have no plain socket any more, take them off PLAIN_SOCKETS");
}

/// Where a file sits in its crate, as the path other files reach it by: `crate`, then its folders, then its name.
fn module_of(file: &std::path::Path) -> Vec<String> {
    let text = file.to_string_lossy().replace('\\', "/");
    let inside = text.rsplit_once("/src/").map_or(text.as_str(), |(_, rest)| rest).trim_end_matches(".rs");
    let mut path = vec!["crate".to_string()];
    path.extend(inside.split('/').filter(|part| !["lib", "main", "mod"].contains(part)).map(str::to_string));
    path
}

fn is_punct(token: &TokenTree, wanted: char) -> bool {
    matches!(token, TokenTree::Punct(p) if p.as_char() == wanted)
}

/// Reads the paths in Rust source from its tokens, so comments and strings don't count and macro bodies do.
#[derive(Default)]
struct Paths {
    found: Vec<Vec<String>>,
    /// Names `use` brought in, and where they lead
    names: HashMap<String, Vec<String>>,
}

impl Paths {
    /// Turns what's written into a path from the crate root (`crate::...`) or an outside crate's name.
    fn resolve(&self, written: &[String], module: &[String]) -> Vec<String> {
        let mut base = module.to_vec();
        let mut rest = written;
        match written.first().map(String::as_str) {
            Some("crate") => {
                base.truncate(1);
                rest = &written[1..];
            }
            Some("self") => rest = &written[1..],
            Some("super") => {}
            Some(first) => match self.names.get(first) {
                Some(target) => {
                    base = target.clone();
                    rest = &written[1..];
                }
                None => base = Vec::new(),
            },
            None => {}
        }
        while rest.first().is_some_and(|part| part == "super") {
            base.pop();
            rest = &rest[1..];
        }
        base.extend(rest.iter().filter(|part| *part != "self").cloned());
        base
    }

    /// A path counts when it starts somewhere a file can reach: other bare names are locals, types and the standard library.
    fn note(&mut self, written: &[String], module: &[String]) {
        let first = written[0].as_str();
        if ["crate", "self", "super"].contains(&first) || first.starts_with("telescope_") || self.names.contains_key(first) {
            let path = self.resolve(written, module);
            self.found.push(path);
        }
    }

    /// Each branch of a `{...}` group in a `use`.
    fn use_group(&mut self, group: &proc_macro2::Group, prefix: &[String], module: &[String]) {
        let inner: Vec<TokenTree> = group.stream().into_iter().collect();
        for branch in inner.split(|t| is_punct(t, ',')) {
            self.use_tree(branch, prefix, module);
        }
    }

    /// One branch of a `use`: `a::b`, `a::b as c`, `a::*` or `a::{...}`.
    fn use_tree(&mut self, tokens: &[TokenTree], prefix: &[String], module: &[String]) {
        let mut written = prefix.to_vec();
        let mut named = None;
        for (at, token) in tokens.iter().enumerate() {
            match token {
                TokenTree::Punct(p) if p.as_char() == '*' => written.push("*".to_string()),
                TokenTree::Ident(word) if word == "as" => {
                    named = tokens.get(at + 1).map(|t| t.to_string());
                    break;
                }
                TokenTree::Ident(word) => written.push(word.to_string()),
                TokenTree::Group(group) => return self.use_group(group, &written, module),
                _ => {}
            }
        }
        if written.is_empty() {
            return;
        }
        let path = self.resolve(&written, module);
        let name = named.or_else(|| written.iter().rev().find(|part| *part != "self").cloned()).unwrap_or_default();
        if name != "*" && name != "_" {
            self.names.insert(name, path.clone());
        }
        self.found.push(path);
    }

    fn walk(&mut self, stream: TokenStream, module: &mut Vec<String>) {
        let tokens: Vec<TokenTree> = stream.into_iter().collect();
        let joined = |at: usize| tokens.len() > at + 1 && is_punct(&tokens[at], ':') && is_punct(&tokens[at + 1], ':');
        let mut at = 0;
        while at < tokens.len() {
            match &tokens[at] {
                // A test module or item isn't what the rules are about, so it's skipped up to its end
                TokenTree::Punct(p) if p.as_char() == '#' => {
                    let attribute = tokens.get(at + 1).map(|t| t.to_string().replace(' ', "")).unwrap_or_default();
                    at += 1;
                    if attribute == "[cfg(test)]" {
                        at += 1;
                        while at < tokens.len() && !is_punct(&tokens[at], ';') && !matches!(&tokens[at], TokenTree::Group(g) if g.delimiter() == Delimiter::Brace) {
                            at += 1;
                        }
                        at += 1;
                    }
                }
                TokenTree::Group(group) => {
                    self.walk(group.stream(), module);
                    at += 1;
                }
                TokenTree::Ident(word) if word == "mod" => {
                    if let (Some(TokenTree::Ident(name)), Some(TokenTree::Group(body))) = (tokens.get(at + 1), tokens.get(at + 2)) {
                        module.push(name.to_string());
                        self.walk(body.stream(), module);
                        module.pop();
                        at += 3;
                    } else {
                        at += 2;
                    }
                }
                TokenTree::Ident(word) if word == "use" => {
                    let end = tokens[at..].iter().position(|t| is_punct(t, ';')).map_or(tokens.len(), |n| at + n);
                    self.use_tree(&tokens[at + 1..end], &[], module);
                    at = end + 1;
                }
                TokenTree::Ident(word) => {
                    let mut written = vec![word.to_string()];
                    at += 1;
                    while joined(at) {
                        at += 2;
                        match tokens.get(at) {
                            Some(TokenTree::Ident(next)) => {
                                written.push(next.to_string());
                                at += 1;
                            }
                            // A macro's `crate::{a, b}`
                            Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Brace => {
                                self.use_group(group, &written, module);
                                at += 1;
                                written.clear();
                                break;
                            }
                            _ => break,
                        }
                    }
                    if !written.is_empty() {
                        self.note(&written, module);
                    }
                }
                _ => at += 1,
            }
        }
    }
}

/// Every path a source file names, resolved from where the file sits: `super::`, grouped imports, renames and macro bodies included.
fn paths_of(text: &str, file: &std::path::Path) -> Vec<Vec<String>> {
    let stream: TokenStream = text.parse().unwrap_or_else(|e| panic!("{} doesn't parse: {e}", file.display()));
    let mut paths = Paths::default();
    // A second pass so a `use` further down still counts for what's above it
    for _ in 0..2 {
        paths.found.clear();
        paths.walk(stream.clone(), &mut module_of(file));
    }
    paths.found
}

fn shown(path: &[String]) -> String {
    path.join("::")
}

/// A plugin's uses of other plugins: reaching into one, or a glob over the folder that holds it.
fn uses_of_plugins(text: &str, file: &std::path::Path, others: &[Vec<String>]) -> Vec<String> {
    paths_of(text, file).iter().filter(|path| {
        others.iter().any(|other| path.starts_with(other)) || path.split_last().is_some_and(|(last, folder)| last == "*" && others.iter().any(|other| other.starts_with(folder)))
    }).map(|path| shown(path)).collect()
}

/// A file's uses of the given top modules of the crate, and of the shell crate from outside it.
fn uses_of_modules(text: &str, file: &std::path::Path, forbidden: &[&str]) -> Vec<String> {
    paths_of(text, file).iter().filter(|path| {
        path[0] == "telescope_shell" || (path[0] == "crate" && path.get(1).is_some_and(|name| forbidden.contains(&name.as_str())))
    }).map(|path| shown(path)).collect()
}

#[test]
fn the_path_reader_sees_every_way_of_naming_a_module() {
    let file = std::path::Path::new("crates/x/src/plugins/card.rs");
    let others = vec![module_of(std::path::Path::new("crates/x/src/plugins/other.rs"))];
    for (text, caught) in [
        ("use crate::plugins::other::Thing;", true),
        ("use super::other::Thing;", true),
        ("use super::{other};", true),
        ("use crate::{plugins::other, x};", true),
        ("use crate::plugins::{other as o, x};", true),
        ("use crate::{plugins::{self, other::{Thing}}};", true),
        ("use super::*;", true),
        ("use crate::plugins::*;", true),
        ("use crate::plugins as p; fn f() { p::other::go(); }", true),
        ("fn f() { p::other::go(); } use crate::plugins as p;", true),
        ("fn f() { let _ = super::other::go(); }", true),
        ("fn f() { println!(\"{}\", super::other::NAME); }", true),
        ("fn f() { let _ = self::super::other::go(); }", true),
        ("mod inner { use super::super::other::Thing; }", true),
        ("fn f() { let _: crate::plugins::other::Thing; }", true),
        ("use super::mine::Thing;", false),
        ("mod inner { use super::other::Thing; }", false),
        ("// use super::other::Thing;\nconst A: &str = \"super::other::go\";", false),
        ("#[cfg(test)]\nmod tests { use super::super::other::Thing; }", false),
        ("#[cfg(test)]\nuse super::other::Thing;\nuse super::fine::Thing as Fine;", false),
        ("use telescope_core::plugin::Plugin; fn f() { Plugin::go(); }", false),
    ] {
        assert_eq!(!uses_of_plugins(text, file, &others).is_empty(), caught, "{text}");
    }
    for (text, caught) in [
        ("use crate::{window::Window, x};", true),
        ("use crate::window;", true),
        ("use super::super::window::Window;", true),
        ("use super::super::{sources as s, x};", true),
        ("use telescope_shell::x;", true),
        ("use super::window::Window;", false),
        ("use telescope_core::session::x;", false),
    ] {
        assert_eq!(!uses_of_modules(text, file, &["window", "sources"]).is_empty(), caught, "{text}");
    }
}

#[test]
fn a_plugin_uses_no_other_plugin() {
    let all = sources();
    let plugins = plugin_files(&all);
    let mut broken = Vec::new();
    for (krate, path, text) in &plugins {
        let others: Vec<Vec<String>> = plugins.iter().filter(|(k, p, _)| k == krate && p != path).map(|(_, p, _)| module_of(p)).collect();
        for used in uses_of_plugins(text, path, &others) {
            broken.push(format!("{krate}: {} uses {used}", shown(&module_of(path))));
        }
    }
    assert!(plugins.len() > 20, "found only {} plugins", plugins.len());
    assert!(broken.is_empty(), "share it through a module that isn't a plugin, the bus or the host:\n{}", broken.join("\n"));
}

#[test]
fn a_plugin_uses_neither_the_window_nor_the_sessions() {
    let all = sources();
    let mut broken = Vec::new();
    for (krate, path, text) in plugin_files(&all) {
        for used in uses_of_modules(text, path, &["window", "session", "sources", "streams", "stream_flow", "shell"]) {
            broken.push(format!("{krate}: {} uses {used}", shown(&module_of(path))));
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

#[test]
fn the_pieces_the_window_drives_dont_use_it() {
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates");
    // The Plugin trait lives in core
    for name in ["shell/src/sources.rs", "shell/src/session.rs", "shell/src/stream_flow.rs", "core/src/plugin.rs"] {
        let file = crates.join(name);
        let text = std::fs::read_to_string(&file).unwrap();
        let used = uses_of_modules(&text, &file, &["window", "streams"]);
        assert!(used.is_empty(), "{name} uses {}, which drives it", used.join(", "));
    }
}

#[test]
fn sessions_needs_no_toolkit() {
    let text = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates/shell/src/session.rs")).unwrap();
    assert!(!code(&text).contains("slint"), "session.rs names slint");
}

#[test]
fn only_background_goes_by_the_mask_that_lets_go_of_people() {
    // Privacy blur counts people with the vision service, so what a second look takes out of Background's mask never shows anybody there
    for (_, file, text) in sources().iter().filter(|(krate, file, _)| !matches!(&**krate, "core" | "media" | "person-net") && !file.ends_with("effects/src/background.rs")) {
        let used = ["person_cut::", "person_net::", "person_room::", "second_look::"].into_iter().find(|name| code(text).contains(name));
        assert_eq!(used, None, "{}", file.display());
    }
}

/// The status kinds a crate's cards colour, read from their rules (`"status_ok" ? Theme.ok`), as Python reads its stylesheet.
fn styled_kinds(slint: &str) -> Vec<String> {
    let mut styled = Vec::new();
    for (at, _) in slint.match_indices("\"status_") {
        let kind: String = slint[at + 1..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let tail = slint[at + 2 + kind.len()..].trim_start();
        // A rule can take a short name too: `"status_ok" || kind == "ok" ? Theme.ok`
        let tail = tail.strip_prefix("||").and_then(|t| t.find('?').map(|q| &t[q..])).unwrap_or(tail);
        let Some(colour) = tail.strip_prefix('?').map(str::trim_start) else { continue };
        // The Status widget takes the short name (`"status_ok" ? "ok" : ... : ""`) and does the colouring; its empty arm is the quiet one
        if colour.starts_with('"') {
            styled.push(kind);
            styled.push("status_dim".to_string());
            continue;
        }
        if !colour.starts_with("Theme.") {
            continue;
        }
        styled.push(kind);
        // The chain's last arm is the colour everything else gets, so a dim one styles status_dim
        let after: String = colour.chars().skip_while(|c| c.is_alphanumeric() || *c == '.' || *c == '-').collect();
        let last = after.trim_start().strip_prefix(':').map_or("", str::trim_start);
        if ["Theme.dim", "Theme.text-dim", "Theme.text-faint", "Theme.ink2", "Theme.faint"].iter().any(|dim| last.starts_with(dim)) {
            styled.push("status_dim".to_string());
        }
    }
    styled
}

#[test]
fn status_kinds_are_ones_the_cards_style() {
    // A kind the cards don't colour leaves its text unstyled, as "warn" did for Notes, Desk, Chroma key and QR reader
    fn slint_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n != "target" && n != "example-plugins") {
                    slint_files(&path, out);
                }
            } else if path.extension().is_some_and(|e| e == "slint") {
                out.push(path);
            }
        }
    }
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates");
    let (mut used, mut unknown, mut rules) = (0, Vec::new(), 0);
    for entry in std::fs::read_dir(&crates).unwrap().flatten() {
        let mut files = Vec::new();
        slint_files(&entry.path(), &mut files);
        // Each crate's cards have their own rules, so a kind has to be styled where it's used
        let styled: Vec<String> = files.iter().flat_map(|file| styled_kinds(&std::fs::read_to_string(file).unwrap())).collect();
        rules += styled.len();
        rust_files(&entry.path(), &mut files);
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            for (at, _) in text.match_indices("\"status_") {
                let kind: String = text[at + 1..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                // A kind built up from a word ("status_" + kind) is checked where the word is
                if kind == "status_" {
                    continue;
                }
                // The Microphone card's dialog text is meant to be in the plain text colour, which is what no rule gives
                if kind == "status_none" && file.ends_with("audio/ui/microphone.slint") {
                    continue;
                }
                used += 1;
                // The cards a table of controls makes show it with the kit's own StatusUnfold
                if !styled.contains(&kind) && !file.ends_with("core/src/controls.rs") {
                    unknown.push(format!("{}: {kind}", file.strip_prefix(&crates).unwrap_or(&file).display()));
                }
            }
        }
    }
    assert!(used > 50, "found only {used} kinds");
    assert!(rules > 20, "found only {rules} colour rules");
    assert!(unknown.is_empty(), "{}", unknown.join("\n"));
}

/// Every file with this ending in a folder and the ones in it.
fn files(folder: PathBuf, kind: &str) -> Vec<PathBuf> {
    let inside = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    inside.flat_map(|p| if p.is_dir() { files(p, kind) } else { vec![p] }).filter(|p| p.to_string_lossy().ends_with(kind)).collect()
}

/// Every property a card lets others set and every callback it has is one its crate names, or nothing sets it and nobody answers it.
#[test]
fn every_name_a_card_declares_is_used() {
    let (mut unused, mut cards) = (Vec::new(), 0);
    for krate in std::fs::read_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates")).unwrap().flatten().map(|e| e.path()) {
        let rust: String = files(krate.join("src"), ".rs").iter().filter(|p| !p.to_string_lossy().ends_with("tests.rs")).map(|p| std::fs::read_to_string(p).unwrap()).collect();
        for text in files(krate.join("ui"), ".slint").iter().map(|p| std::fs::read_to_string(p).unwrap().replace('\r', "")) {
            for card in text.split("export component ").skip(1).filter(|c| c.lines().next().unwrap().contains(" inherits Card")) {
                let name = card.split(' ').next().unwrap();
                // The camera card's names are put together from a table of the phone's controls
                if name == "CameraCard" {
                    continue;
                }
                cards += 1;
                for line in card.split("\n}").next().unwrap().lines() {
                    let declared = line.strip_prefix("    callback ").or_else(|| line.strip_prefix("    in property <").or(line.strip_prefix("    in-out property <"))?.split_once("> ").map(|(_, n)| n));
                    let Some(word) = declared.and_then(|d| d.split([':', ';', '(', ' ']).next()) else { continue };
                    if !rust.contains(&format!("\"{word}\"")) {
                        unused.push(format!("{name}: {word}"));
                    }
                }
            }
        }
    }
    assert!(cards > 30, "only {cards} cards found");
    assert!(unused.is_empty(), "{unused:?}");
}

/// The Mac start check closes the app after 30 s, and compiling the window lister after it started once took longer than that.
#[test]
fn the_mac_start_check_compiles_before_it_starts_the_app() {
    let workflow = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/rust-macos.yml")).unwrap();
    let (compile, start) = (workflow.find("swiftc ").expect("the lister is compiled"), workflow.find("\"$app\" --quit-after").expect("the app is started"));
    assert!(compile < start && !workflow.contains("swift \"$RUNNER_TEMP"));
}

/// Where a program may use the system's temp folder itself, and how often. Tests take `telescope_core::testing::scratch_dir`, whose folders go when the test ends.
const TEMP_FOLDER: &[(&str, usize, &str)] = &[
    ("crates/core/src/away.rs", 1, "settings while their server is away"),
    ("app/src/cli.rs", 1, "a profile that isn't there"),
    ("app/src/dev.rs", 1, "the dev app's profile"),
    ("app/src/main.rs", 1, "whether it runs from inside a zip"),
    ("app/src/scenes.rs", 1, "a plugin that writes nothing in a scene"),
    ("crates/audio/src/backend.rs", 1, "the VB-Cable download"),
    ("crates/audio/src/virtual_mic.rs", 1, "the microphone's pipe without a runtime folder"),
    ("crates/core/src/diagnostics.rs", 1, "the log"),
    ("crates/core/src/system.rs", 1, "a test that only asks for its free space"),
    ("crates/core/src/testing.rs", 2, "scratch_dir"),
    ("crates/outputs/src/webcam_capture/gphoto_stills.rs", 1, "photos their own folder didn't take"),
    ("crates/plugin-host/src/updater.rs", 2, "plugin updates, and a test of their folders' names"),
    ("crates/system/src/updates_plugin.rs", 2, "app updates"),
];

#[test]
fn tests_make_their_folders_with_scratch_dir() {
    let rust = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    let sources: Vec<PathBuf> = ["app/src", "app/tests", "crates"].into_iter().flat_map(|folder| files(rust.join(folder), ".rs")).collect();
    assert!(sources.iter().any(|f| f.ends_with("tests/integration.rs")), "the tests are looked at too");
    let mut wrong = Vec::new();
    for file in sources {
        let name = file.strip_prefix(&rust).unwrap().to_string_lossy().replace('\\', "/");
        let used = std::fs::read_to_string(&file).unwrap().matches(concat!("env::temp", "_dir()")).count();
        let allowed = TEMP_FOLDER.iter().find(|(path, ..)| *path == name).map_or(0, |(_, times, _)| *times);
        if used != allowed {
            wrong.push(format!("{name} uses the temp folder {used} times and not {allowed}"));
        }
    }
    assert!(wrong.is_empty(), "A test's folder comes from telescope_core::testing::scratch_dir. If the app itself needs it, change TEMP_FOLDER: {wrong:#?}");
}

/// An element of a .slint file: what opens it, its line, what is in it outside its children, and what it is in.
struct Element {
    head: String,
    line: usize,
    own: String,
    parent: Option<usize>,
}

/// The elements of a .slint file, outer ones first, with the words in strings and comments left out.
fn elements(text: &str) -> Vec<Element> {
    let (mut all, mut open, mut line): (Vec<Element>, Vec<usize>, usize) = (Vec::new(), Vec::new(), 1);
    let (mut said, mut rest) = (String::new(), text.chars().peekable());
    while let Some(c) = rest.next() {
        match c {
            '"' => {
                while let Some(c) = rest.next().filter(|c| *c != '"') {
                    if c == '\\' {
                        rest.next();
                    }
                }
            }
            '/' if rest.peek() == Some(&'/') => while rest.peek().is_some_and(|c| *c != '\n') { rest.next(); },
            '{' | '}' => {
                let words = std::mem::take(&mut said);
                if let Some(at) = open.last() {
                    all[*at].own += &words;
                }
                if c == '{' {
                    let head = words.rsplit(';').next().unwrap().trim().to_string();
                    all.push(Element { head, line, own: String::new(), parent: open.last().copied() });
                    open.push(all.len() - 1);
                } else {
                    open.pop();
                }
            }
            _ => {
                line += usize::from(c == '\n');
                said.push(c);
            }
        }
    }
    all
}

/// The plain one-line texts that sit in the middle of a box people can see, by line.
fn uncentred_words(text: &str) -> Vec<usize> {
    let all = elements(text);
    let is = |e: &Element, kind: &str| e.head == kind || e.head.ends_with(&format!(" {kind}"));
    let boxed = |e: &Element| is(e, "Well") || is(e, "Ghost") || is(e, "Rectangle") && ["background:", "border-radius:", "border-width:"].iter().any(|p| e.own.contains(p));
    all.iter().filter(|e| is(e, "Text") && !e.head.contains("component ")).filter(|e| {
        let mut around = e.parent.map(|p| &all[p]);
        let direct = around.is_some_and(boxed);
        while let Some(layout) = around.filter(|a| is(a, "HorizontalLayout")) {
            around = layout.parent.map(|p| &all[p]);
        }
        // One with a place of its own, such as a dial's, isn't on the box's middle
        let placed = e.own.split_once(" y: ").is_some_and(|(_, y)| !y.starts_with("0px") && !y.split(';').next().unwrap().contains("parent.height"));
        let centred = !placed && (direct || e.own.contains("vertical-alignment: center"));
        around.is_some_and(boxed) && centred && !["word-height(", "words-height(", "wrap:", "visible: false"].iter().any(|p| e.own.contains(p))
    }).map(|e| e.line).collect()
}

/// The texts that wrap and still take the height of one line, by line.
fn shortened_wraps(text: &str) -> Vec<usize> {
    elements(text).iter().filter(|e| e.own.contains("word-height(") && e.own.contains("wrap:") && !e.own.contains("wrap: no-wrap")).map(|e| e.line).collect()
}

/// A plain Text in the middle of a pill, a button or a bar sits up to 2 pixels low: see `word-height` in the kit's theme.slint.
#[test]
fn words_in_a_box_are_on_its_middle() {
    let pill = "component Pill inherits Rectangle {\n    background: red;\n    HorizontalLayout {\n        KIND { text: \"a } b\"; vertical-alignment: center; }\n    }\n}";
    assert_eq!(uncentred_words(&pill.replace("KIND", "word := Text")), [4], "the check doesn't see a pill with plain text");
    assert!(uncentred_words(&pill.replace("KIND", "word := Word")).is_empty());
    let wraps = "component Note inherits Rectangle {\n    Text { wrap: word-wrap; height: Theme.word-height(parent.height, self.font-size); }\n}";
    assert_eq!(shortened_wraps(wraps), [2], "the check doesn't see a text that loses its last line");
    let (mut low, mut short) = (Vec::new(), Vec::new());
    for krate in std::fs::read_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates")).unwrap().flatten() {
        for file in files(krate.path().join("ui"), ".slint") {
            let text = std::fs::read_to_string(&file).unwrap();
            let lines = uncentred_words(&text);
            short.extend(shortened_wraps(&text).iter().map(|line| format!("{}:{line}: write `Theme.words-height(parent.height, self.font-size, self.preferred-height)`", file.display())));
            low.extend(lines.iter().map(|line| format!("{}:{line}: write `Word {{` in place of `Text {{` (`ink` is its colour)", file.display())));
        }
    }
    assert!(short.is_empty(), "text that loses its last line:\n{}", short.join("\n"));
    assert!(low.is_empty(), "text in a box that sits low:\n{}", low.join("\n"));
}
