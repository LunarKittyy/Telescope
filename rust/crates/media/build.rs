// `ffmpeg` is set wherever this build links FFmpeg: always on Linux and macOS, on Windows with the ffmpeg-windows feature
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(ffmpeg)");
    println!("cargo::rustc-check-cfg=cfg(surfaces)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os == "linux" || os == "macos" || std::env::var_os("CARGO_FEATURE_FFMPEG_WINDOWS").is_some() {
        println!("cargo::rustc-cfg=ffmpeg");
    }
    // Decoded pictures can stay on the card (VA-API on Linux, D3D11VA on Windows)
    if os == "linux" || (os == "windows" && std::env::var_os("CARGO_FEATURE_FFMPEG_WINDOWS").is_some()) {
        println!("cargo::rustc-cfg=surfaces");
    }
}
