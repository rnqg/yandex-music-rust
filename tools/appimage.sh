#!/bin/bash
set -euo pipefail

if [[ $# != 1 ]]; then
    echo 'Usage: bash tools/appimage.sh /path/to/music-rust-linux-x86_64.AppImage' >&2
    exit 1
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
output="$1"
if [[ "$output" != /* ]]; then
    output="$PWD/$output"
fi
if [[ -e "$output" ]]; then
    echo "Choose a new AppImage path: $output" >&2
    exit 1
fi
work="$(mktemp -d -t music-rust-appimage.XXXXXX)"
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
cd "$root"
build="${CARGO_TARGET_DIR:-$root/target}"
if [[ "$build" != /* ]]; then
    build="$root/$build"
fi
binary="$build/release/music-rust"
test -x "$binary"
appdir="$work/music-rust.AppDir"
tool="$work/appimagetool"
curl -fsSL -o "$tool" 'https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage'
echo "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0  $tool" | sha256sum -c --quiet
chmod +x "$tool"
install -Dm755 "$binary" "$appdir/usr/bin/music-rust"
install -Dm644 LICENSE "$appdir/usr/share/doc/music-rust/LICENSE"
install -Dm644 NOTICE "$appdir/usr/share/doc/music-rust/NOTICE"
if ldd "$binary" | grep -q 'libonnxruntime.so'; then
    test -n "${ORT_LIB_PATH:-}"
    test -f "$ORT_LIB_PATH/libonnxruntime.so.1.31.0"
    mkdir -p "$appdir/usr/lib"
    cp -a "$ORT_LIB_PATH/"*.so* "$appdir/usr/lib/"
    install -Dm644 "$ORT_LIB_PATH/../LICENSE" "$appdir/usr/share/doc/music-rust/ONNX-Runtime-LICENSE"
    install -Dm644 "$ORT_LIB_PATH/../ThirdPartyNotices.txt" "$appdir/usr/share/doc/music-rust/ONNX-Runtime-NOTICES"
fi
install -Dm644 packaging/music-rust.desktop "$appdir/usr/share/applications/music-rust.desktop"
for size in 16 32 48 64 128 256; do
    install -Dm644 "packaging/icons/$size.png" "$appdir/usr/share/icons/hicolor/${size}x${size}/apps/music-rust.png"
done
ln -s usr/bin/music-rust "$appdir/AppRun"
ln -s usr/share/applications/music-rust.desktop "$appdir/music-rust.desktop"
ln -s usr/share/icons/hicolor/256x256/apps/music-rust.png "$appdir/music-rust.png"
ln -s music-rust.png "$appdir/.DirIcon"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream "$appdir" "$work/music-rust.AppImage"
mv -n "$work/music-rust.AppImage" "$output"
test ! -e "$work/music-rust.AppImage"
