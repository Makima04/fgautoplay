#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ICON_SRC="$ROOT/rust/crates/fgo-gpui/assets/app_icon.png"
APP_DIR="$ROOT/dist/FGA.app"
CONTENTS="$APP_DIR/Contents"
ICONSET="$(mktemp -d)/AppIcon.iconset"

if [[ ! -f "$ICON_SRC" ]]; then
  echo "error: missing $ICON_SRC" >&2
  exit 1
fi

echo "[1/3] Building release binary (fgo-gpui)..."
(cd "$ROOT/rust" && cargo build --release -p fgo-gpui)

echo "[2/3] Generating macOS AppIcon.icns..."
mkdir -p "$ICONSET"
for sz in 16 32 64 128 256 512; do
  sips -z "$sz" "$sz" "$ICON_SRC" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
  dbl=$((sz * 2))
  if [[ "$dbl" -le 1024 ]]; then
    sips -z "$dbl" "$dbl" "$ICON_SRC" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
  fi
done

mkdir -p "$CONTENTS/MacOS" "$CONTENTS/Resources"
iconutil -c icns "$ICONSET" -o "$CONTENTS/Resources/AppIcon.icns"
rm -rf "$(dirname "$ICONSET")"

echo "[3/3] Assembling $APP_DIR..."
cp "$ROOT/rust/target/release/fgo-gpui" "$CONTENTS/MacOS/fgo-gpui"
chmod +x "$CONTENTS/MacOS/fgo-gpui"

# Wrapper launcher so double-clicking FGA.app resolves project root reliably even from /Applications
cat > "$CONTENTS/MacOS/fga-launcher" <<EOF
#!/usr/bin/env bash
set -euo pipefail
export FGO_PROJECT_ROOT="\${FGO_PROJECT_ROOT:-$ROOT}"
cd "\$FGO_PROJECT_ROOT"
exec "\$(dirname "\$0")/fgo-gpui" "\$@"
EOF
chmod +x "$CONTENTS/MacOS/fga-launcher"

cat > "$CONTENTS/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleDisplayName</key>
  <string>FGA</string>
  <key>CFBundleExecutable</key>
  <string>fga-launcher</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>io.fga.chaldea.terminal</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>FGA</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.2.0</string>
  <key>CFBundleVersion</key>
  <string>2</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

echo "Done: $APP_DIR"
