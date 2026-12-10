#!/bin/bash
# 把一张 PNG 转成 app 图标（.icns）。
# 用法：scripts/make-icon.sh ~/Downloads/icon.png
# 要求：建议 1024×1024 正方形 PNG；非正方形会被拉伸。
set -euo pipefail

SRC="${1:-}"
if [[ -z "$SRC" || ! -f "$SRC" ]]; then
    echo "用法：scripts/make-icon.sh <icon.png>" >&2
    exit 1
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/Resources/GoForBuddy.icns"
WORK="$(mktemp -d)"
ICONSET="$WORK/GoForBuddy.iconset"
mkdir -p "$ICONSET" "$ROOT/Resources"

emit() { # $1=size $2=name
    sips -z "$1" "$1" "$SRC" --out "$ICONSET/$2" >/dev/null
}

emit 16   icon_16x16.png
emit 32   icon_16x16@2x.png
emit 32   icon_32x32.png
emit 64   icon_32x32@2x.png
emit 128  icon_128x128.png
emit 256  icon_128x128@2x.png
emit 256  icon_256x256.png
emit 512  icon_256x256@2x.png
emit 512  icon_512x512.png
emit 1024 icon_512x512@2x.png

iconutil -c icns "$ICONSET" -o "$OUT"
rm -rf "$WORK"
echo "已生成：$OUT ($(stat -f%z "$OUT") 字节)"
echo "重新执行 scripts/build.sh 即可打进 app。"
