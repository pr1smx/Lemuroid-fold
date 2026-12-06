#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
ARCH="${1:-$(uname -m)}"

if [[ "$ARCH" == "arm64" || "$ARCH" == "aarch64" ]]; then
    BUILDBOT_ARCH="arm64"
else
    BUILDBOT_ARCH="x86_64"
fi

TARGET_DIR="${2:-$PROJECT_ROOT/runtime/cores_macos_${BUILDBOT_ARCH}}"
BASE_URL="https://buildbot.libretro.com/nightly/apple/osx/${BUILDBOT_ARCH}/latest"

CORES=(
    fbneo
    fbalpha2012
    mame2003_plus
    mame2010
    fceumm
    nestopia
    snes9x
    mgba
    gambatte
    genesis_plus_gx
    picodrive
    mednafen_pce_fast
    pcsx_rearmed
    mednafen_psx
    mednafen_ngp
    mednafen_wswan
    melonds
    stella
)

mkdir -p "$TARGET_DIR"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "=== LanRetro macOS Core Fetcher ($BUILDBOT_ARCH) ==="
echo "Target: $TARGET_DIR"

ok=0
fail=0
for core in "${CORES[@]}"; do
    dylib="${core}_libretro.dylib"
    dest="$TARGET_DIR/$dylib"
    if [[ -f "$dest" ]]; then
        echo "[SKIP] $dylib"
        ok=$((ok + 1))
        continue
    fi
    url="${BASE_URL}/${dylib}.zip"
    zip_path="$TMP_DIR/${dylib}.zip"
    echo "[GET ] $core <- $url"
    if curl -fsSL --retry 3 --max-time 120 -o "$zip_path" "$url"; then
        unzip -oq "$zip_path" -d "$TARGET_DIR"
        rm -f "$zip_path"
        if [[ -f "$dest" ]]; then
            echo "[ OK ] $dylib"
            ok=$((ok + 1))
        else
            echo "[FAIL] $core (missing after unzip)"
            fail=$((fail + 1))
        fi
    else
        echo "[WARN] $core not available on buildbot ($BUILDBOT_ARCH)"
        fail=$((fail + 1))
    fi
done

echo "=== Summary: $ok succeeded, $fail unavailable ==="
