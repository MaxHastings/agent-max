#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "Building release binaries (agent-core + gui)…"
cargo build --release -p agent-core -p gui

APP="$ROOT/target/release/Pi-Max.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$ROOT/target/release/gui" "$APP/Contents/MacOS/Pi-Max"
cp "$ROOT/target/release/agent-core" "$APP/Contents/MacOS/agent-core"
chmod +x "$APP/Contents/MacOS/Pi-Max" "$APP/Contents/MacOS/agent-core"

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>Pi-Max</string>
  <key>CFBundleIdentifier</key>
  <string>dev.maxhastings.pi-max-rust</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Pi-Max</string>
  <key>CFBundleDisplayName</key>
  <string>Pi-Max</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.0</string>
  <key>CFBundleVersion</key>
  <string>1</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST

codesign --force --deep --sign - "$APP" >/dev/null 2>&1 || true

echo "Built bundle: $APP"
du -sh "$APP"
