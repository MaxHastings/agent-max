#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$ROOT"

echo "Building release binaries (agent-core + gui)…"
cargo build --release -p agent-core -p gui -p agent-max-updater

PACKAGE_DIR="${AGENT_MAX_PACKAGE_DIR:-$ROOT/target/release}"
case "$PACKAGE_DIR" in "$ROOT/target/"*) ;; *) echo "Package output must be under this checkout target directory" >&2; exit 1 ;; esac
mkdir -p "$PACKAGE_DIR"
PACKAGE_DIR="$(cd "$PACKAGE_DIR" && pwd -P)"
case "$PACKAGE_DIR" in "$ROOT/target/"*) ;; *) echo "Package output escaped target directory" >&2; exit 1 ;; esac
APP="$PACKAGE_DIR/Agent Max.app"
if /bin/ps -axo command= | awk -v prefix="$APP/Contents/MacOS/" 'index($0,prefix)==1 {found=1} END{exit !found}'; then
  echo "This bundle has running processes; choose a new AGENT_MAX_PACKAGE_DIR." >&2; exit 1
fi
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
  <string>0.5.2</string>
  <key>CFBundleVersion</key>
  <string>21</string>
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

DIST="$PACKAGE_DIR/Agent-Max-macOS-arm64"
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
