#!/bin/bash
# Verify that a macOS DMG is signed, notarized, and accepted by Gatekeeper.
set -euo pipefail

DMG="${1:-}"
if [[ -z "$DMG" || ! -f "$DMG" ]]; then
    echo "用法：scripts/verify-macos-release.sh <GoForBuddy.dmg>" >&2
    exit 2
fi

echo "→ 验证 DMG 签名"
codesign --verify --strict --verbose=2 "$DMG"

echo "→ 验证公证票据"
xcrun stapler validate "$DMG"

echo "→ Gatekeeper 评估 DMG"
spctl -a -vv -t open --context context:primary-signature "$DMG"

MOUNT_POINT="$(mktemp -d /tmp/goforbuddy-verify.XXXXXX)"
MOUNTED=false
cleanup() {
    if [[ "$MOUNTED" == true ]]; then
        diskutil eject "$MOUNT_POINT" >/dev/null 2>&1 || true
    fi
    rmdir "$MOUNT_POINT" >/dev/null 2>&1 || true
}
trap cleanup EXIT

hdiutil attach -quiet -nobrowse -readonly -mountpoint "$MOUNT_POINT" "$DMG"
MOUNTED=true

APP="$MOUNT_POINT/GoForBuddy.app"
[[ -d "$APP" ]] || {
    echo "DMG 中缺少 GoForBuddy.app" >&2
    exit 1
}

echo "→ 验证 App 签名"
codesign --verify --deep --strict --verbose=2 "$APP"

echo "→ Gatekeeper 评估 App"
spctl -a -vv "$APP"

echo "→ macOS 发布包验证通过"
