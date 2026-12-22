//! Names the compiler that saved windows come from (src/saved.rs): a change to the vendored interpreter or to any dependency's version makes older ones unreadable.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;

fn main() {
    let rust = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets it")).join("../..");
    let vendored = rust.join("vendor/slint-interpreter");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&vendored).expect("the vendored interpreter").flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "rs")).collect();
    files.push(rust.join("Cargo.lock"));
    files.sort();
    let mut stamp = std::collections::hash_map::DefaultHasher::new();
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        // Line endings differ between checkouts, the code doesn't
        std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display())).replace("\r\n", "\n").hash(&mut stamp);
    }
    println!("cargo:rerun-if-changed={}", vendored.display());
    println!("cargo:rustc-env=TELESCOPE_UI_STAMP={:016x}", stamp.finish());
}
