#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/target/dev/HerCode.app"
BIN_DIR="$ROOT/target/debug"
ICON_PNG="$ROOT/assets/hercode/icon.png"

if [[ ! -x "$BIN_DIR/winc" || ! -x "$BIN_DIR/winc-pty" ]]; then
  echo "Missing debug binaries; run: cargo build --locked -p winc -p winc-pty" >&2
  exit 1
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp -c "$BIN_DIR/winc" "$APP/Contents/MacOS/HerCode" 2>/dev/null || cp "$BIN_DIR/winc" "$APP/Contents/MacOS/HerCode"
cp -c "$BIN_DIR/winc-pty" "$APP/Contents/MacOS/winc-pty" 2>/dev/null || cp "$BIN_DIR/winc-pty" "$APP/Contents/MacOS/winc-pty"

if [[ -f "$ICON_PNG" ]]; then
  ICONSET="$(mktemp -d)/HerCode.iconset"
  mkdir -p "$ICONSET"
  for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$ICON_PNG" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
    dbl=$((sz * 2))
    sips -z "$dbl" "$dbl" "$ICON_PNG" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/HerCode.icns"
  rm -rf "$(dirname "$ICONSET")"
fi

VERSION="$(tr -d '[:space:]' < "$ROOT/VERSION")"
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>HerCode</string>
  <key>CFBundleDisplayName</key>
  <string>HerCode</string>
  <key>CFBundleIdentifier</key>
  <string>dev.hercode.app</string>
  <key>CFBundleExecutable</key>
  <string>HerCode</string>
  <key>CFBundleIconFile</key>
  <string>HerCode</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST

echo "Built $APP"

CLI_LINK="$HOME/.local/bin/hercode"
mkdir -p "$HOME/.local/bin"
if [[ -L "$CLI_LINK" || ! -e "$CLI_LINK" ]]; then
  ln -sfn "$APP/Contents/MacOS/HerCode" "$CLI_LINK"
  echo "Linked $CLI_LINK -> $APP/Contents/MacOS/HerCode"
else
  echo "Note: $CLI_LINK exists and is not a symlink; leaving it untouched." >&2
fi
