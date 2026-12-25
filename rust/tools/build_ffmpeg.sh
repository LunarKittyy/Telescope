#!/usr/bin/env bash
# Builds the small LGPL FFmpeg the release packages ship: only the decoders and hardware paths the app calls, the demuxers and protocols for RTSP, SRT, RTMP and HTTP streams, no programs, no encoders.
# Usage: build_ffmpeg.sh linux|windows OUT [DOWNLOADS]
# Runs on Ubuntu 22.04 (CI's rust-package.yml, or `docker run ubuntu:22.04` here), which sets how old a Linux the package still runs on.
# Linux needs: build-essential cmake nasm patchelf pkg-config libva-dev libdrm-dev zlib1g-dev
# Windows also needs: gcc-mingw-w64-x86-64-win32 g++-mingw-w64-x86-64-win32 libz-mingw-w64-dev (the win32 thread model, so no libwinpthread DLL comes along)
# The GPL build with libx264 stays for tests only: nothing here may turn on --enable-gpl.
set -euo pipefail

FFMPEG_VERSION=8.1.3
FFMPEG_SHA256=7138d28c96d9d3e3af4ee3d8cad72741f8ffb40da90c1112235dea3ecd3178a3
NVCODEC_VERSION=12.2.72.0
NVCODEC_SHA256=dbeaec433d93b850714760282f1d0992b1254fc3b5a6cb7d76fc1340a1e47563
# Every decoder the app opens (media/src/ffmpeg.rs and sound.rs)
DECODERS=h264,hevc,mjpeg,vp8,opus,aac,pcm_mulaw,pcm_alaw,png,webp,bmp
# The sound ones cut what MPEG-TS carries into frames
PARSERS=h264,hevc,aac,opus
# Network streams (media/src/netfeed.rs): rtsp pulls video and sound from a phone or camera, mpegts is what SRT carries, flv is what RTMP carries.
# Over HTTP come those two, mov (MP4), matroska (WebM too), h264 and hevc. The app downloads them itself, so no HTTP or TLS is needed here.
# Everything else a demuxer or protocol needs comes along through FFmpeg's own dependency list (configure prints it into BUILD.txt)
# The MPEG-TS one recognises AAC with the aac one and holds the picture back for seconds without it
DEMUXERS=rtsp,mpegts,flv,aac,mov,matroska,h264,hevc
PROTOCOLS=tcp,udp,rtp,rtmp,libsrt
# SRT, built here as a static library without encryption (so no OpenSSL or mbed TLS) and linked into libavformat. MPL-2.0, its licence ships with the package
SRT_VERSION=1.5.7
SRT_SHA256=017cd1e437ef2073a4dd10ddf7b55e86bc3d6ebac0393d13bd22f6a57055d32b
JOBS=${FFMPEG_JOBS:-3}

target=${1:?linux or windows}
out=$(realpath -m "${2:?output folder}")
downloads=$(realpath -m "${3:-$out.downloads}")
work=$out.work

fetch() {
    local url=$1 file=$downloads/$2 sum=$3
    if [ ! -f "$file" ]; then
        # Into a .part file first, so a download cut short is never taken for the real one on the next run
        download() { curl -fsSL --connect-timeout 30 --retry 3 --retry-all-errors --retry-delay 10 -o "$file.part" "$1"; }
        download "$url" || { [ -n "${4:-}" ] && download "$4"; } || { rm -f "$file.part"; echo "Couldn't download $2" >&2; return 1; }
        mv "$file.part" "$file"
    fi
    echo "$sum  $file" | sha256sum -c --quiet -
}

mkdir -p "$downloads"
rm -rf "$work" "$out"
mkdir -p "$work" "$out"
fetch "https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VERSION.tar.xz" "ffmpeg-$FFMPEG_VERSION.tar.xz" "$FFMPEG_SHA256" \
    "https://distfiles.alpinelinux.org/distfiles/edge/ffmpeg-$FFMPEG_VERSION.tar.xz"
fetch "https://github.com/FFmpeg/nv-codec-headers/archive/refs/tags/n$NVCODEC_VERSION.tar.gz" "nv-codec-headers-$NVCODEC_VERSION.tar.gz" "$NVCODEC_SHA256"
tar -xf "$downloads/ffmpeg-$FFMPEG_VERSION.tar.xz" -C "$work"
tar -xf "$downloads/nv-codec-headers-$NVCODEC_VERSION.tar.gz" -C "$work"
fetch "https://github.com/Haivision/srt/archive/refs/tags/v$SRT_VERSION.tar.gz" "srt-v$SRT_VERSION.tar.gz" "$SRT_SHA256"
tar -xf "$downloads/srt-v$SRT_VERSION.tar.gz" -C "$work"
# libsrt's destructor on Windows can leave the process hanging at exit after a stream (its own comment there says so), so it returns at once
srt_api="$work/srt-$SRT_VERSION/srtcore/api.cpp"
sed -i '/^srt::CUDTUnited::~CUDTUnited()/,/^{/ s/^{/{\n#ifdef _WIN32\n    return;\n#endif/' "$srt_api"
grep -A2 -m1 -x '{' <(sed -n '/^srt::CUDTUnited::~CUDTUnited()/,$p' "$srt_api") | grep -q 'return;' || { echo "the libsrt exit patch no longer applies" >&2; exit 1; }

# NVDEC's headers only: the driver's library is opened at run time, so nothing links against it
make -C "$work/nv-codec-headers-n$NVCODEC_VERSION" PREFIX="$work/nv" install >/dev/null
export PKG_CONFIG_PATH="$work/nv/lib/pkgconfig:$work/srt/lib/pkgconfig${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"

flags=(
    --prefix="$out" --enable-shared --disable-static --enable-pic
    --disable-autodetect --disable-everything --disable-programs --disable-doc --disable-debug --enable-network
    --disable-avdevice --enable-avformat --disable-avfilter
    --enable-decoder="$DECODERS" --enable-parser="$PARSERS"
    --enable-demuxer="$DEMUXERS" --enable-protocol="$PROTOCOLS" --enable-libsrt
    --pkg-config-flags=--static
    --enable-zlib --enable-ffnvcodec --enable-nvdec --enable-hwaccel=h264_nvdec,hevc_nvdec
)
case $target in
    linux)
        # libdrm is what lets VA-API hand a decoded picture to Vulkan on the card (media/src/vaapi_import.rs); without it every one is copied through memory
        flags+=(--enable-vaapi --enable-libdrm --enable-hwaccel=h264_vaapi,hevc_vaapi)
        ;;
    windows)
        flags+=(--target-os=mingw32 --arch=x86_64 --enable-cross-compile --cross-prefix=x86_64-w64-mingw32- --pkg-config=pkg-config
                --enable-w32threads --enable-d3d11va --enable-dxva2 --disable-stripping
                --enable-hwaccel=h264_d3d11va,h264_d3d11va2,h264_dxva2,hevc_d3d11va,hevc_d3d11va2,hevc_dxva2
                --extra-ldflags=-static-libgcc --extra-ldflags=-Wl,--no-insert-timestamp --extra-ldflags="-L$work/zlib"
                # libsrt is C++ and uses pthreads: -static brings its runtime and winpthreads in as archives, so no DLL for either ships
                # (-lstdc++ comes after -lsrt, since pkg-config puts libstdc++ before it)
                --extra-ldflags=-static --extra-libs=-lstdc++)
        # A folder with only the static zlib, so no zlib1.dll has to ship
        mkdir -p "$work/zlib"
        cp /usr/x86_64-w64-mingw32/lib/libz.a "$work/zlib/"
        ;;
    *) echo "linux or windows, not $target" >&2; exit 2 ;;
esac

# libsrt for FFmpeg's libsrt protocol, as a static library so no DLL or .so of its own ships (libavformat carries it)
srt_flags=(-DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$work/srt" -DCMAKE_INSTALL_LIBDIR=lib -DCMAKE_POSITION_INDEPENDENT_CODE=ON
           -DENABLE_SHARED=OFF -DENABLE_STATIC=ON -DENABLE_ENCRYPTION=OFF -DENABLE_APPS=OFF -DENABLE_TESTING=OFF -DENABLE_UNITTESTS=OFF -DENABLE_EXAMPLES=OFF)
if [ "$target" = windows ]; then
    cat > "$work/mingw.cmake" <<'EOT'
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR x86_64)
set(CMAKE_C_COMPILER x86_64-w64-mingw32-gcc)
set(CMAKE_CXX_COMPILER x86_64-w64-mingw32-g++)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_C_FLAGS_INIT "-static-libgcc")
set(CMAKE_CXX_FLAGS_INIT "-static-libgcc -static-libstdc++")
EOT
    srt_flags+=(-DCMAKE_TOOLCHAIN_FILE="$work/mingw.cmake")
fi
cmake -S "$work/srt-$SRT_VERSION" -B "$work/srt-build" "${srt_flags[@]}" >/dev/null
cmake --build "$work/srt-build" -j"$JOBS" >/dev/null
cmake --install "$work/srt-build" >/dev/null

cd "$work/ffmpeg-$FFMPEG_VERSION"
./configure "${flags[@]}"
if grep -q 'CONFIG_GPL 1\|CONFIG_NONFREE 1' config.h; then
    echo "This build must stay LGPL" >&2
    exit 1
fi
make -j"$JOBS"
make install
if [ "$target" = windows ]; then
    x86_64-w64-mingw32-strip "$out"/bin/*.dll
else
    # The Opus decoder pulls in swresample, which only finds its way through libavcodec's own search path
    find "$out/lib" -maxdepth 1 -type f -name 'lib*.so.*' -exec patchelf --set-rpath '$ORIGIN' {} +
fi
cp COPYING.LGPLv2.1 "$out/"
cp "$work/srt-$SRT_VERSION/LICENSE" "$out/LICENSE.srt-MPL-2.0"
{
    echo "FFmpeg $FFMPEG_VERSION, https://ffmpeg.org/releases/ffmpeg-$FFMPEG_VERSION.tar.xz (sha256 $FFMPEG_SHA256)"
    echo "libsrt $SRT_VERSION built into libavformat, without encryption and with the Windows exit change in build_ffmpeg.sh, https://github.com/Haivision/srt/archive/refs/tags/v$SRT_VERSION.tar.gz (sha256 $SRT_SHA256)"
    echo "Configured with: ${flags[*]}"
} > "$out/BUILD.txt"
rm -rf "$work"
echo "FFmpeg $FFMPEG_VERSION for $target is in $out"
