#!/bin/bash
# Go for Buddy（原 ModelBar）构建脚本 —— 只用 Command Line Tools，不需要 Xcode。
# 用法：scripts/build.sh [--clean]
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
APP="$ROOT/build/GoForBuddy.app"
BIN="$APP/Contents/MacOS/GoForBuddy"
SOURCE_VERSION="$(sed -n 's/.*static let version = "\([^"]*\)".*/\1/p' "$ROOT/Sources/GoForBuddy.swift" | head -1)"
PLIST_VERSION="$(plutil -extract CFBundleShortVersionString raw "$ROOT/scripts/Info.plist")"

if [[ -z "$SOURCE_VERSION" || "$SOURCE_VERSION" != "$PLIST_VERSION" ]]; then
    echo "版本不一致：Const.version=${SOURCE_VERSION:-缺失} / Info.plist=$PLIST_VERSION" >&2
    exit 1
fi

RESTART_APP=false
if pgrep -x GoForBuddy >/dev/null 2>&1; then
    echo "→ 停止正在运行的旧版 Go for Buddy"
    pkill -TERM -x GoForBuddy >/dev/null 2>&1 || true
    for _ in {1..20}; do
        pgrep -x GoForBuddy >/dev/null 2>&1 || break
        sleep 0.1
    done
    if pgrep -x GoForBuddy >/dev/null 2>&1; then
        echo "⚠ 旧实例未能退出，请手动退出 Go for Buddy 后再打开新构建" >&2
    else
        RESTART_APP=true
    fi
fi

if [[ "${1:-}" == "--clean" ]]; then
    rm -rf "$ROOT/build"
    echo "已清空 build/"
fi

mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$ROOT/scripts/Info.plist" "$APP/Contents/Info.plist"
if [[ -f "$ROOT/Resources/GoForBuddy.icns" ]]; then
    cp "$ROOT/Resources/GoForBuddy.icns" "$APP/Contents/Resources/GoForBuddy.icns"
    echo "→ 已打包图标 Resources/GoForBuddy.icns"
fi
if [[ -f "$ROOT/Resources/MenuBarGlyph.png" ]]; then
    cp "$ROOT/Resources/MenuBarGlyph.png" "$APP/Contents/Resources/MenuBarGlyph.png"
    echo "→ 已打包菜单栏图标 Resources/MenuBarGlyph.png"
fi

echo "→ 编译 Sources/*.swift"
swiftc -O -warnings-as-errors -parse-as-library \
    "$ROOT/Sources/"*.swift \
    -o "$BIN" \
    -framework AppKit -framework Foundation -framework CryptoKit

chmod +x "$BIN"

echo "→ ad-hoc 签名"
codesign --force --sign - "$APP" >/dev/null 2>&1

echo "→ 校验"
file "$BIN"
codesign --verify --verbose=1 "$APP" 2>&1 | tail -2
LSREGISTER="/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
if [[ -x "$LSREGISTER" ]]; then
    touch "$APP"
    "$LSREGISTER" -f "$APP" >/dev/null 2>&1 || true
    echo "→ 已刷新 LaunchServices 图标注册"
fi
echo "产物：${APP}（$(stat -f%z "${BIN}") 字节）"
if [[ "$RESTART_APP" == true && "${GOFORBUDDY_NO_REOPEN:-0}" != "1" ]]; then
    if open -n "$APP"; then
        echo "→ 已用新构建重新打开 Go for Buddy"
    else
        echo "⚠ 新构建已完成，但自动打开失败，请手动打开：$APP" >&2
    fi
fi
