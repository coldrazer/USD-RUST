#!/usr/bin/env bash
# Build, test, and compare every USD file in an OpenUSD checkout against
# Pixar's own build. Writes a table to parity-out/summary.md.
#
#   scripts/verify.sh <path to OpenUSD>
#
# Needs Python 3 with Pixar's package:  pip install usd-core==26.11
# Reference results are cached in parity-out/ref-*; delete them after changing
# the checkout or the package. The first run takes the longest.
set -euo pipefail
repo=$(cd "${1:?usage: scripts/verify.sh <path to OpenUSD>}" && pwd)
cd "$(dirname "$0")/.."
out=parity-out
summary=$out/summary.md
mkdir -p $out

cargo build --release
cargo test --release --quiet
python3 scripts/lists.py "$repo" $out

{
    echo "| Check | Files | Identical | Rejected by both | Mismatched | Agreement |"
    echo "| --- | --- | --- | --- | --- | --- |"
} >$summary
row() { # <label> <mode> <list>
    local line
    # compare.py fails when anything differs, which is a result, not an error.
    line=$(scripts/check.sh "$2" "$out/$3.list" --show 1000 2>/dev/null | tee "$out/diff-$2-$3.txt" | head -1 || true)
    echo "$1: $line"
    echo "$line" | sed -E "s/^([0-9]+) files: ([0-9]+) identical, ([0-9]+) rejected by both, ([0-9]+) mismatched -> (.*) agreement/| $1 | \1 | \2 | \3 | \4 | \5 |/" >>$summary
}
listing() { # <directory> <extension> <list>
    find "$PWD/$out/$1" -name "*.$2" | sort -V >"$out/$3.list"
}

row "Read and rewrite .usda" usda usda
row "Read .usdc" layer usdc
row "Read .usdz" layer usdz

[ -d $out/pixar-usdc ] || python3 scripts/reference.py to-usdc $out/usda.list $out/pixar-usdc
listing pixar-usdc usdc pixar-usdc
row "Read .usdc written by Pixar's build" layer pixar-usdc

for ext in usdc usdz; do
    rm -rf $out/ox-$ext-files $out/ref-layer-ox-$ext
    ./target/release/oxusd parity to-$ext $out/usda.list $out/ox-$ext-files
    listing ox-$ext-files $ext ox-$ext
    row ".$ext written here, read by both" layer ox-$ext
done

row "Composition of every prim" pcp all
row "Flattened stages" flatten all
row "Stage queries: types, metadata, values" stage all
row "Geometry: transforms, bounds, primvars" geom all

echo
cat $summary
echo
echo "Differences are in $out/diff-*.txt"
echo "Against the repository's own expected composition results:"
python3 scripts/museum.py "$repo"
