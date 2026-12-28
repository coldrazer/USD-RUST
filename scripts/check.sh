#!/usr/bin/env bash
# Run one comparison: check.sh <mode> <file list> [compare.py options]
# Reference results are cached; delete parity-out/ref-<mode> to refresh them.
set -euo pipefail
cd "$(dirname "$0")/.."
mode=$1 list=$2; shift 2
name=$mode-$(basename "$list" .list)
[ -d "parity-out/ref-$name" ] || python3 scripts/reference.py "$mode" "$list" "parity-out/ref-$name"
rm -rf "parity-out/ox-$name"
./target/release/oxusd parity "$mode" "$list" "parity-out/ox-$name" 2>"parity-out/ox-$name.log"
python3 scripts/compare.py "$list" "parity-out/ref-$name" "parity-out/ox-$name" "$@"
