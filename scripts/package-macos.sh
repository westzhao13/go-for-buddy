#!/bin/bash
# Build a distributable macOS DMG.
#
# Local packaging (ad-hoc signed app, for testing only):
#   scripts/package-macos.sh
#
# Developer ID signed and notarized release:
#   CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
#   NOTARY_PROFILE="notarytool-profile" \
#   scripts/package-macos.sh --release
#
# Alternatively provide APPLE_ID, APPLE_TEAM_ID and APPLE_APP_PASSWORD
# instead of NOTARY_PROFILE. Release mode requires signing and notarization,
# then verifies the DMG with Gatekeeper. Use --skip-build to package the
# current app.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/build/GoForBuddy.app"
DIST="$ROOT/dist"
VERSION="$(plutil -extract CFBundleShortVersionString raw "$ROOT/scripts/Info.plist")"
BUILD_VERSION="$(plutil -extract CFBundleVersion raw "$ROOT/scripts/Info.plist")"
ARCH="$(uname -m)"
DMG="$DIST/GoForBuddy-${VERSION}-${ARCH}.dmg"
SKIP_BUILD=false
RELEASE=false
NOTARY_ARGS=()

usage() {
    sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-build)
            SKIP_BUILD=true
            ;;
        --release)
            RELEASE=true
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "未知参数：$1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

if [[ -n "${NOTARY_PROFILE:-}" ]]; then
    NOTARY_ARGS=(--keychain-profile "$NOTARY_PROFILE")
elif [[ -n "${APPLE_ID:-}" && -n "${APPLE_TEAM_ID:-}" && -n "${APPLE_APP_PASSWORD:-}" ]]; then
    NOTARY_ARGS=(--apple-id "$APPLE_ID" --team-id "$APPLE_TEAM_ID" --password "$APPLE_APP_PASSWORD")
fi

if [[ "$RELEASE" == true ]]; then
    if [[ -z "${CODESIGN_IDENTITY:-}" ]]; then
        echo "发布模式需要 CODESIGN_IDENTITY（Developer ID Application）" >&2
        exit 1
    fi
    if [[ ${#NOTARY_ARGS[@]} -eq 0 ]]; then
        echo "发布模式需要 NOTARY_PROFILE，或 APPLE_ID/APPLE_TEAM_ID/APPLE_APP_PASSWORD" >&2
        exit 1
    fi
fi

if [[ "$SKIP_BUILD" == false ]]; then
    GOFORBUDDY_NO_REOPEN=1 "$ROOT/scripts/build.sh" --clean
fi

if [[ ! -d "$APP" ]]; then
    echo "找不到 $APP，请先运行 scripts/build.sh" >&2
    exit 1
fi

if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
    echo "→ 使用 Developer ID 签名"
    codesign --force --deep --options runtime --timestamp \
        --sign "$CODESIGN_IDENTITY" "$APP"
else
    echo "⚠ 未设置 CODESIGN_IDENTITY，保留 ad-hoc 签名；该 DMG 只适合本机测试" >&2
fi

codesign --verify --deep --strict --verbose=2 "$APP"

STAGING="$(mktemp -d "$ROOT/build/dmg.XXXXXX")"
trap 'rm -rf "$STAGING"' EXIT
ditto "$APP" "$STAGING/GoForBuddy.app"
ln -s /Applications "$STAGING/Applications"

mkdir -p "$DIST"
rm -f "$DMG"
echo "→ 生成 DMG"
hdiutil create -quiet -volname "Go for Buddy" \
    -srcfolder "$STAGING" -ov -format UDZO "$DMG"

if [[ -n "${CODESIGN_IDENTITY:-}" ]]; then
    codesign --force --timestamp --sign "$CODESIGN_IDENTITY" "$DMG"
fi

if [[ ${#NOTARY_ARGS[@]} -gt 0 ]]; then
    [[ -n "${CODESIGN_IDENTITY:-}" ]] || {
        echo "公证需要 Developer ID 签名，请设置 CODESIGN_IDENTITY" >&2
        exit 1
    }
    echo "→ 提交 Apple 公证"
    xcrun notarytool submit "$DMG" "${NOTARY_ARGS[@]}" --wait
    xcrun stapler staple "$DMG"
    xcrun stapler validate "$DMG"
else
    echo "→ 跳过公证（未设置 NOTARY_PROFILE 或 APPLE_ID/APPLE_TEAM_ID/APPLE_APP_PASSWORD）"
fi

if [[ "$RELEASE" == true ]]; then
    "$ROOT/scripts/verify-macos-release.sh" "$DMG"
fi

echo "产物：$DMG"
echo "版本：$VERSION ($BUILD_VERSION)，架构：$ARCH"
shasum -a 256 "$DMG"
