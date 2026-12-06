#!/usr/bin/env bash
set -euo pipefail

export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
ARCH="$(uname -m)"
if [[ "$ARCH" == "arm64" || "$ARCH" == "aarch64" ]]; then
    ARCH="arm64"
else
    ARCH="x86_64"
fi

CORES_DIR="$PROJECT_ROOT/runtime/cores_macos_${ARCH}"
APP_DIR="$PROJECT_ROOT/dist/LanRetro.app"

echo "=== 1. Fetching macOS ($ARCH) Libretro cores ==="
bash "$SCRIPT_DIR/fetch_cores_macos.sh" "$ARCH" "$CORES_DIR"

echo "=== 2. Building Release binary ==="
cd "$PROJECT_ROOT"
cargo build --release

echo "=== 3. Generating LanRetro.icns ==="
ICONSET_DIR="$(mktemp -d)/LanRetro.iconset"
mkdir -p "$ICONSET_DIR"
SRC_PNG="$PROJECT_ROOT/assets/icon.png"
if [[ -f "$SRC_PNG" ]]; then
    for sz in 16 32 128 256 512; do
        sips -z $sz $sz "$SRC_PNG" --out "$ICONSET_DIR/icon_${sz}x${sz}.png" >/dev/null
        sz2=$((sz * 2))
        if [[ $sz2 -le 512 ]]; then
            sips -z $sz2 $sz2 "$SRC_PNG" --out "$ICONSET_DIR/icon_${sz}x${sz}@2x.png" >/dev/null
        else
            cp "$SRC_PNG" "$ICONSET_DIR/icon_${sz}x${sz}@2x.png"
        fi
    done
    iconutil -c icns "$ICONSET_DIR" -o "$PROJECT_ROOT/assets/LanRetro.icns"
fi

echo "=== 4. Assembling $APP_DIR ==="
rm -rf "$APP_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources/cores"

cp "$PROJECT_ROOT/target/release/lanretro" "$APP_DIR/Contents/MacOS/lanretro"
chmod +x "$APP_DIR/Contents/MacOS/lanretro"

if [[ -f "$PROJECT_ROOT/assets/LanRetro.icns" ]]; then
    cp "$PROJECT_ROOT/assets/LanRetro.icns" "$APP_DIR/Contents/Resources/LanRetro.icns"
fi

cp "$CORES_DIR"/*.dylib "$APP_DIR/Contents/Resources/cores/" 2>/dev/null || true

cat > "$APP_DIR/Contents/Info.plist" << 'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>LanRetro</string>
    <key>CFBundleDisplayName</key>
    <string>LanRetro 局域网街机对战</string>
    <key>CFBundleIdentifier</key>
    <string>com.lanretro.app</string>
    <key>CFBundleVersion</key>
    <string>0.2.0</string>
    <key>CFBundleShortVersionString</key>
    <string>0.2.0</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleExecutable</key>
    <string>lanretro</string>
    <key>CFBundleIconFile</key>
    <string>LanRetro</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>LSMinimumSystemVersion</key>
    <string>12.0</string>
    <key>NSLocalNetworkUsageDescription</key>
    <string>LanRetro 需要访问局域网以发现房间、同步游戏 ROM 并进行联机对战。</string>
</dict>
</plist>
EOF

echo "=== 5. Ad-hoc signing & clearing quarantine ==="
xattr -cr "$APP_DIR" 2>/dev/null || true
codesign --force --deep --sign - "$APP_DIR" 2>/dev/null || true

CORE_COUNT="$(ls -1 "$APP_DIR/Contents/Resources/cores/"*.dylib 2>/dev/null | wc -l | tr -d ' ')"
echo "=== DONE! ==="
echo "App bundle : $APP_DIR"
echo "Packed cores: $CORE_COUNT"
