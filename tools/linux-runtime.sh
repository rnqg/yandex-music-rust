#!/bin/bash
set -euo pipefail

if [[ $# != 1 || -e "$1" ]]; then
    echo 'Usage: bash tools/linux-runtime.sh /new/runtime/directory' >&2
    exit 1
fi
output="$1"
work="$(mktemp -d -t music-runtime.XXXXXX)"
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
curl -fsSL --retry 2 -o "$work/runtime.tgz" 'https://github.com/microsoft/onnxruntime/releases/download/v1.31.0/onnxruntime-linux-x64-1.31.0.tgz'
echo "cc5c72baf5ae5c8238a6841f0897227be2d02826b9cf98eaf02fdefaeeb03a57  $work/runtime.tgz" | sha256sum -c --quiet
tar -xzf "$work/runtime.tgz" -C "$work"
test -f "$work/onnxruntime-linux-x64-1.31.0/lib/libonnxruntime.so.1.31.0"
mv -n "$work/onnxruntime-linux-x64-1.31.0" "$output"
test ! -e "$work/onnxruntime-linux-x64-1.31.0"
