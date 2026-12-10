#!/bin/bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BUILD="$ROOT/tests/unit/.build"
mkdir -p "$BUILD"

SOURCES=()
while IFS= read -r file; do
    SOURCES+=("$file")
done < <(find "$ROOT/Sources" -name '*.swift' ! -name 'Entry.swift' | sort)

swiftc -O -warnings-as-errors -parse-as-library \
    "${SOURCES[@]}" \
    "$ROOT/tests/unit/"*.swift \
    -o "$BUILD/unit" \
    -framework AppKit -framework Foundation -framework CryptoKit
"$BUILD/unit"
