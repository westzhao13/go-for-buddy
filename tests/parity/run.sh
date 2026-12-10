#!/bin/bash
# session 派生对拍：Python 基准 vs Swift 实现，逐条比较 session id 与 seed 字符串。
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"
BIN="$DIR/.build/session_parity"
mkdir -p "$DIR/.build"
swiftc -O -parse-as-library \
    "$DIR/../../Sources/PyJSON.swift" \
    "$DIR/session_parity.swift" \
    -o "$BIN" \
    -framework Foundation -framework CryptoKit

python3 "$DIR/reference.py" "$DIR/fixtures.json" > "$DIR/.build/expected.txt"
"$BIN" "$DIR/fixtures.json" > "$DIR/.build/actual.txt"

if diff -u "$DIR/.build/expected.txt" "$DIR/.build/actual.txt" > "$DIR/.build/diff.txt"; then
    echo "✅ 全部一致：$(wc -l < "$DIR/.build/expected.txt" | tr -d ' ') 条 fixture"
    cat "$DIR/.build/actual.txt"
else
    echo "❌ 不一致："
    cat "$DIR/.build/diff.txt"
    exit 1
fi
