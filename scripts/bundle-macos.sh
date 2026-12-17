#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "Building release binaries (agent-core + gui)…"
cargo build --release -p agent-core -p gui

APP="$ROOT/target/release/Agent Max.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$ROOT/target/release/gui" "$APP/Contents/MacOS/Agent Max"
cp "$ROOT/target/release/agent-core" "$APP/Contents/MacOS/agent-core"
chmod +x "$APP/Contents/MacOS/Agent Max" "$APP/Contents/MacOS/agent-core"

if [ -f "$ROOT/assets/AgentMax.icns" ]; then
  cp "$ROOT/assets/AgentMax.icns" "$APP/Contents/Resources/AgentMax.icns"
fi

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleExecutable</key>
  <string>Agent Max</string>
  <key>CFBundleIconFile</key>
  <string>AgentMax</string>
  <key>CFBundleIdentifier</key>
  <string>dev.maxhastings.agent-max</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Agent Max</string>
  <key>CFBundleDisplayName</key>
  <string>Agent Max</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>0.1.1</string>
  <key>CFBundleVersion</key>
  <string>2</string>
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
