#!/usr/bin/env bash
# Reproducibly build tools/scrcpy_hybrid/scrcpy-server from upstream scrcpy 5.0.1.
# Requires JDK 17+ in PATH and ANDROID_HOME with android-36 & build-tools/36.0.0.
set -euo pipefail
: "${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK directory}"
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/scrcpy-hybrid.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
cd "$work"
if [ -n "${SCRCPY_SOURCE_ARCHIVE:-}" ]; then
    cp "$SCRCPY_SOURCE_ARCHIVE" source.tgz
else
    curl -fsSL --max-time 90 https://codeload.github.com/Genymobile/scrcpy/tar.gz/refs/tags/v5.0.1 -o source.tgz
fi
echo 'a24b996ac23d0f674d3237c00b39a97829d8acbe9e1657a6c216fd51ea488ee5  source.tgz' | shasum -a 256 -c -
tar -xzf source.tgz
cd scrcpy-5.0.1/server
cp "$here/HybridGate.java" src/main/java/com/genymobile/scrcpy/video/
patch -p1 < "$here/hybrid.patch"
mkdir "$work/out"
BUILD_DIR="$work/out" bash "$PWD/build_without_gradle.sh"
cp "$work/out/scrcpy-server" "$here/scrcpy-server"
cp "$work/scrcpy-5.0.1/LICENSE" "$here/LICENSE"
echo "Built $here/scrcpy-server ($(wc -c < "$here/scrcpy-server") bytes)"
