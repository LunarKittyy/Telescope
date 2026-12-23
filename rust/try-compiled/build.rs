//! Compiles the dumped windows to Rust and writes what sets their properties by name.

use regex::Regex;
use std::fmt::Write;
use std::path::{Path, PathBuf};

const WINDOWS: [(&str, &str, &str); 5] = [("popout", "popout", "PreviewPopout"), ("list", "list", "ListWindow"), ("settings", "settings", "TelescopeSettings"), ("window", "window", "TelescopeWindow"), ("all", "window", "TelescopeWindow")];

fn main() {
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=dumps");
    let mut all = String::new();
    for (name, file, component) in WINDOWS {
        if std::env::var_os(format!("CARGO_FEATURE_{}", name.to_uppercase())).is_none() {
            continue;
        }
        let dump = here.join("dumps").join(name);
        let kit = here.join("../crates/ui-kit/ui");
        let start = std::time::Instant::now();
        let mut config = slint_build::CompilerConfiguration::new()
            .with_include_paths(vec![kit.join("menus")])
            .with_library_paths([("ui-kit".to_string(), kit)].into_iter().collect())
            .with_default_translation_context(slint_build::DefaultTranslationContext::None);
        if std::env::var_os("CARGO_FEATURE_LANGUAGES").is_some() {
            config = config.with_bundled_translations(languages(&here, &out));
        }
        let rust = out.join(format!("{name}.rs"));
        slint_build::compile_with_output_path(dump.join(format!("{file}.slint")), &rust, config).unwrap();
        let text = std::fs::read_to_string(&rust).unwrap();
        println!("cargo:warning={name}: slint to Rust in {} ms, {} lines, {:.1} MB", start.elapsed().as_millis(), text.lines().count(), text.len() as f64 / 1e6);
        write!(all, "pub mod {name} {{\n include!({rust:?});\n {}\n}}\n", glue(&text, component)).unwrap();
    }
    std::fs::write(out.join("windows.rs"), all).unwrap();
}

/// locale/sv.po as Slint wants it: sv/LC_MESSAGES/try-compiled.po.
fn languages(here: &Path, out: &Path) -> PathBuf {
    let to = out.join("lang");
    for po in std::fs::read_dir(here.join("../locale")).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "po")) {
        let folder = to.join(po.file_stem().unwrap()).join("LC_MESSAGES");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::copy(&po, folder.join("try-compiled.po")).unwrap();
    }
    to
}

/// `set(ui, global, name, json)` over every public setter, and how each struct is read from JSON.
fn glue(text: &str, component: &str) -> String {
    // From a pattern's match to the brace that closes what it opens
    let block = |head: &str| -> Option<&str> {
        let at = Regex::new(head).unwrap().find(text)?.start();
        let open = at + text[at..].find('{')?;
        let mut depth = 0;
        for (i, b) in text[open..].bytes().enumerate() {
            depth += (b == b'{') as i32 - (b == b'}') as i32;
            if depth == 0 {
                return Some(&text[open..open + i]);
            }
        }
        None
    };
    let setter = Regex::new(r"pub\s+fn\s+set_((?:r#)?\w+)\s*\(\s*&\s*self\s*,\s*value").unwrap();
    let mut out = String::from("use crate::json::FromJson;\n");
    let arms = |head: &str, on: &str| -> String {
        let Some(body) = block(head) else { return String::new() };
        setter.captures_iter(body).map(|c| format!("\"{}\" => {on}.set_{}(FromJson::from_json(value)),\n", c[1].trim_start_matches("r#").replace('_', "-"), &c[1])).collect()
    };
    let own = arms(&format!(r"impl\s+(?:r#)?{component}\s*\{{"), "ui");
    let global = Regex::new(r"impl\s*<\s*'a\s*>\s*(?:r#)?(\w+)\s*<\s*'a\s*>\s*\{").unwrap();
    let mut globals = String::new();
    for g in global.captures_iter(text).map(|c| (c[0].to_string(), c[1].to_string())).collect::<Vec<_>>() {
        write!(globals, "\"{}\" => {{ let g = slint::ComponentHandle::global::<{0}>(ui); match name {{ {} _ => return false }} }}\n", g.1, arms(&regex::escape(&g.0), "g")).unwrap();
    }
    write!(out, "pub fn set(ui: &{component}, global: &str, name: &str, value: &serde_json::Value) -> bool {{ match global {{ \"\" => match name {{ {own} _ => return false }}, {globals} _ => return false }}; true }}\n").unwrap();
    let shape = Regex::new(r"PartialEq\s*,\s*Debug\s*,\s*Clone\s*\)\s*\]\s*pub\s+struct\s+(?:r#)?(\w+)\s*\{([^{}]*)\}").unwrap();
    let field = Regex::new(r"pub\s+((?:r#)?\w+)\s*:").unwrap();
    let mut seen = Vec::new();
    for s in shape.captures_iter(text) {
        if seen.contains(&s[1].to_string()) {
            continue;
        }
        seen.push(s[1].to_string());
        let fields: String = field.captures_iter(&s[2]).map(|f| format!("{}: FromJson::from_json(&v[\"{}\"]), ", &f[1], f[1].trim_start_matches("r#").replace('_', "-"))).collect();
        write!(out, "impl FromJson for {} {{ fn from_json(v: &serde_json::Value) -> Self {{ Self {{ {fields} }} }} }}\n", &s[1]).unwrap();
    }
    out
}
