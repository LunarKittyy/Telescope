#!/usr/bin/env bash
# Builds Telescope.app and zips it. A macOS test build (very early alpha, work in progress) for Apple Silicon that needs no Homebrew.
# Usage: bundle_macos.sh --ffmpeg DIR [--out DIR] [--channel NAME] [--build N] [--commit SHA]
# DIR comes from `build_ffmpeg.sh macos`. Needs a Mac with Rust and Xcode's command line tools. Signed ad hoc and not notarised.
set -euo pipefail

rust=$(cd "$(dirname "$0")/.." && pwd)
out=$rust/target/dist-macos
channel=alpha
build=0
commit=
ffmpeg=
while [ $# -gt 0 ]; do
    case $1 in
        --ffmpeg) ffmpeg=$(cd "$2" && pwd); shift 2 ;;
        --out) mkdir -p "$2"; out=$(cd "$2" && pwd); shift 2 ;;
        --channel) channel=$2; shift 2 ;;
        --build) build=$2; shift 2 ;;
        --commit) commit=$2; shift 2 ;;
        *) echo "Unknown option $1" >&2; exit 2 ;;
    esac
done
[ -n "$ffmpeg" ] || { echo "Pass --ffmpeg, a build from build_ffmpeg.sh macos" >&2; exit 2; }

# The oldest macOS the build is tried on. FFmpeg's recipe uses the same value
export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-15.0}
bundle_id=io.github.lunarkittyy.telescope

cd "$rust"
FFMPEG_DIR=$ffmpeg TELESCOPE_BUILD=$build TELESCOPE_CHANNEL=$channel TELESCOPE_COMMIT=$commit cargo build --profile nightly --locked -p telescope-app
binary=${CARGO_TARGET_DIR:-target}/nightly/telescope-rs

app=$out/Telescope.app
contents=$app/Contents
rm -rf "${app:?}"
mkdir -p "$contents/MacOS" "$contents/Frameworks" "$contents/Resources"
cp "$binary" "$contents/MacOS/telescope-rs"
# The window's .slint files, fonts and icons are read at run time (telescope_ui_kit::library_path)
cp -R crates/ui-kit/ui "$contents/Resources/ui-kit"
cp ../LICENSE "$contents/Resources/LICENSE"
python3 tools/write_notices.py macos "$ffmpeg" "$contents/Resources/THIRD_PARTY_NOTICES.txt"

# The app's own icon, drawn by the program in each size macOS asks for
iconset=$(mktemp -d)/Telescope.iconset
mkdir "$iconset"
# The program just built looks for FFmpeg by @rpath, which only the bundled copy has set
draw() { DYLD_LIBRARY_PATH="$ffmpeg/lib" "$binary" app-icon "$@"; }
for size in 16 32 128 256 512; do
    draw "$iconset/icon_${size}x${size}.png" "$size"
    draw "$iconset/icon_${size}x${size}@2x.png" "$((size * 2))"
done
iconutil -c icns -o "$contents/Resources/Telescope.icns" "$iconset"

version=$(tr -d '[:space:]' < ../VERSION)
cat > "$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleExecutable</key><string>telescope-rs</string>
    <key>CFBundleIconFile</key><string>Telescope</string>
    <key>CFBundleIdentifier</key><string>$bundle_id</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>Telescope</string>
    <key>CFBundleDisplayName</key><string>Telescope</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$build</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.video</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSLocalNetworkUsageDescription</key>
    <string>Telescope looks for your phone on your network and shows its camera. Without this your phone can't connect.</string>
    <key>NSBonjourServices</key>
    <array>
        <string>_lenslink._tcp</string>
        <string>_telescope._tcp</string>
    </array>
    <key>NSCameraUsageDescription</key>
    <string>Telescope uses a camera on this Mac only when you pick it as a video source.</string>
    <key>NSMicrophoneUsageDescription</key>
    <string>Telescope uses a microphone on this Mac only when you pick it.</string>
</dict>
</plist>
EOF
plutil -lint "$contents/Info.plist"

# Everything the program links that isn't part of macOS goes into Frameworks under a name that points there
dependencies() {
    # The first line names the file. A library's own name comes next
    otool -L "$1" | tail -n +2 | awk '{ print $1 }' | { grep -v -e '^/usr/lib/' -e '^/System/' || true; }
}
pending=("$contents/MacOS/telescope-rs")
while [ ${#pending[@]} -gt 0 ]; do
    file=${pending[0]}
    pending=(${pending[@]+"${pending[@]:1}"})
    for dependency in $(dependencies "$file"); do
        name=$(basename "$dependency")
        if [ "$file" != "$contents/MacOS/telescope-rs" ] && [ "$name" = "$(basename "$file")" ]; then
            continue
        fi
        if [ ! -f "$contents/Frameworks/$name" ]; then
            case $dependency in
                @*) source=$ffmpeg/lib/$name ;;
                *) source=$dependency ;;
            esac
            cp -L "$source" "$contents/Frameworks/$name"
            chmod 755 "$contents/Frameworks/$name"
            install_name_tool -id "@rpath/$name" "$contents/Frameworks/$name"
            pending+=("$contents/Frameworks/$name")
        fi
        [ "$dependency" = "@rpath/$name" ] || install_name_tool -change "$dependency" "@rpath/$name" "$file"
    done
done
# Paths from the build machine go, or a library of the same name there would be picked up
for file in "$contents/MacOS/telescope-rs" "$contents"/Frameworks/*.dylib; do
    for path in $(otool -l "$file" | awk '/LC_RPATH/ { found = 1 } found && $1 == "path" { print $2; found = 0 }'); do
        install_name_tool -delete_rpath "$path" "$file"
    done
done
install_name_tool -add_rpath @executable_path/../Frameworks "$contents/MacOS/telescope-rs"

# Ad hoc signatures, inner files first. No hardened runtime: it only counts for notarising. With no developer team it would refuse our own libraries
for library in "$contents"/Frameworks/*.dylib; do
    codesign --force --sign - --timestamp=none "$library"
done
codesign --force --sign - --timestamp=none --identifier "$bundle_id" "$app"
codesign --verify --deep --strict --verbose=2 "$app"

echo "Linked libraries of each file, with its oldest macOS:"
failed=
for file in "$contents/MacOS/telescope-rs" "$contents"/Frameworks/*.dylib; do
    echo "== ${file#"$out"/}"
    otool -L "$file" | tail -n +2
    if otool -L "$file" | tail -n +2 | grep -q -e /opt/homebrew -e /usr/local; then
        echo "$file links something outside macOS and the bundle" >&2
        failed=1
    fi
    minos=$(vtool -show-build "$file" | awk '$1 == "minos" { print $2 }')
    echo "minos $minos"
    if [ "$(printf '%s\n%s\n' "$minos" "$MACOSX_DEPLOYMENT_TARGET" | sort -V | tail -1)" != "$MACOSX_DEPLOYMENT_TARGET" ]; then
        echo "$file needs macOS $minos, newer than $MACOSX_DEPLOYMENT_TARGET" >&2
        failed=1
    fi
done
[ -z "$failed" ]
lipo -archs "$contents/MacOS/telescope-rs"

# ditto keeps the signature and any symlinks
ditto -c -k --sequesterRsrc --keepParent "$app" "$out/Telescope-macOS-test.zip"
du -sh "$app" "$out/Telescope-macOS-test.zip"
