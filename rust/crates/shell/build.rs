//! Stamps the compiler that saved windows come from (src/saved.rs): a change to the vendored Slint or to any dependency's version makes older ones unreadable.

use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

fn sources(folder: &Path, files: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", folder.display());
    for path in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()) {
        if path.is_dir() {
            sources(&path, files);
        } else if path.extension().is_some_and(|e| e == "rs" || e == "slint") {
            files.push(path);
        }
    }
}

fn main() {
    // Relative to this crate, where Cargo runs build scripts: with a checkout's full path in it, no other checkout could take the result over
    let rust = Path::new("../..");
    let mut files = vec![rust.join("Cargo.lock")];
    sources(&rust.join("vendor/slint-interpreter"), &mut files);
    // Slint's compiler comes from crates.io, which Cargo.lock covers, unless someone vendors it
    let compiler = rust.join("vendor/i-slint-compiler");
    if compiler.exists() {
        sources(&compiler, &mut files);
    }
    files.sort();
    let mut stamp = std::collections::hash_map::DefaultHasher::new();
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        // Line endings differ between checkouts, the code doesn't
        std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display())).replace("\r\n", "\n").hash(&mut stamp);
    }
    println!("cargo:rustc-env=TELESCOPE_UI_STAMP={:016x}", stamp.finish());
}
