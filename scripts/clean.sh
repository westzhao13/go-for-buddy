#!/bin/bash
# Clean all build artifacts for Go for Buddy (macOS, Linux/WSL, and Windows).
# Usage: scripts/clean.sh
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

TARGETS=(
    "$ROOT/build"
    "$ROOT/.build"
    "$ROOT/tests/unit/.build"
    "$ROOT/dist"
    "$ROOT/rust/target"
)

if [[ -n "${CARGO_TARGET_DIR:-}" ]]; then
    TARGETS+=("$CARGO_TARGET_DIR")
fi

# On WSL, also clean the native Windows NTFS cache used by scripts/build-windows.ps1.
if [[ -d /mnt/c/Users ]]; then
    for user_dir in /mnt/c/Users/*; do
        cache_dir="$user_dir/.cache/gfb-target"
        if [[ -d "$cache_dir" ]]; then
            TARGETS+=("$cache_dir")
        fi
    done
fi

removed=0
for path in "${TARGETS[@]}"; do
    if [[ -e "$path" ]]; then
        echo "→ 删除 $path"
        rm -rf "$path"
        removed=$((removed + 1))
    fi
done

if [[ "$removed" -eq 0 ]]; then
    echo "没有需要清理的构建产物。"
else
    echo "清理完成（共删除 $removed 项）。"
fi
