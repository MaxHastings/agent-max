#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

echo "Building release binaries (agent-core + gui)…"
cargo build --release -p agent-core -p gui -p agent-max-updater

APP="$ROOT/target/release/Agent Max.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$ROOT/target/release/gui" "$APP/Contents/MacOS/Agent Max"
cp "$ROOT/target/release/agent-core" "$APP/Contents/MacOS/agent-core"
cp "$ROOT/target/release/agent-max-updater" "$APP/Contents/MacOS/agent-max-updater"
chmod +x "$APP/Contents/MacOS/Agent Max" "$APP/Contents/MacOS/agent-core" "$APP/Contents/MacOS/agent-max-updater"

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
  <string>0.3.1</string>
  <key>CFBundleVersion</key>
  <string>6</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST

codesign --force --sign - "$APP/Contents/MacOS/agent-core"
codesign --force --sign - "$APP/Contents/MacOS/agent-max-updater"
codesign --force --sign - "$APP"
codesign --verify --deep --strict "$APP"

echo "Built bundle: $APP"
du -sh "$APP"

DIST="$ROOT/target/release/Agent-Max-macOS-arm64"
test "$(lipo -archs "$APP/Contents/MacOS/Agent Max")" = arm64
test "$(lipo -archs "$APP/Contents/MacOS/agent-core")" = arm64
test "$(lipo -archs "$APP/Contents/MacOS/agent-max-updater")" = arm64
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
export COPYFILE_DISABLE=1
ditto --norsrc --noextattr --noacl "$APP" "$STAGE/Agent Max.app"
(cd "$STAGE" && zip -qrX "$STAGE/package.zip" "Agent Max.app" -x '*/.DS_Store' '*/._*' '__MACOSX/*')
mv "$STAGE/package.zip" "$DIST.zip"
ln -s /Applications "$STAGE/Applications"
hdiutil create -ov -volname "Agent Max" -srcfolder "$STAGE" -fs HFS+ -format UDZO "$DIST.dmg"
