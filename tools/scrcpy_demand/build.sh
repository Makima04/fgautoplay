#!/bin/bash
# Build a throwaway scrcpy 5.0.1 server. Run with JDK 17 and Android SDK 36.
set -eu
: "${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK directory}"
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/scrcpy-probe.XXXXXXXX")
cd "$work"
if [ -n "${SCRCPY_SOURCE_ARCHIVE:-}" ]; then
    cp "$SCRCPY_SOURCE_ARCHIVE" source.tgz
else
    curl -fsSL --max-time 90 https://codeload.github.com/Genymobile/scrcpy/tar.gz/refs/tags/v5.0.1 -o source.tgz
fi
echo 'a24b996ac23d0f674d3237c00b39a97829d8acbe9e1657a6c216fd51ea488ee5  source.tgz' | shasum -a 256 -c -
tar -xzf source.tgz
cd scrcpy-5.0.1/server
cp "$here/DemandGate.java" src/main/java/com/genymobile/scrcpy/video/
patch -p1 < "$here/probe.patch"
mkdir "$work/out"
BUILD_DIR="$work/out" bash "$PWD/build_without_gradle.sh"
echo "$work/out/scrcpy-server"
