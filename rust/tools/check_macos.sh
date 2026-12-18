#!/bin/sh
# Type-checks the workspace for macOS from Linux, no Mac needed. It catches code that doesn't compile there, not what breaks when it runs.
# Rust's macOS standard library comes from a private rustup, and Zig stands in for Apple's C compiler. Everything lives in ~/.cache/telescope-macos-check.
# The FFmpeg bindings are made from this computer's FFmpeg 8 headers, so it needs them installed.
# Usage: tools/check_macos.sh [aarch64-apple-darwin|x86_64-apple-darwin] [extra cargo check arguments]
set -eu

target=${1:-aarch64-apple-darwin}
[ $# -gt 0 ] && shift
case "$target" in
    aarch64-apple-darwin) zigtarget=aarch64-macos ;;
    x86_64-apple-darwin) zigtarget=x86_64-macos ;;
    *) echo "unknown target $target" >&2; exit 2 ;;
esac

zig_version=0.16.0
zig_sha256=70e49664a74374b48b51e6f3fdfbf437f6395d42509050588bd49abe52ba3d00
rust_version=$(sed -n 's/^rust-version *= *"\(.*\)"/\1/p' "$(dirname "$0")/../Cargo.toml" | head -1)
rust_version=${rust_version:-stable}

home=${TELESCOPE_MACOS_CHECK_HOME:-$HOME/.cache/telescope-macos-check}
mkdir -p "$home/wrap"
export RUSTUP_HOME=$home/rustup CARGO_HOME=$home/cargo CARGO_TARGET_DIR=$home/target

if [ ! -x "$home/zig/zig" ]; then
    curl -sSfL "https://ziglang.org/download/$zig_version/zig-x86_64-linux-$zig_version.tar.xz" -o "$home/zig.tar.xz"
    echo "$zig_sha256  $home/zig.tar.xz" | sha256sum -c -
    mkdir -p "$home/zig"
    tar -xf "$home/zig.tar.xz" -C "$home/zig" --strip-components=1
    rm "$home/zig.tar.xz"
fi

if [ ! -x "$CARGO_HOME/bin/cargo" ]; then
    curl -sSfL https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init -o "$home/rustup-init"
    chmod +x "$home/rustup-init"
    "$home/rustup-init" -y --no-modify-path --profile minimal --default-toolchain "$rust_version" >/dev/null
fi
"$CARGO_HOME/bin/rustup" target add "$target" >/dev/null 2>&1

# The C compiler gets flags from cc-rs that Zig rejects, so a wrapper drops them
cat > "$home/wrap/zigcc" <<WRAP
#!/bin/sh
mode=\$1; shift
n=\$#
while [ \$n -gt 0 ]; do
    a=\$1; shift; n=\$((n-1))
    case "\$a" in
        --target=*) ;;
        -arch) shift; n=\$((n-1)) ;;
        *) set -- "\$@" "\$a" ;;
    esac
done
exec "$home/zig/zig" "\$mode" -target $zigtarget "\$@"
WRAP
chmod +x "$home/wrap/zigcc"
printf '#!/bin/sh\nexec "%s/wrap/zigcc" cc "$@"\n' "$home" > "$home/wrap/cc"
printf '#!/bin/sh\nexec "%s/wrap/zigcc" c++ "$@"\n' "$home" > "$home/wrap/cxx"
printf '#!/bin/sh\nexec "%s/zig/zig" ar "$@"\n' "$home" > "$home/wrap/ar"
chmod +x "$home/wrap/cc" "$home/wrap/cxx" "$home/wrap/ar"

var=$(echo "$target" | tr '-' '_')
export "CC_$var=$home/wrap/cc" "CXX_$var=$home/wrap/cxx" "AR_$var=$home/wrap/ar"

# Only FFmpeg's own header folders, so none of Linux's get in, with Zig's copy of Apple's C headers under them
headers=$(pkg-config --variable=includedir libavcodec) || { echo "FFmpeg's headers aren't installed" >&2; exit 1; }
rm -rf "$home/ffmpeg"
mkdir -p "$home/ffmpeg/include" "$home/ffmpeg/lib"
for lib in "$headers"/libav* "$headers"/libsw*; do
    ln -s "$lib" "$home/ffmpeg/include/"
done
export FFMPEG_DIR=$home/ffmpeg
export "BINDGEN_EXTRA_CLANG_ARGS_$var=-nostdinc -isystem $home/zig/lib/include -isystem $home/zig/lib/libc/include/any-darwin-any"

cd "$(dirname "$0")/.."
exec "$CARGO_HOME/bin/cargo" check --workspace --locked --all-targets --target "$target" "$@"
